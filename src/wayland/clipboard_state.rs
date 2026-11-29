use std::cell::Cell;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, ReadPipe, WritePipe,
        data_device::DataDevice,
        data_source::CopyPasteSource,
    },
    primary_selection::{
        PrimarySelectionManagerState,
        device::PrimarySelectionDevice,
        selection::PrimarySelectionSource,
    },
    reexports::{
        calloop::{
            LoopHandle, PostAction, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        client::{
            Connection, QueueHandle,
            protocol::{wl_data_source::WlDataSource, wl_seat::WlSeat},
        },
        protocols::wp::primary_selection::zv1::client::zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
    },
};

use crate::clipboard::MAX_PASTE_BYTES;

use super::App;

pub const CLIPBOARD_MIMES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];

/// Maximum concurrent outbound clipboard transfer pipes to prevent FD exhaustion DoS.
const MAX_CONCURRENT_SENDS: usize = 4;
/// Maximum lifetime for an active clipboard send/receive pipe before cancelling a stalled peer.
const CLIPBOARD_PIPE_TIMEOUT: Duration = Duration::from_secs(5);
/// Maximum clipboard bytes transferred in a single `calloop` dispatch callback so large transfers
/// yield to input and vsync without starvation (`Mode::Level` resumes on the next tick).
const MAX_CLIPBOARD_TICK_BYTES: usize = 64 * 1024;

/// RAII guard that decrements the active outbound pipe counter whenever a send source drops.
struct SendSlotGuard(Rc<Cell<usize>>);

impl Drop for SendSlotGuard {
    fn drop(&mut self) {
        let cur = self.0.get();
        self.0.set(cur.saturating_sub(1));
    }
}

/// Encapsulates Wayland `wl_data_device` clipboard and `zwp_primary_selection_v1` state
/// with bounded non-blocking pipe concurrency and 5s stall timeouts.
pub struct WaylandClipboard {
    seat: Option<WlSeat>,
    manager: Option<DataDeviceManagerState>,
    device: Option<DataDevice>,
    source: Option<CopyPasteSource>,
    owned_bytes: Option<Arc<[u8]>>,

    primary_manager: Option<PrimarySelectionManagerState>,
    primary_device: Option<PrimarySelectionDevice>,
    primary_source: Option<PrimarySelectionSource>,
    primary_owned_bytes: Option<Arc<[u8]>>,

    active_paste_token: Option<RegistrationToken>,
    active_paste_timer: Option<RegistrationToken>,
    active_sends: Rc<Cell<usize>>,
}

impl WaylandClipboard {
    pub fn new(
        manager: Option<DataDeviceManagerState>,
        primary_manager: Option<PrimarySelectionManagerState>,
    ) -> Self {
        Self {
            seat: None,
            manager,
            device: None,
            source: None,
            owned_bytes: None,
            primary_manager,
            primary_device: None,
            primary_source: None,
            primary_owned_bytes: None,
            active_paste_token: None,
            active_paste_timer: None,
            active_sends: Rc::new(Cell::new(0)),
        }
    }

    pub fn ensure_device(&mut self, qh: &QueueHandle<App>, seat: &WlSeat) {
        if let Some(ref owned_seat) = self.seat {
            if owned_seat != seat {
                return;
            }
        }
        let mut bound = false;
        if self.device.is_none() {
            if let Some(ref mgr) = self.manager {
                self.device = Some(mgr.get_data_device(qh, seat));
                bound = true;
            }
        }
        if self.primary_device.is_none() {
            if let Some(ref mgr) = self.primary_manager {
                self.primary_device = Some(mgr.get_selection_device(qh, seat));
                bound = true;
            }
        }
        if bound && self.seat.is_none() {
            self.seat = Some(seat.clone());
        }
    }

    pub fn clear_device_for_seat(
        &mut self,
        seat: &WlSeat,
        loop_handle: &LoopHandle<'static, App>,
    ) {
        if self.seat.as_ref() != Some(seat) {
            return;
        }
        self.seat = None;
        self.device = None;
        self.source = None;
        self.owned_bytes = None;
        self.primary_device = None;
        self.primary_source = None;
        self.primary_owned_bytes = None;
        self.cancel_active_paste(loop_handle);
    }

    pub fn owns_source(&self, wl_source: &WlDataSource) -> bool {
        self.source.as_ref().is_some_and(|s| s.inner() == wl_source)
    }

