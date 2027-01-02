use super::*;
use crate::{
    diagnostics::{Load, Operation as Op, Source},
    model::Overlay,
};

type Check = Result<(), Box<dyn std::error::Error>>;

async fn read(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    let task = handle
        .update(cx, |view, _, _| view.read_task.take())?
        .ok_or("no pending drawer read")?;
    task.await;
    Ok(())
}

pub(super) async fn viewer(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    for (op, frame, async_read) in [
        (Op::View(2), "ConfigExtracted", true),
        (Op::View(0), "ConfigEffective", true),
        (Op::Source(Source::Raw), "ConfigRaw", true),
        (Op::Source(Source::Base), "ConfigBase", false),
    ] {
        handle.update(cx, |view, w, cx| view.activate(Action::Inspect(op), w, cx))?;
        if async_read {
            read(handle, cx).await?;
        }
        capture(handle, frame, cx)?;
        handle.update(cx, |view, _, _| {
            assert!(view.model.pending.is_none());
            assert!(
                matches!(&view.model.overlay,Overlay::Viewer(v) if matches!(v.data,Load::Ready(_)))
            );
            let limit = view.scroll.inspection.handle().max_offset();
            assert!(limit.y > px(0.), "{frame} {limit:?}");
        })?;
    }
    let raw = AnyWindowHandle::from(handle);
    raw.update(cx, |_, w, cx| {
        let position = point(w.viewport_size().width - px(240.), px(310.));
        w.simulate_mouse_move(position, cx);
        w.dispatch_event(
            PlatformInput::Scroll(gpui::ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(point(px(-90.), px(-600.))),
                ..Default::default()
            }),
            cx,
        );
        w.draw(cx).clear(cx);
    })?;
    handle.update(cx, |view, _, _| {
        let scroll = view.scroll.inspection.handle();
        assert!(
            scroll.offset().x < px(0.) && scroll.offset().y < px(0.),
            "offset {:?} max {:?}",
            scroll.offset(),
            scroll.max_offset()
        );
    })?;
    capture(handle, "ConfigScrolled", cx)?;
    let escape = gpui::Keystroke::parse("escape")?;
    raw.update(cx, |_, w, cx| assert!(w.dispatch_keystroke(escape, cx)))?;
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer());
        view.activate(Action::Inspect(Op::View(0)), w, cx);
        assert!(view.read_task.is_some());
        view.activate(Action::Navigate(Page::Overview), w, cx);
        assert!(!view.model.drawer() && view.read_task.is_none());
        view.activate(Action::Navigate(Page::Profiles), w, cx);
    })?;
    Ok(())
}

pub(super) async fn dns(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    let raw = AnyWindowHandle::from(handle);
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Inspect(Op::Dns), w, cx);
        view.fields
            .domain
            .update(cx, |field, cx| field.reset("bad..name".into(), cx));
        view.activate(Action::Inspect(Op::Query), w, cx);
        assert!(view.read_task.is_none());
    })?;
    for (host, frame, count) in [
        ("example.org", "DnsAnswers", 8),
        ("missing.invalid", "DnsMissing", 0),
    ] {
        handle.update(cx, |view, _, cx| {
            view.fields
                .domain
                .update(cx, |field, cx| field.reset(host.into(), cx));
        })?;
        let enter = gpui::Keystroke::parse("enter")?;
        raw.update(cx, |_, w, cx| {
            w.draw(cx).clear(cx);
            assert!(w.dispatch_keystroke(enter, cx));
        })?;
        read(handle, cx).await?;
        capture(handle, frame, cx)?;
        handle.update(cx,|view,_,_| {
            assert!(matches!(&view.model.overlay,Overlay::Dns(d) if matches!(&d.data,Load::Ready(result) if result.answers.len() == count)));
        })?;
    }
    raw.update(cx, |_, w, cx| click(w, cx, 80., 180.))?;
    handle.update(cx, |view, _, cx| {
        assert!(!view.model.drawer());
        assert_eq!(view.fields.domain.read(cx).text(), "");
    })?;
    Ok(())
}
pub(super) fn review_assets(
    handle: WindowHandle<Clearway>,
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
    let original = handle.update(cx, |view, _, cx| {
        let original = view
            .model
            .snapshot
            .capabilities
            .replace(std::sync::Arc::new(mihomo_backend::Capabilities {
                allow_firewall: true,
                allow_uwp_loopback: true,
                ..Default::default()
            }));
        view.model.snapshot.update = None;
        view.scroll.preferences.handle().scroll_to_bottom();
        cx.notify();
        original
    })?;
    capture(handle, "Packaged", cx)?;
    handle.update(cx, |view, _, cx| {
        view.model.snapshot.capabilities = Some(
            mihomo_backend::Capabilities {
                assets: vec![mihomo_backend::update::Asset::GeoIp],
                ..Default::default()
            }
            .into(),
        );
        view.scroll.preferences.handle().scroll_to_bottom();
        cx.notify();
    })?;
    capture(handle, "ScopedCatalog", cx)?;
    handle.update(cx, |view, _, cx| {
        view.model.snapshot.capabilities = original;
        view.fields
            .mrs
            .update(cx, |field, cx| field.reset(String::new(), cx));
    })?;
    Ok(())
}

