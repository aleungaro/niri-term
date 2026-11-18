mod handlers;

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    activation::ActivationState,
    data_device_manager::{
        DataDeviceManagerState, WritePipe,
        data_device::DataDevice,
        data_source::CopyPasteSource,
    },
    output::OutputState,
    reexports::{
        calloop::{LoopHandle, PostAction},
        client::{
            Connection, QueueHandle,
            protocol::{wl_keyboard, wl_pointer, wl_shm},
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

use crate::clipboard::{
    GridPoint, MAX_PASTE_BYTES, Selection, format_paste_payload,
};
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

pub const APP_NAME: &str = "niri-term";
pub const INITIAL_WIDTH: u32 = 820;
pub const INITIAL_HEIGHT: u32 = 540;
pub const MAX_LOGICAL_DIM: u32 = 8192;
pub const MAX_SCALE_FACTOR: i32 = 8;
const WHEEL_LINES_PER_NOTCH: isize = 3;
const DOUBLE_CLICK_MS: u64 = 350;

pub const CLIPBOARD_MIMES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];

/// Central application state connecting Wayland windowing, clipboard, PTY, and terminal grid.
pub struct App {
    pub(crate) conn: Connection,
    pub(crate) qh: QueueHandle<App>,
    pub(crate) registry_state: RegistryState,
    pub(crate) seat_state: SeatState,
    pub(crate) output_state: OutputState,
    pub(crate) shm: Shm,
    pub(crate) xdg_activation: Option<ActivationState>,
    pub(crate) data_device_manager: Option<DataDeviceManagerState>,
    pub(crate) data_device: Option<DataDevice>,
    pub(crate) clipboard_source: Option<CopyPasteSource>,
    pub(crate) clipboard_text: Option<String>,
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
    pub(crate) exit: bool,
    pub(crate) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(crate) pointer: Option<wl_pointer::WlPointer>,
    pub(crate) pointer_pos: (f64, f64),
    pub(crate) selecting: bool,
    pub(crate) last_click: Option<(Instant, usize, usize)>,
    pub(crate) scroll_px_accum: f64,
    pub(crate) scroll_v120_accum: i32,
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
    /// Computes initial `(cols, rows)` taking both top bar height and configured padding into account.
    pub fn initial_grid_size(font: &FontRenderer, padding_logical: usize) -> (usize, usize) {
        let usable_w = (INITIAL_WIDTH as usize).saturating_sub(padding_logical * 2);
        let usable_h = (INITIAL_HEIGHT as usize)
            .saturating_sub(TOPBAR_HEIGHT_LOGICAL + padding_logical * 2);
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

    pub fn has_pending_foreground_command(&self) -> bool {
        self.topbar.has_pending()
    }

    /// Recomputes `(cols, rows)` below the 28px top bar and updates both `Terminal` and `Pty`.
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
                self.refresh_foreground_command();
            }
            KeyAction::Copy => self.copy_selection_to_clipboard(),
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

    /// Copies the active terminal text selection to the native Wayland clipboard (`wl_data_device`).
    pub(crate) fn copy_selection_to_clipboard(&mut self) {
        let Some(text) = self.term.selected_text() else {
            return;
        };
        self.clipboard_text = Some(text);

        let (Some(mgr), Some(device)) = (&self.data_device_manager, &self.data_device) else {
            return;
        };

        let source = mgr.create_copy_paste_source(&self.qh, CLIPBOARD_MIMES);
        source.set_selection(device, self.last_serial);
        self.clipboard_source = Some(source);
        let _ = self.conn.flush();
    }

    /// Streams our owned clipboard text asynchronously into a requesting Wayland client's pipe.
    pub(crate) fn serve_clipboard_pipe(&mut self, write_pipe: WritePipe) {
        let Some(ref text) = self.clipboard_text else {
            return;
        };
        let bytes = text.as_bytes().to_vec();
        let mut offset = 0usize;

        let _ = self.loop_handle.insert_source(write_pipe, move |(), file, _state| {
            while offset < bytes.len() {
                match (&**file).write(&bytes[offset..]) {
                    Ok(0) => return PostAction::Remove,
                    Ok(n) => offset += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return PostAction::Continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return PostAction::Remove,
                }
            }
            PostAction::Remove
        });
    }

    /// Pastes sanitized text from the Wayland clipboard (`Ctrl+Shift+V` or middle-click).
    pub(crate) fn paste_from_clipboard(&mut self) {
        // Fast path: we currently own the Wayland clipboard ourselves.
        if self.clipboard_source.is_some() {
            if let Some(text) = self.clipboard_text.clone() {
                self.send_pasted_text(&text);
                return;
            }
        }

        let Some(ref device) = self.data_device else {
            return;
        };
        let Some(offer) = device.data().selection_offer() else {
            return;
        };

        let chosen_mime = offer.with_mime_types(|offered| {
            for preferred in CLIPBOARD_MIMES {
                if offered.iter().any(|m| m == preferred) {
                    return Some(preferred.to_string());
                }
            }
            None
        });
        let Some(mime) = chosen_mime else {
            return;
        };

        let Ok(read_pipe) = offer.receive(mime) else {
            return;
        };
        let _ = self.conn.flush();

        let mut collected = Vec::new();
        let _ = self.loop_handle.insert_source(read_pipe, move |(), file, state| {
            let mut chunk = [0u8; 8192];
            loop {
                match (&**file).read(&mut chunk) {
                    Ok(0) => {
                        let text = String::from_utf8_lossy(&collected);
                        state.send_pasted_text(&text);
                        return PostAction::Remove;
                    }
                    Ok(n) => {
                        let remaining = MAX_PASTE_BYTES.saturating_sub(collected.len());
                        let take = n.min(remaining);
                        collected.extend_from_slice(&chunk[..take]);
                        if collected.len() >= MAX_PASTE_BYTES {
                            let text = String::from_utf8_lossy(&collected);
                            state.send_pasted_text(&text);
                            return PostAction::Remove;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return PostAction::Continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return PostAction::Remove,
                }
            }
        });
    }

    fn send_pasted_text(&mut self, text: &str) {
        let payload = format_paste_payload(text, self.term.bracketed_paste);
        if payload.is_empty() {
            return;
        }
        if self.term.scroll_to_bottom() {
            self.dirty = true;
        }
        self.pty.write_all(&payload);
    }

    pub(crate) fn on_left_press(&mut self) {
        if self.term.mouse_reporting && !self.modifiers.shift {
            return;
        }
        let (col, screen_row) = self.pointer_grid_cell();
        let now = Instant::now();

        if let Some((prev_time, prev_col, prev_row)) = self.last_click {
            if prev_col == col
                && prev_row == screen_row
                && now.saturating_duration_since(prev_time) <= Duration::from_millis(DOUBLE_CLICK_MS)
            {
                self.term.select_word_at(screen_row, col);
                self.selecting = false;
                self.last_click = None;
                self.dirty = true;
                return;
            }
        }

        self.last_click = Some((now, col, screen_row));
        let abs_row = self.term.screen_to_abs_row(screen_row);
        self.term.selection = Some(Selection::new(GridPoint { abs_row, col }));
        self.selecting = true;
        self.dirty = true;
    }

    pub(crate) fn on_pointer_motion(&mut self) {
        if !self.selecting {
            return;
        }
        let (col, screen_row) = self.pointer_grid_cell();
        let abs_row = self.term.screen_to_abs_row(screen_row);
        if let Some(ref mut sel) = self.term.selection {
            let next_end = GridPoint { abs_row, col };
            if sel.end != next_end {
                sel.end = next_end;
                self.dirty = true;
            }
        }
    }

    pub(crate) fn on_left_release(&mut self) {
        if !self.selecting {
            return;
        }
        self.selecting = false;
        if self.term.selection.is_some_and(|s| s.is_empty()) {
            self.term.selection = None;
            self.dirty = true;
        }
    }

    /// Handles Wayland mouse wheel (`value120`/`discrete`) and smooth touchpad (`absolute`) scroll.
    pub(crate) fn handle_vertical_scroll(&mut self, vertical: AxisScroll) {
        let mut wheel_notches: isize = 0;
        let mut smooth_lines: isize = 0;

        if vertical.value120 != 0 {
            self.scroll_px_accum = 0.0;
            self.scroll_v120_accum += vertical.value120;
            let ticks = self.scroll_v120_accum / 120;
            self.scroll_v120_accum %= 120;
            wheel_notches = -(ticks as isize);
        } else if vertical.discrete != 0 {
            self.scroll_px_accum = 0.0;
            wheel_notches = -(vertical.discrete as isize);
        } else if vertical.absolute.abs() > f64::EPSILON {
            let scale = self.scale_factor.clamp(1, MAX_SCALE_FACTOR) as f64;
            let cell_h = (self.font.cell_height.max(8)) as f64;
            self.scroll_px_accum += vertical.absolute * scale;
            let rows = (self.scroll_px_accum / cell_h).trunc() as isize;
            self.scroll_px_accum -= (rows as f64) * cell_h;
            smooth_lines = -rows;
        }

        if vertical.stop {
            self.scroll_px_accum = 0.0;
            self.scroll_v120_accum = 0;
        }

        if self.term.mouse_reporting {
            let events = if wheel_notches != 0 { wheel_notches } else { smooth_lines };
            if events != 0 {
                let (col, row) = self.pointer_grid_cell();
                let scroll_up = events > 0;
                let seq = encode_mouse_wheel(scroll_up, col, row, self.term.sgr_mouse);
                for _ in 0..events.unsigned_abs().min(16) {
                    self.pty.write_all(&seq);
                }
            }
            return;
        }

        let lines = if wheel_notches != 0 {
            wheel_notches * WHEEL_LINES_PER_NOTCH
        } else {
            smooth_lines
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

    fn pointer_grid_cell(&self) -> (usize, usize) {
        let scale = self.scale_factor.clamp(1, MAX_SCALE_FACTOR) as f64;
        let px = (self.pointer_pos.0 * scale).max(0.0) as usize;
        let py = (self.pointer_pos.1 * scale).max(0.0) as usize;

        let origin_x = self.padding_logical * (scale as usize);
        let origin_y = (TOPBAR_HEIGHT_LOGICAL + self.padding_logical) * (scale as usize);

        let col = (px.saturating_sub(origin_x) / self.font.cell_width.max(1))
            .min(self.term.cols.saturating_sub(1));
        let row = (py.saturating_sub(origin_y) / self.font.cell_height.max(1))
            .min(self.term.rows.saturating_sub(1));
        (col, row)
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
                padding_logical: self.padding_logical,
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
