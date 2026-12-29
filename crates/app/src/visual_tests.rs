//! Opt in on a graphical Windows session. Render only our hidden D3D target.
//! Set `MERIDIAN_FRAME_DIR` to an existing directory to retain PNGs for review.
use crate::{
    BackendBridge,
    desktop::Desktop,
    model::{Action, Page, Setting},
    shell::Meridian,
    workspace::{Strip, Task},
};
use gpui::{
    AnyWindowHandle, App, AsyncApp, MouseDownEvent, MouseUpEvent, PlatformInput, Window,
    WindowHandle, point, px, size,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

fn click(window: &mut Window, cx: &mut App, x: f32, y: f32) {
    let position = point(px(x), px(y));
    window.simulate_mouse_move(position, cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

async fn review(
    handle: WindowHandle<Meridian>,
    compact: bool,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    let viewport = if compact {
        size(px(760.), px(550.))
    } else {
        size(px(1080.), px(710.))
    };
    raw.update(cx, |_, window, _| window.resize(viewport))?;
    // A hidden HWND retains CW_USEDEFAULT until the posted resize takes effect.
    cx.background_executor()
        .timer(std::time::Duration::from_millis(120))
        .await;
    raw.update(cx, |_, window, cx| {
        window.bounds_changed(cx);
        assert!((window.viewport_size().width - viewport.width).abs() <= px(1.));
        assert!((window.viewport_size().height - viewport.height).abs() <= px(1.));
        window.draw(cx).clear(cx);
    })?;
    for page in Page::ALL {
        raw.update(cx, |_, window, cx| {
            let y = if compact {
                115. + 40. * f32::from(page as u8)
            } else {
                153. + 46. * f32::from(page as u8)
            };
            click(window, cx, 90., y);
            window.draw(cx).clear(cx);
        })?;
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.page, page);
            assert!(view.model.outgoing.is_none());
        })?;
        handle.update(cx, |view, _, _| {
            seed(view, page);
        })?;
        capture(handle, &format!("{page:?}"), cx)?;
        match page {
            Page::Activity => review_activity(handle, cx)?,
            Page::Rules => {
                review_wheel(handle, page, compact, cx)?;
                review_rules(handle, cx)?;
            }
            Page::Profiles => review_profiles(handle, cx)?,
            Page::Overview => review_wheel(handle, page, compact, cx)?,
            _ => {}
        }
        if page == Page::Preferences {
            raw.update(cx, |_, w, cx| {
                click(
                    w,
                    cx,
                    if compact { 688. } else { 972. },
                    if compact { 338. } else { 420. },
                );
            })?;
            handle.update(cx, |view, _, _| assert!(view.model.advanced))?;
            capture(handle, "Advanced", cx)?;
            for (name, y) in [
                ("Listener", 450.),
                ("Windows", 885.),
                ("Appearance", 1400.),
                ("Core", 2200.),
            ] {
                handle.update(cx, |view, _, cx| {
                    assert!(view.scroll.preferences.handle().max_offset().y > px(800.));
                    view.scroll
                        .preferences
                        .handle()
                        .set_offset(point(px(0.), px(-y)));
                    cx.notify();
                })?;
                capture(handle, name, cx)?;
            }
            review_assets(handle, cx)?;
            handle.update(cx, |view, w, cx| {
                view.scroll
                    .preferences
                    .handle()
                    .set_offset(point(px(0.), px(-850.)));
                view.activate(Action::Drawer(true), w, cx);
                view.model.notice = None;
                assert!(view.model.drawer());
            })?;
            capture(handle, "Loopback", cx)?;
            search_input(handle, cx)?;
            raw.update(cx, |_, w, cx| click(w, cx, 74., 170.))?;
            handle.update(cx, |view, w, cx| {
                assert!(!view.model.drawer());
                assert_eq!(view.model.page, Page::Preferences);
                view.activate(Action::Advanced, w, cx);
                view.scroll
                    .preferences
                    .handle()
                    .set_offset(point(px(0.), px(0.)));
            })?;
        }
    }
    Ok(())
}
fn review_assets(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::model::Form;
    use mihomo_backend::update::{UpdateProgress, UpdateStage};

    handle.update(cx, |view, w, cx| {
        view.fields
            .mrs
            .update(cx, |field, cx| field.reset("rules/example.mrs".into(), cx));
        view.activate(Action::Save(Form::Mrs), w, cx);
        assert!(view.model.pending.is_none());
        assert!(view.model.notice.is_some());
        view.model.notice = None;
        view.scroll.preferences.handle().scroll_to_bottom();
        cx.notify();
    })?;
    capture(handle, "MrsInvalid", cx)?;
    handle.update(cx, |view, _, cx| {
        view.fields
            .mrs
            .update(cx, |field, cx| field.reset("geosite-cn".into(), cx));
        if let Ok(crate::bridge::Command::TriggerUpdate(asset)) =
            view.fields.validate(Form::Mrs, cx)
            && let Some(total_bytes) = std::num::NonZeroU64::new(100)
        {
            view.model.snapshot.update = Some(UpdateProgress {
                asset,
                stage: UpdateStage::Downloading {
                    received_bytes: 50,
                    total_bytes,
                },
            });
        }
        assert!(view.model.snapshot.update.is_some());
        view.scroll.preferences.handle().scroll_to_bottom();
        cx.notify();
    })?;
    capture(handle, "MrsProgress", cx)?;
    handle.update(cx, |view, _, cx| {
        view.model.snapshot.update = None;
        view.fields
            .mrs
            .update(cx, |field, cx| field.reset(String::new(), cx));
    })?;
    Ok(())
}