fn review_links(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::ImportSource, 1)), w, cx);
        assert!(view.fields.links.read(cx).focus.is_focused(w));
        assert_eq!(view.scroll.form.handle().offset().y, px(0.));
    })?;
    capture(handle, "ImportLinks", cx)?;
    handle.update(cx, |view, _, cx| {
        for (field, text) in [
            (
                &view.fields.links,
                "https://east.example:8443#东区\nhttp://west.example:8080#西区",
            ),
            (&view.fields.links_display, "示例节点"),
            (&view.fields.links_slug, "sample"),
        ] {
            field.update(cx, |e, cx| e.reset(text.into(), cx));
        }
    })?;
    capture(handle, "ImportLinksFilled", cx)?;
    handle.update(cx, |view, w, cx| {
        view.fields
            .links_slug
            .update(cx, |e, cx| e.reset("studio".into(), cx));
        view.activate(Action::Desk(Task::Submit), w, cx);
        assert!(view.model.pending.is_none());
        assert_eq!(view.model.desk.error, Some("该标识已存在，请更换标识"));
        view.scroll.form.handle().scroll_to_bottom();
    })?;
    capture(handle, "ImportLinksInvalid", cx)
}

fn review_profile_failures(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    use mihomo_backend::{SubscriptionError, SubscriptionRefreshIssue as Issue};
    let original = handle.update(cx, |view, _, cx| {
        let profiles = view.scroll.profiles.handle();
        profiles.scroll_to_bottom();
        cx.notify();
        view.model.snapshot.library.clone()
    })?;
    capture(handle, "ProfileFailures", cx)?;
    for (name, issue) in [
        (
            "ProfileContentError",
            Issue::Download(SubscriptionError::HtmlResponse),
        ),
        ("ProfileStorageError", Issue::StorageOrSession),
        ("ProfileReloadWarning", Issue::ReloadUnconfirmed),
    ] {
        handle.update(cx, |view, _, cx| {
            let remote = view
                .model
                .snapshot
                .library
                .last_mut()
                .and_then(|p| p.remote.as_mut());
            if let Some(r) = remote {
                r.issue = Some(issue);
                r.effective = Some(u64::MAX);
            } else {
                return Err("missing remote card");
            }
            view.scroll.profiles.handle().scroll_to_bottom();
            cx.notify();
            Ok(())
        })??;
        capture(handle, name, cx)?;
    }
    handle.update(cx, |view, _, cx| {
        view.model.snapshot.library = original;
        view.scroll.profiles.reset();
        cx.notify();
    })?;
    Ok(())
}

fn review_edit_url(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    handle.update(cx, |view, w, cx| {
        let input = &view.fields.edit_url;
        assert!(input.read(cx).text().is_empty() && input.read(cx).is_secret());
        input.update(cx, |e, cx| {
            e.reset("https://example.org/sub?fixture".into(), cx);
        });
        input.read(cx).focus.clone().focus(w, cx);
    })?;
    capture(handle, "EditUrlFilled", cx)?;
    handle.update(cx, |view, w, cx| {
        view.fields
            .edit_url
            .update(cx, |e, cx| e.reset("ftp://example.org".into(), cx));
        view.activate(Action::Desk(Task::Submit), w, cx);
        assert!(view.model.pending.is_none() && view.model.desk.error.is_some());
    })?;
    capture(handle, "EditUrlInvalid", cx)?;
    handle.update(cx, |view, w, cx| {
        let form = view.scroll.form.handle();
        if w.viewport_size().height < px(640.) {
            assert!(form.max_offset().y > px(0.));
        }
        form.scroll_to_bottom();
        cx.notify();
    })?;
    capture(handle, "EditScrolled", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Drawer(false), w, cx);
        view.activate(Action::Desk(Task::Edit(0)), w, cx);
        assert_eq!(view.fields.edit_url.read(cx).text().len(), 0);
    })?;
    Ok(())
}

