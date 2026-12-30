//! Brings drawn parts of the picture into the window.

use std::rc::Rc;

use egui_winit::winit::window::Window;
use plikret_core::Result;

/// Receives full-width rows of the picture, starting at the given row.
pub type Put<'a> = &'a mut dyn FnMut(usize, &[u32]);

#[cfg(windows)]
pub use self::direct::Screen;
#[cfg(not(windows))]
pub use self::whole::Screen;

/// Writes straight into the window, whose contents Windows itself keeps. A
/// second copy would take more memory than the rest of the program.
#[cfg(windows)]
mod direct {
    use std::ffi::c_void;

    use egui_winit::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use plikret_core::Error;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GdiFlush, GetDC, GetUpdateRect, ReleaseDC,
        SetDIBitsToDevice,
    };

    use super::{Put, Rc, Result, Window};

    pub struct Screen {
        window: Rc<Window>,
        handle: HWND,
        size: [usize; 2],
    }

    impl Screen {
        pub fn new(window: Rc<Window>) -> Result<Self> {
            let handle = window.window_handle().map_err(|e| Error::Unsupported(e.to_string().into()))?;
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return Err(Error::Unsupported("window".into()));
            };
            Ok(Self { window, handle: HWND(handle.hwnd.get() as *mut c_void), size: [0; 2] })
        }

        /// Calls `draw` with the information whether the window still shows
        /// the previous picture.
        pub fn show(&mut self, size: [usize; 2], draw: impl FnOnce(bool, Put<'_>)) -> Result<()> {
            // SAFETY: the window lives as long as `self`, and only its own thread draws.
            let damaged = unsafe { GetUpdateRect(self.handle, None, false) }.as_bool();
            let kept = !damaged && self.size == size;
            self.size = size;
            // SAFETY: as above; the context is released below.
            let context = unsafe { GetDC(Some(self.handle)) };
            if context.is_invalid() {
                return Err(Error::Io(std::io::Error::last_os_error()));
            }
            self.window.pre_present_notify();
            let mut complete = true;
            draw(kept, &mut |top, pixels| {
                let (width, rows) = (size[0] as i32, (pixels.len() / size[0]) as i32);
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        // A negative height means that the first row is at the top.
                        biHeight: -rows,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let (from, top, (w, h)) = (pixels.as_ptr().cast(), top as i32, (width as u32, rows as u32));
                // SAFETY: `pixels` contains exactly `rows` rows of `width` pixels.
                let done = unsafe { SetDIBitsToDevice(context, 0, top, w, h, 0, 0, 0, h, from, &info, DIB_RGB_COLORS) };
                complete &= done != 0;
            });
            // SAFETY: the context comes from `GetDC` for the same window.
            unsafe {
                let _ = GdiFlush();
                ReleaseDC(Some(self.handle), context);
            }
            if !complete {
                // The next frame draws everything again.
                self.size = [0; 2];
            }
            Ok(())
        }
    }
}

/// Keeps the whole picture, as other systems require.
#[cfg(not(windows))]
mod whole {
    use std::num::NonZeroU32;

    use plikret_core::Error;

    use super::{Put, Rc, Result, Window};

    fn failed(e: softbuffer::SoftBufferError) -> Error {
        Error::Unsupported(e.to_string().into())
    }

    pub struct Screen {
        window: Rc<Window>,
        surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    }

    impl Screen {
        pub fn new(window: Rc<Window>) -> Result<Self> {
            let context = softbuffer::Context::new(window.clone()).map_err(failed)?;
            let surface = softbuffer::Surface::new(&context, window.clone()).map_err(failed)?;
            Ok(Self { window, surface })
        }

        /// Calls `draw` with the information whether the buffer still contains
        /// the previous picture.
        pub fn show(&mut self, size: [usize; 2], draw: impl FnOnce(bool, Put<'_>)) -> Result<()> {
            let [Some(width), Some(height)] = size.map(|v| NonZeroU32::new(v as u32)) else { return Ok(()) };
            self.surface.resize(width, height).map_err(failed)?;
            let mut target = self.surface.buffer_mut().map_err(failed)?;
            draw(target.age() == 1, &mut |top, pixels| {
                target[top * size[0]..][..pixels.len()].copy_from_slice(pixels);
            });
            self.window.pre_present_notify();
            target.present().map_err(failed)
        }
    }
}
