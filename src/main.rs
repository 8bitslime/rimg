mod decode;
mod export;
mod gpu;
mod menu;
mod picker;
mod render;
mod settings;
mod ui;
mod view;

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process::Command;
#[cfg(all(unix, not(target_os = "macos")))]
use std::process::Stdio;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Fullscreen, Window, WindowId};

use decode::Image;
use menu::{Action, Menu, Pick};
use picker::Picker;
use render::Background;
use settings::Settings;
use ui::Layer;
use view::{Placement, View};

type Loaded = decode::Result<Image>;

/// Results from the worker threads, delivered through the event loop.
enum Event {
    /// A still image (or the error that stopped decoding).
    Loaded(Loaded),
    /// The next frame of an animation, streamed as it decodes.
    Frame(decode::Frame),
    /// Every animation frame has been sent, so playback can loop.
    AnimationComplete,
    Gpu(Result<gpu::GpuContext, String>),
    Font(Result<ui::Text, String>),
    /// Where an export was saved, or why it failed.
    Exported(Result<PathBuf, String>),
}

/// How long window creation waits for the header probe before picking a default size.
const PROBE_TIMEOUT: Duration = Duration::from_millis(100);
/// Zoom factor per mouse wheel notch or +/- key press.
const ZOOM_STEP: f64 = 1.25;
/// Zoom exponent per pixel of touchpad scroll.
const ZOOM_PER_PIXEL: f64 = 0.005;
/// Frame delays at or below this are shown for `DEFAULT_FRAME_DELAY` instead, as
/// browsers do: many GIFs declare 0ms and expect that.
const MIN_FRAME_DELAY: Duration = Duration::from_millis(10);
const DEFAULT_FRAME_DELAY: Duration = Duration::from_millis(100);

type Size = (f64, f64);

struct App {
    path: PathBuf,
    name: String,
    /// Image dimensions from the header probe, used to size the window.
    dims_rx: Receiver<Option<(u32, u32)>>,
    /// Decoded frames with their delays; a still image is a single frame.
    frames: Vec<decode::Frame>,
    /// Index of the frame on screen.
    frame: usize,
    /// Whether the image came from the animation decoder (even with one frame).
    animated: bool,
    /// Whether the decoder has delivered every frame, so playback can loop.
    all_frames: bool,
    paused: bool,
    /// When the current animation frame's time is up.
    next_frame_at: Option<Instant>,
    scaled: Option<render::Scaled>,
    view: View,
    /// The background, saved between runs.
    settings: Settings,
    cursor: (f64, f64),
    /// Last cursor position while dragging to pan.
    drag: Option<(f64, f64)>,
    window: Option<Arc<Window>>,
    /// CPU renderer: draws the first frames, and everything if the GPU is unavailable.
    cpu: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    gpu: Option<gpu::Renderer>,
    /// Right-click menu, while open.
    menu: Option<Menu>,
    /// Color picker for the solid background, while open.
    picker: Option<Picker>,
    /// Settings from before the picker opened, restored if it's cancelled.
    before_picker: Settings,
    /// Menu font, loaded in the background after the first frame.
    text: Option<ui::Text>,
    /// False when `RIMG_RENDERER=cpu`.
    use_gpu: bool,
    /// Starts GPU and font setup after the first CPU frame. Starting it earlier slows that
    /// frame: loading the GPU driver competes with the windowing libraries.
    start_gpu: Option<EventLoopProxy<Event>>,
    /// For reporting back from background work, such as exports.
    proxy: EventLoopProxy<Event>,
}

impl App {
    fn image(&self) -> Option<&Image> {
        self.frames.get(self.frame).map(|(img, _)| img)
    }

    /// Window size and the image's size as displayed (after rotation), once both exist.
    fn sizes(&self) -> Option<(Size, Size)> {
        let win = self.window.as_ref()?.inner_size();
        let img = self.image()?;
        let img = self.view.orientation().display_size((img.width as f64, img.height as f64));
        Some(((win.width as f64, win.height as f64), img))
    }

    /// Applies a view change, then refreshes the title and redraws.
    fn update_view(&mut self, change: impl FnOnce(&mut View, Size, Size)) {
        let Some((win, img)) = self.sizes() else { return };
        change(&mut self.view, win, img);
        // Rotation changes the displayed size, so measure again.
        let Some((win, img)) = self.sizes() else { return };
        let zoom = self.view.placement(win, img).zoom;
        if let (Some(window), Some(image)) = (&self.window, self.image()) {
            let percent = (zoom * 100.0).round();
            window.set_title(&format!("{} ({}x{}) {percent}% - rimg", self.name, image.width, image.height));
            window.request_redraw();
        }
    }

