pub mod clipboard_state;
mod handlers;
pub mod pointer_state;

use std::io;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    activation::ActivationState,
    compositor::FrameCallbackData,
    output::OutputState,
    reexports::{
        calloop::{
            LoopHandle,
            timer::{TimeoutAction, Timer},
        },
        client::{
            Connection, QueueHandle,
            protocol::{wl_keyboard, wl_shm},
        },
    },
    registry::RegistryState,
    seat::{
        SeatState,
        keyboard::{KeyEvent, Modifiers},
        pointer::AxisScroll,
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

use crate::clipboard::format_paste_payload;
use crate::input::{
    KeyAction, encode_alt_scroll_key, encode_mouse_wheel, translate_key,
};
use crate::pty::Pty;
use crate::render::{
    FrameParams,
    canvas::Canvas,
    font::FontRenderer,
    render_frame,
    topbar::{TOPBAR_HEIGHT_LOGICAL, TopbarTracker},
};
use crate::term::Terminal;

use clipboard_state::WaylandClipboard;
use pointer_state::{PointerState, WHEEL_LINES_PER_NOTCH};

pub const APP_NAME: &str = "niri-term";
pub const INITIAL_WIDTH: u32 = 820;
pub const INITIAL_HEIGHT: u32 = 540;
pub const MAX_LOGICAL_DIM: u32 = 8192;
pub const MAX_SCALE_FACTOR: i32 = 8;

const ACTIVE_CMD_POLL_INTERVAL: Duration = Duration::from_millis(150);
const IDLE_SETTLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DEBOUNCE_POLL_INTERVAL: Duration = Duration::from_millis(20);
const PROC_POLL_MIN_INTERVAL: Duration = Duration::from_millis(25);

/// Central application state connecting Wayland windowing, clipboard, PTY, and terminal grid.
pub struct App {
    pub(crate) conn: Connection,
    pub(crate) qh: QueueHandle<App>,
    pub(crate) registry_state: RegistryState,
    pub(crate) seat_state: SeatState,
    pub(crate) output_state: OutputState,
    pub(crate) shm: Shm,
    pub(crate) xdg_activation: Option<ActivationState>,
    pub(crate) clipboard: WaylandClipboard,
    pub(crate) pointer_state: PointerState,
    pub(crate) last_serial: u32,

    pub(crate) window: Window,
    pub(crate) pool: SlotPool,
    pub(crate) buffer: Option<Buffer>,
    pub(crate) buf_dimensions: (u32, u32),
    pub(crate) logical_width: u32,
    pub(crate) logical_height: u32,
    pub(crate) scale_factor: i32,
    pub(crate) padding_logical: usize,
    pub(crate) default_font_px: f32,
    pub(crate) configured: bool,
    pub(crate) dirty: bool,
    pub(crate) frame_pending: bool,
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
    pub(crate) fg_timer_armed: bool,
    pub(crate) idle_poll_ticks_left: u8,
    pub(crate) last_proc_poll: Option<Instant>,
}

impl App {
    pub fn initial_grid_size(font: &FontRenderer, padding_logical: usize) -> (usize, usize) {
        let usable_w = (INITIAL_WIDTH as usize).saturating_sub(padding_logical * 2);
        let usable_h = (INITIAL_HEIGHT as usize)
            .saturating_sub(TOPBAR_HEIGHT_LOGICAL + padding_logical * 2);
        let cols = (usable_w / font.cell_width).max(2);
        let rows = (usable_h / font.cell_height).max(1);
        (cols, rows)
    }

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
        self.refresh_foreground_command(false);
        self.wake_foreground_monitor();
    }

    pub fn refresh_foreground_command(&mut self, force: bool) {
        let now = Instant::now();
        if !force
            && self
                .last_proc_poll
                .is_some_and(|last| now.saturating_duration_since(last) < PROC_POLL_MIN_INTERVAL)
        {
            return;
        }
        self.last_proc_poll = Some(now);

        let (current_cmd, current_cwd) = self.pty.foreground_snapshot();
        let cmd_changed = self.topbar.observe(current_cmd, now);
        let cwd_changed = self.topbar.update_cwd(current_cwd);

        if cmd_changed {
            let window_title = match self.topbar.active_command() {
                Some(cmd) => format!("{APP_NAME} — {cmd}"),
                None => APP_NAME.to_string(),
            };
            self.window.set_title(window_title);
        }
        if cmd_changed || cwd_changed {
            self.dirty = true;
        }
    }

    /// Arms an on-demand foreground process timer that automatically drops itself once
    /// the shell settles at an idle prompt (achieving 0 background wakeups/sec at idle).
    pub fn wake_foreground_monitor(&mut self) {
        self.idle_poll_ticks_left = 3;
        if self.fg_timer_armed {
            return;
        }
        let initial_delay = if self.topbar.has_pending() {
            DEBOUNCE_POLL_INTERVAL
        } else {
            Duration::from_millis(60)
        };
        if self
            .loop_handle
            .insert_source(Timer::from_duration(initial_delay), |_instant, _, app| {
                app.on_foreground_timer_tick()
            })
            .is_ok()
        {
            self.fg_timer_armed = true;
        }
    }

    fn on_foreground_timer_tick(&mut self) -> TimeoutAction {
        self.refresh_foreground_command(true);

        if self.topbar.has_pending() {
            return TimeoutAction::ToDuration(DEBOUNCE_POLL_INTERVAL);
        }
        if self.topbar.active_command().is_some() {
            self.idle_poll_ticks_left = 2;
            return TimeoutAction::ToDuration(ACTIVE_CMD_POLL_INTERVAL);
        }
        if self.idle_poll_ticks_left > 0 {
            self.idle_poll_ticks_left -= 1;
            return TimeoutAction::ToDuration(IDLE_SETTLE_POLL_INTERVAL);
        }

        self.fg_timer_armed = false;
        TimeoutAction::Drop
    }

    pub(crate) fn update_grid_geometry(&mut self) {
        let scale = self.scale_factor.clamp(1, MAX_SCALE_FACTOR) as usize;
        let phys_w = self.logical_width.min(MAX_LOGICAL_DIM) as usize * scale;
        let phys_h = self.logical_height.min(MAX_LOGICAL_DIM) as usize * scale;
        let pad = self.padding_logical * scale;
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
        match translate_key(
            &event,
            self.modifiers,
            self.term.app_cursor_keys,
            self.term.is_alt_screen(),
        ) {
            KeyAction::SendBytes(bytes) => {
                if self.term.scroll_to_bottom() {
                    self.dirty = true;
                }
                if self.term.selection.take().is_some() {
                    self.dirty = true;
                }
                self.pty.write_all(&bytes);
                self.refresh_foreground_command(false);
                self.wake_foreground_monitor();
            }
            KeyAction::Copy => {
                if let Some(text) = self.term.selected_text() {
                    self.clipboard
                        .copy(text, &self.qh, &self.conn, self.last_serial);
                }
            }
            KeyAction::Paste => self.paste_from_clipboard(),
            KeyAction::ScrollLines(lines) => {
                if self.term.scroll_display(lines) {
                    self.dirty = true;
                }
            }
            KeyAction::ScrollPages(pages) => {
                let page_rows = (self.term.rows.saturating_sub(2)).max(1) as isize;
                if self.term.scroll_display(pages * page_rows) {
                    self.dirty = true;
                }
            }
            KeyAction::ScrollTop => {
                if self.term.scroll_to_top() {
                    self.dirty = true;
                }
            }
            KeyAction::ScrollBottom => {
                if self.term.scroll_to_bottom() {
                    self.dirty = true;
                }
            }
            KeyAction::ZoomFont(delta) => {
                let next = (self.font.base_px() + delta).clamp(9.0, 42.0);
                self.font.set_base_px(next);
                self.update_grid_geometry();
            }
            KeyAction::ResetFont => {
                self.font.set_base_px(self.default_font_px);
                self.update_grid_geometry();
            }
            KeyAction::None => {}
        }
    }

    pub(crate) fn paste_from_clipboard(&mut self) {
        if let Some(owned_text) = self.clipboard.request_paste(&self.conn, &self.loop_handle) {
            self.send_pasted_text(&owned_text);
        }
    }

    pub(crate) fn send_pasted_text(&mut self, text: &str) {
        let payload = format_paste_payload(text, self.term.bracketed_paste);
        if payload.is_empty() {
            return;
        }
        if self.term.scroll_to_bottom() {
            self.dirty = true;
        }
        self.pty.write_all(&payload);
        self.wake_foreground_monitor();
    }

    pub(crate) fn pointer_grid_cell(&self) -> (usize, usize) {
        self.pointer_state.grid_cell(
            self.scale_factor,
            self.padding_logical,
            self.font.cell_width,
            self.font.cell_height,
            self.term.cols,
            self.term.rows,
        )
    }

    pub(crate) fn handle_vertical_scroll(&mut self, vertical: AxisScroll) {
        let delta = self.pointer_state.accumulate_vertical_scroll(
            vertical,
            self.scale_factor,
            self.font.cell_height,
        );

        if self.term.mouse_reporting {
            let events = if delta.wheel_notches != 0 {
                delta.wheel_notches
            } else {
                delta.smooth_lines
            };
            if events != 0 {
                let (col, row) = self.pointer_grid_cell();
                let seq = encode_mouse_wheel(events > 0, col, row, self.term.sgr_mouse);
                for _ in 0..events.unsigned_abs().min(16) {
                    self.pty.write_all(&seq);
                }
            }
            return;
        }

        let lines = if delta.wheel_notches != 0 {
            delta.wheel_notches * WHEEL_LINES_PER_NOTCH
        } else {
            delta.smooth_lines
        };
        if lines == 0 {
            return;
        }

        if self.term.is_alt_screen() {
            let seq = encode_alt_scroll_key(lines > 0, self.term.app_cursor_keys);
            for _ in 0..lines.unsigned_abs().min(32) {
                self.pty.write_all(seq);
            }
            return;
        }

        if self.term.scroll_display(lines) {
            self.dirty = true;
        }
    }

    /// Renders the top bar + terminal grid into a Wayland shared-memory buffer without panicking.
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

        if self.buffer.is_none() {
            let Ok((new_buf, _)) =
                self.pool
                    .create_buffer(width_i32, height_i32, stride, wl_shm::Format::Argb8888)
            else {
                return;
            };
            self.buffer = Some(new_buf);
        }

        let Some(buffer) = self.buffer.as_mut() else {
            return;
        };

        let raw_slice = match self.pool.canvas(buffer) {
            Some(slice) => slice,
            None => {
                let Ok((next_buffer, slice)) =
                    self.pool
                        .create_buffer(width_i32, height_i32, stride, wl_shm::Format::Argb8888)
                else {
                    return;
                };
                *buffer = next_buffer;
                slice
            }
        };

        let mut canvas = Canvas::new(raw_slice, width as usize, height as usize);
        let active_cmd = self.topbar.active_command();
        let topbar_label = active_cmd.unwrap_or(APP_NAME);
        let topbar_cwd = self.topbar.cwd();

        render_frame(
            &mut canvas,
            &mut self.font,
            FrameParams {
                term: &self.term,
                topbar_label,
                topbar_cwd,
                has_active_command: active_cmd.is_some(),
                focused: self.focused,
                scale: scale as usize,
                padding_logical: self.padding_logical,
            },
        );

        let surface = self.window.wl_surface();
        surface.set_buffer_scale(scale);
        surface.damage_buffer(0, 0, width_i32, height_i32);
        if buffer.attach_to(surface).is_ok() {
            surface.frame(&self.qh, FrameCallbackData(surface.clone()));
            self.frame_pending = true;
            self.window.commit();
            self.dirty = false;
        }
    }
}
