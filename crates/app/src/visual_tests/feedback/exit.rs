use super::*;
use crate::{
    bridge::{Catalogues, Event, State},
    model::Exit,
};
use gpui::WindowVisibility;
use mihomo_backend::{ExitIp, config::RoutingMode};
use std::sync::Arc;

const IP: &str = "203.0.113.42";

fn tap(cx: &mut VisualTestContext, selector: &'static str) -> Check {
    let center = bounds(cx, selector)?.center();
    cx.update(|w, cx| click(w, cx, f32::from(center.x), f32::from(center.y)));
    Ok(())
}

fn check(handle: Handle, cx: &mut VisualTestContext, selector: &'static str) -> Check {
    tap(cx, selector)?;
    wait_for_exit(handle, cx)
}

type ExitReply = tokio::sync::oneshot::Sender<Result<ExitIp, &'static str>>;

fn automatic(
    check: impl FnOnce(Handle, &mut VisualTestContext, &mut dyn FnMut() -> Option<ExitReply>) -> Check,
) -> Check {
    let (_feed, metrics) = tokio::sync::watch::channel(Metrics::default());
    with_app(TestAppContext::single(), Some(metrics), |handle, cx| {
        let mut next = handle.update(cx, |view, _, _| {
            view.model.appearance.motion = false;
            view.client.capture_exit_checks()
        })?;
        draw_after(cx, 0);
        check(handle, cx, &mut next)
    })
}

pub(super) fn address() -> ExitIp {
    ExitIp {
        ip: [198, 51, 100, 24].into(),
        country: Some("JP".into()),
        source: "Cloudflare Trace",
        elapsed_ms: 64,
    }
}

fn observe(handle: Handle, cx: &mut VisualTestContext) -> Check {
    handle.update(cx, |view, w, cx| {
        let snapshot = view.model.snapshot.clone();
        view.event(Event::Snapshot(Box::new(snapshot)), w, cx);
    })?;
    Ok(())
}

fn select_node(handle: Handle, cx: &mut VisualTestContext, index: usize) -> Check {
    handle.update(cx, |view, w, cx| {
        let s = &view.model.snapshot;
        let mut nodes = s.nodes.clone();
        let group = &mut Arc::make_mut(&mut nodes).groups[0];
        group.selected = Some(group.members[index].clone());
        let data = Catalogues {
            nodes,
            rules: s.rules.clone(),
            providers: s.providers.clone(),
        };
        view.event(Event::Catalogues(data), w, cx);
    })?;
    Ok(())
}

fn navigate(handle: Handle, cx: &mut VisualTestContext, page: Page) -> Check {
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Navigate(page), w, cx);
    })?;
    draw_after(cx, 0);
    Ok(())
}

#[test]
fn automatic_exit_waits_350_ms_and_observations_do_not_postpone_it() -> Check {
    automatic(|handle, cx, next| {
        draw_after(cx, 349);
        observe(handle, cx)?;
        assert!(next().is_none());
        handle.update(cx, |view, _, _| assert_eq!(view.model.exit, Exit::Idle))?;
        draw_after(cx, 1);
        let reply = next().ok_or("missing auto check at 350 ms")?;
        handle.update(cx, |view, _, _| assert_eq!(view.model.exit, Exit::Loading))?;
        assert!(reply.send(Ok(address())).is_ok());
        draw_after(cx, 0);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.exit, Exit::Ready(address()));
        })?;
        observe(handle, cx)?;
        draw_after(cx, 1000);
        assert!(next().is_none());
        Ok(())
    })
}

