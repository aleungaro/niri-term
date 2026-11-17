mod handlers;

use std::io;
use std::time::Instant;

use smithay_client_toolkit::{
    activation::ActivationState,
    output::OutputState,
    reexports::{
        calloop::LoopHandle,
        client::protocol::{wl_keyboard, wl_shm},
    },
    registry::RegistryState,
    seat::{
        SeatState,
        keyboard::{KeyEvent, Modifiers},
    },
    shell::{
        WaylandSurface,
        xdg::window::Window,
    },
    shm::{
        Shm,
        slot::{Buffer, SlotPool},
    },
};

use crate::input::{KeyAction, translate_key};
use crate::pty::Pty;
use crate::render::{
    FrameParams,
    canvas::Canvas,
    font::FontRenderer,
    render_frame,
    topbar::{TOPBAR_HEIGHT_LOGICAL, TopbarTracker},
};
use crate::term::Terminal;

pub const APP_NAME: &str = "niri-term";
pub const INITIAL_WIDTH: u32 = 820;
pub const INITIAL_HEIGHT: u32 = 540;
pub const MAX_LOGICAL_DIM: u32 = 8192;
pub const MAX_SCALE_FACTOR: i32 = 8;
pub const PADDING_LOGICAL: usize = 8;
pub const DEFAULT_FONT_PX: f32 = 15.0;

/// Central application state connecting Wayland windowing, the PTY process, and the terminal grid.
pub struct App {
    pub(crate) registry_state: RegistryState,
    pub(crate) seat_state: SeatState,
    pub(crate) output_state: OutputState,
    pub(crate) shm: Shm,
    pub(crate) xdg_activation: Option<ActivationState>,
    pub(crate) window: Window,
    pub(crate) pool: SlotPool,
    pub(crate) buffer: Option<Buffer>,
    pub(crate) buf_dimensions: (u32, u32),
    pub(crate) logical_width: u32,
    pub(crate) logical_height: u32,
    pub(crate) scale_factor: i32,
    pub(crate) configured: bool,
    pub(crate) dirty: bool,
    pub(crate) exit: bool,
    pub(crate) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(crate) focused: bool,
    pub(crate) modifiers: Modifiers,
    pub(crate) loop_handle: LoopHandle<'static, App>,

    pub(crate) font: FontRenderer,
    pub(crate) term: Terminal,
    pub(crate) parser: vte::Parser,
    pub(crate) pty: Pty,
    pub(crate) topbar: TopbarTracker,
}

impl App {
    /// Computes initial `(cols, rows)` taking both top bar height and padding into account.
    pub fn initial_grid_size(font: &FontRenderer) -> (usize, usize) {
        let usable_w = (INITIAL_WIDTH as usize).saturating_sub(PADDING_LOGICAL * 2);
        let usable_h = (INITIAL_HEIGHT as usize)
            .saturating_sub(TOPBAR_HEIGHT_LOGICAL + PADDING_LOGICAL * 2);
        let cols = (usable_w / font.cell_width).max(2);
        let rows = (usable_h / font.cell_height).max(1);
        (cols, rows)
    }

    /// Reads non-blocking output from the shell PTY, advances VTE parsing, and refreshes top bar state.
    pub fn on_pty_readable(&mut self) {
        let mut buf = [0u8; 16384];
        loop {
            match self.pty.read(&mut buf) {
                Ok(Some(n)) => {
                    self.parser.advance(&mut self.term, &buf[..n]);
                    self.dirty = true;
                }
                Ok(None) => {
                    self.exit = true;
                    return;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.exit = true;
                    return;
                }
            }
        }

        if !self.term.pending_reply.is_empty() {
            self.pty.write_all(&self.term.pending_reply);
            self.term.pending_reply.clear();
        }

        let _ = self.term.osc_title.take();
        self.refresh_foreground_command();
    }

    /// Polls foreground PTY process with >50ms debounce; redraws only when visible label changes.
    pub fn refresh_foreground_command(&mut self) {
        let current = self.pty.foreground_command();
        if self.topbar.observe(current, Instant::now()) {
            let window_title = match self.topbar.active_command() {
                Some(cmd) => format!("{APP_NAME} — {cmd}"),
                None => APP_NAME.to_string(),
            };
            self.window.set_title(window_title);
            self.dirty = true;
        }
    }

