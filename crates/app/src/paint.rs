//! Draws the window with the processor.
//!
//! A graphics driver takes several times more memory than the whole program, so
//! the shapes of egui are filled here, a few bands at a time. Only bands of
//! the window that differ from the previous frame are drawn again.

use std::collections::HashMap;

use egui::epaint::{Mesh, Primitive, Vertex};
use egui::{ClippedPrimitive, Color32, ImageData, TextureId, TexturesDelta};

/// Height of the parts that are compared with the previous frame.
const BAND: usize = 32;
/// Number of bands drawn at once; more of them take more memory.
const TOGETHER: usize = 4;
/// Positions are counted in parts of a pixel, so that triangles with a common
/// side never cover the same pixel twice.
const PARTS: i64 = 256;

struct Texture {
    size: [usize; 2],
    pixels: Vec<u32>,
}

/// Rectangle in pixels; the ends do not belong to it.
#[derive(Clone, Copy)]
struct Area {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

#[derive(Default)]
pub struct Painter {
    textures: HashMap<TextureId, Texture>,
    /// Digests of the shapes in every band of the previous frame.
    bands: Vec<u64>,
    size: [usize; 2],
    /// Rows that are being drawn.
    strip: Vec<u32>,
}

/// Full-width rows of the picture, starting at the row `top`.
struct Strip<'a> {
    pixels: &'a mut [u32],
    width: usize,
    top: usize,
}

/// Colour in the order of the window: alpha, red, green, blue.
fn packed(color: Color32) -> u32 {
    let [r, g, b, a] = color.to_array();
    u32::from_be_bytes([a, r, g, b])
}

