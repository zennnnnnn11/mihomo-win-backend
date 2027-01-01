//! Real GPUI input and prepaint, with a deterministic feed and a simulated clock.
use super::{
    drawers::{draw_after, with_app},
    *,
};
use crate::{
    bridge::{FlowRate, Metrics, Stream},
    model::{Key, Overlay, RowTarget},
    monitor::{ConnectionDetail, Control},
    theme::Palette,
};
use gpui::{Bounds, Modifiers, MouseButton, Pixels, TestAppContext, WindowAppearance};

type Check = Result<(), Box<dyn std::error::Error>>;
type Handle = WindowHandle<Meridian>;

fn fixture(page: Page, check: impl FnOnce(Handle, &mut VisualTestContext) -> Check) -> Check {
    let (_feed, metrics) = tokio::sync::watch::channel(Metrics::default());
    with_app(TestAppContext::single(), Some(metrics), |handle, cx| {
        handle.update(cx, |view, _, cx| {
            view.model.page = page;
            view.model.samples(Metrics::fixture(Stream::Connections));
            cx.set_reduce_motion(false);
        })?;
        draw_after(cx, 0);
        // Let the startup symbol finish both its connecting and running transitions.
        draw_after(cx, 1500);
        check(handle, cx)
    })
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Result<Bounds<Pixels>, String> {
    cx.debug_bounds(selector)
        .ok_or_else(|| format!("missing {selector}"))
}

fn first_flow(
    handle: Handle,
    cx: &mut VisualTestContext,
) -> gpui::Result<mihomo_backend::controller::ConnectionId> {
    handle.update(cx, |view, _, _| {
        let m = &view.model;
        m.metrics.active()[m.desk.monitor.connections[0]].id
    })
}

fn press(cx: &mut VisualTestContext, b: Bounds<Pixels>) {
    cx.simulate_mouse_move(b.center(), None, Modifiers::default());
    draw_after(cx, 100);
    cx.simulate_mouse_down(b.center(), MouseButton::Left, Modifiers::default());
    draw_after(cx, 100);
}

#[test]
fn connection_hover_rests_and_press_cancels_on_leave_and_outside_release() -> Check {
    fixture(Page::Activity, |handle, cx| {
        let target = RowTarget::Details(first_flow(handle, cx)?);
        let hover = Key::RowHover(target);
        let down = Key::RowPress(target);
        let row = bounds(cx, "connection-row-0")?;
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        draw_after(cx, 16);
        handle.update(cx, |view, _, _| {
            let t = view.model.value(hover);
            assert!(t > 0. && t < 1., "hover {t}");
        })?;
        draw_after(cx, 100);
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
            assert_eq!(w.simulate_next_frame(cx), 0);
        });
        let outside = point(px(16.), px(16.));
        for leave in [false, true] {
            press(cx, row);
            handle.update(cx, |view, _, _| {
                assert!((view.model.value(hover) - 1.).abs() < f32::EPSILON);
                assert!((view.model.value(down) - 1.).abs() < f32::EPSILON);
            })?;
            if leave {
                cx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
                draw_after(cx, 100);
                handle.update(cx, |view, _, _| assert!(!view.model.has_feedback(down)))?;
            }
            cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
            draw_after(cx, 100);
            handle.update(cx, |view, _, _| {
                assert!(!view.model.has_feedback(down));
                assert!(!view.model.drawer());
            })?;
        }
        Ok(())
    })
}

#[test]
fn prepaint_sweeps_pressed_connection_after_scroll() -> Check {
    fixture(Page::Activity, |handle, cx| {
        let target = RowTarget::Details(first_flow(handle, cx)?);
        let row = bounds(cx, "connection-row-0")?;
        press(cx, row);
        handle.update(cx, |view, _, _| {
            assert!(view.model.has_feedback(Key::RowHover(target)));
            assert!(view.model.has_feedback(Key::RowPress(target)));
            view.scroll
                .connections
                .handle()
                .set_offset(point(px(0.), px(-384.)));
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("connection-row-0").is_none());
        handle.update(cx, |view, _, _| {
            assert!(!view.model.has_feedback(Key::RowHover(target)));
            assert!(!view.model.has_feedback(Key::RowPress(target)));
        })?;
        cx.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::default());
        handle.update(cx, |view, _, _| assert!(!view.model.drawer()))?;
        Ok(())
    })
}

