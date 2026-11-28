use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::{
        client::{
            Connection, QueueHandle,
            globals::GlobalList,
            protocol::wl_surface::WlSurface,
        },
        protocols::wp::{
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::{self, WpFractionalScaleV1},
            },
            viewporter::client::{
                wp_viewport::WpViewport,
                wp_viewporter::WpViewporter,
            },
        },
    },
};

use super::App;

/// UserData marker for `wp_fractional_scale_manager_v1`.
pub(crate) struct FractionalScaleManagerData;
/// UserData marker for `wp_fractional_scale_v1`.
pub(crate) struct FractionalScaleData;
/// UserData marker for `wp_viewporter`.
pub(crate) struct ViewporterData;
/// UserData marker for `wp_viewport`.
pub(crate) struct ViewportData;

/// Optional fractional-scale + viewporter state attached to the toplevel `wl_surface`.
pub struct FractionalScaleState {
    _manager: Option<WpFractionalScaleManagerV1>,
    fractional_scale: Option<WpFractionalScaleV1>,
    _viewporter: Option<WpViewporter>,
    viewport: Option<WpViewport>,
}

impl FractionalScaleState {
    /// Binds optional `wp_viewporter` and `wp_fractional_scale_manager_v1` globals and attaches
    /// them to `surface`. Fractional scale is only enabled when `wp_viewporter` is also present,
    /// per the `fractional-scale-v1` protocol specification.
    pub fn bind_and_attach(
        globals: &GlobalList,
        qh: &QueueHandle<App>,
        surface: &WlSurface,
    ) -> Self {
        let viewporter: Option<WpViewporter> = globals.bind(qh, 1..=1, ViewporterData).ok();
        let viewport = viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(surface, qh, ViewportData));

        let manager: Option<WpFractionalScaleManagerV1> = if viewport.is_some() {
            globals.bind(qh, 1..=1, FractionalScaleManagerData).ok()
        } else {
            None
        };
        let fractional_scale = manager
            .as_ref()
            .map(|mgr| mgr.get_fractional_scale(surface, qh, FractionalScaleData));

        Self {
            _manager: manager,
            fractional_scale,
            _viewporter: viewporter,
            viewport,
        }
    }

    #[inline]
    pub fn has_fractional_scale(&self) -> bool {
        self.fractional_scale.is_some()
    }

    #[inline]
    pub fn viewport(&self) -> Option<&WpViewport> {
        self.viewport.as_ref()
    }
}

impl Drop for FractionalScaleState {
    fn drop(&mut self) {
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }
}

impl Dispatch2<WpFractionalScaleManagerV1, App> for FractionalScaleManagerData {
    fn event(
        &self,
        _: &mut App,
        _: &WpFractionalScaleManagerV1,
        _: <WpFractionalScaleManagerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpFractionalScaleV1, App> for FractionalScaleData {
    fn event(
        &self,
        state: &mut App,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.on_fractional_scale_changed(scale);
        }
    }
}

impl Dispatch2<WpViewporter, App> for ViewporterData {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewporter,
        _: <WpViewporter as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpViewport, App> for ViewportData {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewport,
        _: <WpViewport as smithay_client_toolkit::reexports::client::Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}
