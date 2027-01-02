//! Meridian desktop shell. No service or system proxy access in preview mode.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod components;
mod desktop;
mod diagnostics;
mod fields;
mod fonts;
mod format;
mod icons;
mod kinetic;
mod model;
mod monitor;
mod motion;
mod pages;
mod pipeline;
mod scroll;
mod search;
mod shell;
mod surface;
mod text_field;
mod theme;
mod typography;
#[cfg(all(test, feature = "visual-tests"))]
mod visual_tests;
mod workspace;

use bridge::BackendBridge;
use clap::Parser;
use gpui::{
    App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};
use std::path::PathBuf;
use std::{cell::Cell, process::ExitCode, rc::Rc};

#[derive(Parser, Default)]
struct Options {
    #[arg(long)]
    preview: bool,
    #[arg(long, conflicts_with = "preview")]
    silent: bool,
    #[arg(long)]
    service_name: Option<String>,
    #[arg(long)]
    pipe_name: Option<String>,
    #[arg(long)]
    data_dir: Option<PathBuf>,
    #[arg(long)]
    inbox_dir: Option<PathBuf>,
}

fn keyboard(cx: &mut App) {
    cx.intercept_keystrokes(|event, window, cx| {
        let key = &event.keystroke;
        let yaml = event.context_stack.iter().any(|ctx| ctx.contains("Yaml"));
        if key.key == "tab"
            && !event
                .context_stack
                .iter()
                .any(|ctx| ctx.contains("PipelinePicker") || ctx.contains("Composing"))
            && key.modifiers.control == yaml
            && !key.modifiers.alt
            && !key.modifiers.platform
        {
            if key.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
        }
    })
    .detach();
}

fn window_options(cx: &App, preview: bool) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1080.), px(710.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(760.), px(550.))),
        titlebar: Some(TitlebarOptions {
            title: Some(
                if preview {
                    "Meridian · 预览"
                } else {
                    "Meridian"
                }
                .into(),
            ),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_decorations: Some(WindowDecorations::Client),
        // Keep the first surface opaque until the live HWND passes DWM readback.
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let options = Options::try_parse().unwrap_or_else(|error| error.exit());
    let preview = options.preview;
    let silent = options.silent;
    // Match the single default backend mutex across CLI path and pipe overrides.
    // Elect before opening any backend, starting GPUI or touching the data dir.
    let activation = if preview {
        None
    } else {
        let Some(primary) = mihomo_platform::single_instance::Activation::claim(
            mihomo_platform::single_instance::DESKTOP_INSTANCE,
            silent,
        )?
        else {
            return Ok(ExitCode::SUCCESS);
        };
        Some(std::sync::Arc::new(primary))
    };
    let (sender, actions) = tokio::sync::mpsc::unbounded_channel();
    let tray = activation
        .as_ref()
        .map(|guard| mihomo_platform::tray::Tray::start(guard.clone(), sender))
        .transpose()?;
    let updater = tray.as_ref().map(mihomo_platform::tray::Tray::updater);
    let (bridge, connection) = BackendBridge::start(options)?;
    let failed = Rc::new(Cell::new(false));
    let signal = failed.clone();
    let mut app = gpui_platform::application();
    if silent {
        app = app.with_windowing(gpui::WindowingRequest::Headless);
    }
    app.run(move |cx| {
        keyboard(cx);
        desktop::launch(cx, connection, updater, actions, silent, signal);
    });
    drop(tray);
    bridge.shutdown()?;
    drop(activation);
    Ok(if failed.get() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
