//! Test focus and visibility in memory. Render preview frames only on a hidden D3D target.
//! Set `MERIDIAN_FRAME_DIR` to an output directory to retain PNGs for review.
mod activity;
mod drawers;
mod feedback;
mod marks;
mod perf;
mod pipeline;
const NAV_ICONS: [&str; 7] = [
    "nav-icon-Overview",
    "nav-icon-Proxies",
    "nav-icon-Profiles",
    "nav-icon-Pipeline",
    "nav-icon-Rules",
    "nav-icon-Activity",
    "nav-icon-Preferences",
];

use crate::{
    BackendBridge,
    desktop::Desktop,
    model::{Action, Page, Setting},
    shell::Meridian,
    workspace::{ImportSource, Strip, Task},
};
use drawers::{review_assets, review_profiles, search_input};
use gpui::{
    AnyWindowHandle, App, AsyncApp, MouseDownEvent, MouseUpEvent, PlatformInput, VisualTestContext,
    Window, WindowHandle, point, px, size,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

// Exercise both brush sets on one hidden HWND without changing the host theme.
pub(crate) struct Appearance(pub(crate) gpui::WindowAppearance);
impl gpui::Global for Appearance {}

#[test]
fn visible_unfocused_window_keeps_telemetry() -> Result<(), Box<dyn std::error::Error>> {
    use crate::bridge::{Stream, TelemetryScope};
    use gpui::{TestAppContext, WindowVisibility};

    let (bridge, connection) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })?;
    let client = connection.client.clone();
    let metrics = connection.metrics.clone();
    let mut app = TestAppContext::single();
    app.skip_drawing();
    let desktop = app.update(|cx| Desktop::new(cx, connection, None, true));
    let resume = desktop.resume.clone();
    let handle = app
        .add_window(|window, cx| Meridian::new(client.clone(), metrics, resume, true, window, cx));
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    handle.update(&mut cx, |view, window, cx| {
        assert!(window.is_window_active());
        view.activate(Action::Navigate(Page::Activity), window, cx);
        view.activate(Action::Desk(Task::Strip(Strip::Activity, 1)), window, cx);
    })?;
    let logs = client.current_scope();
    assert!(logs.visible && matches!(logs.stream, Stream::Logs(_)));
    cx.deactivate_window();
    cx.update(|window, _| assert!(window.is_visible() && !window.is_window_active()));
    assert_eq!(client.current_scope(), logs);
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    assert!(!client.current_scope().visible);
    cx.simulate_visibility_change(WindowVisibility::Visible);
    assert_eq!(client.current_scope(), logs);
    handle.update(&mut cx, |view, window, cx| {
        let pause = Action::Monitor(crate::monitor::Control::Pause);
        view.activate(pause, window, cx);
        assert!(client.current_scope().paused);
        view.activate(Action::Navigate(Page::Rules), window, cx);
        assert_eq!(client.current_scope().stream, Stream::Idle);
        view.activate(Action::Navigate(Page::Activity), window, cx);
        assert!(client.current_scope().paused);
        view.activate(pause, window, cx);
        assert_eq!(client.current_scope(), logs);
    })?;
    cx.update(|window, _| window.remove_window());
    assert_eq!(client.current_scope(), TelemetryScope::default());
    app.quit();
    bridge.shutdown()?;
    Ok(())
}

fn check_import_sources(
    cx: &mut VisualTestContext,
    visible: bool,
    replacing: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let tree = cx
        .update(|w, cx| {
            w.draw(cx).clear(cx);
            w.debug_a11y_tree_json()
        })
        .ok_or("missing drawer accessibility tree")?;
    assert!(!tree.contains("PRIVATE_TOKEN"));
    let tree: serde_json::Value = serde_json::from_str(&tree)?;
    let nodes = tree["nodes"].as_object().ok_or("missing drawer controls")?;
    let replacement = nodes
        .values()
        .any(|node| node["aria"]["label"] == "粘贴新订阅链接 · 留空不更改 · 输入已隐藏");
    assert_eq!(replacement, replacing);
    for &label in Strip::ImportSource.options().0 {
        let present = nodes
            .values()
            .any(|node| node["aria"]["role"] == "RadioButton" && node["aria"]["label"] == label);
        assert_eq!(present, visible, "{label}");
    }
    Ok(())
}

