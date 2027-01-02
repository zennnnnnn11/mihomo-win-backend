//! Real GPUI input and prepaint, with a deterministic feed and a simulated clock.
mod exit;

use super::{
    drawers::{draw_after, with_app},
    *,
};
use crate::{
    bridge::{FlowRate, Metrics, Stream},
    model::{Key, Overlay, RowTarget},
    monitor::{ConnectionDetail, Control},
    theme::{EffectiveMaterial, Palette},
};
use gpui::{Bounds, Modifiers, MouseButton, Pixels, TestAppContext, WindowAppearance};

type Check = Result<(), Box<dyn std::error::Error>>;
type Handle = WindowHandle<Clearway>;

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

#[test]
fn rapid_rules_activity_switches_mount_only_the_entering_page_and_settle() -> Check {
    fixture(Page::Overview, |handle, cx| {
        let top = bounds(cx, "sheet-Overview")?.top();
        for (page, current, previous) in [
            (Page::Rules, "sheet-Rules", "sheet-Activity"),
            (Page::Activity, "sheet-Activity", "sheet-Rules"),
        ]
        .into_iter()
        .cycle()
        .take(6)
        {
            cx.update(|w, cx| click(w, cx, 90., nav_center(page, w.viewport_size().height)));
            for (ms, offset, step) in [(0, 8., 0.), (21, 4., 0.5)] {
                draw_after(cx, ms);
                assert!(cx.debug_bounds("sheet-Overview").is_none());
                assert!(cx.debug_bounds(previous).is_none());
                assert_eq!(bounds(cx, current)?.top(), top + px(offset));
                handle.update(cx, |view, _, _| {
                    assert_eq!(view.model.page, page);
                    assert!((view.model.value(Key::Page) - step).abs() < 0.01);
                })?;
            }
        }
        draw_after(cx, 146);
        assert_eq!(bounds(cx, "sheet-Activity")?.top(), top);
        assert!(cx.debug_bounds("sheet-Rules").is_none());
        handle.update(cx, |view, _, _| {
            assert!((view.model.value(Key::Page) - 1.).abs() < f32::EPSILON);
            assert!(
                (view.model.value(Key::Navigation) - f32::from(Page::Activity as u8)).abs()
                    < f32::EPSILON
            );
        })?;
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
            w.draw(cx).clear(cx);
            assert_eq!(w.simulate_next_frame(cx), 0);
        });
        Ok(())
    })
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
fn sidebar_images_and_quota_fit_regular_and_compact_windows() -> Check {
    overview_fixture(|_, cx| {
        let mut cached = Vec::new();
        for (width, height, inner) in [(1080., 710., 184.), (760., 550., 160.)] {
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                cx.update(|_, cx| cx.set_global(Appearance(appearance)));
                resize(cx, width, height);
                draw_after(cx, 0);
                for (page, selector) in Page::ALL.into_iter().zip(NAV_ICONS) {
                    let icon = bounds(cx, selector)?;
                    assert_eq!(icon.size, size(px(20.), px(20.)));
                    assert_eq!(icon.center().y, px(nav_center(page, px(height))));
                    let decoded = cx
                        .update(|w, cx| crate::icons::nav_image(page).get_render_image(w, cx))
                        .ok_or_else(|| format!("missing decoded {page:?}"))?;
                    if let Some(previous) = cached.get(page as usize) {
                        assert!(std::sync::Arc::ptr_eq(previous, &decoded));
                    } else {
                        cached.push(decoded);
                    }
                }
                let footer = bounds(cx, "quota-footer")?;
                let bar = bounds(cx, "quota-bar")?;
                let status = bounds(cx, "quota-status")?;
                assert_eq!(footer.size, size(px(inner + 24.), px(92.)));
                assert_eq!(footer.bottom(), px(height - 16.));
                assert_eq!(bar.size, size(px(inner), px(3.)));
                assert_eq!(status.top() - bar.bottom(), px(8.));
                assert_eq!(status.bottom(), footer.bottom());
                assert_eq!(bounds(cx, "quota-preview")?.right(), bar.right());
            }
        }
        Ok(())
    })
}

