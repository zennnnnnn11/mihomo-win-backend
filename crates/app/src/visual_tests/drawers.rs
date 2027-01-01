use super::*;
use crate::{
    diagnostics::{Load, Operation as Op, Source},
    model::Overlay,
};

type Check = Result<(), Box<dyn std::error::Error>>;

async fn read(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
    let task = handle
        .update(cx, |view, _, _| view.read_task.take())?
        .ok_or("no pending drawer read")?;
    task.await;
    Ok(())
}

pub(super) async fn viewer(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
    for (op, frame) in [
        (Op::View(2), "ConfigExtracted"),
        (Op::View(0), "ConfigEffective"),
        (Op::Source(Source::Raw), "ConfigRaw"),
    ] {
        handle.update(cx, |view, w, cx| view.activate(Action::Inspect(op), w, cx))?;
        read(handle, cx).await?;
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

pub(super) async fn dns(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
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

fn review_links(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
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

fn review_profile_failures(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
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

fn review_edit_url(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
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
    handle: WindowHandle<Meridian>,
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
        view.activate(Action::Desk(Task::Strip(Strip::Tab, 1)), w, cx);
        assert_eq!(view.model.desk.tab, 1);
    })?;
    capture(handle, "Override", cx)?;
    handle.update(cx, |view, w, cx| {
        let original = view.model.snapshot.state;
        view.model.snapshot.state = crate::bridge::State::Stopped;
        view.activate(Action::Navigate(Page::Preferences), w, cx);
        view.activate(Action::Navigate(Page::Profiles), w, cx);
        assert_eq!(view.model.desk.tab, 1);
        view.activate(Action::Navigate(Page::Overview), w, cx);
        view.activate(Action::ChooseProfile, w, cx);
        assert_eq!(view.model.desk.tab, 0);
        view.model.snapshot.state = original;
    })?;
    Ok(())
}

pub(super) fn search_input(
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
pub(super) fn providers(handle: WindowHandle<Meridian>, cx: &mut AsyncApp) -> Check {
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