fn check_import_drafts(
    handle: WindowHandle<Meridian>,
    cx: &mut VisualTestContext,
) -> Result<(), Box<dyn std::error::Error>> {
    handle.update(cx, |view, w, cx| {
        let f = &view.fields;
        assert_eq!(
            view.model.desk.creation_source(),
            Some(ImportSource::Remote)
        );
        assert!(f.url.read(cx).focus.is_focused(w));
        for (field, text) in [
            (&f.url, "https://sub.example/feed"),
            (&f.display, "Remote"),
            (&f.slug, "remote"),
            (&f.interval, "1"),
        ] {
            field.update(cx, |e, cx| e.reset(text.into(), cx));
        }
        let form = view.scroll.form.handle();
        assert!(form.max_offset().y > px(0.));
        form.set_offset(point(px(0.), px(-40.)));
    })?;
    // Center of the second source segment in the compact test window.
    cx.update(|w, cx| click(w, cx, 424., 136.));
    handle.update(cx, |view, w, cx| {
        let form = view.scroll.form.handle();
        assert_eq!(form.offset().y, px(0.));
        assert_eq!(view.model.desk.creation_source(), Some(ImportSource::Links));
        assert!(view.fields.links.read(cx).focus.is_focused(w));
        for (field, text) in [
            (&view.fields.links, "https://west.example:8443#West"),
            (&view.fields.links_display, "Local"),
            (&view.fields.links_slug, "local"),
        ] {
            field.update(cx, |e, cx| e.reset(text.into(), cx));
        }
        view.activate(Action::Desk(Task::Strip(Strip::ImportSource, 0)), w, cx);
        let f = &view.fields;
        assert!(f.url.read(cx).focus.is_focused(w));
        assert_eq!(f.url.read(cx).text(), "https://sub.example/feed");
        assert_eq!(f.display.read(cx).text(), "Remote");
        assert_eq!(f.slug.read(cx).text(), "remote");
        assert_eq!(f.interval.read(cx).text(), "1");
        view.activate(Action::Desk(Task::Submit), w, cx);
        assert!(view.model.desk.error.is_some_and(|e| e.contains("15")));
        assert!(view.model.pending.is_none());
        view.activate(Action::Desk(Task::Strip(Strip::ImportSource, 1)), w, cx);
        let f = &view.fields;
        assert!(view.model.desk.error.is_none());
        assert!(f.links.read(cx).focus.is_focused(w));
        assert_eq!(f.links.read(cx).text(), "https://west.example:8443#West");
        assert_eq!(f.links_display.read(cx).text(), "Local");
        assert_eq!(f.links_slug.read(cx).text(), "local");
        f.links_display
            .update(cx, |e, cx| e.reset(String::new(), cx));
    })?;
    Ok(())
}

fn submit_paste(
    handle: WindowHandle<Meridian>,
    cx: &mut VisualTestContext,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<crate::bridge::Event>,
    text: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::bridge::Event;
    cx.update(|w, cx| {
        w.draw(cx).clear(cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()));
    });
    cx.simulate_keystrokes("ctrl-a ctrl-v");
    handle.update(cx, |view, w, cx| {
        assert_eq!(view.fields.links.read(cx).text(), text);
        view.activate(Action::Desk(Task::Submit), w, cx);
        assert_eq!(view.model.pending, Some(Action::Desk(Task::Submit)));
    })?;
    let snapshot = events.blocking_recv().ok_or("missing preview snapshot")?;
    assert!(matches!(snapshot, Event::Snapshot(_)));
    let done = events.blocking_recv().ok_or("missing import result")?;
    assert!(matches!(done, Event::Done(_)));
    handle.update(cx, |view, w, cx| {
        view.event(snapshot, w, cx);
        view.event(done, w, cx);
        assert!(view.model.pending.is_none());
    })?;
    Ok(())
}

