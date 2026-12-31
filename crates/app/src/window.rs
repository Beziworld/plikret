//! Window of the operating system and its event loop.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Color32, ColorImage, Context, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use egui_winit::winit::application::ApplicationHandler;
use egui_winit::winit::event::{StartCause, WindowEvent};
use egui_winit::winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use egui_winit::winit::window::{Window, WindowId};
use egui_winit::{ActionRequested, accesskit_winit};
use plikret_core::{Error, Result};

use crate::App;
use crate::paint::Painter;
use crate::screen::Screen;

/// Shortest time between two frames.
const FRAME: Duration = Duration::from_millis(8);
/// Shortest time between two passes of a window that nobody sees.
const HIDDEN_FRAME: Duration = Duration::from_millis(100);
const TEXTURE_SIDE: usize = 2048;

/// Reasons for waking the window from outside.
enum Wake {
    Repaint(Instant),
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Wake {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

type Create = Box<dyn FnOnce(&Context) -> Result<App>>;

struct Live {
    app: App,
    window: Rc<Window>,
    input: egui_winit::State,
    info: ViewportInfo,
    /// Present only while the window is visible.
    screen: Option<Screen>,
    painter: Painter,
    requested: Vec<ActionRequested>,
    shown: bool,
}

struct Shell {
    ctx: Context,
    wake: EventLoopProxy<Wake>,
    start: Option<(ViewportBuilder, Create)>,
    live: Option<Live>,
    next: Option<Instant>,
    last: Instant,
    started: Instant,
    problem: Option<Error>,
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Unsupported(e.to_string().into())
}

fn is_hidden(window: &Window) -> bool {
    window.is_visible() == Some(false) || window.is_minimized() == Some(true)
}

/// Shows the window and returns after it was closed.
pub fn run(builder: ViewportBuilder, create: impl FnOnce(&Context) -> Result<App> + 'static) -> Result<()> {
    let events = EventLoop::<Wake>::with_user_event().build().map_err(failed)?;
    let ctx = Context::default();
    ctx.set_embed_viewports(true);
    let sender = std::sync::Mutex::new(events.create_proxy());
    ctx.set_request_repaint_callback(move |request| {
        if let (Some(when), Ok(sender)) = (Instant::now().checked_add(request.delay), sender.lock()) {
            let _ = sender.send_event(Wake::Repaint(when));
        }
    });
    let now = Instant::now();
    let mut shell = Shell {
        ctx,
        wake: events.create_proxy(),
        start: Some((builder, Box::new(create))),
        live: None,
        next: None,
        last: now,
        started: now,
        problem: None,
    };
    events.run_app(&mut shell).map_err(failed)?;
    shell.problem.map_or(Ok(()), Err)
}

impl Live {
    fn new(
        ctx: &Context,
        events: &ActiveEventLoop,
        wake: &EventLoopProxy<Wake>,
        builder: ViewportBuilder,
        create: Create,
    ) -> Result<Self> {
        // An empty window would flash before the first frame.
        let builder = builder.with_visible(false);
        let window = Rc::new(egui_winit::create_window(ctx, events, &builder).map_err(failed)?);
        #[allow(clippy::cast_possible_truncation)]
        let scale = Some(window.scale_factor() as f32);
        let (theme, side) = (window.theme(), Some(TEXTURE_SIDE));
        let mut input = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, &*window, scale, theme, side);
        input.init_accesskit(events, &window, wake.clone());
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let app = create(ctx)?;
        let shown = app.hidden;
        let (screen, painter, requested) = (None, Painter::default(), Vec::new());
        Ok(Self { app, window, input, info, screen, painter, requested, shown })
    }

    /// Runs one pass and draws it. Returns whether the window should close.
    fn frame(&mut self, ctx: &Context, events: &ActiveEventLoop, time: f64) -> Result<bool> {
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut raw = self.input.take_egui_input(&self.window);
        raw.time = Some(time);
        raw.viewports.insert(ViewportId::ROOT, self.info.clone());
        let closing = self.info.close_requested();
        self.info.events.clear();

        if self.shown && is_hidden(&self.window) {
            // The picture of an invisible window only takes memory.
            self.screen = None;
            let app = &mut self.app;
            let mut output = ctx.run_logic(&raw, |ctx| app.logic(ctx));
            self.input.handle_platform_output_with_event_loop(&self.window, events, output.platform_output);
            let commands = output.viewport_commands.remove(&ViewportId::ROOT).unwrap_or_default();
            return Ok(self.obey(ctx, closing, commands));
        }

        let app = &mut self.app;
        let mut output = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        #[cfg(feature = "screenshots")]
        crate::screenshots::check_names(&output.platform_output);
        self.input.handle_platform_output_with_event_loop(&self.window, events, output.platform_output);
        let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
        let background = ctx.global_style().visuals.panel_fill;
        self.draw((&primitives, output.pixels_per_point), &mut output.textures_delta, background)?;
        if !self.shown {
            self.shown = true;
            self.window.set_visible(true);
            // The system ignores what was drawn before the window appeared.
            self.draw((&primitives, output.pixels_per_point), &mut egui::TexturesDelta::default(), background)?;
        }
        let commands = output.viewport_output.remove(&ViewportId::ROOT).map(|v| v.commands).unwrap_or_default();
        Ok(self.obey(ctx, closing, commands))
    }

    fn obey(&mut self, ctx: &Context, closing: bool, commands: Vec<ViewportCommand>) -> bool {
        let stays = commands.contains(&ViewportCommand::CancelClose);
        egui_winit::process_viewport_commands(ctx, &mut self.info, commands, &self.window, &mut self.requested);
        // A request made in this pass is answered in the next one.
        if !self.info.events.is_empty() || !self.requested.is_empty() {
            ctx.request_repaint();
        }
        closing && !stays
    }

    fn draw(
        &mut self,
        shapes: (&[egui::ClippedPrimitive], f32),
        textures: &mut egui::TexturesDelta,
        background: Color32,
    ) -> Result<()> {
        let size = self.window.inner_size();
        let size = [size.width as usize, size.height as usize];
        if size.contains(&0) {
            // A minimized window has no area, but new pictures must not get lost.
            self.painter.paint([0; 2], false, (&[], 1.0), textures, background, &mut |_, _| {});
            return Ok(());
        }
        let requested = std::mem::take(&mut self.requested);
        // A picture for a file needs all rows, also those that did not change.
        let mut copy = requested.iter().any(|a| matches!(a, ActionRequested::Screenshot(_))).then(Vec::new);
        let screen = match &mut self.screen {
            Some(screen) => screen,
            None => self.screen.insert(Screen::new(self.window.clone())?),
        };
        let painter = &mut self.painter;
        screen.show(size, |kept, put| {
            let kept = kept && copy.is_none();
            painter.paint(size, kept, shapes, textures, background, &mut |top, rows| {
                put(top, rows);
                if let Some(copy) = &mut copy {
                    copy.extend(rows.iter().map(|p| {
                        let [_, r, g, b] = p.to_be_bytes();
                        Color32::from_rgb(r, g, b)
                    }));
                }
            });
        })?;
        for action in requested {
            let input = self.input.egui_input_mut();
            match action {
                ActionRequested::Screenshot(callback) => {
                    callback.complete(Arc::new(ColorImage::new(size, copy.clone().unwrap_or_default())));
                }
                ActionRequested::Cut => input.events.push(egui::Event::Cut),
                ActionRequested::Copy => input.events.push(egui::Event::Copy),
                ActionRequested::Paste => {
                    if let Some(text) = self.input.clipboard_text() {
                        let text = text.replace("\r\n", "\n");
                        self.input.egui_input_mut().events.push(egui::Event::Paste(text));
                    }
                }
                ActionRequested::PaintWhileHidden => {}
            }
        }
        Ok(())
    }
}

impl Shell {
    fn plan(&mut self, when: Instant) {
        let hidden = self.live.as_ref().is_some_and(|l| l.shown && is_hidden(&l.window));
        let when = when.max(self.last + if hidden { HIDDEN_FRAME } else { FRAME });
        self.next = Some(self.next.map_or(when, |next| next.min(when)));
    }