pub(super) fn review_profiles(
    handle: WindowHandle<Clearway>,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn std::error::Error>> {
    let raw = AnyWindowHandle::from(handle);
    review_profile_failures(handle, cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Import), w, cx);
        assert!(view.model.drawer());
    })?;
    capture(handle, "ImportSheet", cx)?;
    let scrollable = handle.update(cx, |view, _, cx| {
        let form = view.scroll.form.handle();
        if form.max_offset().y <= px(0.) {
            return false;
        }
        form.scroll_to_bottom();
        cx.notify();
        true
    })?;
    if scrollable {
        capture(handle, "ImportScrolled", cx)?;
    }
    raw.update(cx, |_, w, cx| {
        click(w, cx, f32::from(w.viewport_size().width) - 120., 92.);
    })?;
    handle.update(cx, |view, _, _| assert!(view.model.drawer()))?;
    review_links(handle, cx)?;
    raw.update(cx, |_, w, cx| click(w, cx, 90., 180.))?;
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer());
        assert_eq!(view.model.page, Page::Profiles);
        view.activate(Action::Desk(Task::Edit(0)), w, cx);
    })?;
    capture(handle, "EditSheet", cx)?;
    review_edit_url(handle, cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Compilation, 1)), w, cx);
        assert_eq!(
            view.model.desk.mode,
            mihomo_backend::ProfileMode::ExtractNodes
        );
    })?;
    capture(handle, "ExtractNodes", cx)?;
    let escape = gpui::Keystroke::parse("escape")?;
    raw.update(cx, |_, w, cx| {
        assert!(w.dispatch_keystroke(escape, cx));
    })?;
    handle.update(cx, |view, w, cx| {
        assert!(!view.model.drawer());
        view.activate(Action::Desk(Task::Edit(1)), w, cx);
        assert_eq!(view.model.desk.mode, mihomo_backend::ProfileMode::Preserve);
    })?;
    capture(handle, "LocalMode", cx)?;
    handle.update(cx, |view, w, cx| {
        use crate::bridge::{CommandError, Event};
        for error in [
            CommandError::Failed("保存失败"),
            CommandError::Saved("已保存，未生效"),
        ] {
            view.model.pending = Some(Action::Desk(Task::Submit));
            view.event(Event::Done(Err(error)), w, cx);
            assert_eq!(view.model.notice, Some(error.message()));
            assert_eq!(
                view.model.drawer(),
                matches!(error, CommandError::Failed(_))
            );
        }
        view.model.notice = None;
        view.activate(Action::Navigate(Page::Pipeline), w, cx);
        view.activate(
            Action::Pipeline(crate::pipeline::Control::Toggle(
                crate::pipeline::Layer::Global,
            )),
            w,
            cx,
        );
    })?;
    capture(handle, "Override", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Pipeline(crate::pipeline::Control::Open(0)), w, cx);
    })?;
    capture(handle, "IndependentOverride", cx)?;
    handle.update(cx, |view, w, cx| {
        let original = view.model.snapshot.state;
        view.model.snapshot.state = crate::bridge::State::Stopped;
        view.activate(Action::Navigate(Page::Preferences), w, cx);
        view.activate(Action::ChooseProfile, w, cx);
        assert_eq!(view.model.page, Page::Profiles);
        view.model.snapshot.state = original;
    })?;
    Ok(())
}