fn check_profile_edits(
    handle: WindowHandle<Meridian>,
    cx: &mut VisualTestContext,
    local: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    for (index, remote) in [(0, true), (local, false)] {
        handle.update(cx, |view, w, cx| {
            // Seed dormant fields without closing another drawer first.
            assert!(!view.model.drawer());
            let f = &view.fields;
            for field in [
                &f.url,
                &f.edit_url,
                &f.slug,
                &f.links,
                &f.links_display,
                &f.links_slug,
            ] {
                field.update(cx, |e, cx| e.reset("stale".into(), cx));
            }
            view.activate(Action::Desk(Task::Edit(index)), w, cx);
            view.activate(Action::Desk(Task::Strip(Strip::ImportSource, 1)), w, cx);
            let p = &view.model.snapshot.library[index];
            assert_eq!(p.remote.is_some(), remote);
            let target = view.model.desk.edit.as_ref().map(|t| (&t.name, t.remote));
            assert_eq!(target, Some((&p.name, remote)));
            assert_eq!(view.model.desk.creation_source(), None);
            assert_eq!(view.model.desk.import_source, ImportSource::Remote);
            let f = &view.fields;
            assert!(f.display.read(cx).focus.is_focused(w));
            assert_eq!(f.display.read(cx).text(), p.display);
            for field in [
                &f.url,
                &f.edit_url,
                &f.slug,
                &f.links,
                &f.links_display,
                &f.links_slug,
            ] {
                assert_eq!(field.read(cx).text(), "");
            }
        })?;
        check_import_sources(cx, false, remote)?;
        cx.simulate_keystrokes("escape");
    }
    Ok(())
}