#[test]
fn rapid_route_changes_coalesce_after_the_last_selection_and_command_completion() -> Check {
    automatic(|handle, cx, next| {
        for member in [0, 1, 2] {
            draw_after(cx, 300);
            select_node(handle, cx, member)?;
        }
        draw_after(cx, 349);
        assert!(next().is_none());
        draw_after(cx, 1);
        let first = next().ok_or("missing settled selection check")?;
        assert!(!first.is_closed() && next().is_none());

        handle.update(cx, |view, w, cx| {
            view.activate(Action::Reload, w, cx);
            assert_eq!(view.model.pending, Some(Action::Reload));
        })?;
        observe(handle, cx)?;
        draw_after(cx, 600);
        assert!(first.is_closed() && next().is_none());
        handle.update(cx, |view, w, cx| {
            view.event(Event::Done(Ok("已重载")), w, cx);
        })?;
        draw_after(cx, 349);
        assert!(next().is_none());
        draw_after(cx, 1);
        assert!(next().is_some() && next().is_none());
        Ok(())
    })
}

#[test]
fn auto_checks_stop_outside_visible_overview_and_resume_with_a_full_delay() -> Check {
    automatic(|handle, cx, next| {
        draw_after(cx, 300);
        cx.simulate_visibility_change(WindowVisibility::Hidden);
        observe(handle, cx)?;
        draw_after(cx, 700);
        assert!(next().is_none());
        cx.simulate_visibility_change(WindowVisibility::Visible);
        draw_after(cx, 349);
        assert!(next().is_none());
        navigate(handle, cx, Page::Proxies)?;
        select_node(handle, cx, 0)?;
        draw_after(cx, 700);
        assert!(next().is_none());
        navigate(handle, cx, Page::Overview)?;
        draw_after(cx, 349);
        assert!(next().is_none());
        draw_after(cx, 1);
        let reply = next().ok_or("missing probe after Overview re-entry")?;
        navigate(handle, cx, Page::Proxies)?;
        assert!(reply.is_closed());
        navigate(handle, cx, Page::Overview)?;
        draw_after(cx, 700);
        assert!(next().is_none());
        select_node(handle, cx, 1)?;
        cx.simulate_visibility_change(WindowVisibility::Hidden);
        draw_after(cx, 700);
        cx.simulate_visibility_change(WindowVisibility::Visible);
        draw_after(cx, 349);
        assert!(next().is_none());
        draw_after(cx, 1);
        assert!(next().is_some());
        Ok(())
    })
}

#[test]
fn only_manual_failures_report_and_only_a_new_route_rearms_auto_check() -> Check {
    automatic(|handle, cx, next| {
        for manual in [false, true] {
            if manual {
                tap(cx, "overview-exit")?;
            } else {
                draw_after(cx, 350);
            }
            let reply = next().ok_or("missing probe")?;
            assert!(reply.send(Err("出口检测超时")).is_ok());
            draw_after(cx, 0);
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.exit, Exit::Idle);
                assert_eq!(view.model.notice, manual.then_some("出口检测超时"));
            })?;
            observe(handle, cx)?;
            cx.deactivate_window();
            cx.update(|w, _| w.activate_window());
            navigate(handle, cx, Page::Proxies)?;
            navigate(handle, cx, Page::Overview)?;
            draw_after(cx, 900);
            assert!(next().is_none());
        }
        select_node(handle, cx, 0)?;
        draw_after(cx, 350);
        let auto = next().ok_or("node change did not rearm")?;
        assert!(auto.send(Err("出口检测超时")).is_ok());
        draw_after(cx, 0);
        handle.update(cx, |view, w, cx| {
            let mut s = view.model.snapshot.clone();
            s.settings.runtime.mode = RoutingMode::Global;
            view.event(Event::Snapshot(Box::new(s)), w, cx);
        })?;
        draw_after(cx, 349);
        assert!(next().is_none());
        draw_after(cx, 1);
        assert!(next().is_some() && next().is_none());
        Ok(())
    })
}

#[test]
fn manual_check_preempts_debounce_and_refresh_has_no_delay() -> Check {
    automatic(|_handle, cx, next| {
        draw_after(cx, 200);
        for selector in ["overview-exit", "overview-exit-refresh"] {
            tap(cx, selector)?;
            let reply = next().ok_or("manual check should be immediate")?;
            assert!(reply.send(Ok(address())).is_ok());
            draw_after(cx, 0);
        }
        draw_after(cx, 1000);
        assert!(next().is_none());
        Ok(())
    })
}