pub(super) fn search_input(
    handle: WindowHandle<Clearway>,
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
            let desk = &view.model.desk;
            assert_eq!(desk.app_query, expected);
            if expected.is_empty() {
                assert_eq!(desk.apps.len(), 16);
            } else {
                assert_eq!(desk.apps, [7]);
            }
            assert_eq!(desk.exempt, 3);
        })?;
    }
    Ok(())
}
pub(super) fn providers(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    let raw = AnyWindowHandle::from(handle);
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Providers, w, cx);
        assert_eq!(view.model.snapshot.providers.proxies.items().len(), 2);
    })?;
    capture(handle, "ProxyProviders", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Probe, w, cx);
        assert!(matches!(view.model.overlay, Overlay::Probe));
        view.fields.probe_url.update(cx, |field, cx| {
            field.reset("https://example.org/generate_204".into(), cx);
        });
        view.fields
            .timeout
            .update(cx, |field, cx| field.reset("3500".into(), cx));
        w.blur(cx);
    })?;
    capture(handle, "ProbeSettings", cx)?;
    handle.update(cx, |view, w, cx| {
        view.fields
            .timeout
            .update(cx, |field, cx| field.reset("499".into(), cx));
        view.activate(Action::SaveProbe, w, cx);
        assert!(view.model.pending.is_none());
    })?;
    capture(handle, "ProbeInvalid", cx)?;
    raw.update(cx, |_, w, cx| {
        let inset = if w.viewport_size().height < px(640.) {
            44.
        } else {
            62.
        };
        click(
            w,
            cx,
            f32::from(w.viewport_size().width) - inset,
            crate::shell::TITLE_HEIGHT + inset,
        );
        w.draw(cx).clear(cx);
    })?;
    handle.update(cx, |view, _, cx| {
        assert!(!view.model.drawer());
        assert!(view.fields.probe(cx).is_ok_and(|p| p.is_empty()));
    })?;
    Ok(())
}

// Use GPUI's controllable clock and in-memory window. The preview bridge never
// dispatches to the service and completions are delivered explicitly.
fn with_fixture(
    check: impl FnOnce(WindowHandle<Clearway>, &mut VisualTestContext) -> Check,
) -> Check {
    with_app(gpui::TestAppContext::single(), None, check)
}

pub(super) fn with_app(
    app: gpui::TestAppContext,
    metrics: Option<tokio::sync::watch::Receiver<crate::bridge::Metrics>>,
    check: impl FnOnce(WindowHandle<Clearway>, &mut VisualTestContext) -> Check,
) -> Check {
    with_events(app, metrics, |handle, cx, _| check(handle, cx))
}

pub(super) fn with_events(
    mut app: gpui::TestAppContext,
    metrics: Option<tokio::sync::watch::Receiver<crate::bridge::Metrics>>,
    check: impl FnOnce(
        WindowHandle<Clearway>,
        &mut VisualTestContext,
        &mut tokio::sync::mpsc::UnboundedReceiver<crate::bridge::Event>,
    ) -> Check,
) -> Check {
    let (bridge, connection) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })?;
    let mut events = connection.events;
    let initial = events.blocking_recv().ok_or("missing preview state")?;
    app.update(crate::keyboard);
    let handle = app.open_window(size(px(760.), px(550.)), |w, cx| {
        Clearway::new(
            connection.client,
            metrics.unwrap_or(connection.metrics),
            crate::desktop::Resume::default(),
            true,
            w,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.update(|w, _| w.activate_window());
    cx.run_until_parked();
    handle.update(&mut cx, |view, w, cx| {
        view.event(initial, w, cx);
        view.model.system_motion = true;
        view.model.appearance.motion = true;
    })?;
    let result = check(handle, &mut cx, &mut events);
    cx.update(|w, _| w.remove_window());
    app.quit();
    bridge.shutdown()?;
    result
}

pub(super) fn draw_after(cx: &mut VisualTestContext, ms: u64) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
    cx.update(|w, cx| w.draw(cx).clear(cx));
    cx.run_until_parked();
}

#[test]
fn providers_escape_and_replacement_are_interruptible() -> Check {
    with_fixture(|handle, cx| {
        handle.update(cx, |view, w, cx| view.activate(Action::Providers, w, cx))?;
        draw_after(cx, 0);
        draw_after(cx, 32);
        let opening = cx
            .debug_bounds("drawer-panel")
            .ok_or("missing opening panel")?;
        assert_eq!(opening.size, size(px(480.), px(478.)));
        assert_eq!(opening.top(), px(60.));
        assert!(opening.right() > px(736.) && opening.right() < px(760.));
        cx.simulate_keystrokes("escape");
        handle.update(cx, |view, w, _| {
            assert!(!view.model.drawer() && view.model.blocks_page());
            assert!(!view.fields.viewer_focus.is_focused(w));
        })?;
        draw_after(cx, 0);
        assert_eq!(cx.debug_bounds("drawer-panel"), Some(opening));
        cx.update(|w, cx| click(w, cx, 85., 114.));
        handle.update(cx, |view, w, cx| {
            assert_eq!(view.model.page, Page::Overview);
            view.activate(Action::Providers, w, cx);
        })?;
        draw_after(cx, 0);
        assert_eq!(cx.debug_bounds("drawer-panel"), Some(opening));
        draw_after(cx, 250);
        cx.update(|w, cx| click(w, cx, 80., 180.));
        draw_after(cx, 0);
        draw_after(cx, 24);
        let closing = cx
            .debug_bounds("drawer-panel")
            .ok_or("missing closing panel")?;
        handle.update(cx, |view, w, cx| {
            assert!(!view.model.drawer());
            view.activate(Action::Inspect(Op::Dns), w, cx);
        })?;
        draw_after(cx, 0);
        assert_eq!(cx.debug_bounds("drawer-panel"), Some(closing));
        draw_after(cx, 250);
        let dns = cx
            .debug_bounds("drawer-panel")
            .ok_or("missing replacement")?;
        assert_eq!(dns.size.width, px(520.));
        assert_eq!(dns.right(), px(736.));
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Drawer(false), w, cx);
        })?;
        // A click on the old editor before repaint must not reacquire focus.
        cx.update(|w, cx| click(w, cx, 340., 136.));
        handle.update(cx, |view, w, cx| {
            assert!(!view.fields.domain.read(cx).focus.is_focused(w));
        })?;
        draw_after(cx, 0);
        draw_after(cx, 167);
        assert!(cx.debug_bounds("drawer-panel").is_none());
        Ok(())
    })
}