#[test]
fn import_drawer_isolates_share_links() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{desktop::Resume, model::Key, motion::Frame};
    let (bridge, connection) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })?;
    let mut events = connection.events;
    let initial = events.blocking_recv().ok_or("missing preview library")?;
    let mut app = gpui::TestAppContext::single();
    // Render the keyboard and accessibility trees on GPUI's in-memory platform.
    let handle = app.open_window(size(px(760.), px(550.)), |w, cx| {
        Meridian::new(
            connection.client,
            connection.metrics,
            Resume::default(),
            true,
            w,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.update(|w, _| w.activate_window());
    cx.simulate_accessibility_activation();
    let count = handle.update(&mut cx, |view, w, cx| {
        view.event(initial, w, cx);
        view.model.appearance.motion = false;
        view.activate(Action::Navigate(Page::Profiles), w, cx);
        view.activate(Action::Desk(Task::Import), w, cx);
        view.model.snapshot.library.len()
    })?;
    check_import_sources(&mut cx, true, false)?;
    check_import_drafts(handle, &mut cx)?;
    let subscription = "https://sub.example:8443/api/v1/subscribe";
    submit_paste(handle, &mut cx, &mut events, subscription)?;
    cx.update(|w, cx| {
        w.draw(cx).clear(cx);
        click(w, cx, 424., 136.);
    });
    handle.update(&mut cx, |view, w, cx| {
        assert!(view.model.drawer());
        assert_eq!(view.model.snapshot.library.len(), count);
        assert!(
            view.model
                .desk
                .error
                .is_some_and(|e| e.contains("远程订阅"))
        );
        assert_eq!(view.fields.links.read(cx).text(), subscription);
        assert!(view.fields.links.read(cx).focus.is_focused(w));
    })?;
    let links = Action::Desk(Task::Strip(Strip::ImportSource, 1));
    for (text, title, index) in [
        ("https://west.example:8443#West", "West", count),
        // Base64 of https://east.example:8443#East
        (
            "aHR0cHM6Ly9lYXN0LmV4YW1wbGU6ODQ0MyNFYXN0",
            "East",
            count + 1,
        ),
    ] {
        submit_paste(handle, &mut cx, &mut events, text)?;
        handle.update(&mut cx, |view, w, cx| {
            assert!(!view.model.drawer());
            assert_eq!(view.model.snapshot.library.len(), index + 1);
            let p = &view.model.snapshot.library[index];
            assert_eq!(p.display, title);
            assert_eq!(p.mode, mihomo_backend::ProfileMode::ExtractNodes);
            assert!(p.remote.is_none());
            let f = &view.fields;
            for field in [
                &f.url,
                &f.edit_url,
                &f.display,
                &f.slug,
                &f.interval,
                &f.links,
                &f.links_display,
                &f.links_slug,
            ] {
                assert_eq!(field.read(cx).text(), "");
            }
            view.activate(Action::Desk(Task::Import), w, cx);
            view.activate(links, w, cx);
        })?;
    }
    let key = Key::Strip(Strip::ImportSource);
    cx.update(|w, cx| w.draw(cx).clear(cx));
    handle.update(&mut cx, |view, _, _| {
        assert!((view.model.value(key) - 1.).abs() < f32::EPSILON);
    })?;
    cx.simulate_keystrokes("escape");
    handle.update(&mut cx, |view, _, _| {
        assert!(!view.model.drawer());
        assert_eq!(view.model.snapshot.library.len(), count + 2);
        assert_eq!(view.model.desk.import_source, ImportSource::Remote);
        view.model.advance(&mut Frame::new(true));
        assert!(view.model.value(key).abs() < f32::EPSILON);
    })?;
    check_profile_edits(handle, &mut cx, count)?;
    cx.update(|w, _| w.remove_window());
    app.quit();
    bridge.shutdown()?;
    Ok(())
}

fn check_edit_dismissal(
    handle: WindowHandle<Meridian>,
    cx: &mut VisualTestContext,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::bridge::{CommandError, Event};
    let edit = Action::Desk(Task::Edit(0));
    let submit = Action::Desk(Task::Submit);
    handle.update(cx, |view, w, cx| {
        view.activate(edit, w, cx);
        view.fields.edit_url.update(cx, |e, cx| {
            e.reset("ftp://example.org/PRIVATE_TOKEN".into(), cx);
        });
        view.activate(submit, w, cx);
        assert_eq!(
            view.model.desk.error,
            Some("请输入有效的 HTTP 或 HTTPS 订阅链接")
        );
        assert!(view.model.pending.is_none());
        assert!(
            view.fields
                .edit_url
                .read(cx)
                .text()
                .contains("PRIVATE_TOKEN")
        );
        let remote = view.model.snapshot.library[0].remote.take();
        view.activate(submit, w, cx);
        assert_eq!(view.model.desk.error, Some("配置已变化，请重新打开"));
        assert!(view.model.pending.is_none());
        view.model.snapshot.library[0].remote = remote;
    })?;
    check_import_sources(cx, false, true)?;
    cx.simulate_keystrokes("escape");
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer() && view.fields.edit_url.read(cx).text().is_empty());
        view.activate(edit, w, cx);
        view.fields.edit_url.update(cx, |e, cx| {
            e.reset("https://example.org/PRIVATE_TOKEN".into(), cx);
        });
        for error in [
            CommandError::Failed("保存失败"),
            CommandError::Saved("已保存，未生效"),
        ] {
            view.model.pending = Some(submit);
            view.event(Event::Done(Err(error)), w, cx);
            let retained = matches!(error, CommandError::Failed(_));
            assert_eq!(view.model.drawer(), retained);
            assert_eq!(!view.fields.edit_url.read(cx).text().is_empty(), retained);
        }
        view.activate(edit, w, cx);
        view.fields
            .edit_url
            .update(cx, |e, cx| e.reset("stale".into(), cx));
    })?;
    cx.update(|w, cx| {
        w.draw(cx).clear(cx);
        click(w, cx, 90., 180.);
    });
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer() && view.fields.edit_url.read(cx).text().is_empty());
        view.activate(edit, w, cx);
        view.fields
            .edit_url
            .update(cx, |e, cx| e.reset("stale".into(), cx));
        view.activate(Action::Desk(Task::Edit(1)), w, cx);
        assert_eq!(view.fields.edit_url.read(cx).text().len(), 0);
    })?;
    check_import_sources(cx, false, false)
}

