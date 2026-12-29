//! Meridian desktop shell. No service or system proxy access in preview mode.
#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod components;
mod grain;
mod icons;
mod model;
mod motion;
mod pages;
mod shell;
mod squircle;
mod theme;
mod typography;
#[cfg(all(test, feature = "visual-tests"))]
mod visual_tests;

use bridge::{BackendBridge, Client};
use gpui::{
    App, AppContext, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};
use std::{cell::Cell, process::ExitCode, rc::Rc};

fn launch(cx: &mut App, client: Client, preview: bool, failed: Rc<Cell<bool>>) {
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.intercept_keystrokes(|event, window, cx| {
        let key = &event.keystroke;
        if key.key == "tab"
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
    let mut args = std::env::args_os().skip(1);
    let preview = match args.next() {
        None => false,
        Some(arg) if arg == "--preview" && args.next().is_none() => true,
        _ => return Err("usage: mihomo-app [--preview]".into()),
    };
    let failed = Rc::new(Cell::new(false));
    let signal = failed.clone();
    let (bridge, client) = BackendBridge::start(preview)?;
    gpui_platform::application().run(move |cx| launch(cx, client, preview, signal));
    bridge.shutdown()?;
    Ok(if failed.get() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