#[test]
fn notice_hover_pauses_and_replacement_owns_its_deadline() -> Check {
    use crate::bridge::Event;
    with_fixture(|handle, cx| {
        // Isolate the 8px notice rise from the separate drawer clearance glide.
        handle.update(cx, |view, w, cx| view.activate(Action::Probe, w, cx))?;
        draw_after(cx, 0);
        draw_after(cx, 250);
        handle.update(cx, |view, w, cx| {
            view.event(Event::Warning("first"), w, cx);
        })?;
        draw_after(cx, 0);
        assert_eq!(
            cx.debug_bounds("notice").ok_or("missing enter")?.bottom(),
            px(462.)
        );
        draw_after(cx, 167);
        let bubble = cx.debug_bounds("notice").ok_or("missing notice")?;
        assert_eq!(bubble.bottom(), px(454.));
        assert_eq!(bubble.right(), px(736.));
        draw_after(cx, 600);
        cx.update(|w, cx| w.simulate_mouse_move(bubble.center(), cx));
        draw_after(cx, 10_000);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.notice, Some("first"));
        })?;
        cx.update(|w, cx| w.simulate_mouse_move(point(px(30.), px(30.)), cx));
        draw_after(cx, 999);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.notice, Some("first"));
        })?;
        draw_after(cx, 1);
        handle.update(cx, |view, _, _| assert!(view.model.notice.is_none()))?;
        assert!(cx.debug_bounds("notice").is_some());
        draw_after(cx, 167);
        assert!(cx.debug_bounds("notice").is_none());
        handle.update(cx, |view, w, cx| {
            view.model.appearance.motion = false;
            view.event(Event::Warning("replacement"), w, cx);
        })?;
        draw_after(cx, 0);
        draw_after(cx, 1200);
        handle.update(cx, |view, w, cx| {
            view.event(Event::Warning("replacement"), w, cx);
        })?;
        draw_after(cx, 600);
        cx.deactivate_window();
        draw_after(cx, 5000);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.notice, Some("replacement"));
        })?;
        cx.update(|w, _| w.activate_window());
        draw_after(cx, 0);
        draw_after(cx, 999);
        assert!(cx.debug_bounds("notice").is_some());
        draw_after(cx, 1);
        assert!(cx.debug_bounds("notice").is_none());
        Ok(())
    })
}