#[test]
fn remote_edit_replaces_only_the_url_and_clears_secret_drafts()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::{bridge::Event, desktop::Resume};
    let (bridge, connection) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })?;
    let mut events = connection.events;
    let initial = events.blocking_recv().ok_or("missing library")?;
    let mut app = gpui::TestAppContext::single();
    app.update(crate::keyboard);
    let handle = app.open_window(size(px(760.), px(550.)), |w, cx| {
        Meridian::new(
            connection.client,
            connection.metrics,
            Resume::default(),
            true,
            w,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.update(|w, _| w.activate_window());
    cx.simulate_accessibility_activation();
    handle.update(&mut cx, |view, w, cx| {
        view.event(initial, w, cx);
        view.model.appearance.motion = false;
        view.activate(Action::Navigate(Page::Profiles), w, cx);
        view.activate(Action::Desk(Task::Edit(0)), w, cx);
        assert!(view.fields.display.read(cx).focus.is_focused(w));
        assert_eq!(view.fields.edit_url.read(cx).text().len(), 0);
        assert!(view.fields.edit_url.read(cx).is_secret());
    })?;
    check_import_sources(&mut cx, false, true)?;
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            "https://new.example/sub?PRIVATE_TOKEN".into(),
        ));
    });
    cx.simulate_keystrokes("tab ctrl-v");
    handle.update(&mut cx, |view, w, cx| {
        assert!(view.fields.edit_url.read(cx).focus.is_focused(w));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
    })?;
    cx.simulate_keystrokes("ctrl-a ctrl-c ctrl-x");
    check_import_sources(&mut cx, false, true)?;
    handle.update(&mut cx, |view, w, cx| {
        assert!(
            cx.read_from_clipboard()
                .and_then(|i| i.text())
                .is_some_and(|text| text == "unchanged")
        );
        assert!(
            view.fields
                .edit_url
                .read(cx)
                .text()
                .contains("PRIVATE_TOKEN")
        );
        view.activate(Action::Desk(Task::Submit), w, cx);
        assert_eq!(view.model.pending, Some(Action::Desk(Task::Submit)));
    })?;
    let snapshot = events.blocking_recv().ok_or("missing saved library")?;
    let done = events.blocking_recv().ok_or("missing edit completion")?;
    assert!(matches!(snapshot, Event::Snapshot(_)));
    assert!(matches!(
        done,
        Event::Done(Ok("订阅链接已保存，点「刷新」即可下载新配置"))
    ));
    handle.update(&mut cx, |view, w, cx| {
        view.event(snapshot, w, cx);
        view.event(done, w, cx);
        assert!(!view.model.drawer());
        assert_eq!(view.fields.edit_url.read(cx).text().len(), 0);
        let p = &view.model.snapshot.library[0];
        assert_eq!(p.display, "Zürich · Alpine");
        assert_eq!(p.mode, mihomo_backend::ProfileMode::Preserve);
        assert!(p.remote.as_ref().is_some_and(|r| r.masked_url == "https://new.example/sub?***" && r.usage.is_none()));
    })?;
    check_edit_dismissal(handle, &mut cx)?;
    cx.update(|w, _| w.remove_window());
    app.quit();
    bridge.shutdown()?;
    Ok(())
}