#[test]
fn material_selects_the_painted_window_and_content_surfaces() -> Check {
    overview_fixture(|handle, cx| {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            for material in [
                EffectiveMaterial::Solid,
                EffectiveMaterial::Contrast,
                EffectiveMaterial::Mica,
            ] {
                // A GPUI test window has no HWND. Inject only the result of the native check.
                handle.update(cx, |view, _, cx| {
                    view.material = material;
                    cx.notify();
                })?;
                draw_after(cx, 0);
                let hero = bounds(cx, "overview-hero")?;
                cx.update(|w, _| {
                    let p = Palette::for_appearance(appearance).with_material(material);
                    let viewport = w.viewport_size().scale(w.scale_factor());
                    let quads = w.painted_quads();
                    // The padding to the left of the emblem should show the plain card.
                    let at = point(hero.left() + px(12.), hero.center().y).scale(w.scale_factor());
                    let surface = quads
                        .iter()
                        .rev()
                        .find(|q| q.bounds.contains(&at) && q.content_mask.bounds.contains(&at));
                    assert_eq!(
                        surface.and_then(|q| q.background.as_solid()),
                        Some(p.card.into())
                    );
                    let root = quads.iter().find(|q| q.bounds.size == viewport);
                    if material == EffectiveMaterial::Mica {
                        // GPUI may cull a fully transparent root.
                        assert!(
                            root.is_none_or(|q| q.background.as_solid().is_none_or(|c| c.a == 0.))
                        );
                    } else {
                        assert_eq!(
                            root.and_then(|q| q.background.as_solid()),
                            Some(p.base.into())
                        );
                    }
                    for color in [p.layer, p.card] {
                        assert!(
                            quads
                                .iter()
                                .any(|q| q.background.as_solid() == Some(color.into()))
                        );
                    }
                });
            }
        }
        Ok(())
    })
}