#[test]
fn rapid_proxy_rejections_keep_the_same_notice_and_renew_its_lifetime() -> Check {
    use crate::bridge::{Metrics, State};
    let app = gpui::TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        gpui_platform::current_platform(false).text_system(),
    );
    let (_feed, metrics) = tokio::sync::watch::channel(Metrics::default());
    with_events(app, Some(metrics), |handle, cx, events| {
        let mut deliver = |cx: &mut VisualTestContext| -> Check {
            let event = events.blocking_recv().ok_or("missing preview reply")?;
            handle.update(cx, |view, w, cx| view.event(event, w, cx))?;
            Ok(())
        };
        cx.simulate_resize(size(px(1080.), px(710.)));
        cx.simulate_accessibility_activation();
        handle.update(cx, |view, w, cx| view.activate(Action::Stop, w, cx))?;
        deliver(cx)?;
        deliver(cx)?;
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.snapshot.state, State::Stopped);
        })?;
        // Let the stop confirmation enter and leave before the first real click.
        for ms in [0, 167, 1600, 167] {
            draw_after(cx, ms);
        }
        assert!(cx.debug_bounds("notice").is_none());
        let proxy = cx
            .debug_bounds("proxy-switch")
            .ok_or("missing proxy switch")?
            .center();
        let click_proxy = |cx: &mut VisualTestContext| -> Check {
            cx.update(|w, cx| click(w, cx, proxy.x.into(), proxy.y.into()));
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.pending, Some(Action::Toggle(Setting::Proxy)));
            })?;
            Ok(())
        };
        click_proxy(cx)?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("notice").is_none());
        deliver(cx)?;
        deliver(cx)?;
        draw_after(cx, 0);
        let width = cx
            .debug_bounds("notice")
            .ok_or("missing rejection")?
            .size
            .width;
        let check_frame = |cx: &mut VisualTestContext, ms| -> Check {
            draw_after(cx, ms);
            assert_eq!(
                cx.debug_bounds("notice")
                    .ok_or("notice vanished")?
                    .size
                    .width,
                width
            );
            handle.update(cx, |view, w, _| {
                assert_eq!(view.model.notice, Some("请先启动内核"));
                assert!(
                    w.debug_a11y_tree_json()
                        .is_some_and(|tree| tree.contains("请先启动内核"))
                );
            })?;
            Ok(())
        };
        check_frame(cx, 167)?;
        check_frame(cx, 1590)?;
        click_proxy(cx)?;
        check_frame(cx, 0)?;
        check_frame(cx, 16)?; // Cross the previous dismissal deadline while pending.
        click_proxy(cx)?;
        check_frame(cx, 0)?;
        deliver(cx)?; // The snapshot precedes Done and must not release the command.
        check_frame(cx, 16)?;
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.pending, Some(Action::Toggle(Setting::Proxy)));
        })?;
        deliver(cx)?;
        check_frame(cx, 0)?;
        handle.update(cx, |view, _, _| assert!(view.model.pending.is_none()))?;
        check_frame(cx, 150)?;
        check_frame(cx, 1449)?;
        draw_after(cx, 1);
        handle.update(cx, |view, _, _| assert!(view.model.notice.is_none()))?;
        draw_after(cx, 167);
        assert!(cx.debug_bounds("notice").is_none());
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
            assert_eq!(w.simulate_next_frame(cx), 0);
        });
        Ok(())
    })
}

#[test]
fn slow_command_shows_progress_only_for_its_own_deadline_and_reports_other_actions() -> Check {
    use crate::bridge::Event;
    with_fixture(|handle, cx| {
        cx.simulate_resize(size(px(1080.), px(710.)));
        handle.update(cx, |view, w, cx| view.activate(Action::Stop, w, cx))?;
        draw_after(cx, 100);
        assert!(cx.debug_bounds("notice").is_none());
        handle.update(cx, |view, w, cx| {
            view.event(Event::Done(Err("retry".into())), w, cx);
            view.activate(Action::Stop, w, cx);
        })?;
        for ms in [50, 99] {
            draw_after(cx, ms);
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.notice, Some("retry"));
            })?;
        }
        // A duplicate at 149 ms must not postpone the original wakeup.
        handle.update(cx, |view, w, cx| view.activate(Action::Stop, w, cx))?;
        draw_after(cx, 1);
        assert!(cx.debug_bounds("notice").is_some());
        handle.update(cx, |view, w, cx| {
            assert_eq!(view.model.notice, Some("正在停止内核…"));
            view.activate(Action::Stop, w, cx);
            assert_eq!(view.model.notice, Some("正在停止内核…"));
        })?;
        draw_after(cx, 167);
        let proxy = cx
            .debug_bounds("proxy-switch")
            .ok_or("missing proxy switch")?
            .center();
        cx.update(|w, cx| click(w, cx, proxy.x.into(), proxy.y.into()));
        draw_after(cx, 0);
        handle.update(cx, |view, w, cx| {
            assert_eq!(view.model.notice, Some("请稍候，上一项操作仍在进行"));
            assert_eq!(view.model.pending, Some(Action::Stop));
            view.event(Event::Done(Ok("stopped")), w, cx);
            assert_eq!(view.model.notice, Some("stopped"));
        })?;
        Ok(())
    })
}