fn review_wheel(
    handle: WindowHandle<Meridian>,
    page: Page,
    compact: bool,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let scroll = handle.update(cx, |view, _, _| match page {
        Page::Overview => view.scroll.overview.handle(),
        _ => view.scroll.rules.handle(),
    })?;
    let fits = page == Page::Overview && !compact;
    let limit = scroll.max_offset().y;
    assert_eq!(
        limit == px(0.),
        fits,
        "{page:?} compact={compact} max={limit:?}"
    );
    let raw = AnyWindowHandle::from(handle);
    raw.update(cx, |_, w, cx| {
        let position = point(px(412.), px(377.));
        w.simulate_mouse_move(position, cx);
        for (delta, expected) in [
            (gpui::ScrollDelta::Lines(point(0., -3.)), 60.),
            (gpui::ScrollDelta::Pixels(point(px(0.), px(12.5))), 47.5),
        ] {
            w.dispatch_event(
                PlatformInput::Scroll(gpui::ScrollEvent {
                    position,
                    delta,
                    ..Default::default()
                }),
                cx,
            );
            w.draw(cx).clear(cx);
            assert_eq!(
                scroll.offset().y,
                -limit.min(px(expected)),
                "{page:?} {delta:?}"
            );
        }
    })?;
    Ok(())
}

fn review_profiles(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Import), w, cx);
        assert!(view.model.drawer());
    })?;
    capture(handle, "ImportSheet", cx)?;
    raw.update(cx, |_, w, cx| {
        click(w, cx, f32::from(w.viewport_size().width) - 80., 92.);
    })?;
    handle.update(cx, |view, _, _| assert!(view.model.drawer()))?;
    raw.update(cx, |_, w, cx| click(w, cx, 90., 180.))?;
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer());
        assert_eq!(view.model.page, Page::Profiles);
        view.activate(Action::Desk(Task::Edit(0)), w, cx);
    })?;
    capture(handle, "EditSheet", cx)?;
    let escape = gpui::Keystroke::parse("escape")?;
    raw.update(cx, |_, w, cx| assert!(w.dispatch_keystroke(escape, cx)))?;
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer());
        view.activate(Action::Desk(Task::Strip(Strip::Tab, 1)), w, cx);
        assert_eq!(view.model.desk.tab, 1);
    })?;
    capture(handle, "Override", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Tab, 0)), w, cx);
    })?;
    Ok(())
}

