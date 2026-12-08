mod cli;
mod clipboard;
mod config;
mod input;
#[allow(unsafe_code)]
mod pty;
mod render;
mod term;
mod url;
mod wayland;

use std::cell::Cell;
use std::collections::VecDeque;
use std::env;
use std::process;
use std::rc::Rc;
use std::time::Instant;

use smithay_client_toolkit::{
    activation::ActivationState,
    compositor::CompositorState,
    data_device_manager::DataDeviceManagerState,
    output::OutputState,
    primary_selection::PrimarySelectionManagerState,
    reexports::{
        calloop::{EventLoop, Interest, PostAction},
        calloop_wayland_source::WaylandSource,
        client::{Connection, globals::registry_queue_init},
        csd_frame::{WindowManagerCapabilities, WindowState},
    },
    registry::RegistryState,
    seat::{
        SeatState,
        keyboard::Modifiers,
        pointer::cursor_shape::CursorShapeManager,
    },
    shell::{
        WaylandSurface,
        xdg::{XdgShell, window::WindowDecorations},
    },
    shm::Shm,
};

use config::{AppConfig, CursorStyle};
use pty::Pty;
use render::{font::FontRenderer, topbar::TopbarTracker};
use term::{BoundedVteParser, CursorShape, DirtyState, Terminal};
use wayland::{
    APP_NAME, App, INITIAL_HEIGHT, INITIAL_WIDTH, MIN_SCALE_120, PtyEventSource,
    clipboard_state::WaylandClipboard,
    pointer_state::PointerState,
    protocols::FractionalScaleState,
};

fn main() {
    let cfg = cli::parse_cli_or_exit();
    if let Err(err) = run(cfg) {
        eprintln!("{APP_NAME}: {err}");
        process::exit(1);
    }
}