fn logs(handle: Handle, cx: &mut VisualTestContext) -> Check {
    handle.update(cx, |view, _, _| {
        view.model.strip(Strip::Activity, 1);
        view.model.samples(Metrics::fixture(Stream::Logs(
            view.model.desk.monitor.level,
        )));
    })?;
    draw_after(cx, 0);
    Ok(())
}

#[test]
fn filtering_logs_drops_the_old_sequence_at_prepaint() -> Check {
    fixture(Page::Activity, |handle, cx| {
        logs(handle, cx)?;
        let row = bounds(cx, "log-row-0")?;
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        draw_after(cx, 100);
        let hover = handle.update(cx, |view, _, _| {
            let m = &mut view.model;
            let seq = m
                .metrics
                .log_sequence
                .wrapping_sub((m.metrics.logs.len() - m.desk.monitor.logs[0]) as u64);
            let key = Key::RowHover(RowTarget::Log(seq));
            assert!(m.has_feedback(key));
            m.desk.monitor.log_query = "no-such-fixture-log".into();
            m.desk.monitor.filter_logs(&m.metrics);
            key
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("log-row-0").is_none());
        handle.update(cx, |view, _, _| assert!(!view.model.has_feedback(hover)))?;
        Ok(())
    })
}

#[test]
fn removing_a_pressed_flow_does_not_transfer_its_press_to_the_replacement() -> Check {
    fixture(Page::Activity, |handle, cx| {
        let id = first_flow(handle, cx)?;
        let target = RowTarget::Details(id);
        let row = bounds(cx, "connection-row-0")?;
        press(cx, row);
        handle.update(cx, |view, _, _| {
            let mut data = view.model.metrics.clone();
            if let Some(flows) = &mut data.flows {
                std::sync::Arc::make_mut(flows)
                    .connections
                    .retain(|flow| flow.id != id);
            }
            view.model.samples(data);
        })?;
        draw_after(cx, 0);
        let replacement = first_flow(handle, cx)?;
        assert_ne!(id, replacement);
        handle.update(cx, |view, _, _| {
            let m = &view.model;
            assert!(!m.has_feedback(Key::RowHover(target)));
            assert!(!m.has_feedback(Key::RowPress(target)));
            assert!(!m.has_feedback(Key::RowPress(RowTarget::Details(replacement))));
        })?;
        cx.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::default());
        handle.update(cx, |view, _, _| assert!(!view.model.drawer()))?;
        Ok(())
    })
}

#[test]
fn disconnect_is_an_independent_compact_target() -> Check {
    fixture(Page::Activity, |handle, cx| {
        let id = first_flow(handle, cx)?;
        let close = bounds(cx, "disconnect-0")?;
        assert_eq!(close.size, size(px(28.), px(28.)));
        press(cx, close);
        handle.update(cx, |view, _, _| {
            assert!(
                view.model
                    .has_feedback(Key::RowPress(RowTarget::Disconnect(id)))
            );
            assert!(
                !view
                    .model
                    .has_feedback(Key::RowPress(RowTarget::Details(id)))
            );
        })?;
        cx.simulate_mouse_up(close.center(), MouseButton::Left, Modifiers::default());
        handle.update(cx, |view, _, _| {
            assert_eq!(
                view.model.pending,
                Some(Action::Monitor(Control::Close(id)))
            );
            assert!(!view.model.drawer());
        })?;
        Ok(())
    })
}