    fn redraw(&mut self) {
        let placement = match self.sizes() {
            Some((win, img)) => self.view.placement(win, img),
            None => Placement { zoom: 1.0, x: 0.0, y: 0.0, orientation: Default::default() },
        };
        // Drawn over the image, bottom first.
        let layers: Vec<&Layer> = self.menu.iter().flat_map(Menu::layers).chain(self.picker.as_ref().map(|p| &p.layer)).collect();
        if let Some(gpu) = &mut self.gpu {
            gpu.render(placement, &layers, self.settings.background);
            return;
        }
        let (Some(window), Some(surface)) = (&self.window, &mut self.cpu) else { return };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        surface.resize(w, h).expect("failed to resize surface");
        let mut buf = surface.buffer_mut().expect("failed to get surface buffer");
        let image = self.frames.get(self.frame).map(|(img, _)| img);
        render::draw(&mut buf, w.get(), h.get(), image, placement, self.settings.background, &mut self.scaled);
        for layer in layers {
            render::draw_overlay(&mut buf, w.get(), h.get(), layer);
        }
        buf.present().expect("failed to present");
        if let Some(proxy) = self.start_gpu.take() {
            if self.use_gpu {
                let window = window.clone();
                let gpu_proxy = proxy.clone();
                thread::spawn(move || {
                    let _ = gpu_proxy.send_event(Event::Gpu(gpu::init(window)));
                });
            }
            thread::spawn(move || {
                let _ = proxy.send_event(Event::Font(ui::Text::load()));
            });
        }
    }

    /// Switches drawing to the GPU once its context is ready. Stays on the CPU if
    /// the window's surface can't be presented with it.
    fn activate_gpu(&mut self, ctx: gpu::GpuContext) {
        let Some(window) = &self.window else { return };
        match gpu::Renderer::new(ctx, window.clone()) {
            Ok(mut renderer) => {
                if let Some(img) = self.image() {
                    renderer.set_image(img);
                }
                self.gpu = Some(renderer);
                self.cpu = None;
                self.scaled = None;
                window.request_redraw();
            }
            Err(e) => eprintln!("rimg: GPU unavailable, using CPU rendering: {e}"),
        }
    }

    /// Adds a decoded image or animation frame; the first one goes on screen.
    fn add_frame(&mut self, frame: decode::Frame) {
        self.frames.push(frame);
        if self.frames.len() == 1 {
            self.show_frame(0);
            self.update_view(|v, _, _| v.fit());
        }
    }