    pub fn clear_source_if_matches(&mut self, wl_source: &WlDataSource) {
        if self.owns_source(wl_source) {
            self.source = None;
            self.owned_bytes = None;
        }
    }

    pub fn owns_primary_source(&self, wl_source: &ZwpPrimarySelectionSourceV1) -> bool {
        self.primary_source
            .as_ref()
            .is_some_and(|s| s.inner() == wl_source)
    }

    pub fn clear_primary_source_if_matches(&mut self, wl_source: &ZwpPrimarySelectionSourceV1) {
        if self.owns_primary_source(wl_source) {
            self.primary_source = None;
            self.primary_owned_bytes = None;
        }
    }

    /// Publishes `text` as the active Wayland regular clipboard selection.
    pub fn copy(
        &mut self,
        text: String,
        qh: &QueueHandle<App>,
        conn: &Connection,
        serial: u32,
    ) {
        let (Some(mgr), Some(device)) = (&self.manager, &self.device) else {
            return;
        };

        let source = mgr.create_copy_paste_source(qh, CLIPBOARD_MIMES);
        source.set_selection(device, serial);
        self.owned_bytes = Some(Arc::from(text.into_bytes()));
        self.source = Some(source);
        let _ = conn.flush();
    }

    /// Publishes `text` as the active Wayland primary selection (middle-click buffer).
    pub fn copy_primary(
        &mut self,
        text: String,
        qh: &QueueHandle<App>,
        conn: &Connection,
        serial: u32,
    ) {
        let (Some(mgr), Some(device)) = (&self.primary_manager, &self.primary_device) else {
            return;
        };

        let source = mgr.create_selection_source(qh, CLIPBOARD_MIMES);
        source.set_selection(device, serial);
        self.primary_owned_bytes = Some(Arc::from(text.into_bytes()));
        self.primary_source = Some(source);
        let _ = conn.flush();
    }

    /// Streams owned regular clipboard bytes non-blockingly into a requesting client's pipe.
    pub fn serve_pipe(&self, write_pipe: WritePipe, loop_handle: &LoopHandle<'static, App>) {
        self.serve_bytes_pipe(&self.owned_bytes, write_pipe, loop_handle);
    }

    /// Streams owned primary selection bytes non-blockingly into a requesting client's pipe.
    pub fn serve_primary_pipe(
        &self,
        write_pipe: WritePipe,
        loop_handle: &LoopHandle<'static, App>,
    ) {
        self.serve_bytes_pipe(&self.primary_owned_bytes, write_pipe, loop_handle);
    }

    fn serve_bytes_pipe(
        &self,
        source_bytes: &Option<Arc<[u8]>>,
        write_pipe: WritePipe,
        loop_handle: &LoopHandle<'static, App>,
    ) {
        if self.active_sends.get() >= MAX_CONCURRENT_SENDS {
            // Drop `write_pipe` immediately (closing FD) if too many slow readers are stalled.
            return;
        }
        let Some(ref shared_bytes) = *source_bytes else {
            return;
        };
        if crate::pty::set_nonblocking(write_pipe.as_fd()).is_err() {
            // Abort cleanly without registering a potentially blocking FD in calloop.
            return;
        }

        let bytes = Arc::clone(shared_bytes);
        self.active_sends.set(self.active_sends.get() + 1);
        let guard = SendSlotGuard(Rc::clone(&self.active_sends));
        let timer_token: Rc<Cell<Option<RegistrationToken>>> = Rc::new(Cell::new(None));
        let send_token_cell: Rc<Cell<Option<RegistrationToken>>> = Rc::new(Cell::new(None));
        let timer_token_for_send = Rc::clone(&timer_token);
        let mut offset = 0usize;

        let Ok(send_token) = loop_handle.insert_source(write_pipe, move |(), file, state| {
            let _keep_guard = &guard;
            let mut written_this_tick = 0usize;
            while offset < bytes.len() && written_this_tick < MAX_CLIPBOARD_TICK_BYTES {
                let end = offset
                    .saturating_add(MAX_CLIPBOARD_TICK_BYTES - written_this_tick)
                    .min(bytes.len());
                match (&**file).write(&bytes[offset..end]) {
                    Ok(0) => {
                        if let Some(tok) = timer_token_for_send.take() {
                            state.loop_handle.remove(tok);
                        }
                        return PostAction::Remove;
                    }
                    Ok(n) => {
                        offset += n;
                        written_this_tick += n;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return PostAction::Continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        if let Some(tok) = timer_token_for_send.take() {
                            state.loop_handle.remove(tok);
                        }
                        return PostAction::Remove;
                    }
                }
            }
            if offset < bytes.len() {
                return PostAction::Continue;
            }
            if let Some(tok) = timer_token_for_send.take() {
                state.loop_handle.remove(tok);
            }
            PostAction::Remove
        }) else {
            return;
        };
        send_token_cell.set(Some(send_token));

        let timer_token_for_cb = Rc::clone(&timer_token);
        let send_token_for_timer = Rc::clone(&send_token_cell);
        match loop_handle.insert_source(
            Timer::from_duration(CLIPBOARD_PIPE_TIMEOUT),
            move |_instant, _, state| {
                timer_token_for_cb.set(None);
                if let Some(st) = send_token_for_timer.take() {
                    state.loop_handle.remove(st);
                }
                TimeoutAction::Drop
            },
        ) {
            Ok(tok) => timer_token.set(Some(tok)),
            Err(_) => {
                // Roll back pipe registration so an outbound pipe can never exist without a timeout.
                // Removing the source drops its closure (and `SendSlotGuard`), releasing the slot.
                if let Some(st) = send_token_cell.take() {
                    loop_handle.remove(st);
                }
            }
        }
    }