#[test]
fn latency_is_isolated_from_node_selection() -> Check {
    for probe in [true, false] {
        fixture(Page::Proxies, |handle, cx| {
            let (i, id) = handle.update(cx, |view, _, _| {
                let i = view.model.desk.order[0];
                (i, view.model.node_id(i))
            })?;
            let (selector, target, other, task) = if probe {
                (
                    "delay-0",
                    RowTarget::Delay(id),
                    RowTarget::Node(id),
                    Task::Single(i),
                )
            } else {
                (
                    "node-0",
                    RowTarget::Node(id),
                    RowTarget::Delay(id),
                    Task::Pick(i),
                )
            };
            let button = bounds(cx, selector)?;
            press(cx, button);
            handle.update(cx, |view, _, _| {
                assert!(view.model.has_feedback(Key::RowHover(target)));
                assert!(view.model.has_feedback(Key::RowPress(target)));
                assert!(!view.model.has_feedback(Key::RowHover(other)));
                assert!(!view.model.has_feedback(Key::RowPress(other)));
            })?;
            cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::default());
            draw_after(cx, 100);
            handle.update(cx, |view, _, _| {
                assert_eq!(view.model.pending, Some(Action::Desk(task)));
                assert!(!view.model.has_feedback(Key::RowPress(target)));
            })?;
            Ok(())
        })?;
    }
    Ok(())
}

fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
    cx.update(|w, cx| {
        w.resize(size(px(width), px(height)));
        w.bounds_changed(cx);
        w.draw(cx).clear(cx);
    });
}

#[test]
fn activity_card_and_trailing_actions_share_the_page_grid() -> Check {
    fixture(Page::Activity, |handle, cx| {
        for is_log in [false, true] {
            if is_log {
                logs(handle, cx)?;
            }
            for width in [760., 959., 960., 1080., 1440.] {
                resize(cx, width, 710.);
                let heading = bounds(cx, "page-heading")?;
                let card = bounds(cx, "activity-card")?;
                assert_eq!(
                    (card.left(), card.right()),
                    (heading.left(), heading.right())
                );
                let (row, divider, text, action) = if is_log {
                    ("log-row-0", "log-divider-0", "log-time-0", "copy-logs")
                } else {
                    (
                        "flow-plate-0",
                        "flow-divider-0",
                        "connection-row-0",
                        "flow-action",
                    )
                };
                let plate = bounds(cx, row)?;
                let rule = bounds(cx, divider)?;
                let axis = px(if width >= 960. { 20. } else { 12. });
                assert_eq!(bounds(cx, text)?.left(), card.left() + axis);
                assert_eq!(plate.left(), card.left() + axis - px(8.));
                assert_eq!(plate.right(), card.right() - axis + px(8.));
                assert_eq!(plate.top(), card.top() + px(8.));
                assert_eq!(rule.left(), plate.left() + px(8.));
                assert_eq!(rule.right(), plate.right() - px(8.));
                assert_eq!(rule.size.height, px(1.));
                assert_eq!(bounds(cx, action)?.right(), card.right());
                cx.simulate_mouse_move(plate.center(), None, Modifiers::default());
                draw_after(cx, 100);
                cx.update(|w, cx| {
                    let fill = Palette::for_window(w, cx).subtle_hover;
                    let area = plate.scale(w.scale_factor());
                    let painted = w.painted_quads();
                    let covers = |x| {
                        painted.iter().any(|q| {
                            let at = point(x, area.center().y);
                            q.background.as_solid() == Some(fill.into())
                                && q.bounds.contains(&at)
                                && q.content_mask.bounds.contains(&at)
                        })
                    };
                    let half = px(0.5).scale(w.scale_factor());
                    assert!(
                        covers(area.left() + half) && covers(area.right() - half),
                        "{width}px, {row}"
                    );
                });
                if !is_log {
                    assert_eq!(bounds(cx, action)?.size.width, px(84.));
                    assert_eq!(bounds(cx, "disconnect-0")?.right(), rule.right());
                }
            }
        }
        Ok(())
    })
}

#[test]
fn only_running_has_a_static_concentric_success_halo() -> Check {
    fixture(Page::Overview, |handle, cx| {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            draw_after(cx, 0);
            let p = Palette::for_appearance(appearance);
            let title = bounds(cx, "hero-title")?;
            let halo = bounds(cx, "running-halo")?;
            let dot = bounds(cx, "running-dot")?;
            assert_eq!(title.size.height, px(28.));
            assert_eq!(halo.size, size(px(16.), px(16.)));
            assert_eq!(dot.size, size(px(8.), px(8.)));
            assert_eq!(dot.center(), halo.center());
            assert_eq!(halo.center().y, title.center().y);
            assert_eq!(halo.left() - title.right(), px(8.));
            cx.update(|w, _| {
                let wash = p.success.alpha(if p.dark { 0.16 } else { 0.12 });
                for (b, color) in [(halo, wash), (dot, p.success)] {
                    assert!(
                        w.painted_quads()
                            .iter()
                            .any(|q| q.bounds == b.scale(w.scale_factor())
                                && q.background.as_solid() == Some(color.into()))
                    );
                }
            });
        }
        handle.update(cx, |view, _, _| view.model.pending = Some(Action::Stop))?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("running-halo").is_none());
        assert!(cx.debug_bounds("running-dot").is_none());
        Ok(())
    })
}

