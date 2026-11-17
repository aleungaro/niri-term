mod font;
mod pty;
mod term;

use std::io;

use smithay_client_toolkit::{
    activation::{ActivationHandler, ActivationState, RequestData},
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, Mode, PostAction,
            generic::Generic,
        },
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};

use font::FontRenderer;
use pty::Pty;
use term::Terminal;

const INITIAL_WIDTH: u32 = 820;
const INITIAL_HEIGHT: u32 = 520;
const PADDING_LOGICAL: usize = 8;
const DEFAULT_FONT_PX: f32 = 15.0;

fn main() {
    let conn = Connection::connect_to_env()
        .expect("Failed to connect to Wayland compositor (is WAYLAND_DISPLAY set?)");

    let (globals, event_queue) = registry_queue_init(&conn).expect("Failed to init Wayland registry");
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().expect("Failed to initialize calloop event loop");
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .expect("Failed to insert Wayland event source");

    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor not available");
    let xdg_shell = XdgShell::bind(&globals, &qh).expect("xdg_wm_base not available");
    let shm = Shm::bind(&globals, &qh).expect("wl_shm not available");
    let xdg_activation = ActivationState::bind(&globals, &qh).ok();

    let font = FontRenderer::new(DEFAULT_FONT_PX).expect("Failed to initialize font renderer");
    let init_cols = ((INITIAL_WIDTH as usize).saturating_sub(PADDING_LOGICAL * 2) / font.cell_width).max(2);
    let init_rows = ((INITIAL_HEIGHT as usize).saturating_sub(PADDING_LOGICAL * 2) / font.cell_height).max(1);

    let (pty, pty_poll_fd) =
        Pty::spawn(init_cols as u16, init_rows as u16).expect("Failed to spawn shell PTY");

    // Poll PTY output directly inside calloop alongside Wayland events (zero background threads).
    loop_handle
        .insert_source(
            Generic::new(pty_poll_fd, Interest::READ, Mode::Level),
            |_readiness, _fd, app| {
                app.on_pty_readable();
                if app.exit {
                    Ok(PostAction::Remove)
                } else {
                    Ok(PostAction::Continue)
                }
            },
        )
        .expect("Failed to register PTY fd in event loop");

    let surface = compositor.create_surface(&qh);
    // Request server-side decorations (ideal for niri's focus ring / border layout).
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title("niri-term");
    window.set_app_id("niri-term");
    window.set_min_size(Some((160, 100)));
    window.commit();

    if let Some(ref activation) = xdg_activation {
        activation.request_token(
            &qh,
            RequestData {
                seat_and_serial: None,
                surface: Some(window.wl_surface().clone()),
                app_id: Some("niri-term".to_string()),
                udata: (),
            },
        );
    }

    let pool = SlotPool::new((INITIAL_WIDTH * INITIAL_HEIGHT * 4) as usize, &shm)
        .expect("Failed to create wl_shm SlotPool");

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        xdg_activation,
        window,
        pool,
        buffer: None,
        buf_dimensions: (0, 0),
        logical_width: INITIAL_WIDTH,
        logical_height: INITIAL_HEIGHT,
        scale_factor: 1,
        configured: false,
        dirty: true,
        exit: false,
        keyboard: None,
        focused: false,
        modifiers: Modifiers::default(),
        loop_handle,
        font,
        font_px: DEFAULT_FONT_PX,
        term: Terminal::new(init_cols, init_rows),
        parser: vte::Parser::new(),
        pty,
    };

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .expect("Wayland/PTY event loop error");

        if app.exit {
            break;
        }

        if app.configured && app.dirty {
            app.draw();
            let _ = conn.flush();
        }
    }
}

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    xdg_activation: Option<ActivationState>,
    window: Window,
    pool: SlotPool,
    buffer: Option<Buffer>,
    buf_dimensions: (u32, u32),
    logical_width: u32,
    logical_height: u32,
    scale_factor: i32,
    configured: bool,
    dirty: bool,
    exit: bool,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    focused: bool,
    modifiers: Modifiers,
    loop_handle: LoopHandle<'static, App>,

    font: FontRenderer,
    font_px: f32,
    term: Terminal,
    parser: vte::Parser,
    pty: Pty,
}

impl App {
    fn on_pty_readable(&mut self) {
        let mut buf = [0u8; 16384];
        loop {
            match self.pty.read(&mut buf) {
                Ok(Some(n)) => {
                    self.parser.advance(&mut self.term, &buf[..n]);
                    self.dirty = true;
                }
                Ok(None) => {
                    // Shell exited cleanly.
                    self.exit = true;
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.exit = true;
                    break;
                }
            }
        }

        if !self.term.pending_reply.is_empty() {
            self.pty.write_all(&self.term.pending_reply);
            self.term.pending_reply.clear();
        }

        if let Some(title) = self.term.title.take() {
            self.window.set_title(title);
        }
    }