    fn show_frame(&mut self, index: usize) {
        self.frame = index;
        self.scaled = None;
        if let Some(gpu) = &mut self.gpu {
            gpu.set_image(&self.frames[index].0);
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn is_animating(&self) -> bool {
        !self.paused && self.frames.len() > 1
    }

    /// Advances the animation if the current frame's time is up, and returns
    /// when to check next.
    fn tick_animation(&mut self) -> Option<Instant> {
        if !self.is_animating() {
            return None;
        }
        let now = Instant::now();
        let due = *self.next_frame_at.get_or_insert_with(|| now + frame_delay(self.frames[self.frame].1));
        if now < due {
            return Some(due);
        }
        let next = if self.frame + 1 < self.frames.len() {
            self.frame + 1
        } else if self.all_frames {
            0
        } else {
            // Caught up with the decoder; the next Frame event wakes us.
            return None;
        };
        self.show_frame(next);
        // Schedule from the previous deadline so timing doesn't drift, unless
        // we've fallen more than a frame behind.
        let delay = frame_delay(self.frames[next].1);
        let next_at = if due + delay > now { due + delay } else { now + delay };
        self.next_frame_at = Some(next_at);
        Some(next_at)
    }

    fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        self.next_frame_at = None;
    }

    fn perform(&mut self, action: Action) {
        match action {
            Action::Fit => self.update_view(|v, _, _| v.fit()),
            Action::Fill => self.update_view(|v, _, _| v.fill()),
            Action::ActualSize => self.update_view(|v, win, img| v.actual_size(win, img)),
            Action::ZoomIn | Action::ZoomOut => {
                let factor = if action == Action::ZoomIn { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
                let c = self.window_center();
                self.update_view(|v, win, img| v.zoom_at(factor, c, win, img));
            }
            Action::RotateLeft => self.update_view(|v, win, img| v.rotate(false, win, img)),
            Action::RotateRight => self.update_view(|v, win, img| v.rotate(true, win, img)),
            Action::FlipHorizontal => self.update_view(|v, _, _| v.flip_horizontally()),
            Action::FlipVertical => self.update_view(|v, _, _| v.flip_vertically()),
            Action::TogglePause => self.toggle_pause(),
            Action::Fullscreen => self.set_fullscreen(!self.is_fullscreen()),
            Action::SetBackground(background) => {
                self.settings.background = background;
                self.settings.save();
                self.request_redraw();
            }
            Action::PickColor => self.open_picker(),
            Action::Export(format) => self.export(format),
            Action::ShowInFolder => show_in_folder(&self.path),
        }
    }

    fn open_menu(&mut self) {
        let (Some(window), Some(text)) = (&self.window, &mut self.text) else { return };
        let size = window.inner_size();
        let animated = self.frames.len() > 1 || !self.all_frames;
        let scale = window.scale_factor();
        let background = (self.settings.background, self.settings.solid_color);
        self.menu = Some(Menu::open(text, animated, background, self.cursor, (size.width, size.height), scale));
        window.request_redraw();
    }

    fn close_menu(&mut self) {
        if self.menu.take().is_some() {
            self.request_redraw();
        }
    }

    /// Acts on a menu click or Enter.
    fn apply_pick(&mut self, pick: Pick) {
        match pick {
            Pick::Action(action) => {
                self.close_menu();
                self.perform(action);
            }
            Pick::Stay => self.request_redraw(),
            Pick::Dismiss => self.close_menu(),
        }
    }

    /// Keyboard handling while the menu is open. Returns false for keys the menu
    /// doesn't use; those close it and then act as usual.
    fn menu_key(&mut self, key: Key<&str>) -> bool {
        let (Some(menu), Some(text)) = (&mut self.menu, &mut self.text) else { return false };
        let used = match key {
            Key::Named(NamedKey::ArrowDown) => {
                menu.step(text, 1);
                true
            }
            Key::Named(NamedKey::ArrowUp) => {
                menu.step(text, -1);
                true
            }
            Key::Named(NamedKey::ArrowRight) => menu.enter_submenu(text),
            Key::Named(NamedKey::ArrowLeft) => menu.leave_submenu(text),
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                let pick = menu.activate(text);
                self.apply_pick(pick);
                return true;
            }
            Key::Named(NamedKey::Escape) => {
                if !menu.leave_submenu(text) {
                    self.close_menu();
                    return true;
                }
                true
            }
            _ => false,
        };
        if used {
            self.request_redraw();
        } else {
            self.close_menu();
        }
        used
    }

    /// Saves the image as `format` beside the original, on a worker thread;
    /// the result comes back as `Event::Exported`.
    fn export(&self, format: export::Format) {
        let Some(image) = self.image() else { return };
        // Animation frames aren't kept anywhere else; stills are re-read at full quality.
        let source = if self.animated { export::Source::frame(image) } else { export::Source::File(self.path.clone()) };
        let (original, orientation, proxy) = (self.path.clone(), self.view.orientation(), self.proxy.clone());
        thread::spawn(move || {
            let _ = proxy.send_event(Event::Exported(export::export(source, &original, orientation, format)));
        });
    }

    /// Opens the color picker at the cursor, previewing its color as the background.
    fn open_picker(&mut self) {
        let (Some(window), Some(text)) = (&self.window, &mut self.text) else { return };
        let size = window.inner_size();
        let picker = Picker::open(text, self.settings.solid_color, self.cursor, (size.width, size.height), window.scale_factor());
        let color = picker.color();
        self.before_picker = self.settings;
        self.picker = Some(picker);
        self.set_solid_color(color);
    }

    /// Selects the solid background in `color`.
    fn set_solid_color(&mut self, color: u32) {
        self.settings.solid_color = color;
        self.settings.background = Background::Solid(color);
        self.request_redraw();
    }

    /// Closes the color picker, keeping and saving its color or restoring the previous background.
    fn close_picker(&mut self, keep: bool) {
        let Some(mut picker) = self.picker.take() else { return };
        if keep {
            picker.finish_typing();
            self.set_solid_color(picker.color());
            self.settings.save();
        } else {
            self.settings = self.before_picker;
        }
        self.request_redraw();
    }

    /// Keyboard handling while the picker is open; it takes every key, since
    /// letters like F are hex digits.
    fn picker_key(&mut self, key: Key<&str>) {
        let (Some(picker), Some(text)) = (&mut self.picker, &mut self.text) else { return };
        match key {
            Key::Named(NamedKey::Enter) => self.close_picker(true),
            Key::Named(NamedKey::Escape) => self.close_picker(false),
            Key::Named(NamedKey::Backspace) => {
                picker.backspace(text);
                let color = picker.color();
                self.set_solid_color(color);
            }
            Key::Character(s) => {
                for digit in s.chars().filter(char::is_ascii_hexdigit) {
                    picker.type_digit(text, digit);
                }
                let color = picker.color();
                self.set_solid_color(color);
            }
            _ => {}
        }
    }

    /// Left button while the picker is open: drags its controls; a click
    /// outside it keeps the color and closes it.
    fn picker_mouse(&mut self, pressed: bool) {
        let (Some(picker), Some(text)) = (&mut self.picker, &mut self.text) else { return };
        if !pressed {
            picker.release();
        } else if !picker.layer.contains(self.cursor) {
            self.close_picker(true);
        } else if picker.press(text, self.cursor) {
            let color = picker.color();
            self.set_solid_color(color);
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn is_fullscreen(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.fullscreen().is_some())
    }

    /// The resulting resize event re-lays out the view.
    fn set_fullscreen(&self, on: bool) {
        if let Some(window) = &self.window {
            window.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
        }
    }

    fn window_center(&self) -> (f64, f64) {
        self.sizes().map_or((0.0, 0.0), |(win, _)| (win.0 / 2.0, win.1 / 2.0))
    }
}

/// Opens the image's folder in the system file manager with the image selected.
fn show_in_folder(path: &Path) {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // Off the main thread: this waits for the file manager (or its launcher) to
    // answer, which also reaps the child process.
    thread::spawn(move || {
        if let Err(e) = reveal(&path) {
            eprintln!("rimg: couldn't open file manager: {e}");
        }
    });
}

#[cfg(target_os = "macos")]
fn reveal(path: &Path) -> std::io::Result<()> {
    Command::new("open").arg("-R").arg(path).status().map(drop)
}

#[cfg(windows)]
fn reveal(path: &Path) -> std::io::Result<()> {
    let mut select = std::ffi::OsString::from("/select,");
    select.push(path);
    // Explorer's exit code is 1 even when it worked, so only a failure to start counts.
    Command::new("explorer").arg(select).status().map(drop)
}

/// Uses the freedesktop file manager interface (Dolphin, Nautilus, Nemo and
/// others implement it), which selects the file. Without one, xdg-open can only
/// open the folder.
#[cfg(all(unix, not(target_os = "macos")))]
fn reveal(path: &Path) -> std::io::Result<()> {
    let selected = Command::new("dbus-send")
        .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1", "--type=method_call"])
        .args(["/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
        .arg(format!("array:string:{}", file_uri(path)))
        .arg("string:")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !selected {
        Command::new("xdg-open").arg(path.parent().unwrap_or(Path::new("."))).status()?;
    }
    Ok(())
}

/// A `file://` URI for an absolute path. Escapes everything but unreserved
/// characters and slashes, commas included, since dbus-send splits arrays on them.
#[cfg(all(unix, not(target_os = "macos")))]
fn file_uri(path: &Path) -> String {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn frame_delay(delay: Duration) -> Duration {
    if delay <= MIN_FRAME_DELAY { DEFAULT_FRAME_DELAY } else { delay }
}

/// Fits image dimensions inside 90% of the monitor, keeping aspect ratio.
fn initial_size(event_loop: &ActiveEventLoop, (w, h): (u32, u32)) -> PhysicalSize<u32> {
    let monitor = event_loop.primary_monitor().or_else(|| event_loop.available_monitors().next());
    let (max_w, max_h) = monitor.map_or((1600.0, 1000.0), |m| {
        let s = m.size();
        (s.width as f64 * 0.9, s.height as f64 * 0.9)
    });
    let scale = (max_w / w as f64).min(max_h / h as f64).min(1.0);
    PhysicalSize::new(((w as f64 * scale) as u32).max(200), ((h as f64 * scale) as u32).max(150))
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes().with_title(format!("{} - rimg", self.name));
        if let Ok(Some(dims)) = self.dims_rx.recv_timeout(PROBE_TIMEOUT) {
            attrs = attrs.with_inner_size(initial_size(event_loop, dims));
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("failed to create window"));
        let context = softbuffer::Context::new(window.clone()).expect("failed to create graphics context");
        self.cpu = Some(softbuffer::Surface::new(&context, window.clone()).expect("failed to create surface"));
        self.window = Some(window);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        match event {
            Event::Loaded(Ok(img)) => {
                self.all_frames = true;
                self.add_frame((img, Duration::ZERO));
            }
            Event::Frame(frame) => {
                self.animated = true;
                self.add_frame(frame);
            }
            Event::AnimationComplete if self.frames.is_empty() => {
                eprintln!("rimg: {}: animation has no frames", self.name);
                event_loop.exit();
            }
            Event::AnimationComplete => self.all_frames = true,
            Event::Loaded(Err(e)) => {
                eprintln!("rimg: {}: {e}", self.name);
                event_loop.exit();
            }
            Event::Gpu(Ok(ctx)) => self.activate_gpu(ctx),
            Event::Gpu(Err(e)) => eprintln!("rimg: GPU unavailable, using CPU rendering: {e}"),
            Event::Font(Ok(text)) => self.text = Some(text),
            Event::Font(Err(e)) => eprintln!("rimg: menu unavailable: {e}"),
            Event::Exported(Ok(path)) => show_in_folder(&path),
            Event::Exported(Err(e)) => {
                eprintln!("rimg: export failed: {e}");
                // No in-window messages yet; the title is the one place it shows.
                if let Some(window) = &self.window {
                    window.set_title(&format!("Export failed: {e} - rimg"));
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(match self.tick_animation() {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput {
                event: KeyEvent { state: ElementState::Pressed, logical_key, .. },
                ..
            } => match logical_key.as_ref() {
                ref key if self.picker.is_some() => self.picker_key(key.clone()),
                ref key if self.menu.is_some() && self.menu_key(key.clone()) => {}
                Key::Named(NamedKey::Escape) if self.is_fullscreen() => self.set_fullscreen(false),
                Key::Named(NamedKey::Escape) | Key::Character("q") => event_loop.exit(),
                Key::Named(NamedKey::F11) | Key::Character("f") => self.perform(Action::Fullscreen),
                Key::Character("+" | "=") => self.perform(Action::ZoomIn),
                Key::Character("-") => self.perform(Action::ZoomOut),
                Key::Character("0") => self.perform(Action::Fit),
                Key::Character("w") => self.perform(Action::Fill),
                Key::Character("1") => self.perform(Action::ActualSize),
                Key::Character("[") => self.perform(Action::RotateLeft),
                Key::Character("]") => self.perform(Action::RotateRight),
                Key::Character("h") => self.perform(Action::FlipHorizontal),
                Key::Character("v") => self.perform(Action::FlipVertical),
                Key::Named(NamedKey::Space) => self.perform(Action::TogglePause),
                _ => {}
            },
            WindowEvent::MouseWheel { .. } | WindowEvent::PinchGesture { .. } if self.menu.is_some() => self.close_menu(),
            WindowEvent::MouseWheel { delta, .. } => {
                let factor = match delta {
                    MouseScrollDelta::LineDelta(_, y) => ZOOM_STEP.powf(y as f64),
                    MouseScrollDelta::PixelDelta(d) => (d.y * ZOOM_PER_PIXEL).exp(),
                };
                let c = self.cursor;
                self.update_view(|v, win, img| v.zoom_at(factor, c, win, img));
            }
            WindowEvent::PinchGesture { delta, .. } => {
                let c = self.cursor;
                self.update_view(|v, win, img| v.zoom_at(1.0 + delta, c, win, img));
            }
            WindowEvent::CursorMoved { position, .. } => {
                let pos = (position.x, position.y);
                if let (Some(menu), Some(text)) = (&mut self.menu, &mut self.text) {
                    if menu.hover(text, pos) {
                        self.request_redraw();
                    }
                } else if let (Some(picker), Some(text)) = (&mut self.picker, &mut self.text) {
                    if picker.drag(text, pos) {
                        let color = picker.color();
                        self.set_solid_color(color);
                    }
                } else if let Some(last) = self.drag {
                    self.drag = Some(pos);
                    self.update_view(|v, win, img| v.pan(pos.0 - last.0, pos.1 - last.1, win, img));
                }
                self.cursor = pos;
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Right, .. } => {
                self.close_picker(true);
                self.open_menu();
            }
            // While the menu is open, a left click picks an item or dismisses it.
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } if self.menu.is_some() => {
                let pick = match (&mut self.menu, &mut self.text) {
                    (Some(menu), Some(text)) => menu.click(text, self.cursor),
                    _ => Pick::Dismiss,
                };
                self.apply_pick(pick);
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } if self.picker.is_some() => {
                self.picker_mouse(state == ElementState::Pressed);
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let grabbing = state == ElementState::Pressed;
                self.drag = grabbing.then_some(self.cursor);
                if let Some(window) = &self.window {
                    window.set_cursor(if grabbing { CursorIcon::Grabbing } else { CursorIcon::Default });
                }
            }
            WindowEvent::Resized(size) => {
                self.close_menu();
                if let Some(picker) = &mut self.picker {
                    picker.keep_inside((size.width, size.height));
                }
                if let Some(gpu) = &mut self.gpu {
                    gpu.resize(size.width, size.height);
                }
                self.update_view(|v, win, img| v.resized(win, img));
            }
            WindowEvent::RedrawRequested => self.redraw(),
            _ => {}
        }
    }
}

fn main() {
    let Some(path) = env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: rimg <image>");
        process::exit(2);
    };
    let use_gpu = env::var("RIMG_RENDERER").map_or(true, |r| r != "cpu");
    if use_gpu {
        gpu::skip_sleeping_gpus();
    }
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();

    // Read and decode on a worker while the main thread connects to the display server.
    let (dims_tx, dims_rx) = mpsc::channel();
    let (proxy_tx, proxy_rx) = mpsc::channel::<EventLoopProxy<Event>>();
    let worker_name = name.clone();
    let menu_path = path.clone();
    thread::spawn(move || {
        // The proxy arrives once the event loop exists; usually before the first frame decodes.
        let mut proxy = None;
        let mut send = move |event| {
            if proxy.is_none() {
                proxy = proxy_rx.recv().ok();
            }
            proxy.as_ref().is_some_and(|p: &EventLoopProxy<Event>| p.send_event(event).is_ok())
        };
        let data = match fs::read(&path) {
            Ok(data) => data,
            Err(e) => {
                send(Event::Loaded(Err(e.to_string())));
                return;
            }
        };
        let _ = dims_tx.send(decode::probe(&data, &path));

        let Some(frames) = decode::animation(&data) else {
            send(Event::Loaded(decode::decode(&data, &path)));
            return;
        };
        for (i, frame) in frames.enumerate() {
            match frame {
                Ok(frame) => {
                    if !send(Event::Frame(frame)) {
                        return;
                    }
                }
                Err(e) if i == 0 => {
                    send(Event::Loaded(Err(e)));
                    return;
                }
                Err(e) => {
                    // Keep playing the frames that did decode.
                    eprintln!("rimg: {worker_name}: frame {}: {e}", i + 1);
                    break;
                }
            }
        }
        send(Event::AnimationComplete);
    });

    let event_loop = EventLoop::<Event>::with_user_event().build().expect("failed to create event loop");
    proxy_tx.send(event_loop.create_proxy()).unwrap();

    let mut app = App {
        path: menu_path,
        name,
        dims_rx,
        frames: Vec::new(),
        frame: 0,
        animated: false,
        all_frames: false,
        paused: false,
        next_frame_at: None,
        scaled: None,
        view: View::new(),
        settings: Settings::load(),
        cursor: (0.0, 0.0),
        drag: None,
        window: None,
        cpu: None,
        gpu: None,
        menu: None,
        picker: None,
        before_picker: Settings::default(),
        text: None,
        use_gpu,
        start_gpu: Some(event_loop.create_proxy()),
        proxy: event_loop.create_proxy(),
    };
    event_loop.run_app(&mut app).expect("event loop failed");
}

#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn file_uri_escapes() {
        let uri = file_uri(Path::new("/tmp/odd name, here/caf\u{e9}~1.png"));
        assert_eq!(uri, "file:///tmp/odd%20name%2C%20here/caf%C3%A9~1.png");
    }
}