#[test]
fn directwrite_rate_labels_fit_one_twenty_pixel_line() -> Check {
    use gpui::{FontWeight, TextRun, TextSystem, WindowTextSystem};
    use std::{borrow::Cow, sync::Arc};
    let platform = gpui_platform::current_platform(false);
    let system = Arc::new(TextSystem::new(platform.text_system()));
    let font_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fonts/MiSans-Regular.ttf");
    let mut families = vec![
        ("Segoe UI Variable Text", FontWeight::NORMAL),
        ("Microsoft YaHei UI", FontWeight::NORMAL),
    ];
    if font_path.is_file() {
        system.add_fonts(vec![Cow::Owned(std::fs::read(font_path)?)])?;
        families.push(("MiSans", FontWeight(330.)));
    }
    let shaper = WindowTextSystem::new(system);
    for (family, weight) in families {
        for text in ["末次上传速率", "末次下载速率"] {
            let mut font = gpui::font(family);
            font.weight = weight;
            let run = TextRun {
                font,
                len: text.len(),
                color: gpui::black(),
                underline: None,
                background_color: None,
                strikethrough: None,
            };
            let lines = shaper.shape_text(text.into(), px(13.), &[run], Some(px(88.)), None)?;
            assert_eq!(lines.len(), 1);
            let line = &lines[0];
            assert!(!line.unwrapped_layout.runs.is_empty());
            assert!(line.unwrapped_layout.width <= px(88.), "{family} {text}");
            assert_eq!(line.size(px(20.)).height, px(20.), "{family} {text}");
        }
    }
    Ok(())
}

#[test]
fn connection_cards_fit_at_710_and_long_values_wrap() -> Check {
    let platform = gpui_platform::current_platform(false);
    let app = TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        platform.text_system(),
    );
    let (_feed, metrics) = tokio::sync::watch::channel(Metrics::default());
    with_app(app, Some(metrics), |handle, cx| {
        resize(cx, 1080., 710.);
        let data = Metrics::fixture(Stream::Connections);
        let mut detail =
            ConnectionDetail::find(&data, data.active()[0].id).ok_or("missing connection")?;
        detail.flow.process = Some("browser.exe".into());
        detail.flow.host = Some("example.com".into());
        detail.rate = Some(FlowRate {
            upload_rate: 361,
            download_rate: 722,
        });
        handle.update(cx, |view, _, _| {
            view.model.appearance.motion = false;
            view.model
                .open_overlay(Overlay::Connection(Box::new(detail)));
        })?;
        for closed in [false, true] {
            if closed {
                handle.update(cx, |view, _, _| {
                    if let Overlay::Connection(detail) = &mut view.model.overlay {
                        detail.closed_at = Some(detail.observed_at);
                    }
                })?;
            }
            draw_after(cx, 0);
            let viewport = bounds(cx, "connection-viewport")?;
            let basic = bounds(cx, "section-基本信息")?;
            let addresses = bounds(cx, "section-来源与目标")?;
            let traffic = bounds(cx, "section-流量统计")?;
            assert_eq!(basic.top(), viewport.top());
            assert_eq!(addresses.top(), basic.bottom() + px(8.));
            assert_eq!(traffic.top(), addresses.bottom() + px(8.));
            assert_eq!(
                traffic.bottom() - basic.top(),
                px(if closed { 484. } else { 460. })
            );
            assert!(
                traffic.bottom() <= viewport.bottom(),
                "{traffic:?} {viewport:?}"
            );
        }
        for key in ["label-末次上传速率", "label-末次下载速率"] {
            assert_eq!(bounds(cx, key)?.size, size(px(88.), px(20.)));
        }
        handle.update(cx, |view, _, _| {
            if let Overlay::Connection(detail) = &mut view.model.overlay {
                detail.flow.host = Some("long.example.".repeat(30));
            }
        })?;
        draw_after(cx, 0);
        let value = bounds(cx, "value-目标域名")?;
        assert!(value.size.height > px(20.));
        assert!(value.right() <= bounds(cx, "section-来源与目标")?.right() - px(16.));
        Ok(())
    })
}