    fn update_grid_geometry(&mut self) {
        let scale = self.scale_factor.max(1) as usize;
        let phys_w = self.logical_width as usize * scale;
        let phys_h = self.logical_height as usize * scale;
        let pad = PADDING_LOGICAL * scale;

        let usable_w = phys_w.saturating_sub(pad * 2);
        let usable_h = phys_h.saturating_sub(pad * 2);

        let cols = (usable_w / self.font.cell_width).max(2);
        let rows = (usable_h / self.font.cell_height).max(1);

        if cols != self.term.cols || rows != self.term.rows {
            self.term.resize(cols, rows);
            self.pty.resize(
                cols as u16,
                rows as u16,
                usable_w.min(u16::MAX as usize) as u16,
                usable_h.min(u16::MAX as usize) as u16,
            );
        }
        self.dirty = true;
    }

    fn adjust_font_size(&mut self, delta: f32) {
        let next = if delta == 0.0 {
            DEFAULT_FONT_PX
        } else {
            (self.font_px + delta).clamp(9.0, 42.0)
        };
        if (next - self.font_px).abs() > 0.1 {
            if let Ok(mut new_font) = FontRenderer::new(next) {
                new_font.set_scale(self.scale_factor);
                self.font = new_font;
                self.font_px = next;
                self.update_grid_geometry();
            }
        }
    }

    fn draw(&mut self) {
        let scale = self.scale_factor.max(1);
        let width = self.logical_width * (scale as u32);
        let height = self.logical_height * (scale as u32);
        if width == 0 || height == 0 {
            return;
        }
        let stride = width as i32 * 4;

        if self.buf_dimensions != (width, height) {
            self.buffer = None;
            self.buf_dimensions = (width, height);
        }

        let buffer = self.buffer.get_or_insert_with(|| {
            self.pool
                .create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888)
                .expect("Failed to allocate wl_shm buffer")
                .0
        });

        let canvas = match self.pool.canvas(buffer) {
            Some(canvas) => canvas,
            None => {
                let (next_buffer, canvas) = self
                    .pool
                    .create_buffer(width as i32, height as i32, stride, wl_shm::Format::Argb8888)
                    .expect("Failed to allocate secondary wl_shm buffer");
                *buffer = next_buffer;
                canvas
            }
        };

        let padding = PADDING_LOGICAL * (scale as usize);
        self.font.render_terminal(
            &self.term,
            canvas,
            width as usize,
            height as usize,
            padding,
            self.focused,
        );