fn nav_center(page: Page, height: gpui::Pixels) -> f32 {
    if page == Page::Preferences {
        f32::from(height) - (16. + 92. + 8. + 18.)
    } else {
        74. + 40. * f32::from(page as u8)
    }
}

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
    })?;
    for page in Page::ALL {
        raw.update(cx, |_, window, cx| {
            // The preceding review may have changed the view since its last capture.
            window.draw(cx).clear(cx);
            click(window, cx, 90., nav_center(page, viewport.height));
            window.draw(cx).clear(cx);
        })?;
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.page, page);
            assert!((view.model.value(crate::model::Key::Page) - 1.).abs() < f32::EPSILON);
        })?;
        handle.update(cx, |view, _, _| {
            seed(view, page);
        })?;
        if page == Page::Overview {
            handle.update(cx, |view, window, cx| {
                if !view.model.enabled(Setting::Mica) {
                    view.activate(Action::Toggle(Setting::Mica), window, cx);
                }
                assert!(view.model.enabled(Setting::Mica));
            })?;
            capture(handle, "OverviewMica", cx)?;
            handle.update(cx, |view, window, cx| {
                view.activate(Action::Toggle(Setting::Mica), window, cx);
                assert!(!view.model.enabled(Setting::Mica));
            })?;
        }
        if matches!(page, Page::Overview | Page::Profiles | Page::Preferences) {
            review_sync(handle, page, cx)?;
        }
        capture(handle, &format!("{page:?}"), cx)?;
        match page {
            Page::Pipeline => {
                review_wheel(handle, page, compact, cx)?;
                pipeline::review_scope(handle, cx).await?;
            }
            Page::Proxies => drawers::providers(handle, cx)?,
            Page::Activity => review_activity(handle, cx)?,
            Page::Rules => {
                review_wheel(handle, page, compact, cx)?;
                review_rules(handle, cx)?;
            }
            Page::Profiles => {
                drawers::viewer(handle, cx).await?;
                review_profiles(handle, cx)?;
            }
            Page::Overview => {
                review_exit(handle, cx).await?;
                // A large upload must leave the much smaller downloads legible.
                handle.update(cx, |view, _, cx| {
                    for (i, sample) in view.model.metrics.rates.iter_mut().enumerate() {
                        sample.down /= 1000;
                        sample.up = match i {
                            8 => 960_000,
                            60 => 65_500,
                            _ => sample.up / 100,
                        };
                    }
                    cx.notify();
                })?;
                capture(handle, "OverviewUploadSpike", cx)?;
                review_wheel(handle, page, compact, cx)?;
            }
            Page::Preferences => review_preferences(handle, compact, cx).await?,
        }
    }
    Ok(())
}

const EXIT_IPV6: &str = "2001:db8:abcd:ffff:1234:5678:90ab:cdef";

async fn review_exit(
    handle: WindowHandle<Meridian>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::model::Exit;
    let task = handle
        .update(cx, |view, window, cx| {
            assert_eq!(view.model.exit, Exit::Idle);
            view.activate(Action::CheckExit, window, cx);
            view.exit_task.take()
        })?
        .ok_or("missing exit inspection")?;
    task.await;
    handle.update(cx, |view, _, _| {
        assert!(matches!(view.model.exit, Exit::Ready(_)));
        // The hidden window can receive an empty telemetry update while awaiting the reply.
        seed(view, Page::Overview);
    })?;
    capture(handle, "OverviewExit", cx)?;
    let ip = EXIT_IPV6.parse()?;
    handle.update(cx, |view, _, _| {
        if let Exit::Ready(exit) = &mut view.model.exit {
            exit.ip = ip;
        }
    })?;
    capture(handle, "OverviewExitIPv6", cx)?;
    handle.update(cx, |view, _, _| view.model.exit = Exit::Idle)?;
    Ok(())
}

