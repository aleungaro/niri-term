mod cli;
mod clipboard;
mod config;
mod input;
#[allow(unsafe_code)]
mod pty;
mod render;
mod term;
mod wayland;

use std::process;
use std::time::Duration;

use smithay_client_toolkit::{
    activation::{ActivationState, RequestData},
    compositor::CompositorState,
    data_device_manager::DataDeviceManagerState,
    output::OutputState,
    reexports::{
        calloop::{
            EventLoop, Interest, Mode, PostAction,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
        client::{Connection, globals::registry_queue_init},
    },
    registry::RegistryState,
    seat::{SeatState, keyboard::Modifiers},
    shell::{
        WaylandSurface,
        xdg::{XdgShell, window::WindowDecorations},
    },
    shm::{Shm, slot::SlotPool},
};

use config::AppConfig;
use pty::Pty;
use render::{font::FontRenderer, topbar::TopbarTracker};
use term::Terminal;
use wayland::{
    APP_NAME, App, INITIAL_HEIGHT, INITIAL_WIDTH,
    clipboard_state::WaylandClipboard,
    pointer_state::PointerState,
};

const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DEBOUNCE_POLL_INTERVAL: Duration = Duration::from_millis(20);

fn main() {
    let cfg = cli::parse_cli_or_exit();
    if let Err(err) = run(cfg) {
        eprintln!("{APP_NAME}: {err}");
        process::exit(1);
    }
}

fn run(cfg: AppConfig) -> Result<(), String> {
    let conn = Connection::connect_to_env()
        .map_err(|e| format!("failed to connect to Wayland compositor (is WAYLAND_DISPLAY set?): {e}"))?;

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
    let xdg_activation = ActivationState::bind(&globals, &qh).ok();
    let data_device_manager = DataDeviceManagerState::bind(&globals, &qh).ok();

    let font = FontRenderer::with_font(cfg.font_size, cfg.font_path.as_deref())?;
    let (init_cols, init_rows) = App::initial_grid_size(&font, cfg.padding_logical);
    let (pty, pty_poll_fd) = Pty::spawn(init_cols as u16, init_rows as u16)
        .map_err(|e| format!("failed to spawn shell PTY: {e}"))?;

    loop_handle
        .insert_source(
            Generic::new(pty_poll_fd, Interest::READ, Mode::Level),
            |_readiness, _fd, app| {
                app.on_pty_readable();
                Ok(if app.exit {
                    PostAction::Remove
                } else {
                    PostAction::Continue
                })
            },
        )
        .map_err(|e| format!("failed to register PTY fd in event loop: {e}"))?;

    loop_handle
        .insert_source(Timer::from_duration(IDLE_POLL_INTERVAL), |_instant, _, app| {
            app.refresh_foreground_command();
            if app.has_pending_foreground_command() {
                TimeoutAction::ToDuration(DEBOUNCE_POLL_INTERVAL)
            } else {
                TimeoutAction::ToDuration(IDLE_POLL_INTERVAL)
            }
        })
        .map_err(|e| format!("failed to register foreground process timer: {e}"))?;

    let surface = compositor.create_surface(&qh);
    let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
    window.set_title(APP_NAME);
    window.set_app_id(APP_NAME);
    window.set_min_size(Some((160, 100)));
    window.commit();

    if let Some(ref activation) = xdg_activation {
        activation.request_token(
            &qh,
            RequestData {
                seat_and_serial: None,
                surface: Some(window.wl_surface().clone()),
                app_id: Some(APP_NAME.to_string()),
                udata: (),
            },
        );
    }

    let pool = SlotPool::new((INITIAL_WIDTH * INITIAL_HEIGHT * 4) as usize, &shm)
        .map_err(|e| format!("failed to allocate wl_shm SlotPool: {e}"))?;

    let mut app = App {
        conn: conn.clone(),
        qh: qh.clone(),
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        xdg_activation,
        clipboard: WaylandClipboard::new(data_device_manager),
        pointer_state: PointerState::default(),
        last_serial: 0,
        window,
        pool,
        buffer: None,
        buf_dimensions: (0, 0),
        logical_width: INITIAL_WIDTH,
        logical_height: INITIAL_HEIGHT,
        scale_factor: 1,
        padding_logical: cfg.padding_logical,
        default_font_px: cfg.font_size,
        configured: false,
        dirty: true,
        exit: false,
        keyboard: None,
        focused: false,
        modifiers: Modifiers::default(),
        loop_handle,
        font,
        term: Terminal::with_config(
            init_cols,
            init_rows,
            cfg.foreground,
            cfg.background,
            cfg.scrollback_lines,
        ),
        parser: vte::Parser::new(),
        pty,
        topbar: TopbarTracker::default(),
    };

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .map_err(|e| format!("event loop error: {e}"))?;

        if app.exit {
            break;
        }

        if app.configured && app.dirty {
            app.draw();
            let _ = conn.flush();
        }
    }

    Ok(())
}
