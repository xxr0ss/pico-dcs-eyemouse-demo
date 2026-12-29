#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_view;
mod cockpit_snap;
mod config;
mod dcs_scanner;
mod engine;
mod gaze_filter;
mod input_bind;
mod menu_plane;
mod vr_overlay;
mod win32;

use app_view::PicoDcsGazeApp;
use gpui_kit::component::TitleBar;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::*;

const SINGLE_INSTANCE_MUTEX: &str = "Local\\PicoDcsGazeUiSingleInstanceV1";

fn main() {
    win32::enable_dpi_awareness();
    let Some(_instance_guard) = win32::SingleInstanceGuard::acquire(SINGLE_INSTANCE_MUTEX) else {
        win32::focus_existing_instance();
        return;
    };
    let shared = engine::start_engine();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let initial_theme = if shared
                .lock()
                .map(|g| g.config.theme.eq_ignore_ascii_case("light"))
                .unwrap_or(false)
            {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            };
            Theme::change(initial_theme, None, cx);

            let bounds = Bounds::centered(None, size(px(700.0), px(760.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(560.0), px(460.0))),
                ..TitleBar::window_options()
            };

            let shared_for_window = shared.clone();
            gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|cx| PicoDcsGazeApp::new(shared_for_window, cx))
            })
            .detach_and_log_err(cx);
        });
}