    /// Returns `true` when a candidate foreground command is inside the debounce window.
    pub fn has_pending_foreground_command(&self) -> bool {
        self.topbar.has_pending()
    }

    /// Recomputes `(cols, rows)` below the 28px top bar and updates both `Terminal` and `Pty`.
    pub(crate) fn update_grid_geometry(&mut self) {
        let scale = self.scale_factor.clamp(1, MAX_SCALE_FACTOR) as usize;
        let phys_w = self.logical_width.min(MAX_LOGICAL_DIM) as usize * scale;
        let phys_h = self.logical_height.min(MAX_LOGICAL_DIM) as usize * scale;
        let pad = PADDING_LOGICAL * scale;
        let topbar_h = TOPBAR_HEIGHT_LOGICAL * scale;

        let usable_w = phys_w.saturating_sub(pad * 2);
        let usable_h = phys_h.saturating_sub(topbar_h + pad * 2);

        let cols = (usable_w / self.font.cell_width).max(2);
        let rows = (usable_h / self.font.cell_height).max(1);

        if cols != self.term.cols || rows != self.term.rows {
            self.term.resize(cols, rows);
            self.pty.resize(
                cols.min(u16::MAX as usize) as u16,
                rows.min(u16::MAX as usize) as u16,
                usable_w.min(u16::MAX as usize) as u16,
                usable_h.min(u16::MAX as usize) as u16,
            );
        }
        self.dirty = true;
    }

    pub(crate) fn handle_key_input(&mut self, event: KeyEvent) {
        match translate_key(&event, self.modifiers, self.term.app_cursor_keys) {
            KeyAction::SendBytes(bytes) => {
                self.pty.write_all(&bytes);
                self.refresh_foreground_command();
            }
            KeyAction::ZoomFont(delta) => {
                let next = (self.font.base_px() + delta).clamp(9.0, 42.0);
                self.font.set_base_px(next);
                self.update_grid_geometry();
            }
            KeyAction::ResetFont => {
                self.font.set_base_px(DEFAULT_FONT_PX);
                self.update_grid_geometry();
            }
            KeyAction::None => {}
        }
    }

    /// Renders the top bar + terminal grid into a Wayland shared-memory buffer and commits it.
    pub fn draw(&mut self) {
        let scale = self.scale_factor.clamp(1, MAX_SCALE_FACTOR);
        let Some(width) = self.logical_width.min(MAX_LOGICAL_DIM).checked_mul(scale as u32) else {
            return;
        };
        let Some(height) = self.logical_height.min(MAX_LOGICAL_DIM).checked_mul(scale as u32) else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        let Ok(width_i32) = i32::try_from(width) else {
            return;
        };
        let Ok(height_i32) = i32::try_from(height) else {
            return;
        };
        let Some(stride) = width_i32.checked_mul(4) else {
            return;
        };

        if self.buf_dimensions != (width, height) {
            self.buffer = None;
            self.buf_dimensions = (width, height);
        }

        let buffer = self.buffer.get_or_insert_with(|| {
            self.pool
                .create_buffer(width_i32, height_i32, stride, wl_shm::Format::Argb8888)
                .expect("Failed to allocate wl_shm buffer")
                .0
        });

        let raw_slice = match self.pool.canvas(buffer) {
            Some(slice) => slice,
            None => {
                let (next_buffer, slice) = self
                    .pool
                    .create_buffer(width_i32, height_i32, stride, wl_shm::Format::Argb8888)
                    .expect("Failed to allocate secondary wl_shm buffer");
                *buffer = next_buffer;
                slice
            }
        };

        let mut canvas = Canvas::new(raw_slice, width as usize, height as usize);
        let active_cmd = self.topbar.active_command();
        let topbar_label = active_cmd.unwrap_or(APP_NAME);

        render_frame(
            &mut canvas,
            &mut self.font,
            FrameParams {
                term: &self.term,
                topbar_label,
                has_active_command: active_cmd.is_some(),
                focused: self.focused,
                scale: scale as usize,
                padding_logical: PADDING_LOGICAL,
            },
        );

        let surface = self.window.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, width_i32, height_i32);
        buffer.attach_to(surface).expect("Failed to attach wl_shm buffer");
        self.window.commit();
        self.dirty = false;
    }
}