fn seed(view: &mut Meridian, page: Page) {
    view.model.notice = None;
    if page == Page::Activity {
        view.model.samples(crate::bridge::Metrics::fixture(
            crate::bridge::Stream::Connections,
        ));
        assert_eq!(view.model.desk.monitor.connections.len(), 12);
    }
    if page == Page::Rules {
        assert_eq!(view.model.desk.monitor.rules.len(), 48);
    }
    if page == Page::Overview {
        view.model.metrics = crate::bridge::Metrics::preview();
    }
}
fn review_rules(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Rules, 2)), window, cx);
        assert_eq!(view.model.desk.monitor.rules.len(), 6);
    })?;
    capture(handle, "RulesDisabled", cx)?;
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Rules, 0)), window, cx);
    })?;
    Ok(())
}
fn review_activity(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::bridge::{Metrics, Stream};
    use crate::monitor::Control;
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Monitor(Control::Pause), window, cx);
        assert!(view.model.desk.monitor.paused());
        view.activate(Action::Monitor(Control::AskClose), window, cx);
    })?;
    capture(handle, "CloseConfirm", cx)?;
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Monitor(Control::Cancel), window, cx);
        view.activate(Action::Monitor(Control::Pause), window, cx);
        assert!(!view.model.desk.monitor.paused());
        view.activate(Action::Desk(Task::Strip(Strip::Activity, 1)), window, cx);
        view.activate(Action::Desk(Task::Strip(Strip::Level, 3)), window, cx);
        view.model.samples(Metrics::fixture(Stream::Logs(
            mihomo_backend::config::LogLevel::Debug,
        )));
        assert_eq!(view.model.desk.monitor.logs.len(), 24);
    })?;
    capture(handle, "Logs", cx)?;
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Activity, 0)), window, cx);
    })?;
    Ok(())
}
fn search_input(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    for (keys, expected) in [
        (&["x", "b", "o", "x"][..], "xbox"),
        (&["shift-left", "backspace"][..], "xbo"),
        (&["ctrl-a", "backspace"][..], ""),
    ] {
        for key in keys {
            let key = gpui::Keystroke::parse(key)?;
            raw.update(cx, |_, w, cx| {
                assert!(w.dispatch_keystroke(key, cx));
                w.draw(cx).clear(cx);
            })?;
        }
        handle.update(cx, |view, _, cx| {
            assert_eq!(view.fields.search.read(cx).text(), expected);
        })?;
    }
    Ok(())
}
fn capture(
    handle: WindowHandle<Meridian>,
    page: &str,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    let image = raw.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        window.render_to_image()
    })??;
    assert!(
        image
            .pixels()
            .any(|p| p[0] > 160 && p[1] < 100 && p[2] < 100)
    );
    assert!(image.pixels().any(|p| p[0] < 80 && p[2] > 130));
    // A blank patch above the sidebar mark samples only the root, sidebar
    // wash and optional grain. DWM has not yet composited the wallpaper.
    let sample = image.get_pixel(8, 8);
    let mica = handle.update(cx, |view, _, _| view.model.enabled(Setting::Mica))?;
    assert_eq!(sample[3] < 255, mica, "{page} RGBA {sample:?}");
    if let Some(dir) = std::env::var_os("MERIDIAN_FRAME_DIR") {
        let width = image.width();
        image.save(PathBuf::from(dir).join(format!("{page}-{width}.png")))?;
    }
    Ok(())
}

async fn cycle(
    desktop: &mut Desktop,
    cx: &mut AsyncApp,
) -> Result<WindowHandle<Meridian>, Box<dyn std::error::Error>> {
    let mut reference = None;
    for pass in 0..3 {
        let handle = desktop.show(cx, true).await?;
        handle.update(cx, |view, window, cx| {
            if pass == 0 {
                view.activate(Action::Navigate(Page::Rules), window, cx);
            }
            assert_eq!(view.model.page, Page::Rules);
            window.resize(size(px(1080.), px(710.)));
        })?;
        cx.background_executor()
            .timer(std::time::Duration::from_millis(120))
            .await;
        let raw = AnyWindowHandle::from(handle);
        let image = raw.update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            window.draw(cx).clear(cx);
            window.render_to_image()
        })??;
        if let Some(previous) = &reference {
            assert!(previous == &image, "reopened D3D11 pixels differ");
        } else {
            reference = Some(image);
        }
        if pass == 2 {
            return Ok(handle);
        }
        raw.update(cx, |_, window, cx| click(window, cx, 1059., 24.))?;
        desktop.verify_closed(cx).await?;
        assert!(handle.update(cx, |_, _, _| ()).is_err());
    }
    Err("missing window".into())
}

#[test]
fn preview_frames() {
    let complete = Rc::new(Cell::new(false));
    let finished = complete.clone();
    let (bridge, client) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })
    .unwrap();
    gpui_platform::application()
        .with_windowing(gpui::WindowingRequest::Headless)
        .run(move |cx| {
            let mut desktop = Desktop::new(cx, client, None, true);
            cx.spawn(async move |cx| {
                desktop.seed(cx).await.unwrap();
                let handle = cycle(&mut desktop, cx).await.unwrap();
                let _events = cx.spawn(async move |cx| desktop.forward_events(cx).await);
                review(handle, false, cx).await.unwrap();
                review(handle, true, cx).await.unwrap();
                // Drive the real render path with synthetic timing preferences only
                // inside this hidden fixture. Neither setting touches Windows.
                let raw = AnyWindowHandle::from(handle);
                raw.update(cx, |_, window, cx| {
                    window.simulate_next_frame(cx);
                })
                .unwrap();
                handle
                    .update(cx, |view, window, cx| {
                        view.model.system_motion = true;
                        view.model.appearance.motion = true;
                        view.activate(Action::Navigate(Page::Overview), window, cx);
                    })
                    .unwrap();
                raw.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    assert_eq!(window.simulate_next_frame(cx), 1);
                })
                .unwrap();
                handle
                    .update(cx, |view, _, cx| {
                        view.model.appearance.motion = false;
                        cx.notify();
                    })
                    .unwrap();
                raw.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    assert_eq!(window.simulate_next_frame(cx), 0);
                })
                .unwrap();
                finished.set(true);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    bridge.shutdown().unwrap();
    assert!(complete.get());
}