    fn cancel_active_paste(&mut self, loop_handle: &LoopHandle<'static, App>) {
        if let Some(old_token) = self.active_paste_token.take() {
            loop_handle.remove(old_token);
        }
        if let Some(old_timer) = self.active_paste_timer.take() {
            loop_handle.remove(old_timer);
        }
    }

    fn finish_active_paste(&mut self, loop_handle: &LoopHandle<'static, App>) {
        self.active_paste_token = None;
        if let Some(old_timer) = self.active_paste_timer.take() {
            loop_handle.remove(old_timer);
        }
    }

    /// Returns owned text directly if `niri-term` holds the regular clipboard, or starts a single
    /// bounded non-blocking `ReadPipe` transfer with a 5s timeout from the external owner.
    pub fn request_paste(
        &mut self,
        conn: &Connection,
        loop_handle: &LoopHandle<'static, App>,
    ) -> Option<String> {
        // Cancel any previous in-flight paste pipe before taking the local fast path
        // so a slow external peer cannot inject stale text after a newer paste request.
        self.cancel_active_paste(loop_handle);

        if self.source.is_some() {
            if let Some(ref bytes) = self.owned_bytes {
                return Some(String::from_utf8_lossy(bytes).into_owned());
            }
        }

        let offer = self.device.as_ref()?.data().selection_offer()?;
        let mime = offer.with_mime_types(|offered| pick_preferred_mime(offered))?;

        let read_pipe = offer.receive(mime).ok()?;
        let _ = conn.flush();
        self.start_read_pipe_paste(read_pipe, loop_handle);
        None
    }

    /// Pastes from primary selection when the compositor supports `zwp_primary_selection_v1`,
    /// falling back to the regular clipboard only if primary selection is unavailable.
    pub fn request_primary_paste(
        &mut self,
        conn: &Connection,
        loop_handle: &LoopHandle<'static, App>,
    ) -> Option<String> {
        self.cancel_active_paste(loop_handle);

        if self.primary_manager.is_none() || self.primary_device.is_none() {
            return self.request_paste(conn, loop_handle);
        }

        if self.primary_source.is_some() {
            if let Some(ref bytes) = self.primary_owned_bytes {
                return Some(String::from_utf8_lossy(bytes).into_owned());
            }
        }

        let offer = self.primary_device.as_ref()?.data().selection_offer()?;
        let mime = offer.with_mime_types(|offered| pick_preferred_mime(offered))?;

        let read_pipe = offer.receive(mime).ok()?;
        let _ = conn.flush();
        self.start_read_pipe_paste(read_pipe, loop_handle);
        None
    }

