//! Meridian desktop shell. No service or system proxy access in preview mode.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod components;
mod fields;
mod grain;
mod icons;
mod model;
mod monitor;
mod motion;
mod pages;
mod shell;
mod squircle;
mod text_field;
mod theme;
mod typography;
#[cfg(all(test, feature = "visual-tests"))]
mod visual_tests;
mod workspace;

use bridge::{BackendBridge, Connection};
use clap::Parser;
use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};
use std::path::PathBuf;
use std::{cell::Cell, process::ExitCode, rc::Rc};

#[derive(Parser, Default)]
struct Options {
    #[arg(long)]
    preview: bool,
    #[arg(long)]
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

fn launch(cx: &mut App, client: Connection, preview: bool, silent: bool, failed: Rc<Cell<bool>>) {
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.intercept_keystrokes(|event, window, cx| {
        let key = &event.keystroke;
        if key.key == "tab"
            && !event.context_stack.iter().any(|ctx| ctx.contains("Yaml"))
            && !key.modifiers.control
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
    let options = window_options(cx, preview);
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| shell::Meridian::new(client, preview, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok(handle) if silent => {
            let _ = handle.update(cx, |_, window, _| window.minimize_window());
        }
        Ok(_) => cx.update(|cx| cx.activate(true)),
        Err(error) => {
            failed.set(true);
            eprintln!("Meridian: {error:#}");
            cx.update(|cx| cx.quit());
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
        window_background: WindowBackgroundAppearance::MicaBackdrop,
        ..Default::default()
    }
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let options = Options::try_parse().unwrap_or_else(|error| error.exit());
    let preview = options.preview;
    let silent = options.silent;
    let failed = Rc::new(Cell::new(false));
    let signal = failed.clone();
    let (bridge, client) = BackendBridge::start(options)?;
    gpui_platform::application().run(move |cx| launch(cx, client, preview, silent, signal));
    bridge.shutdown()?;
    Ok(if failed.get() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