        let surface = self.window.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, width as i32, height as i32);
        buffer.attach_to(surface).expect("Failed to attach wl_shm buffer");
        self.window.commit();
        self.dirty = false;
    }

    fn handle_key_input(&mut self, event: KeyEvent) {
        if self.modifiers.logo {
            return;
        }

        // Built-in font zoom shortcuts: Ctrl+Shift+(+ / - / 0)
        if self.modifiers.ctrl && self.modifiers.shift {
            match event.keysym {
                Keysym::plus | Keysym::equal => {
                    self.adjust_font_size(1.0);
                    return;
                }
                Keysym::underscore | Keysym::minus => {
                    self.adjust_font_size(-1.0);
                    return;
                }
                Keysym::parenright | Keysym::_0 => {
                    self.adjust_font_size(0.0);
                    return;
                }
                _ => {}
            }
        }

        let xterm_mod = 1
            + (self.modifiers.shift as u8)
            + ((self.modifiers.alt as u8) * 2)
            + ((self.modifiers.ctrl as u8) * 4);

        let arrow_seq = |letter: char, app_cursor: bool, xmod: u8| -> Vec<u8> {
            if xmod > 1 {
                format!("\x1b[1;{xmod}{letter}").into_bytes()
            } else if app_cursor {
                format!("\x1bO{letter}").into_bytes()
            } else {
                format!("\x1b[{letter}").into_bytes()
            }
        };

        let special: Option<Vec<u8>> = match event.keysym {
            Keysym::Return | Keysym::KP_Enter => {
                if self.modifiers.alt {
                    Some(b"\x1b\r".to_vec())
                } else {
                    Some(b"\r".to_vec())
                }
            }
            Keysym::BackSpace => {
                if self.modifiers.ctrl {
                    Some(b"\x08".to_vec())
                } else if self.modifiers.alt {
                    Some(b"\x1b\x7f".to_vec())
                } else {
                    Some(b"\x7f".to_vec())
                }
            }
            Keysym::Tab => Some(b"\t".to_vec()),
            Keysym::ISO_Left_Tab => Some(b"\x1b[Z".to_vec()),
            Keysym::Escape => Some(b"\x1b".to_vec()),
            Keysym::Up => Some(arrow_seq('A', self.term.app_cursor_keys, xterm_mod)),
            Keysym::Down => Some(arrow_seq('B', self.term.app_cursor_keys, xterm_mod)),
            Keysym::Right => Some(arrow_seq('C', self.term.app_cursor_keys, xterm_mod)),
            Keysym::Left => Some(arrow_seq('D', self.term.app_cursor_keys, xterm_mod)),
            Keysym::Home => Some(arrow_seq('H', self.term.app_cursor_keys, xterm_mod)),
            Keysym::End => Some(arrow_seq('F', self.term.app_cursor_keys, xterm_mod)),
            Keysym::Insert => Some(tilde_seq(2, xterm_mod)),
            Keysym::Delete => Some(tilde_seq(3, xterm_mod)),
            Keysym::Page_Up => Some(tilde_seq(5, xterm_mod)),
            Keysym::Page_Down => Some(tilde_seq(6, xterm_mod)),
            Keysym::F1 => Some(b"\x1bOP".to_vec()),
            Keysym::F2 => Some(b"\x1bOQ".to_vec()),
            Keysym::F3 => Some(b"\x1bOR".to_vec()),
            Keysym::F4 => Some(b"\x1bOS".to_vec()),
            Keysym::F5 => Some(tilde_seq(15, xterm_mod)),
            Keysym::F6 => Some(tilde_seq(17, xterm_mod)),
            Keysym::F7 => Some(tilde_seq(18, xterm_mod)),
            Keysym::F8 => Some(tilde_seq(19, xterm_mod)),
            Keysym::F9 => Some(tilde_seq(20, xterm_mod)),
            Keysym::F10 => Some(tilde_seq(21, xterm_mod)),
            Keysym::F11 => Some(tilde_seq(23, xterm_mod)),
            Keysym::F12 => Some(tilde_seq(24, xterm_mod)),
            Keysym::space if self.modifiers.ctrl => Some(b"\x00".to_vec()),
            _ => None,
        };

        if let Some(bytes) = special {
            self.pty.write_all(&bytes);
            return;
        }

        if let Some(text) = event.utf8 {
            if !text.is_empty() {
                if self.modifiers.alt {
                    let mut out = Vec::with_capacity(1 + text.len());
                    out.push(0x1b);
                    out.extend_from_slice(text.as_bytes());
                    self.pty.write_all(&out);
                } else {
                    self.pty.write_all(text.as_bytes());
                }
            }
        }
    }
}

fn tilde_seq(code: u8, xmod: u8) -> Vec<u8> {
    if xmod > 1 {
        format!("\x1b[{code};{xmod}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let new_factor = new_factor.max(1);
        if self.scale_factor != new_factor {
            self.scale_factor = new_factor;
            self.font.set_scale(new_factor);
            self.update_grid_geometry();
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let new_w = configure
            .new_size
            .0
            .map(|v| v.get())
            .unwrap_or(self.logical_width);
        let new_h = configure
            .new_size
            .1
            .map(|v| v.get())
            .unwrap_or(self.logical_height);

        self.logical_width = new_w.max(100);
        self.logical_height = new_h.max(60);
        self.configured = true;
        self.update_grid_geometry();
    }
}

impl ActivationHandler for App {
    type RequestUdata = ();

    fn new_token(&mut self, token: String, _data: &RequestData<()>) {
        if let Some(ref activation) = self.xdg_activation {
            activation.activate::<App>(self.window.wl_surface(), token);
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let kbd = self
                .seat_state
                .get_keyboard_with_repeat(
                    qh,
                    &seat,
                    None,
                    self.loop_handle.clone(),
                    Box::new(|state, _wl_kbd, event| {
                        state.handle_key_input(event);
                    }),
                )
                .expect("Failed to initialize Wayland keyboard");
            self.keyboard = Some(kbd);
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(kbd) = self.keyboard.take() {
                kbd.release();
            }
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if self.window.wl_surface() == surface {
            self.focused = true;
            self.dirty = true;
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if self.window.wl_surface() == surface {
            self.focused = false;
            self.dirty = true;
        }
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.handle_key_input(event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.handle_key_input(event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_dispatch2!(App);
