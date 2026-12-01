use smithay_client_toolkit::{
    activation::{ActivationHandler, RequestData},
    compositor::CompositorHandler,
    data_device_manager::{
        WritePipe,
        data_device::DataDeviceHandler,
        data_offer::{DataOfferHandler, DragOffer},
        data_source::DataSourceHandler,
    },
    delegate_dispatch2, delegate_registry,
    output::{OutputHandler, OutputState},
    primary_selection::{
        device::PrimarySelectionDeviceHandler,
        selection::PrimarySelectionSourceHandler,
    },
    reexports::{
        client::{
            Connection, QueueHandle,
            protocol::{
                wl_data_device::WlDataDevice,
                wl_data_device_manager::DndAction,
                wl_data_source::WlDataSource,
                wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface,
            },
        },
        protocols::wp::primary_selection::zv1::client::{
            zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
            zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
        },
    },
    shell::{
        WaylandSurface,
        xdg::window::{Window, WindowConfigure, WindowHandler},
    },
    shm::{Shm, ShmHandler},
};

use crate::input::{MouseButton, MouseEventKind, encode_mouse_event};
use crate::term::MouseMode;

use super::clipboard_state::CLIPBOARD_MIMES;
use super::pointer_state::SelectionEnd;
use super::{App, MAX_LOGICAL_DIM, MAX_SCALE_FACTOR};