/// Puts a colour with premultiplied alpha over another one.
#[inline]
fn over(below: u32, color: u32) -> u32 {
    let rest = 255 - (color >> 24);
    let part = |two: u32| {
        let scaled = two * rest + 0x0080_0080;
        ((scaled + ((scaled >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff
    };
    (color + part(below & 0x00ff_00ff) + (part((below >> 8) & 0x0000_00ff) << 8)) & 0x00ff_ffff
}

#[inline]
fn multiply(a: u32, b: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let product = ((a >> shift) & 255) * ((b >> shift) & 255) + 128;
        out |= ((product + (product >> 8)) >> 8) << shift;
    }
    out
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
impl Texture {
    #[inline]
    fn at(&self, x: i64, y: i64) -> u32 {
        let x = x.clamp(0, self.size[0] as i64 - 1) as usize;
        let y = y.clamp(0, self.size[1] as i64 - 1) as usize;
        self.pixels[y * self.size[0] + x]
    }

    /// Colour at a normalized position, mixed from the nearest points.
    #[inline]
    fn sample(&self, u: f32, v: f32) -> u32 {
        const NEAR: f32 = 1.0 / 128.0;
        let (x, y) = (u * self.size[0] as f32 - 0.5, v * self.size[1] as f32 - 0.5);
        let (column, row) = ((x + NEAR).floor(), (y + NEAR).floor());
        let (right, down) = (x - column, y - row);
        let (column, row) = (column as i64, row as i64);
        // Letters are aligned with pixels, so nothing has to be mixed.
        if right <= NEAR && down <= NEAR {
            return self.at(column, row);
        }
        let (right, down) = (right.max(0.0), down.max(0.0));
        let points = [
            (self.at(column, row), (1.0 - right) * (1.0 - down)),
            (self.at(column + 1, row), right * (1.0 - down)),
            (self.at(column, row + 1), (1.0 - right) * down),
            (self.at(column + 1, row + 1), right * down),
        ];
        let mut out = 0;
        for shift in [0, 8, 16, 24] {
            let sum: f32 = points.iter().map(|(p, part)| ((p >> shift) & 255) as f32 * part).sum();
            out |= ((sum + 0.5) as u32).min(255) << shift;
        }
        out
    }
}

/// Value that changes evenly across a triangle.
#[derive(Clone, Copy)]
struct Slope {
    start: f32,
    right: f32,
    down: f32,
}

impl Slope {
    fn at(self, x: f32, y: f32) -> f32 {
        self.start + self.right * x + self.down * y
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
impl Painter {
    /// Takes over new and changed pictures.
    fn update(&mut self, delta: &TexturesDelta) {
        for (id, change) in delta.set.iter().flat_map(|(id, changes)| changes.iter().map(move |c| (id, c))) {
            let ImageData::Color(image) = &change.image;
            let pixels = image.pixels.iter().map(|c| packed(*c));
            match (change.pos, self.textures.get_mut(id)) {
                (Some([left, top]), Some(texture)) => {
                    let [width, _] = image.size;
                    let pixels: Vec<_> = pixels.collect();
                    for (row, line) in pixels.chunks_exact(width).enumerate() {
                        let start = (top + row) * texture.size[0] + left;
                        texture.pixels[start..start + width].copy_from_slice(line);
                    }
                }
                _ => {
                    self.textures.insert(*id, Texture { size: image.size, pixels: pixels.collect() });
                    self.bands.clear();
                }
            }
        }
    }

    /// Forgets the previous frame, so that the next one is drawn completely.
    pub fn forget(&mut self) {
        self.bands.clear();
    }

    /// Passes the parts of a frame that differ from the previous one to `put`,
    /// or all of them unless the previous one was `kept`.
    pub fn paint(
        &mut self,
        size: [usize; 2],
        kept: bool,
        (primitives, scale): (&[ClippedPrimitive], f32),
        textures: &mut TexturesDelta,
        background: Color32,
        put: &mut dyn FnMut(usize, &[u32]),
    ) {
        self.update(textures);
        let [width, height] = size;
        let whole = Area { left: 0, top: 0, right: width as i64, bottom: height as i64 };
        let meshes: Vec<(Area, &Mesh)> = primitives
            .iter()
            .filter_map(|p| {
                let Primitive::Mesh(mesh) = &p.primitive else { return None };
                let edge = |v: f32| (v * scale).round() as i64;
                let (from, to) = (p.clip_rect.min, p.clip_rect.max);
                let area = Area {
                    left: edge(from.x).max(0),
                    top: edge(from.y).max(0),
                    right: edge(to.x).min(whole.right),
                    bottom: edge(to.y).min(whole.bottom),
                };
                (area.left < area.right && area.top < area.bottom).then_some((area, mesh))
            })
            .collect();

        let bands = digests(&meshes, height, scale, packed(background));
        let comparable = kept && self.size == size && self.bands.len() == bands.len();
        let changed: Vec<bool> =
            bands.iter().enumerate().map(|(i, digest)| !comparable || self.bands[i] != *digest).collect();
        (self.bands, self.size) = (bands, size);

        let mut first = 0;
        while first < changed.len() {
            let count = changed[first..].iter().take(TOGETHER).take_while(|c| **c).count();
            if count > 0 {
                let (top, bottom) = (first * BAND, ((first + count) * BAND).min(height));
                self.strip.clear();
                self.strip.resize((bottom - top) * width, packed(background) & 0x00ff_ffff);
                let mut strip = Strip { pixels: &mut self.strip, width, top };
                for (area, mesh) in &meshes {
                    let part = Area { top: area.top.max(top as i64), bottom: area.bottom.min(bottom as i64), ..*area };
                    if part.top < part.bottom
                        && let Some(texture) = self.textures.get(&mesh.texture_id)
                    {
                        for corners in mesh.indices.as_chunks::<3>().0 {
                            let corners = [0, 1, 2].map(|i| mesh.vertices[corners[i] as usize]);
                            triangle(&mut strip, part, corners, scale, texture);
                        }
                    }
                }
                put(top, &self.strip);
            }
            first += count.max(1);
        }
        for id in &textures.free {
            self.textures.remove(id);
        }
        textures.clear();
    }
}

/// Describes what is drawn in every band.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn digests(meshes: &[(Area, &Mesh)], height: usize, scale: f32, background: u32) -> Vec<u64> {
    fn mix(digest: u64, value: u64) -> u64 {
        (digest.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95)
    }
    let mut bands = vec![mix(u64::from(background), u64::from(scale.to_bits())); height.div_ceil(BAND)];
    for (area, mesh) in meshes {
        let texture = match mesh.texture_id {
            TextureId::Managed(id) => id,
            TextureId::User(id) => !id,
        };
        let start = [area.left, area.top, area.right, area.bottom].iter().fold(texture, |d, v| mix(d, *v as u64));
        for corners in mesh.indices.as_chunks::<3>().0 {
            let mut digest = start;
            let (mut top, mut bottom) = (f32::MAX, f32::MIN);
            for index in corners {
                let Vertex { pos, uv, color } = mesh.vertices[*index as usize];
                (top, bottom) = (top.min(pos.y), bottom.max(pos.y));
                digest = mix(digest, u64::from(pos.x.to_bits()) << 32 | u64::from(pos.y.to_bits()));
                digest = mix(digest, u64::from(uv.x.to_bits()) << 32 | u64::from(uv.y.to_bits()));
                digest = mix(digest, u64::from(packed(color)));
            }
            let top = ((top * scale) as i64 - 1).max(area.top);
            let bottom = ((bottom * scale) as i64 + 1).min(area.bottom - 1);
            if top <= bottom {
                for band in &mut bands[top as usize / BAND..=bottom as usize / BAND] {
                    *band = mix(*band, digest);
                }
            }
        }
    }
    bands
}

/// Fills a triangle with interpolated colours and a texture.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
fn triangle(strip: &mut Strip<'_>, area: Area, corners: [Vertex; 3], scale: f32, texture: &Texture) {
    let [a, mut b, mut c] = corners;
    let place = |v: &Vertex| {
        let part = |v: f32| (f64::from(v) * f64::from(scale) * PARTS as f64).round() as i64;
        (part(v.pos.x), part(v.pos.y))
    };
    let ((ax, ay), (mut bx, mut by), (mut cx, mut cy)) = (place(&a), place(&b), place(&c));
    let mut size = (bx - ax) * (cy - ay) - (by - ay) * (cx - ax);
    if size == 0 {
        return;
    }
    if size < 0 {
        std::mem::swap(&mut b, &mut c);
        ((bx, by), (cx, cy)) = ((cx, cy), (bx, by));
        size = -size;
    }
    let first = (ay.min(by).min(cy).div_euclid(PARTS)).max(area.top);
    let last = (ay.max(by).max(cy).div_euclid(PARTS)).min(area.bottom - 1);
    if first > last {
        return;
    }

    let even = a.color == b.color && b.color == c.color;
    let plain = a.uv == b.uv && b.uv == c.uv;
    let color = packed(a.color);
    let solid = (even && plain).then(|| multiply(texture.sample(a.uv.x, a.uv.y), color));
    if solid == Some(0) {
        return;
    }
    // Distances are counted in pixels from the first corner.
    let pixels = |v: i64| v as f32 / PARTS as f32;
    let (to_b, to_c) = ((pixels(bx - ax), pixels(by - ay)), (pixels(cx - ax), pixels(cy - ay)));
    let whole = size as f32 / (PARTS * PARTS) as f32;
    let slope = |at_a: f32, at_b: f32, at_c: f32| {
        let (b, c) = (at_b - at_a, at_c - at_a);
        Slope { start: at_a, right: (b * to_c.1 - c * to_b.1) / whole, down: (c * to_b.0 - b * to_c.0) / whole }
    };
    let (u, v) = (slope(a.uv.x, b.uv.x, c.uv.x), slope(a.uv.y, b.uv.y, c.uv.y));
    let channels = [0, 8, 16, 24].map(|shift| {
        let value = |v: &Vertex| ((packed(v.color) >> shift) & 255) as f32;
        slope(value(&a), value(&b), value(&c))
    });
    let constant = plain.then(|| texture.sample(a.uv.x, a.uv.y));

    // Every side limits the line; a pixel exactly on a side belongs to one triangle.
    let sides = [(ax, ay, bx, by), (bx, by, cx, cy), (cx, cy, ax, ay)];
    for y in first..=last {
        let middle = y * PARTS + PARTS / 2;
        let (mut from, mut to) = (area.left, area.right - 1);
        for (x0, y0, x1, y1) in sides {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let owned = dy < 0 || (dy == 0 && dx > 0);
            let start = dx * (middle - y0) - dy * (PARTS / 2 - x0) - i64::from(!owned);
            let step = -dy * PARTS;
            match step.signum() {
                1 => from = from.max(-start.div_euclid(step)),
                -1 => to = to.min(start.div_euclid(-step)),
                _ if start < 0 => to = -1,
                _ => {}
            }
        }
        if from > to {
            continue;
        }
        let row = (y as usize - strip.top) * strip.width;
        let line = &mut strip.pixels[row + from as usize..=row + to as usize];
        if let Some(color) = solid {
            if color >> 24 == 255 {
                line.fill(color & 0x00ff_ffff);
            } else {
                line.iter_mut().for_each(|p| *p = over(*p, color));
            }
            continue;
        }
        let (x, y) = (pixels(from * PARTS + PARTS / 2 - ax), pixels(middle - ay));
        let mut tint = channels.map(|c| c.at(x, y));
        let (mut across, mut along) = (u.at(x, y), v.at(x, y));
        for pixel in line {
            let color = if even {
                color
            } else {
                let mut mixed = 0;
                for (i, value) in tint.iter_mut().enumerate() {
                    mixed |= ((*value + 0.5) as u32).min(255) << (8 * i);
                    *value += channels[i].right;
                }
                mixed
            };
            let picture = constant.unwrap_or_else(|| texture.sample(across, along));
            let color = multiply(picture, color);
            if color != 0 {
                *pixel = over(*pixel, color);
            }
            across += u.right;
            along += v.right;
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::epaint::WHITE_UV;
    use egui::{ColorImage, Pos2, Rect, TextureOptions, epaint::ImageDelta, pos2};

    use super::*;

    const WIDTH: usize = 80;

    fn draw(
        painter: &mut Painter,
        target: &mut [u32],
        kept: bool,
        shapes: (&[ClippedPrimitive], f32),
        textures: &mut TexturesDelta,
    ) {
        painter.paint([WIDTH; 2], kept, shapes, textures, Color32::BLACK, &mut |top, rows| {
            target[top * WIDTH..][..rows.len()].copy_from_slice(rows);
        });
    }

    fn textures() -> TexturesDelta {
        let image = ColorImage::new([2, 2], vec![Color32::WHITE, Color32::RED, Color32::GREEN, Color32::TRANSPARENT]);
        let mut delta = TexturesDelta::default();
        delta.push(TextureId::default(), ImageDelta::full(image, TextureOptions::LINEAR));
        delta
    }

    fn shape(clip: Rect, points: &[Pos2], color: Color32) -> ClippedPrimitive {
        let mut mesh = Mesh::default();
        for p in points {
            mesh.vertices.push(Vertex { pos: *p, uv: WHITE_UV, color });
        }
        for i in 2..points.len() as u32 {
            mesh.indices.extend([0, i - 1, i]);
        }
        ClippedPrimitive { clip_rect: clip, primitive: Primitive::Mesh(mesh) }
    }

    fn square(from: f32, to: f32) -> [Pos2; 4] {
        [pos2(from, from), pos2(to, from), pos2(to, to), pos2(from, to)]
    }

    fn everything() -> Rect {
        Rect::from_min_max(Pos2::ZERO, pos2(WIDTH as f32, WIDTH as f32))
    }

    #[test]
    fn common_sides_are_drawn_once() {
        let mut target = vec![0; WIDTH * WIDTH];
        let glass = Color32::from_rgba_premultiplied(100, 100, 100, 128);
        let center = pos2(33.3, 41.7);
        let mut fan = vec![center];
        fan.extend((0..=24).map(|i| center + 30.0 * egui::Vec2::angled(i as f32 * std::f32::consts::TAU / 24.0)));
        let shapes = [shape(everything(), &fan, glass)];
        draw(&mut Painter::default(), &mut target, false, (&shapes, 1.0), &mut textures());
        assert!(target.iter().all(|p| [0, 0x0064_6464].contains(p)), "no pixel is blended twice");
        let area = target.iter().filter(|p| **p != 0).count() as f32;
        assert!((area - 2795.0).abs() < 60.0, "{area}");
    }

    #[test]
    fn squares_have_exact_edges_and_respect_the_clip() {
        let mut target = vec![0; WIDTH * WIDTH];
        let clip = Rect::from_min_max(pos2(0.0, 0.0), pos2(20.0, 15.0));
        let shapes = [shape(clip, &square(5.0, 10.0), Color32::from_rgb(1, 2, 3))];
        draw(&mut Painter::default(), &mut target, false, (&shapes, 2.0), &mut textures());
        for y in 0..WIDTH {
            for x in 0..WIDTH {
                let inside = (10..20).contains(&x) && (10..20).contains(&y);
                assert_eq!(target[y * WIDTH + x], if inside { 0x0001_0203 } else { 0 }, "{x} {y}");
            }
        }
    }

    #[test]
    fn only_changed_bands_are_drawn() {
        let (mut painter, mut target) = (Painter::default(), vec![0; WIDTH * WIDTH]);
        let mut shapes = vec![
            shape(everything(), &square(0.0, 10.0), Color32::RED),
            shape(everything(), &square(70.0, 75.0), Color32::RED),
        ];
        draw(&mut painter, &mut target, false, (&shapes, 1.0), &mut textures());
        // Marks show which places were drawn again.
        target.fill(7);
        shapes[1] = shape(everything(), &square(70.0, 76.0), Color32::RED);
        draw(&mut painter, &mut target, true, (&shapes, 1.0), &mut TexturesDelta::default());
        assert!(target[..2 * BAND * WIDTH].iter().all(|p| *p == 7));
        assert!(target[2 * BAND * WIDTH..].iter().all(|p| *p != 7));
        assert_eq!(target[75 * WIDTH + 75], 0x00ff_0000);
    }

    #[test]
    fn pictures_aligned_with_pixels_stay_sharp() {
        let mut target = vec![0; WIDTH * WIDTH];
        let mut mesh = Mesh::default();
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        mesh.add_rect_with_uv(Rect::from_min_max(pos2(4.0, 4.0), pos2(6.0, 6.0)), uv, Color32::WHITE);
        let shapes = [ClippedPrimitive { clip_rect: everything(), primitive: Primitive::Mesh(mesh) }];
        draw(&mut Painter::default(), &mut target, false, (&shapes, 1.0), &mut textures());
        let at = |x: usize, y: usize| target[y * WIDTH + x];
        assert_eq!([at(4, 4), at(5, 4), at(4, 5), at(5, 5)], [0x00ff_ffff, 0x00ff_0000, 0x0000_ff00, 0]);
    }
}