fn run(cfg: AppConfig) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| {
        format!("failed to connect to Wayland compositor (is WAYLAND_DISPLAY set?): {e}")
    })?;

    let (globals, event_queue) = registry_queue_init(&conn)
        .map_err(|e| format!("failed to initialize Wayland registry: {e}"))?;
    let qh = event_queue.handle();

    let mut event_loop: EventLoop<'_, App> =
        EventLoop::try_new().map_err(|e| format!("failed to create calloop event loop: {e}"))?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| format!("failed to register Wayland event source: {e}"))?;

    let compositor = CompositorState::bind(&globals, &qh)
        .map_err(|e| format!("wl_compositor not available: {e}"))?;
    let xdg_shell =
        XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base not available: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm not available: {e}"))?;
    let data_device_manager = DataDeviceManagerState::bind(&globals, &qh).ok();
    let primary_selection_manager = PrimarySelectionManagerState::bind(&globals, &qh).ok();
    let cursor_shape_manager = CursorShapeManager::bind(&globals, &qh).ok();

    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title(cfg.title.as_deref().unwrap_or(APP_NAME));
    window.set_app_id(cfg.app_id.as_deref().unwrap_or(APP_NAME));
    window.set_min_size(Some((160, 100)));

    if let Ok(token) = env::var("XDG_ACTIVATION_TOKEN") {
        if !token.is_empty() {
            if let Ok(activation) = ActivationState::bind(&globals, &qh) {
                activation.activate::<App>(window.wl_surface(), token);
            }
        }
    }

    let fractional_scale =
        FractionalScaleState::bind_and_attach(&globals, &qh, window.wl_surface());
    window.commit();
    let _ = conn.flush();

    let font = FontRenderer::with_font(cfg.font_size, cfg.font_path.as_deref())?;
    let (init_cols, init_rows) =
        App::initial_grid_size(&font, cfg.padding_logical, cfg.topbar);
    let (mut pty, pty_poll_fd) = if let Some(ref cmd) = cfg.command {
        let program = cmd.first().map(String::as_str);
        let extra_args: Vec<&str> = cmd.iter().skip(1).map(String::as_str).collect();
        Pty::spawn_with_options(
            program,
            &extra_args,
            cfg.working_dir.as_deref(),
            init_cols as u16,
            init_rows as u16,
        )
    } else {
        Pty::spawn_with_options(
            None,
            &[],
            cfg.working_dir.as_deref(),
            init_cols as u16,
            init_rows as u16,
        )
    }
    .map_err(|e| format!("failed to spawn shell PTY: {e}"))?;

    let pty_interest = Rc::new(Cell::new(Interest::READ));
    let pty_token = loop_handle
        .insert_source(
            PtyEventSource::new(pty_poll_fd, Rc::clone(&pty_interest)),
            |readiness, _fd, app| {
                if readiness.writable {
                    app.on_pty_writable();
                }
                if !app.exit && (readiness.readable || readiness.error) {
                    app.on_pty_readable();
                }
                Ok(if app.exit {
                    PostAction::Remove
                } else {
                    PostAction::Continue
                })
            },
        )
        .map_err(|e| format!("failed to register PTY fd in event loop: {e}"))?;

    let initial_cwd = if cfg.topbar {
        pty.working_directory()
    } else {
        None
    };

    let mut term = Terminal::with_config(
        init_cols,
        init_rows,
        cfg.foreground,
        cfg.background,
        cfg.scrollback_lines,
    );
    term.set_palette(cfg.palette);
    term.set_cursor_color(cfg.cursor_color);
    term.set_osc52_enabled(cfg.osc52);
    term.set_default_cursor_shape(match cfg.cursor_style {
        CursorStyle::Block => CursorShape::Block,
        CursorStyle::Beam => CursorShape::Beam,
        CursorStyle::Underline => CursorShape::Underline,
    });

    let mut app = App {
        conn: conn.clone(),
        qh: qh.clone(),
        registry_state: RegistryState::new(&globals),
        compositor,
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        fractional_scale,
        cursor_shape_manager,
        clipboard: WaylandClipboard::new(data_device_manager, primary_selection_manager),
        pointer_state: PointerState::default(),
        last_serial: 0,
        window,
        window_state: WindowState::empty(),
        window_capabilities: WindowManagerCapabilities::empty(),
        pool: None,
        buffers: [None, None],
        retired_buffers: Vec::new(),
        active_buffer_idx: 0,
        prev_frame_dirty: DirtyState::default(),
        prev_frame_topbar: false,
        pending_dirty: DirtyState::default(),
        buf_dimensions: (0, 0),
        opaque_region_size: None,
        last_viewport_size: None,
        last_buffer_scale: None,
        damage_buf: Vec::new(),
        logical_width: INITIAL_WIDTH,
        logical_height: INITIAL_HEIGHT,
        scale_120: MIN_SCALE_120,
        padding_logical: cfg.padding_logical,
        default_font_px: cfg.font_size,
        show_topbar: cfg.topbar,
        pinned_title: cfg.title,
        osc_title: None,
        configured: false,
        dirty: true,
        force_full_redraw: true,
        dirty_topbar: true,
        prev_cursor: None,
        prev_focused: false,
        prev_display_offset: 0,
        frame_pending: false,
        exit: false,
        keyboard: None,
        keyboard_seat: None,
        pointer_seat: None,
        focused: false,
        modifiers: Modifiers::default(),
        loop_handle,
        font,
        term,
        parser: BoundedVteParser::new(),
        pty,
        pty_write_queue: VecDeque::new(),
        pty_token,
        pty_interest,
        topbar: TopbarTracker::with_initial_cwd(initial_cwd),
        fg_timer_armed: false,
        idle_poll_ticks_left: 0,
        last_proc_poll: Some(Instant::now()),
        bell_active: false,
        bell_timer_token: None,
        sync_timed_out: false,
        sync_timer_token: None,
        last_sync_epoch: 0,
        last_pty_size: None,
        hovered_url: None,
        url_open_children: Vec::new(),
        last_url_open: None,
        url_reap_timer_armed: false,
        url_reap_attempts_left: 0,
    };

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .map_err(|e| format!("event loop error: {e}"))?;

        if app.exit {
            break;
        }

        if app.configured
            && app.dirty
            && !app.frame_pending
            && (!app.term.sync_update || app.sync_timed_out)
        {
            if app.draw() {
                let _ = conn.flush();
            }
        }
    }

    Ok(())
}