#[test]
fn endpoint_copy_is_independent_of_progress_and_does_not_float() -> Check {
    use crate::motion::Countdown;
    with_fixture(|handle, cx| {
        handle.update(cx, |view, w, cx| {
            view.model.appearance.motion = false;
            view.model.snapshot.port = Some(7890);
            view.activate(Action::Endpoint, w, cx);
            assert!(view.model.notice.is_none());
            assert_ne!(view.model.copy, Countdown::Off);
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("notice").is_none());
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Hero, w, cx);
            assert!(view.model.pending.is_some());
            assert!(view.model.notice.is_none());
        })?;
        draw_after(cx, 150);
        handle.update(cx, |view, w, cx| {
            assert_eq!(view.model.notice, Some("正在应用更改…"));
            view.activate(Action::Endpoint, w, cx);
            assert_eq!(view.model.notice, Some("正在应用更改…"));
        })?;
        draw_after(cx, 0);
        assert_eq!(
            cx.debug_bounds("notice")
                .ok_or("missing progress toast")?
                .bottom(),
            px(526.)
        );
        draw_after(cx, 5000);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.copy, Countdown::Off);
            assert_eq!(view.model.notice, Some("正在应用更改…"));
        })?;
        Ok(())
    })
}

#[test]
fn segment_cjk_weights_share_a_directwrite_baseline() -> Check {
    use gpui::{FontWeight, TextRun, TextSystem, WindowTextSystem};
    use std::{borrow::Cow, sync::Arc};

    // Use just the native shaper. No app window, renderer, global font
    // registration or change to the font cache of other test contexts.
    let platform = gpui_platform::current_platform(false);
    let system = Arc::new(TextSystem::new(platform.text_system()));
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fonts");
    let paths = ["MiSans-Medium.ttf", "MiSans-Semibold.ttf"].map(|file| dir.join(file));
    let mut families = vec![
        (
            "Segoe UI Variable Text",
            FontWeight::NORMAL,
            FontWeight::SEMIBOLD,
        ),
        (
            "Microsoft YaHei UI",
            FontWeight::NORMAL,
            FontWeight::SEMIBOLD,
        ),
    ];
    if paths.iter().all(|p| p.is_file()) {
        let [medium, strong] = paths;
        system.add_fonts(vec![
            Cow::Owned(std::fs::read(medium)?),
            Cow::Owned(std::fs::read(strong)?),
        ])?;
        families.push(("MiSans", FontWeight(380.), FontWeight(520.)));
    }
    let text_system = WindowTextSystem::new(system);
    for (family, medium, strong) in families {
        for &text in Strip::ImportSource
            .options()
            .0
            .iter()
            .chain(Strip::ConnectionView.options().0)
        {
            let baseline = |weight| {
                let mut font = gpui::font(family);
                font.weight = weight;
                let run = TextRun {
                    len: text.len(),
                    font,
                    color: gpui::black(),
                    underline: None,
                    background_color: None,
                    strikethrough: None,
                };
                let line = text_system.shape_line(text.into(), px(14.), &[run], None);
                assert!(!line.runs.is_empty());
                // GPUI centers the 20px line inside 32px, then distributes leading.
                px(6.) + (px(20.) - line.ascent - line.descent) / 2. + line.ascent
            };
            let (a, b) = (baseline(medium), baseline(strong));
            assert_eq!(a, b, "{family} {text}");
        }
    }
    Ok(())
}