fn map_wayland_button(button: u32) -> Option<MouseButton> {
    match button {
        BTN_LEFT => Some(MouseButton::Left),
        BTN_MIDDLE => Some(MouseButton::Middle),
        BTN_RIGHT => Some(MouseButton::Right),
        _ => None,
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
        if self.fractional_scale.has_fractional_scale() {
            return;
        }
        let next_scale_120 = (new_factor.clamp(1, MAX_SCALE_FACTOR) as u32) * 120;
        self.apply_scale_120(next_scale_120);
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if self.window.wl_surface() == surface {
            self.frame_pending = false;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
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
        let new_w = configure.new_size.0.map(|v| v.get()).unwrap_or(self.logical_width);
        let new_h = configure.new_size.1.map(|v| v.get()).unwrap_or(self.logical_height);

        let clamped_w = new_w.clamp(120, MAX_LOGICAL_DIM);
        let clamped_h = new_h.clamp(80, MAX_LOGICAL_DIM);
        if self.configured && clamped_w == self.logical_width && clamped_h == self.logical_height {
            return;
        }

        self.logical_width = clamped_w;
        self.logical_height = clamped_h;
        self.configured = true;
        self.frame_pending = false;
        self.update_grid_geometry();
    }
}

impl ActivationHandler for App {
    type RequestUdata = ();

    fn new_token(&mut self, _token: String, _data: &RequestData<()>) {}
}

impl App {
    fn release_keyboard_for_seat(&mut self, seat: &wl_seat::WlSeat) {
        if self.keyboard_seat.as_ref() != Some(seat) {
            return;
        }
        self.keyboard_seat = None;
        if let Some(kbd) = self.keyboard.take() {
            kbd.release();
        }
        if self.focused && self.term.focus_reporting {
            self.write_pty(b"\x1b[O");
        }
        self.focused = false;
        self.last_serial = 0;
        self.modifiers = Modifiers::default();
        self.dirty = true;
    }

    fn release_pointer_for_seat(&mut self, seat: &wl_seat::WlSeat) {
        if self.pointer_seat.as_ref() != Some(seat) {
            return;
        }
        self.pointer_seat = None;
        if let Some(dev) = self.pointer_state.cursor_shape_device.take() {
            dev.destroy();
        }
        self.pointer_state.pointer_inside = false;
        self.pointer_state.enter_serial = None;
        self.pointer_state.current_shape = None;
        self.pointer_state.cancel_drag();
        if let Some(ptr) = self.pointer_state.pointer.take() {
            ptr.release();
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
        self.clipboard.ensure_device(qh, &seat);

        if capability == Capability::Keyboard && self.keyboard.is_none() {
            if let Ok(kbd) = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, wl_kbd, event| {
                    if state.keyboard.as_ref() == Some(wl_kbd) {
                        state.handle_key_input(event);
                    }
                }),
            ) {
                self.keyboard = Some(kbd);
                self.keyboard_seat = Some(seat.clone());
            }
        }

        if capability == Capability::Pointer && self.pointer_state.pointer.is_none() {
            if let Ok(ptr) = self.seat_state.get_pointer(qh, &seat) {
                if let Some(ref mgr) = self.cursor_shape_manager {
                    self.pointer_state.cursor_shape_device = Some(mgr.get_shape_device(&ptr, qh));
                }
                self.pointer_state.pointer = Some(ptr);
                self.pointer_seat = Some(seat);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.release_keyboard_for_seat(&seat);
        }
        if capability == Capability::Pointer {
            self.release_pointer_for_seat(&seat);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        self.release_keyboard_for_seat(&seat);
        self.release_pointer_for_seat(&seat);
        self.clipboard
            .clear_device_for_seat(&seat, &self.loop_handle);
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if self.window.wl_surface() == surface {
            self.last_serial = serial;
            if !self.focused && self.term.focus_reporting {
                self.write_pty(b"\x1b[I");
            }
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
            if self.focused && self.term.focus_reporting {
                self.write_pty(b"\x1b[O");
            }
            self.focused = false;
            self.pointer_state.cancel_drag();
            self.dirty = true;
        }
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.last_serial = serial;
        self.handle_key_input(event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.last_serial = serial;
        self.handle_key_input(event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        _: KeyEvent,
    ) {
        self.last_serial = serial;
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
        let shift_changed = self.modifiers.shift != modifiers.shift;
        self.modifiers = modifiers;
        if shift_changed {
            self.update_cursor_shape(false);
        }
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            if &event.surface != self.window.wl_surface() {
                continue;
            }
            self.pointer_state.pos = event.position;

            match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.last_serial = serial;
                    self.pointer_state.pointer_inside = true;
                    self.pointer_state.enter_serial = Some(serial);
                    self.pointer_state.current_shape = None;
                    self.update_cursor_shape(true);
                }
                PointerEventKind::Leave { .. } => {
                    self.pointer_state.pointer_inside = false;
                    self.pointer_state.enter_serial = None;
                    self.pointer_state.current_shape = None;
                    self.pointer_state.last_reported_cell = None;
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.last_serial = serial;
                    let mouse_active =
                        self.term.mouse_mode != MouseMode::None && !self.modifiers.shift;
                    if mouse_active {
                        if let Some(mb) = map_wayland_button(button) {
                            let (col, row) = self.pointer_grid_cell();
                            self.pointer_state.pressed_mouse_button = Some(mb);
                            self.pointer_state.last_reported_cell = Some((col, row));
                            let seq = encode_mouse_event(
                                MouseEventKind::Press(mb),
                                col,
                                row,
                                self.modifiers,
                                self.term.sgr_mouse,
                            );
                            if !seq.is_empty() {
                                self.write_pty(&seq);
                            }
                        }
                    } else if button == BTN_LEFT {
                        let (col, row) = self.pointer_grid_cell();
                        let word_selected =
                            self.pointer_state.begin_selection(&mut self.term, col, row);
                        self.dirty = true;
                        if word_selected {
                            if let Some(text) = self.term.selected_text() {
                                self.clipboard
                                    .copy_primary(text, &self.qh, &self.conn, serial);
                            }
                        }
                    } else if button == BTN_MIDDLE {
                        self.paste_from_primary();
                    }
                }
                PointerEventKind::Motion { .. } => {
                    self.update_cursor_shape(false);
                    if self.pointer_state.is_selecting() {
                        let (col, row) = self.pointer_grid_cell();
                        if self.pointer_state.update_selection(&mut self.term, col, row) {
                            self.dirty = true;
                        }
                    } else if self.term.mouse_mode != MouseMode::None && !self.modifiers.shift {
                        let should_report = match self.term.mouse_mode {
                            MouseMode::AnyMotion => true,
                            MouseMode::ButtonMotion => {
                                self.pointer_state.pressed_mouse_button.is_some()
                            }
                            MouseMode::Normal | MouseMode::None => false,
                        };
                        if should_report {
                            let (col, row) = self.pointer_grid_cell();
                            if self.pointer_state.last_reported_cell != Some((col, row)) {
                                self.pointer_state.last_reported_cell = Some((col, row));
                                let seq = encode_mouse_event(
                                    MouseEventKind::Motion(self.pointer_state.pressed_mouse_button),
                                    col,
                                    row,
                                    self.modifiers,
                                    self.term.sgr_mouse,
                                );
                                if !seq.is_empty() {
                                    self.write_pty(&seq);
                                }
                            }
                        }
                    }
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.last_serial = serial;
                    if button == BTN_LEFT && self.pointer_state.is_selecting() {
                        match self.pointer_state.end_selection(&mut self.term) {
                            SelectionEnd::Cleared => {
                                self.dirty = true;
                            }
                            SelectionEnd::Completed => {
                                if let Some(text) = self.term.selected_text() {
                                    self.clipboard
                                        .copy_primary(text, &self.qh, &self.conn, serial);
                                }
                            }
                            SelectionEnd::None => {}
                        }
                    } else if let Some(mb) = map_wayland_button(button) {
                        let was_pressed = self.pointer_state.pressed_mouse_button == Some(mb);
                        if was_pressed {
                            self.pointer_state.pressed_mouse_button = None;
                        }
                        if self.term.mouse_mode != MouseMode::None
                            && (!self.modifiers.shift || was_pressed)
                        {
                            let (col, row) = self.pointer_grid_cell();
                            self.pointer_state.last_reported_cell = None;
                            let seq = encode_mouse_event(
                                MouseEventKind::Release(mb),
                                col,
                                row,
                                self.modifiers,
                                self.term.sgr_mouse,
                            );
                            if !seq.is_empty() {
                                self.write_pty(&seq);
                            }
                        }
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if !vertical.is_none() {
                        self.handle_vertical_scroll(vertical);
                    }
                }
            }
        }
    }
}

impl DataDeviceHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        _: f64,
        _: f64,
        _: &wl_surface::WlSurface,
    ) {
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

impl DataOfferHandler for App {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl DataSourceHandler for App {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        write_pipe: WritePipe,
    ) {
        if self.clipboard.owns_source(source) && CLIPBOARD_MIMES.contains(&mime.as_str()) {
            self.clipboard.serve_pipe(write_pipe, &self.loop_handle);
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        // Dropping `CopyPasteSource` inside `clear_source_if_matches`
        // automatically sends `wl_data_source.destroy`.
        self.clipboard.clear_source_if_matches(source);
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl PrimarySelectionDeviceHandler for App {
    fn selection(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &ZwpPrimarySelectionDeviceV1,
    ) {
    }
}

impl PrimarySelectionSourceHandler for App {
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &ZwpPrimarySelectionSourceV1,
        mime: String,
        write_pipe: WritePipe,
    ) {
        if self.clipboard.owns_primary_source(source) && CLIPBOARD_MIMES.contains(&mime.as_str()) {
            self.clipboard
                .serve_primary_pipe(write_pipe, &self.loop_handle);
        }
    }

    fn cancelled(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &ZwpPrimarySelectionSourceV1,
    ) {
        // Dropping `PrimarySelectionSource` inside `clear_primary_source_if_matches`
        // automatically sends `zwp_primary_selection_source_v1.destroy`.
        self.clipboard.clear_primary_source_if_matches(source);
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