fn wait_for_exit(handle: Handle, cx: &mut VisualTestContext) -> Check {
    handle.update(cx, |view, _, _| {
        assert_eq!(view.model.exit, Exit::Loading);
        assert!(view.exit_task.is_some() && view.model.pending.is_none());
    })?;
    // The preview bridge runs on Tokio, while the GPUI clock is simulated.
    for _ in 0..500 {
        cx.run_until_parked();
        if handle.update(cx, |view, _, _| view.exit_task.is_none())? {
            handle.update(cx, |view, _, _| {
                assert!(matches!(&view.model.exit, Exit::Ready(exit) if exit.ip.to_string() == IP));
                assert!(!view.model.drawer());
            })?;
            draw_after(cx, 0);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    Err("preview exit check timed out".into())
}

#[test]
fn loading_is_inert_and_independent_of_drawer_reads_and_latency_updates() -> Check {
    use crate::diagnostics::Operation;
    overview_fixture(|handle, cx| {
        tap(cx, "overview-exit")?;
        let tree = cx
            .update(|w, cx| {
                w.draw(cx).clear(cx);
                w.debug_a11y_tree_json()
            })
            .ok_or("no loading label")?;
        assert!(tree.contains("检测中…"));
        aligned(cx, false)?;
        tap(cx, "overview-exit")?;
        handle.update(cx, |view, w, cx| {
            view.activate(Action::Inspect(Operation::View(0)), w, cx);
            assert!(view.read_task.is_some() && view.exit_task.is_some());
            view.activate(Action::Drawer(false), w, cx);
            assert!(view.read_task.is_none());
            assert_eq!(view.model.notice, None);
        })?;
        wait_for_exit(handle, cx)?;
        handle.update(cx, |view, w, cx| {
            let mut s = view.model.snapshot.clone();
            let nodes = Arc::make_mut(&mut s.nodes);
            nodes.delay(&nodes.groups[0].members[3].clone(), None);
            view.event(Event::Snapshot(Box::new(s)), w, cx);
            assert!(matches!(view.model.exit, Exit::Ready(_)));
        })?;
        Ok(())
    })
}

fn aligned(
    cx: &mut VisualTestContext,
    ready: bool,
) -> Result<Bounds<Pixels>, Box<dyn std::error::Error>> {
    let hero = bounds(cx, "overview-hero")?;
    let emblem = bounds(cx, "overview-emblem")?;
    let pill = bounds(cx, "overview-exit")?;
    let stop = bounds(cx, "core-停止内核")?;
    let reload = bounds(cx, "core-重载配置")?;
    assert_eq!(pill.left(), hero.left() + px(20.));
    assert_eq!(pill.left(), emblem.left());
    assert!(pill.top() > emblem.bottom());
    assert_eq!(pill.size.height, px(28.));
    assert_eq!(stop.size.height, px(32.));
    assert_eq!(pill.center().y, stop.center().y);
    assert_eq!(stop.center().y, reload.center().y);
    assert_eq!(reload.right(), hero.right() - px(20.));
    let end = if ready {
        let refresh = bounds(cx, "overview-exit-refresh")?;
        assert_eq!(refresh.size, size(px(28.), px(28.)));
        assert_eq!(refresh.left(), pill.right() + px(4.));
        assert_eq!(refresh.center().y, pill.center().y);
        refresh.right()
    } else {
        assert!(cx.debug_bounds("overview-exit-refresh").is_none());
        pill.right()
    };
    assert!(end + px(12.) <= stop.left(), "{end:?} vs {stop:?}");
    Ok(stop)
}

#[test]
fn exit_controls_align_and_copy_the_full_address_independently_of_refresh() -> Check {
    for (width, height) in [(760., 550.), (920., 710.), (1080., 710.)] {
        overview_fixture(|handle, cx| {
            resize(cx, width, height);
            let stop = aligned(cx, false)?;
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.exit, Exit::Idle);
                assert!(view.exit_task.is_none());
            })?;
            check(handle, cx, "overview-exit")?;
            assert_eq!(aligned(cx, true)?, stop);
            for address in [IP, EXIT_IPV6] {
                if address == EXIT_IPV6 {
                    let ip = address.parse()?;
                    handle.update(cx, |view, _, _| {
                        if let Exit::Ready(exit) = &mut view.model.exit {
                            exit.ip = ip;
                        }
                    })?;
                    draw_after(cx, 0);
                    assert_eq!(aligned(cx, true)?, stop);
                }
                let tree = cx
                    .update(|w, _| w.debug_a11y_tree_json())
                    .ok_or("no exit labels")?;
                for text in [address, "瑞士", "Cloudflare Trace", "86 ms", "重新检测出口"] {
                    assert!(tree.contains(text), "missing {text}");
                }
                tap(cx, "overview-exit")?;
                handle.update(cx, |view, _, cx| {
                    let copied = cx.read_from_clipboard().and_then(|item| item.text());
                    assert_eq!(copied.as_deref(), Some(address));
                    assert_eq!(view.model.toast(), Some("已复制出口 IP"));
                    assert!(view.exit_task.is_none());
                })?;
            }
            check(handle, cx, "overview-exit-refresh")?;
            assert_eq!(aligned(cx, true)?, stop);
            cx.update(|_, cx| {
                let copied = cx.read_from_clipboard().and_then(|item| item.text());
                assert_eq!(copied.as_deref(), Some(EXIT_IPV6));
            });
            Ok(())
        })?;
    }
    Ok(())
}