#[test]
fn reduced_segments_and_scrim_paint_at_rest_without_callbacks() -> Check {
    use crate::theme::{Palette, SMOKE};
    use gpui::WindowAppearance;
    with_fixture(|handle, cx| {
        handle.update(cx, |view, w, cx| {
            view.model.appearance.motion = false;
            cx.set_reduce_motion(true);
            // Flush callbacks queued by the fixture's animated initial snapshot
            // before opening the first drawer, just like the hidden fixture.
            w.simulate_next_frame(cx);
            view.activate(Action::Desk(Task::Import), w, cx);
        })?;
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            let palette = Palette::for_appearance(appearance);
            for index in 0..2 {
                handle.update(cx, |view, w, cx| {
                    view.activate(Action::Desk(Task::Strip(Strip::ImportSource, index)), w, cx);
                })?;
                draw_after(cx, 0);
                cx.update(|w, cx| -> Check {
                    let scale = w.scale_factor();
                    let quads = w.painted_quads();
                    let track = quads
                        .iter()
                        .find(|q| {
                            q.bounds.size == size(px(184.), px(32.)).scale(scale)
                                && q.corner_radii.top_left == px(6.).scale(scale)
                                && q.background.as_solid() == Some(palette.segment_track.into())
                        })
                        .ok_or("missing segment track")?;
                    // GPUI paints fill and outline separately, and may split
                    // a rounded quad into several masked edge strips.
                    assert!(quads.iter().any(|q| q.bounds == track.bounds
                        && q.border_widths.top == px(1.).scale(scale)
                        && q.border_color == palette.stroke.into()));
                    let pill = quads
                        .iter()
                        .find(|q| {
                            q.bounds.size == size(px(88.), px(28.)).scale(scale)
                                && q.corner_radii.top_left == px(4.).scale(scale)
                                && q.background.as_solid() == Some(palette.segment_pill.into())
                        })
                        .ok_or("missing selected segment")?;
                    let offset = if index == 0 { 2. } else { 94. };
                    assert_eq!(
                        pill.bounds.origin - track.bounds.origin,
                        point(px(offset), px(2.)).scale(scale)
                    );
                    assert_eq!(
                        quads
                            .iter()
                            .filter(|q| {
                                q.bounds.size == w.viewport_size().scale(scale)
                                    && q.background.as_solid() == Some(gpui::rgba(SMOKE).into())
                            })
                            .count(),
                        1
                    );
                    assert_eq!(w.simulate_next_frame(cx), 0);
                    Ok(())
                })?;
            }
        }
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Drawer(false), w, cx);
            assert!(!view.model.blocks_page());
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("drawer-panel").is_none());
        cx.update(|w, cx| assert_eq!(w.simulate_next_frame(cx), 0));
        Ok(())
    })
}

#[test]
fn toast_clearance_tracks_drawer_presence_in_both_directions() -> Check {
    with_fixture(|handle, cx| {
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Probe, w, cx);
            view.event(crate::bridge::Event::Warning("message"), w, cx);
        })?;
        draw_after(cx, 0);
        assert_eq!(
            cx.debug_bounds("notice").ok_or("missing enter")?.bottom(),
            px(534.)
        );
        draw_after(cx, 250);
        assert_eq!(
            cx.debug_bounds("notice").ok_or("missing notice")?.bottom(),
            px(454.)
        );
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Drawer(false), w, cx);
        })?;
        let mut last = px(453.);
        for ms in [0, 21, 40, 106] {
            draw_after(cx, ms);
            let t = handle.update(cx, |view, _, _| view.model.drawer_motion.presence.value)?;
            let bottom = cx.debug_bounds("notice").ok_or("notice vanished")?.bottom();
            assert!((bottom - px(526. - 72. * t)).abs() <= px(0.5));
            assert!(bottom > last);
            last = bottom;
        }
        assert_eq!(last, px(526.));
        Ok(())
    })
}

#[test]
fn remote_edit_form_fits_without_clipping_cert_hint_at_710() -> Check {
    with_fixture(|handle, cx| {
        cx.simulate_resize(size(px(1080.), px(710.)));
        handle.update(cx, |view, w, cx| {
            let remote = view
                .model
                .snapshot
                .library
                .iter()
                .position(|profile| profile.remote.is_some())
                .ok_or("missing remote fixture profile")?;
            view.activate(Action::Desk(Task::Edit(remote)), w, cx);
            Ok::<_, &'static str>(())
        })??;
        draw_after(cx, 250);
        let viewport = cx
            .debug_bounds("import-form-viewport")
            .ok_or("missing import-form-viewport")?;
        let hint = cx
            .debug_bounds("edit-cert-hint")
            .ok_or("missing edit-cert-hint")?;
        assert!(
            hint.bottom() <= viewport.bottom(),
            "cert hint bottom {:?} overflows viewport bottom {:?}",
            hint.bottom(),
            viewport.bottom()
        );
        Ok(())
    })
}
