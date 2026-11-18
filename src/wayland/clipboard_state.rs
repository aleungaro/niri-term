use std::cell::Cell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::sync::Arc;

use smithay_client_toolkit::{
    data_device_manager::{
        DataDeviceManagerState, WritePipe,
        data_device::DataDevice,
        data_source::CopyPasteSource,
    },
    reexports::{
        calloop::{LoopHandle, PostAction, RegistrationToken},
        client::{
            Connection, QueueHandle,
            protocol::{wl_data_source::WlDataSource, wl_seat::WlSeat},
        },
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

/// RAII guard that decrements the active outbound pipe counter whenever a send source drops.
struct SendSlotGuard(Rc<Cell<usize>>);

impl Drop for SendSlotGuard {
    fn drop(&mut self) {
        let cur = self.0.get();
        self.0.set(cur.saturating_sub(1));
    }
}

/// Encapsulates Wayland `wl_data_device` copy/paste state with bounded pipe concurrency.
pub struct WaylandClipboard {
    manager: Option<DataDeviceManagerState>,
    device: Option<DataDevice>,
    source: Option<CopyPasteSource>,
    owned_bytes: Option<Arc<[u8]>>,
    active_paste_token: Option<RegistrationToken>,
    active_sends: Rc<Cell<usize>>,
}

impl WaylandClipboard {
    pub fn new(manager: Option<DataDeviceManagerState>) -> Self {
        Self {
            manager,
            device: None,
            source: None,
            owned_bytes: None,
            active_paste_token: None,
            active_sends: Rc::new(Cell::new(0)),
        }
    }

    pub fn ensure_device(&mut self, qh: &QueueHandle<App>, seat: &WlSeat) {
        if self.device.is_none() {
            if let Some(ref mgr) = self.manager {
                self.device = Some(mgr.get_data_device(qh, seat));
            }
        }
    }

    pub fn owns_source(&self, wl_source: &WlDataSource) -> bool {
        self.source.as_ref().is_some_and(|s| s.inner() == wl_source)
    }

    pub fn clear_source_if_matches(&mut self, wl_source: &WlDataSource) {
        if self.owns_source(wl_source) {
            self.source = None;
        }
    }

    /// Publishes `text` as the active Wayland clipboard selection.
    pub fn copy(
        &mut self,
        text: String,
        qh: &QueueHandle<App>,
        conn: &Connection,
        serial: u32,
    ) {
        self.owned_bytes = Some(Arc::from(text.into_bytes()));
        let (Some(mgr), Some(device)) = (&self.manager, &self.device) else {
            return;
        };

        let source = mgr.create_copy_paste_source(qh, CLIPBOARD_MIMES);
        source.set_selection(device, serial);
        self.source = Some(source);
        let _ = conn.flush();
    }

    /// Streams owned clipboard bytes non-blockingly into a requesting client's pipe.
    pub fn serve_pipe(&self, write_pipe: WritePipe, loop_handle: &LoopHandle<'static, App>) {
        if self.active_sends.get() >= MAX_CONCURRENT_SENDS {
            // Drop `write_pipe` immediately (closing FD) if too many slow readers are stalled.
            return;
        }
        let Some(ref shared_bytes) = self.owned_bytes else {
            return;
        };

        let bytes = Arc::clone(shared_bytes);
        self.active_sends.set(self.active_sends.get() + 1);
        let guard = SendSlotGuard(Rc::clone(&self.active_sends));
        let mut offset = 0usize;

        let _ = loop_handle.insert_source(write_pipe, move |(), file, _state| {
            let _keep_guard = &guard;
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

    /// Returns owned text directly if `niri-term` holds the selection, or starts a single
    /// bounded non-blocking `ReadPipe` transfer from the external clipboard owner.
    pub fn request_paste(
        &mut self,
        conn: &Connection,
        loop_handle: &LoopHandle<'static, App>,
    ) -> Option<String> {
        if self.source.is_some() {
            if let Some(ref bytes) = self.owned_bytes {
                return Some(String::from_utf8_lossy(bytes).into_owned());
            }
        }

        // Cancel any previous in-flight paste pipe (e.g. from key repeat) to prevent FD leaks.
        if let Some(old_token) = self.active_paste_token.take() {
            loop_handle.remove(old_token);
        }

        let offer = self.device.as_ref()?.data().selection_offer()?;
        let mime = offer.with_mime_types(|offered| {
            CLIPBOARD_MIMES
                .iter()
                .find(|&&pref| offered.iter().any(|m| m == pref))
                .map(|&s| s.to_string())
        })?;

        let read_pipe = offer.receive(mime).ok()?;
        let _ = conn.flush();

        let mut collected = Vec::new();
        if let Ok(token) = loop_handle.insert_source(read_pipe, move |(), file, state| {
            let mut chunk = [0u8; 8192];
            loop {
                match (&**file).read(&mut chunk) {
                    Ok(0) => {
                        state.clipboard.active_paste_token = None;
                        let text = String::from_utf8_lossy(&collected);
                        state.send_pasted_text(&text);
                        return PostAction::Remove;
                    }
                    Ok(n) => {
                        let remaining = MAX_PASTE_BYTES.saturating_sub(collected.len());
                        collected.extend_from_slice(&chunk[..n.min(remaining)]);
                        if collected.len() >= MAX_PASTE_BYTES {
                            state.clipboard.active_paste_token = None;
                            let text = String::from_utf8_lossy(&collected);
                            state.send_pasted_text(&text);
                            return PostAction::Remove;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        return PostAction::Continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.clipboard.active_paste_token = None;
                        return PostAction::Remove;
                    }
                }
            }
        }) {
            self.active_paste_token = Some(token);
        }

        None
    }
}