#[test]
fn window_without_hwnd_keeps_preference_and_paints_opaque_fallback() -> Check {
    overview_fixture(|handle, cx| {
        for enabled in [true, false, true] {
            handle.update(cx, |view, window, cx| {
                if view.model.appearance.mica != enabled {
                    view.activate(Action::Toggle(Setting::Mica), window, cx);
                }
                assert_eq!(view.model.appearance.mica, enabled);
                assert_ne!(view.material, EffectiveMaterial::Mica);
            })?;
            draw_after(cx, 0);
            cx.update(|w, cx| {
                let p = Palette::for_window(w, cx);
                let viewport = w.viewport_size().scale(w.scale_factor());
                assert!(w.painted_quads().iter().any(|q| {
                    q.bounds.size == viewport && q.background.as_solid() == Some(p.base.into())
                }));
            });
        }
        Ok(())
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
                assert_eq!(footer.size, size(px(184.), px(92.)));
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
                assert_eq!(status.top() - bar.bottom(), px(8.));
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
fn overview_cards_align_and_trailing_actions_keep_their_insets() -> Check {
    overview_fixture(|handle, cx| {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            cx.update(|_, cx| cx.set_global(Appearance(appearance)));
            for (width, height) in [(760., 550.), (920., 710.), (1080., 710.)] {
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
                let routing = bounds(cx, "overview-routing")?;
                let outbound = bounds(cx, "overview-outbound")?;
                let proxy = bounds(cx, "overview-proxy")?;
                let tun = bounds(cx, "overview-tun")?;
                assert_eq!(bounds(cx, "overview-emblem")?.size, size(px(56.), px(56.)));
                assert_eq!(hero.left(), speeds.left());
                assert_eq!(hero.left(), outbound.left());
                assert_eq!(speeds.top(), hero.bottom() + px(16.));
                assert_eq!(proxy.left(), outbound.right() + px(16.));
                assert_eq!(tun.left(), proxy.right() + px(16.));
                assert_eq!(tun.right(), routing.right());
                assert_eq!(bounds(cx, "tun-switch")?.size, size(px(48.), px(32.)));
                assert_eq!(bounds(cx, "proxy-switch")?.size, size(px(48.), px(32.)));
                for card in [proxy, tun] {
                    assert_eq!(card.top(), outbound.top());
                    assert_eq!(card.bottom(), outbound.bottom());
                    assert!((card.size.width - outbound.size.width).abs() <= px(1.));
                }
                if width < 920. {
                    assert_eq!(hero.size, size(px(512.), px(144.)));
                    assert_eq!(speeds.size, size(px(512.), px(184.)));
                    assert_eq!(status.top(), speeds.bottom() + px(16.));
                    assert_eq!(status.left(), speeds.left());
                    assert_eq!(status.size, size(px(248.), px(204.)));
                    assert_eq!(routing.size, status.size);
                    assert_eq!(routing.top(), status.top());
                    assert_eq!(outbound.top(), routing.bottom() + px(16.));
                    assert_eq!(outbound.size, size(px(160.), px(128.)));
                } else {
                    assert_eq!(hero.origin, point(px(260.), px(72.)));
                    assert_eq!(status.right(), px(width - 36.));
                    assert_eq!(status.left(), hero.right() + px(16.));
                    assert_eq!(hero.size.height, px(184.));
                    assert_eq!(status.top(), hero.top());
                    assert_eq!(status.bottom(), hero.bottom());
                    assert_eq!(speeds.size.height, px(248.));
                    assert_eq!(speeds.right(), proxy.right());
                    assert_eq!(hero.right(), speeds.right());
                    assert_eq!(routing.left(), tun.left());
                    assert_eq!(routing.right(), status.right());
                    assert_eq!(speeds.top(), routing.top());
                    assert_eq!(speeds.bottom(), routing.bottom());
                    assert_eq!(outbound.top(), routing.bottom() + px(16.));
                    assert_eq!(outbound.size.height, px(150.));
                    assert_eq!(outbound.bottom(), px(height - 24.));
                }
                let version = bounds(cx, "overview-version")?;
                let collect = bounds(cx, "overview-collect")?;
                assert_eq!(collect.size.height, px(24.));
                assert!(collect.bottom() < version.top() && version.bottom() < status.bottom());
                assert_eq!(version.right(), status.right() - px(20.));
                for (action, label, card) in [
                    (collect, "释放", status),
                    (bounds(cx, "core-重载配置")?, "重载配置", hero),
                ] {
                    assert_eq!(action.right(), card.right() - px(20.));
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

#[test]
fn overview_fractional_scale_has_no_phantom_scroll_and_banners_expand() -> Check {
    use crate::bridge::{ConfigSync, State};
    use mihomo_backend::lifecycle::CoreFailure;

    overview_fixture(|handle, cx| {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            cx.simulate_scale_factor_change(scale);
            for width in [920., 1080.] {
                resize(cx, width, 710.);
                let limit =
                    handle.update(cx, |view, _, _| view.scroll.overview.handle().max_offset())?;
                assert_eq!(limit.y, px(0.), "{width} at {scale}");
                let left_span = bounds(cx, "overview-hero")?.right();
                let middle = bounds(cx, "overview-proxy")?.right();
                let memory = bounds(cx, "overview-status")?.left();
                let tun = bounds(cx, "overview-tun")?.left();
                cx.update(|w, _| {
                    assert_eq!(
                        w.pixel_snap(left_span),
                        w.pixel_snap(middle),
                        "{width} at {scale}"
                    );
                    assert_eq!(
                        w.pixel_snap(memory),
                        w.pixel_snap(tun),
                        "{width} at {scale}"
                    );
                });
            }
        }
        for (state, sync) in [
            (State::Running, ConfigSync::Pending),
            (State::Running, ConfigSync::Unknown),
            (State::Retrying, ConfigSync::Current),
            (State::Failed(CoreFailure::Spawn), ConfigSync::Current),
        ] {
            handle.update(cx, |view, _, cx| {
                view.model.snapshot.state = state;
                view.model.snapshot.sync = sync;
                view.scroll.overview.reset();
                cx.notify();
            })?;
            draw_after(cx, 0);
            let banner = bounds(cx, "overview-banner")?;
            assert_eq!(
                banner.top(),
                bounds(cx, "overview-hero")?.bottom() + px(16.)
            );
            assert_eq!(
                bounds(cx, "overview-speeds")?.top(),
                banner.bottom() + px(16.)
            );
            let limit = handle.update(cx, |view, _, _| {
                view.scroll.overview.handle().max_offset().y
            })?;
            assert_eq!(limit, banner.size.height + px(16.));
            assert_eq!(bounds(cx, "overview-tun")?.bottom(), px(686.) + limit);
        }
        Ok(())
    })
}

#[test]
fn recovery_actions_fit_the_bottom_tiles_without_wrapping() -> Check {
    use mihomo_backend::windows::ProxyOwnership::{ExternallyChanged, Pending, RestorePending};
    overview_fixture(|handle, cx| {
        for (width, height) in [(760., 550.), (920., 710.), (1080., 710.)] {
            resize(cx, width, height);
            for (ownership, text) in [
                (ExternallyChanged, "重新接管"),
                (Pending, "恢复"),
                (RestorePending, "恢复"),
            ] {
                handle.update(cx, |view, _, cx| {
                    if let Some(status) = &mut view.model.snapshot.proxy {
                        status.ownership = ownership;
                    }
                    let scroll = view.scroll.overview.handle();
                    scroll.set_offset(point(px(0.), -scroll.max_offset().y));
                    cx.notify();
                })?;
                draw_after(cx, 0);
                let tile = bounds(cx, "overview-proxy")?;
                let button = bounds(cx, "proxy-recovery")?;
                assert_eq!(button.size, size(px(88.), px(32.)));
                assert_eq!(button.right(), tile.right() - px(16.));
                assert!(button.left() >= tile.left() + px(16. + 16. + 8.));
                assert!(button.top() >= px(48.) && tile.bottom() <= px(height));
                assert!(text_width(cx, text, 14.) <= button.size.width - px(24.));
                assert!(cx.debug_bounds("proxy-switch").is_none());
                assert!(
                    cx.update(|w, _| w.debug_a11y_tree_json())
                        .is_some_and(|tree| tree.contains(text))
                );
            }
        }
        Ok(())
    })
}

#[test]
fn outbound_click_reveals_and_focuses_cached_group_without_node_load() -> Check {
    use mihomo_backend::config::RoutingMode;
    overview_fixture(|handle, cx| {
        resize(cx, 920., 710.);
        handle.update(cx, |view, _, cx| {
            // Exercise the live navigation branch with the isolated preview client.
            view.model.preview = false;
            let mut snapshot = view.model.snapshot.clone();
            snapshot.settings.runtime.mode = RoutingMode::Global;
            let groups = &mut std::sync::Arc::make_mut(&mut snapshot.nodes).groups;
            let mut global = groups[0].clone();
            global.name = "GLOBAL".into();
            groups.push(global);
            view.model.receive(snapshot);
            view.fields
                .filter
                .update(cx, |field, cx| field.reset("no-such-proxy".into(), cx));
            cx.notify();
        })?;
        draw_after(cx, 0);
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.desk.filter, "no-such-proxy");
            assert!(view.model.desk.order.is_empty());
            assert_eq!(view.model.desk.group, 0);
        })?;
        let tile = bounds(cx, "overview-outbound")?;
        press(cx, tile);
        cx.simulate_mouse_up(tile.center(), MouseButton::Left, Modifiers::default());
        draw_after(cx, 100);
        let selected = bounds(cx, "proxy-group-4")?;
        handle.update(cx, |view, window, cx| {
            assert_eq!(view.model.page, Page::Proxies);
            assert_eq!(view.model.desk.group, 4);
            assert_eq!(view.model.snapshot.nodes.groups[4].name, "GLOBAL");
            assert_eq!(view.model.pending, None);
            assert_eq!(view.fields.filter.read(cx).text(), "");
            assert_eq!(view.model.desk.filter, "");
            assert!(!view.model.desk.order.is_empty());
            assert!(view.fields.group_focus.is_focused(window));
            let strip = view.scroll.groups.handle();
            assert!(strip.max_offset().x > px(0.));
            assert_eq!(strip.offset().x, -strip.max_offset().x);
            assert!(
                selected.left() >= strip.bounds().left()
                    && selected.right() <= strip.bounds().right()
            );
        })?;
        Ok(())
    })
}

#[test]
fn static_overview_requests_no_frames_on_any_material() -> Check {
    overview_fixture(|handle, cx| {
        let mut next = handle.update(cx, |view, _, _| view.client.capture_exit_checks())?;
        // A failed automatic check leaves a stable, manually retryable idle pill.
        draw_after(cx, 350);
        drop(next().ok_or("missing automatic check")?);
        draw_after(cx, 0);
        handle.update(cx, |view, _, cx| {
            view.model.appearance.motion = true;
            view.model.system_motion = true;
            assert!(view.visible && !view.model.reduced());
            cx.set_reduce_motion(false);
        })?;
        resize(cx, 1080., 710.);
        for ready in [false, true] {
            if ready {
                handle.update(cx, |view, w, cx| view.activate(Action::CheckExit, w, cx))?;
                let reply = next().ok_or("missing manual check")?;
                assert!(reply.send(Ok(exit::address())).is_ok());
                draw_after(cx, 0);
            }
            for material in [
                EffectiveMaterial::Mica,
                EffectiveMaterial::Solid,
                EffectiveMaterial::Contrast,
            ] {
                handle.update(cx, |view, _, cx| {
                    view.material = material;
                    cx.notify();
                })?;
                draw_after(cx, 1200);
                assert!(next().is_none());
                assert_eq!(cx.debug_bounds("overview-exit-refresh").is_some(), ready);
                cx.update(|w, cx| {
                    w.simulate_next_frame(cx);
                    w.draw(cx).clear(cx);
                    assert_eq!(w.simulate_next_frame(cx), 0, "{material:?} ready={ready}");
                });
            }
        }
        Ok(())
    })
}

#[test]
fn overview_rate_lanes_have_separate_baselines_and_latest_markers() -> Check {
    overview_fixture(|handle, cx| {
        let material = handle.update(cx, |view, _, _| view.material)?;
        for (width, height, samples) in [(920., 710., 0), (760., 550., 1), (1080., 710., 61)] {
            resize(cx, width, height);
            handle.update(cx, |view, _, cx| {
                let mut metrics = Metrics::preview();
                metrics.rates.truncate(samples);
                if let Some(last) = metrics.rates.back_mut() {
                    last.down = 999_900_000;
                    last.up = 0;
                }
                view.model.metrics = metrics;
                cx.notify();
            })?;
            draw_after(cx, 0);
            let card = bounds(cx, "overview-speeds")?;
            let down = bounds(cx, "download-plot")?;
            let up = bounds(cx, "upload-plot")?;
            assert!(
                down.top() > card.top() && down.bottom() < up.top() && up.bottom() < card.bottom()
            );
            assert_eq!(down.left(), up.left());
            assert_eq!(down.right(), up.right());
            assert!(down.size.width > px(200.) && down.size.height >= px(32.));
            cx.update(|w, cx| {
                let p = Palette::for_window(w, cx).with_material(material);
                let scale = w.scale_factor();
                let quads = w.painted_quads();
                for (lane, color, y) in [
                    (down, p.accent, down.top() + px(4.)),
                    (up, p.upload, up.bottom() - px(4.)),
                ] {
                    let plot = lane.inset(px(4.));
                    assert!(quads.iter().any(|q| {
                        q.bounds.size == size(plot.size.width, px(1.)).scale(scale)
                            && q.bounds.top() == w.pixel_snap(plot.bottom()).scale(scale)
                            && q.background.as_solid() == Some(p.divider.into())
                    }));
                    // Count the center of the rounded marker, not its masked strips.
                    let markers = quads.iter().filter(|q| {
                        q.content_mask.bounds.contains(&q.bounds.center())
                            && q.background.as_solid() == Some(color.into())
                            && q.bounds.center() == point(plot.right(), y).scale(scale)
                            && q.bounds.size == size(px(6.), px(6.)).scale(scale)
                    });
                    assert_eq!(markers.count(), usize::from(samples > 0));
                }
            });
        }
        Ok(())
    })
}

#[test]
fn routing_list_marks_saved_choice_and_reports_the_applied_mode() -> Check {
    use crate::model::Group;
    use mihomo_backend::{
        config::RoutingMode,
        lifecycle::{AppliedConfig, LiveRuntime},
    };
    overview_fixture(|handle, cx| {
        resize(cx, 920., 710.);
        handle.update(cx, |view, _, cx| {
            let mut s = view.model.snapshot.clone();
            s.settings.runtime.mode = RoutingMode::Direct;
            s.applied = Some(AppliedConfig {
                digest: mihomo_backend::update::Sha256Digest([1; 32]),
                runtime: LiveRuntime {
                    mixed_port: s.settings.runtime.mixed_port,
                    mode: RoutingMode::Global,
                    tun_enabled: false,
                },
            });
            view.model.receive(s);
            cx.notify();
        })?;
        draw_after(cx, 0);
        let saved = bounds(cx, "route-2")?;
        let pill = bounds(cx, "route-pill")?;
        assert_eq!(pill.size, size(px(3.), px(16.)));
        assert_eq!(pill.left(), saved.left());
        assert_eq!(pill.center().y, saved.center().y);
        let tree = cx
            .update(|w, _| w.debug_a11y_tree_json())
            .ok_or("missing route choices")?;
        assert!(tree.contains("当前：全局"));
        for hint in ["按规则分流", "全部走代理", "全部直连"] {
            assert!(tree.contains(hint), "{hint}");
        }
        let dest = bounds(cx, "route-0")?;
        press(cx, dest);
        cx.simulate_mouse_up(dest.center(), MouseButton::Left, Modifiers::default());
        handle.update(cx, |view, _, _| {
            assert_eq!(view.model.pending, Some(Action::Select(Group::Route, 0)));
        })?;
        Ok(())
    })
}