    fn frame(&mut self, events: &ActiveEventLoop) {
        let Some(live) = &mut self.live else { return };
        self.next = None;
        self.last = Instant::now();
        match live.frame(&self.ctx, events, self.started.elapsed().as_secs_f64()) {
            Ok(false) => {}
            Ok(true) => events.exit(),
            Err(e) => {
                self.problem = Some(e);
                events.exit();
            }
        }
    }
}

impl ApplicationHandler<Wake> for Shell {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let Some((builder, create)) = self.start.take() else { return };
        match Live::new(&self.ctx, events, &self.wake, builder, create) {
            Ok(live) => {
                self.live = Some(live);
                self.frame(events);
                self.plan(Instant::now());
            }
            Err(e) => {
                self.problem = Some(e);
                events.exit();
            }
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn user_event(&mut self, _: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Repaint(when) => self.plan(when),
            Wake::Access(event) => {
                let Some(live) = &mut self.live else { return };
                match event.window_event {
                    accesskit_winit::WindowEvent::InitialTreeRequested => self.ctx.enable_accesskit(),
                    accesskit_winit::WindowEvent::ActionRequested(request) => {
                        live.input.on_accesskit_action_request(request);
                    }
                    accesskit_winit::WindowEvent::AccessibilityDeactivated => self.ctx.disable_accesskit(),
                }
                self.plan(Instant::now());
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(live) = &mut self.live else { return };
        match &event {
            WindowEvent::RedrawRequested => return self.frame(events),
            WindowEvent::CloseRequested => {
                live.info.events.push(ViewportEvent::Close);
                self.plan(Instant::now());
                return;
            }
            WindowEvent::Occluded(occluded) => live.info.occluded = Some(*occluded),
            // A picture lost without a notice comes back with the next use of the window.
            WindowEvent::Focused(true) => live.painter.forget(),
            _ => {}
        }
        let response = live.input.on_window_event(&live.window, &event);
        // The edge of a window that is being resized has to follow the pointer.
        if matches!(&event, WindowEvent::Resized(size) if size.width > 0 && size.height > 0) && live.shown {
            self.frame(events);
        } else if response.repaint {
            self.plan(Instant::now());
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if self.next.is_some_and(|next| next <= Instant::now()) {
            self.next = None;
            // The system sends no request to draw to a window that is not visible.
            match &self.live {
                Some(live) if is_hidden(&live.window) => self.frame(events),
                Some(live) => live.window.request_redraw(),
                None => {}
            }
        }
        events.set_control_flow(self.next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}