fn changes(original: &crate::bridge::Snapshot) -> [Event; 5] {
    use mihomo_backend::lifecycle::{AppliedConfig, LiveRuntime};
    let mut saved = original.clone();
    saved.settings.runtime.mode = RoutingMode::Direct;
    let mut applied = original.clone();
    applied.applied = Some(AppliedConfig {
        digest: mihomo_backend::update::Sha256Digest([1; 32]),
        runtime: LiveRuntime {
            mode: RoutingMode::Global,
            mixed_port: original.settings.runtime.mixed_port,
            tun_enabled: false,
        },
    });
    let mut profile = original.clone();
    profile.settings.active_profile = Some(profile.library[1].name.clone());
    let mut nodes = original.nodes.clone();
    let group = &mut Arc::make_mut(&mut nodes).groups[0];
    group.selected = Some(group.members[0].clone());
    let mut stopped = original.clone();
    stopped.state = State::Stopped;
    [
        Event::Snapshot(Box::new(saved)),
        Event::Snapshot(Box::new(applied)),
        Event::Snapshot(Box::new(profile)),
        Event::Catalogues(Catalogues {
            nodes,
            rules: original.rules.clone(),
            providers: original.providers.clone(),
        }),
        Event::Snapshot(Box::new(stopped)),
    ]
}

#[test]
fn context_changes_discard_both_ready_and_in_flight_exits() -> Check {
    overview_fixture(|handle, cx| {
        let original = handle.update(cx, |view, _, _| view.model.snapshot.clone())?;
        for in_flight in [false, true] {
            for event in changes(&original) {
                if !in_flight {
                    check(handle, cx, "overview-exit")?;
                }
                let stopped = handle.update(cx, |view, w, cx| {
                    if in_flight {
                        view.activate(Action::CheckExit, w, cx);
                        assert_eq!(view.model.exit, Exit::Loading);
                    }
                    view.event(event, w, cx);
                    assert_eq!(view.model.exit, Exit::Idle);
                    assert!(view.exit_task.is_none());
                    view.model.snapshot.state == State::Stopped
                })?;
                draw_after(cx, 0);
                assert_eq!(cx.debug_bounds("overview-exit").is_none(), stopped);
                assert!(cx.debug_bounds("overview-exit-refresh").is_none());
                handle.update(cx, |view, w, cx| {
                    assert_eq!(view.model.exit, Exit::Idle);
                    view.event(Event::Snapshot(Box::new(original.clone())), w, cx);
                })?;
                draw_after(cx, 0);
            }
        }
        Ok(())
    })
}