    fn start_read_pipe_paste(
        &mut self,
        read_pipe: ReadPipe,
        loop_handle: &LoopHandle<'static, App>,
    ) {
        if crate::pty::set_nonblocking(read_pipe.as_fd()).is_err() {
            // Abort cleanly without registering a potentially blocking FD in calloop.
            return;
        }

        let mut collected = Vec::new();
        if let Ok(token) = loop_handle.insert_source(read_pipe, move |(), file, state| {
            let mut chunk = [0u8; 8192];
            let mut read_this_tick = 0usize;
            while read_this_tick < MAX_CLIPBOARD_TICK_BYTES {
                let max_read = (MAX_CLIPBOARD_TICK_BYTES - read_this_tick).min(chunk.len());
                match (&**file).read(&mut chunk[..max_read]) {
                    Ok(0) => {
                        state.clipboard.finish_active_paste(&state.loop_handle);
                        let text = String::from_utf8_lossy(&collected);
                        state.send_pasted_text(&text);
                        return PostAction::Remove;
                    }
                    Ok(n) => {
                        read_this_tick += n;
                        let remaining = MAX_PASTE_BYTES.saturating_sub(collected.len());
                        collected.extend_from_slice(&chunk[..n.min(remaining)]);
                        if collected.len() >= MAX_PASTE_BYTES {
                            state.clipboard.finish_active_paste(&state.loop_handle);
                            let safe_bytes = trim_incomplete_utf8_tail(&collected);
                            let text = String::from_utf8_lossy(safe_bytes);
                            state.send_pasted_text(&text);
                            return PostAction::Remove;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return PostAction::Continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.clipboard.finish_active_paste(&state.loop_handle);
                        return PostAction::Remove;
                    }
                }
            }
            PostAction::Continue
        }) {
            self.active_paste_token = Some(token);
            match loop_handle.insert_source(
                Timer::from_duration(CLIPBOARD_PIPE_TIMEOUT),
                move |_instant, _, state| {
                    state.clipboard.active_paste_timer = None;
                    if let Some(pipe_tok) = state.clipboard.active_paste_token.take() {
                        state.loop_handle.remove(pipe_tok);
                    }
                    TimeoutAction::Drop
                },
            ) {
                Ok(timer_tok) => {
                    self.active_paste_timer = Some(timer_tok);
                }
                Err(_) => {
                    // Roll back pipe registration so a paste pipe can never exist without a timeout.
                    if let Some(pipe_tok) = self.active_paste_token.take() {
                        loop_handle.remove(pipe_tok);
                    }
                }
            }
        }
    }
}

fn pick_preferred_mime(offered: &[String]) -> Option<String> {
    CLIPBOARD_MIMES
        .iter()
        .find(|&&pref| offered.iter().any(|m| m == pref))
        .map(|&s| s.to_string())
}

/// Drops a trailing incomplete multi-byte UTF-8 sequence when a byte stream was truncated at a byte cap.
fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    if bytes.is_empty() {
        return bytes;
    }
    let mut start = bytes.len() - 1;
    let floor = bytes.len().saturating_sub(4);
    while start > floor && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    match std::str::from_utf8(&bytes[start..]) {
        Ok(_) => bytes,
        Err(err) if err.error_len().is_none() => &bytes[..start + err.valid_up_to()],
        Err(_) => bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_bisected_multibyte_utf8_tail_without_dropping_complete_chars() {
        assert_eq!(trim_incomplete_utf8_tail(b""), b"");
        assert_eq!(trim_incomplete_utf8_tail(b"hello"), b"hello");

        // 2-byte UTF-8 ('é' = C3 A9)
        let two = "aé".as_bytes();
        assert_eq!(trim_incomplete_utf8_tail(&two[..2]), b"a");
        assert_eq!(trim_incomplete_utf8_tail(two), two);

        // 3-byte UTF-8 ('€' = E2 82 AC)
        let three = "x€".as_bytes();
        assert_eq!(trim_incomplete_utf8_tail(&three[..2]), b"x");
        assert_eq!(trim_incomplete_utf8_tail(&three[..3]), b"x");
        assert_eq!(trim_incomplete_utf8_tail(three), three);

        // 4-byte UTF-8 ('😀' = F0 9F 98 80)
        let four = "ok😀".as_bytes();
        assert_eq!(trim_incomplete_utf8_tail(&four[..3]), b"ok");
        assert_eq!(trim_incomplete_utf8_tail(&four[..4]), b"ok");
        assert_eq!(trim_incomplete_utf8_tail(&four[..5]), b"ok");
        assert_eq!(trim_incomplete_utf8_tail(four), four);

        // Invalid prefix byte followed by truncated valid 3-byte char only drops the bisected char.
        let mixed = [0xFF, 0xE2, 0x82];
        assert_eq!(trim_incomplete_utf8_tail(&mixed), &[0xFF]);

        // Truly invalid lead byte (not a valid incomplete UTF-8 sequence) is left for lossy decode.
        let invalid = [0x61, 0xC0];
        assert_eq!(trim_incomplete_utf8_tail(&invalid), &invalid);
    }
}