fn review_sync(
    handle: WindowHandle<Meridian>,
    page: Page,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::bridge::{ConfigSync, State};
    use mihomo_backend::lifecycle::{AppliedConfig, CoreFailure, LiveRuntime};
    let original = handle.update(cx, |view, _, _| {
        let s = &mut view.model.snapshot;
        let original = s.clone();
        s.sync = ConfigSync::Pending;
        s.settings.runtime.tun.enable = true;
        s.applied = Some(AppliedConfig {
            digest: mihomo_backend::update::Sha256Digest([1; 32]),
            runtime: LiveRuntime {
                mixed_port: s.settings.runtime.mixed_port,
                mode: s.settings.runtime.mode,
                tun_enabled: false,
            },
        });
        original
    })?;
    capture(handle, &format!("{page:?}Pending"), cx)?;
    handle.update(cx, |view, _, _| {
        view.model.snapshot.sync = ConfigSync::Unknown;
    })?;
    capture(handle, &format!("{page:?}Unknown"), cx)?;
    if page == Page::Overview {
        for (title, state) in [
            ("Retry", State::Retrying),
            ("StopTimeout", State::Failed(CoreFailure::StopTimeout)),
            ("InvalidConfig", State::Failed(CoreFailure::InvalidConfig)),
        ] {
            handle.update(cx, |view, _, _| {
                let mut s = original.clone();
                s.state = state;
                s.port = None;
                s.version = None;
                s.proxy = None;
                view.model.metrics = crate::bridge::Metrics::default();
                view.model.snapshot = s;
            })?;
            capture(handle, title, cx)?;
        }
        handle.update(cx, |view, _, _| seed(view, page))?;
    }
    handle.update(cx, |view, _, _| view.model.snapshot = original)?;
    Ok(())
}
async fn review_preferences(
    handle: WindowHandle<Meridian>,
    compact: bool,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    raw.update(cx, |_, w, cx| {
        click(
            w,
            cx,
            if compact { 708. } else { 1014. },
            if compact { 332. } else { 379. },
        );
    })?;
    handle.update(cx, |view, _, _| assert!(view.model.advanced))?;
    let windows_y = if compact { 1190. } else { 1310. };
    for (name, wide_y, compact_y) in [
        ("Advanced", 0., 164.),
        ("Sniffer", 642., 564.),
        ("Listener", 870., 768.),
        ("DnsTools", 1014., 912.),
        ("Windows", windows_y, windows_y),
        ("Appearance", 1570., 1500.),
        ("Core", 3200., 3200.),
    ] {
        let y = if compact { compact_y } else { wide_y };
        handle.update(cx, |view, _, cx| {
            if matches!(name, "Sniffer" | "Listener") {
                let mut s = view.model.snapshot.clone();
                s.settings.runtime.sniffer.enable = name == "Sniffer";
                view.model.receive(s);
            }
            assert!(view.scroll.preferences.handle().max_offset().y > px(800.));
            view.scroll
                .preferences
                .handle()
                .set_offset(point(px(0.), px(-y)));
            cx.notify();
        })?;
        capture(handle, name, cx)?;
        if name == "DnsTools" {
            drawers::dns(handle, cx).await?;
            handle.update(cx, |view, w, cx| {
                view.activate(Action::Probe, w, cx);
                assert!(matches!(view.model.overlay, crate::model::Overlay::Probe));
                assert!(view.fields.probe(cx).is_ok_and(|p| p.is_empty()));
                view.activate(Action::Drawer(false), w, cx);
            })?;
        }
    }
    review_assets(handle, cx)?;
    handle.update(cx, |view, w, cx| {
        view.scroll
            .preferences
            .handle()
            .set_offset(point(px(0.), px(-windows_y)));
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
        Page::Pipeline => view.scroll.pipeline.handle(),
        _ => view.scroll.rules.handle(),
    })?;
    let fits = page == Page::Pipeline || page == Page::Overview && !compact;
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

fn seed(view: &mut Meridian, page: Page) {
    view.model.notice = None;
    if page == Page::Activity {
        view.model.samples(crate::bridge::Metrics::fixture(
            crate::bridge::Stream::Connections,
        ));
        assert_eq!(view.model.desk.monitor.connections.len(), 12);
    }
    if page == Page::Pipeline {
        // The preceding profile review leaves an override disclosure open.
        view.pipeline.expanded = None;
        view.scroll.pipeline.reset();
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
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::RuleView, 1)), w, cx);
        assert_eq!(view.model.snapshot.providers.rules.items().len(), 4);
    })?;
    capture(handle, "RuleProviders", cx)?;
    handle.update(cx, |view, window, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::RuleView, 0)), window, cx);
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
    handle.update(cx, |view, _, cx| {
        let mut data = Metrics::fixture(Stream::Connections);
        let flows = data.flows.as_mut().ok_or("missing connection sample")?;
        let first = std::sync::Arc::make_mut(flows)
            .connections
            .first_mut()
            .ok_or("missing first flow")?;
        first.rule = "RuleSet".into();
        first.rule_payload = "google-长规则集名称-".repeat(10);
        view.model.samples(data);
        cx.notify();
        Ok::<_, &'static str>(())
    })??;
    capture(handle, "ActivityLongRule", cx)?;
    activity::capture_activity_states(handle, cx)?;
    handle.update(cx, |view, window, cx| {
        view.model.samples(Metrics::fixture(Stream::Connections));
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
fn capture(
    handle: WindowHandle<Meridian>,
    page: &str,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    use gpui::WindowAppearance::{Dark, Light};
    for (appearance, suffix) in [(Light, ""), (Dark, "Dark")] {
        handle.update(cx, |_, _, cx| {
            cx.set_global(Appearance(appearance));
            cx.notify();
        })?;
        capture_frame(handle, &format!("{page}{suffix}"), cx)?;
    }
    handle.update(cx, |_, _, cx| {
        cx.remove_global::<Appearance>();
        cx.notify();
    })?;
    Ok(())
}

fn capture_frame(
    handle: WindowHandle<Meridian>,
    page: &str,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    let image = raw.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        window.render_to_image()
    })??;
    let (mica, drawer, dark, center, scale) = handle.update(cx, |view, w, cx| {
        (
            view.material == crate::theme::EffectiveMaterial::Mica,
            view.model.drawer(),
            crate::theme::Palette::for_window(w, cx).dark,
            nav_center(view.model.page, w.viewport_size().height),
            w.scale_factor(),
        )
    })?;
    let sample = image.get_pixel(8, 8);
    assert_eq!(sample[3] < 255, mica, "{page} RGBA {sample:?}");
    if !drawer {
        assert_eq!(
            sample[3],
            if mica { 0 } else { 255 },
            "{page} RGBA {sample:?}"
        );
    }
    let accent = if dark {
        [96_u8, 205, 255]
    } else {
        [0, 95, 184]
    };
    let is_accent = |pixel: &image::Rgba<u8>| {
        pixel[3] == 255
            && accent
                .iter()
                .enumerate()
                .all(|(i, c)| c.abs_diff(pixel[i]) <= 2)
    };
    // Probe the centerline inside the 3 × 16 selection pill, excluding
    // rounded ends. Neither the brand mark nor progress bar can satisfy it.
    if !drawer {
        let x = u32::from(px(9.5 * scale));
        for offset in [-5., 0., 5.] {
            let y = u32::from(px((center + offset) * scale));
            assert!(
                is_accent(image.get_pixel(x, y)),
                "{page} missing indicator at {x},{y}"
            );
        }
        if !mica {
            let base = if dark { 32 } else { 243 };
            assert!(sample[0].abs_diff(base) <= 1, "{page} base {sample:?}");
        }
    }
    if page.starts_with("Loopback") {
        // The focused search field spans over 350 logical pixels. The
        // switches below it cannot produce such a wide accent underline.
        let width = usize::from(px(340. * scale));
        assert!(
            image
                .rows()
                .any(|row| row.filter(|p| is_accent(p)).count() >= width),
            "missing focused TextBox underline"
        );
    }
    assert!(
        image.pixels().any(|p| if dark {
            p[0] > 220 && p[1] > 220 && p[2] > 220
        } else {
            p[0] < 80 && p[1] < 80 && p[2] < 80
        }),
        "{page} missing foreground"
    );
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
            assert!(!view.visible);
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
    if let Some(dir) = std::env::var_os("MERIDIAN_FRAME_DIR") {
        std::fs::create_dir_all(dir).unwrap();
    }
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
            crate::fonts::register(cx);
            crate::fonts::verify(cx).unwrap();
            let mut desktop = Desktop::new(cx, client, None, true);
            cx.spawn(async move |cx| {
                desktop.seed(cx).await.unwrap();
                let handle = cycle(&mut desktop, cx).await.unwrap();
                marks::capture(cx).await.unwrap();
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
                        assert!(!view.visible);
                        view.model.system_motion = true;
                        view.model.appearance.motion = true;
                        view.activate(Action::Navigate(Page::Overview), window, cx);
                    })
                    .unwrap();
                raw.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    assert_eq!(window.simulate_next_frame(cx), 0);
                })
                .unwrap();
                handle
                    .update(cx, |view, _, cx| {
                        view.visible = true;
                        view.model.mark.pulse();
                        cx.notify();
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