fn overview_fixture(check: impl FnOnce(Handle, &mut VisualTestContext) -> Check) -> Check {
    let platform = gpui_platform::current_platform(false);
    let app = TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        platform.text_system(),
    );
    let (_feed, metrics) = tokio::sync::watch::channel(Metrics::default());
    with_app(app, Some(metrics), |handle, cx| {
        handle.update(cx, |view, _, _| {
            view.model.appearance.motion = false;
            view.model.samples(Metrics::preview());
        })?;
        cx.simulate_accessibility_activation();
        draw_after(cx, 0);
        check(handle, cx)
    })
}

fn text_width(cx: &mut VisualTestContext, text: &str, font_size: f32) -> Pixels {
    cx.update(|w, _| {
        let run = gpui::TextRun {
            font: crate::typography::ui(),
            len: text.len(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        w.text_system()
            .shape_line(text.to_owned().into(), px(font_size), &[run], None)
            .width
            .ceil()
    })
}

#[test]
fn compact_footer_shows_expiry_and_paints_quota_in_both_themes() -> Check {
    overview_fixture(|handle, cx| {
        let initial = handle.update(cx, |view, _, _| view.model.snapshot.clone())?;
        let usage = initial.usage.ok_or("missing preview quota")?;
        let expiry = format!("至 {}", crate::format::date(usage.expire));
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            let p = Palette::for_appearance(appearance);
            for (total, color) in [
                (usage.total, p.accent),
                (68_400_000_000, p.accent),
                (1, p.critical),
            ] {
                handle.update(cx, |view, _, _| {
                    let mut s = initial.clone();
                    s.usage = Some(mihomo_backend::SubscriptionUsage { total, ..usage });
                    view.model.receive(s);
                })?;
                draw_after(cx, 0);
                let footer = bounds(cx, "quota-footer")?;
                assert_eq!(footer.size, size(px(184.), px(112.)));
                assert_eq!(footer.bottom(), px(550. - 16.));
                let used = bounds(cx, "quota-used")?;
                let limit = bounds(cx, "quota-total")?;
                let bar = bounds(cx, "quota-bar")?;
                let status = bounds(cx, "quota-status")?;
                let badge = bounds(cx, "quota-preview")?;
                assert_eq!(bar.size, size(px(160.), px(3.)));
                assert_eq!(bar.left(), px(20.));
                assert_eq!(used.left(), bar.left());
                assert_eq!(used.size.height, px(28.));
                assert_eq!(limit.left(), used.right() + px(4.));
                assert!(limit.right() <= bar.right() && limit.bottom() <= bar.top());
                assert_eq!(status.left(), bar.left());
                assert_eq!(status.right() + px(4.), badge.left());
                assert_eq!(badge.right(), bar.right());
                assert_eq!(status.size.height, px(16.));
                assert_eq!(status.bottom(), footer.bottom());
                let text = if total == 1 { "已超额" } else { &expiry };
                assert!(text_width(cx, text, 12.) <= status.size.width);
                let tree = cx
                    .update(|w, _| w.debug_a11y_tree_json())
                    .ok_or("missing footer labels")?;
                assert!(tree.contains(text), "{text}");
                cx.update(|w, _| {
                    let area = bar.scale(w.scale_factor());
                    assert!(
                        w.painted_quads().iter().any(|q| {
                            q.background.as_solid() == Some(color.into())
                                && q.bounds.origin == area.origin
                                && q.bounds.size.height == area.size.height
                                && q.bounds.right() <= area.right()
                                && (total == usage.total || q.bounds == area)
                        }),
                        "{total} {appearance:?}"
                    );
                });
            }
        }
        handle.update(cx, |view, _, _| {
            let mut s = initial;
            s.usage = Some(mihomo_backend::SubscriptionUsage {
                total: 0,
                expire: 0,
                ..usage
            });
            view.model.receive(s);
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("quota-total").is_none());
        assert!(cx.debug_bounds("quota-bar").is_none());
        let status = bounds(cx, "quota-status")?;
        assert_eq!(status.size.height, px(16.));
        assert!(status.right() < bounds(cx, "quota-preview")?.left());
        handle.update(cx, |view, _, _| {
            view.model.snapshot.usage = None;
            view.model.snapshot.settings.active_profile = None;
        })?;
        draw_after(cx, 0);
        assert!(cx.debug_bounds("quota-status").is_none());
        assert_eq!(bounds(cx, "quota-preview")?.right(), px(180.));
        Ok(())
    })
}

#[test]
fn overview_two_status_rows_and_hero_share_the_right_edge() -> Check {
    overview_fixture(|handle, cx| {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            for (width, height) in [(760., 550.), (1080., 710.)] {
                resize(cx, width, height);
                let tree = cx
                    .update(|w, _| w.debug_a11y_tree_json())
                    .ok_or("missing overview labels")?;
                assert!(tree.contains("内存占用") && tree.contains("内核版本"));
                assert!(!tree.contains("订阅用量") && !tree.contains("配置状态"));
                let scrolls = handle.update(cx, |view, _, _| {
                    view.scroll.overview.handle().max_offset().y > px(0.)
                })?;
                assert_eq!(scrolls, width < 920.);
                let hero = bounds(cx, "overview-hero")?;
                let speeds = bounds(cx, "overview-speeds")?;
                let status = bounds(cx, "overview-status")?;
                let axis = hero.right() - px(20.);
                assert_eq!(status.right(), hero.right());
                if width < 920. {
                    assert_eq!(status.top(), speeds.bottom() + px(16.));
                    assert_eq!(status.left(), speeds.left());
                } else {
                    assert_eq!(speeds.top(), status.top());
                    assert_eq!(speeds.bottom(), status.bottom());
                }
                let version = bounds(cx, "overview-version")?;
                let collect = bounds(cx, "overview-collect")?;
                assert_eq!(collect.size.height, px(24.));
                assert!(collect.bottom() < version.top() && version.bottom() < status.bottom());
                assert_eq!(version.right(), axis);
                for (action, label) in [
                    (collect, "释放"),
                    (bounds(cx, "core-重载配置")?, "重载配置"),
                ] {
                    assert_eq!(action.right(), axis);
                    // Only the 8px leading inset remains on the borderless action.
                    assert_eq!(action.size.width, text_width(cx, label, 14.) + px(8.));
                }
            }
        }
        Ok(())
    })
}

#[test]
fn only_the_last_hero_ghost_loses_its_trailing_inset() -> Check {
    overview_fixture(|handle, cx| {
        for (state, selector) in [
            (crate::bridge::State::Stopped, "core-切换配置"),
            (crate::bridge::State::Retrying, "core-取消重试"),
            (
                crate::bridge::State::Failed(mihomo_backend::lifecycle::CoreFailure::Spawn),
                "core-切换配置",
            ),
        ] {
            handle.update(cx, |view, _, _| view.model.snapshot.state = state)?;
            draw_after(cx, 0);
            assert!(cx.debug_bounds("overview-collect").is_none());
            assert_eq!(
                bounds(cx, selector)?.right(),
                bounds(cx, "overview-hero")?.right() - px(20.)
            );
            let inset = if state == crate::bridge::State::Retrying {
                16.
            } else {
                8.
            };
            assert_eq!(
                bounds(cx, "core-切换配置")?.size.width,
                text_width(cx, "切换配置", 14.) + px(inset)
            );
        }
        handle.update(cx, |view, _, _| {
            view.model.snapshot.state = crate::bridge::State::Stopped;
            view.model.page = Page::Proxies;
        })?;
        draw_after(cx, 0);
        let inline = bounds(cx, "core-切换配置")?;
        assert_eq!(inline.size.width, text_width(cx, "切换配置", 14.) + px(16.));
        assert!(inline.right() < bounds(cx, "page-heading")?.right() - px(24.));
        Ok(())
    })
}
