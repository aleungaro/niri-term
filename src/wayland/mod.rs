pub mod clipboard_state;
mod handlers;
pub mod pointer_state;

use std::cell::Cell;
use std::collections::VecDeque;
use std::io;
use std::mem;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::FrameCallbackData,
    output::OutputState,
    reexports::{
        calloop::{
            self, EventSource, Interest, LoopHandle, Mode, Poll, PostAction, Readiness,
            RegistrationToken, Token, TokenFactory,
            generic::{Generic, NoIoDrop},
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

/// Maximum bytes drained from the PTY per calloop dispatch so output floods cannot starve input or vsync.
const MAX_PTY_READ_BYTES: usize = 256 * 1024;
/// Maximum queued outbound bytes waiting for PTY writability (2 MiB cap).
const MAX_PTY_WRITE_QUEUE: usize = 2 * 1024 * 1024;

const fn interest_eq(a: Interest, b: Interest) -> bool {
    a.readable == b.readable && a.writable == b.writable
}

/// Level-triggered PTY event source whose read/write interest updates dynamically without `RefCell` panics.
pub(crate) struct PtyEventSource {
    generic: Generic<OwnedFd>,
    desired_interest: Rc<Cell<Interest>>,
}

impl PtyEventSource {
    pub(crate) fn new(fd: OwnedFd, desired_interest: Rc<Cell<Interest>>) -> Self {
        let interest = desired_interest.get();
        Self {
            generic: Generic::new(fd, interest, Mode::Level),
            desired_interest,
        }
    }
}

impl EventSource for PtyEventSource {
    type Event = Readiness;
    type Metadata = NoIoDrop<OwnedFd>;
    type Ret = io::Result<PostAction>;
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(Self::Event, &mut Self::Metadata) -> Self::Ret,
    {
        let action = self.generic.process_events(readiness, token, callback)?;
        let want = self.desired_interest.get();
        if action == PostAction::Continue && !interest_eq(self.generic.interest, want) {
            self.generic.interest = want;
            return Ok(PostAction::Reregister);
        }
        Ok(action)
    }

    fn register(&mut self, poll: &mut Poll, token_factory: &mut TokenFactory) -> calloop::Result<()> {
        self.generic.interest = self.desired_interest.get();
        self.generic.register(poll, token_factory)
    }

    fn reregister(
        &mut self,
        poll: &mut Poll,
        token_factory: &mut TokenFactory,
    ) -> calloop::Result<()> {
        self.generic.interest = self.desired_interest.get();
        self.generic.reregister(poll, token_factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.generic.unregister(poll)
    }
}

/// Central application state connecting Wayland windowing, clipboard, PTY, and terminal grid.
pub struct App {
    pub(crate) conn: Connection,
    pub(crate) qh: QueueHandle<App>,
    pub(crate) registry_state: RegistryState,
    pub(crate) seat_state: SeatState,
    pub(crate) output_state: OutputState,
    pub(crate) shm: Shm,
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
    pub(crate) pty_write_queue: VecDeque<u8>,
    pub(crate) pty_token: RegistrationToken,
    pub(crate) pty_interest: Rc<Cell<Interest>>,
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
        let mut total_read = 0usize;
        while total_read < MAX_PTY_READ_BYTES {
            let max_chunk = (MAX_PTY_READ_BYTES - total_read).min(buf.len());
            match self.pty.read(&mut buf[..max_chunk]) {
                Ok(Some(n)) => {
                    total_read += n;
                    self.parser.advance(&mut self.term, &buf[..n]);
                    self.dirty = true;
                }
                Ok(None) => {
                    self.exit = true;
                    return;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.exit = true;
                    return;
                }
            }
        }

        if !self.term.pending_reply.is_empty() {
            let reply = mem::take(&mut self.term.pending_reply);
            self.write_pty(&reply);
        }

        let _ = self.term.osc_title.take();
        self.refresh_foreground_command(false);
        self.wake_foreground_monitor();
    }

    /// Writes bytes to the PTY non-blockingly, queuing any remainder on `WouldBlock` and arming
    /// `Interest::BOTH` only while the outbound queue is non-empty.
    pub(crate) fn write_pty(&mut self, mut data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if self.pty_write_queue.is_empty() {
            while !data.is_empty() {
                match self.pty.write(data) {
                    Ok(0) => return,
                    Ok(n) => data = &data[n..],
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => return,
                }
            }
        }
        if !data.is_empty() {
            let available = MAX_PTY_WRITE_QUEUE.saturating_sub(self.pty_write_queue.len());
            if available > 0 {
                self.pty_write_queue
                    .extend(&data[..data.len().min(available)]);
            }
            self.sync_pty_write_interest();
        }
    }

    /// Flushes queued PTY writes when the master FD becomes writable and disarms write interest
    /// immediately once empty.
    pub fn on_pty_writable(&mut self) {
        while !self.pty_write_queue.is_empty() {
            let (front, _back) = self.pty_write_queue.as_slices();
            if front.is_empty() {
                self.pty_write_queue.make_contiguous();
                continue;
            }
            match self.pty.write(front) {
                Ok(0) => {
                    self.pty_write_queue.clear();
                    break;
                }
                Ok(n) => {
                    self.pty_write_queue.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.pty_write_queue.clear();
                    break;
                }
            }
        }
        if self.pty_write_queue.is_empty() && self.pty_write_queue.capacity() > 64 * 1024 {
            self.pty_write_queue.shrink_to(0);
        }
        self.sync_pty_write_interest();
    }

    fn sync_pty_write_interest(&mut self) {
        let want = if self.pty_write_queue.is_empty() {
            Interest::READ
        } else {
            Interest::BOTH
        };
        if !interest_eq(self.pty_interest.get(), want) {
            self.pty_interest.set(want);
            let _ = self.loop_handle.update(&self.pty_token);
        }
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
                self.write_pty(&bytes);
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
        self.write_pty(&payload);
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
                    self.write_pty(&seq);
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
                self.write_pty(seq);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn pty_event_source_arms_and_disarms_write_interest_cleanly() {
        let mut event_loop: calloop::EventLoop<'_, usize> =
            calloop::EventLoop::try_new().expect("create event loop");
        let handle = event_loop.handle();
        let (a, _b) = UnixStream::pair().expect("unix socket pair");
        let fd: OwnedFd = a.into();

        let interest = Rc::new(Cell::new(Interest::READ));
        let interest_cb = Rc::clone(&interest);
        let token = handle
            .insert_source(PtyEventSource::new(fd, Rc::clone(&interest)), move |readiness, _fd, count| {
                if readiness.writable {
                    *count += 1;
                    // Disarm write interest from inside the callback itself.
                    interest_cb.set(Interest::READ);
                }
                Ok(PostAction::Continue)
            })
            .expect("insert pty event source");

        let mut write_events = 0usize;
        // Initially Interest::READ: socket is writable but must NOT wake the loop.
        event_loop
            .dispatch(Some(Duration::from_millis(10)), &mut write_events)
            .expect("dispatch read-only");
        assert_eq!(write_events, 0);

        // Arm Interest::BOTH from outside the callback: must fire once and self-disarm.
        interest.set(Interest::BOTH);
        handle.update(&token).expect("arm write interest");
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut write_events)
            .expect("dispatch writable");
        assert_eq!(write_events, 1);

        // Next dispatch must NOT fire writable again (zero idle wakeups).
        event_loop
            .dispatch(Some(Duration::from_millis(10)), &mut write_events)
            .expect("dispatch after disarm");
        assert_eq!(write_events, 1);
    }
}
