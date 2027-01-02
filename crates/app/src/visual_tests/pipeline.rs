//! In-memory GPUI window, real preview worker. Delay delivery of the FIFO
//! completion to exercise keystrokes racing a successful save.
use super::{
    drawers::{draw_after, with_events},
    *,
};
use crate::{
    bridge::Event,
    diagnostics::{self, Source},
    model::Overlay,
    pipeline::{Control, Layer, Load},
    theme::EffectiveMaterial,
};
use gpui::{EntityInputHandler, WindowAppearance};
use std::time::Duration;

mod picker;
mod targets;

type Check = Result<(), Box<dyn std::error::Error>>;
type Handle = WindowHandle<Clearway>;
type Feed = tokio::sync::mpsc::UnboundedReceiver<Event>;

pub(super) async fn review_scope(h: Handle, cx: &mut AsyncApp) -> Check {
    // The preceding Profiles review opened profile zero. Let its real preview
    // read complete before exercising the dirty, collapsed state.
    for _ in 0..100 {
        if h.update(cx, |v, _, _| v.pipeline.editor.load == Load::Ready)? {
            break;
        }
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
    h.update(cx, |v, w, cx| {
        assert_eq!(v.pipeline.editor.load, Load::Ready);
        v.activate(Action::Pipeline(Control::Picker), w, cx);
        assert!(v.pipeline.picker);
    })?;
    capture(h, "PipelinePicker", cx)?;
    h.update(cx, |v, w, cx| {
        v.dismiss_picker(w, cx);
        v.fields.profile_yaml.update(cx, |f, cx| {
            f.replace_text_in_range(None, "mixed-port: 3210", w, cx);
        });
        v.activate(Action::Pipeline(Control::Select(1)), w, cx);
        assert!(v.pipeline.editor.switch.is_some() && v.pipeline.expanded.is_none());
    })?;
    capture(h, "PipelineSwitch", cx)?;
    h.update(cx, |v, w, cx| {
        v.activate(Action::Pipeline(Control::Discard), w, cx);
        v.activate(Action::Pipeline(Control::Select(0)), w, cx);
    })?;
    Ok(())
}

fn fixture(check: impl FnOnce(Handle, &mut VisualTestContext, &mut Feed) -> Check) -> Check {
    with_events(gpui::TestAppContext::single(), None, |h, cx, events| {
        h.update(cx, |v, w, cx| {
            cx.set_reduce_motion(true);
            v.model.system_motion = false;
            v.model.appearance.motion = false;
            v.activate(Action::Navigate(Page::Pipeline), w, cx);
        })?;
        ready(h, cx)?;
        check(h, cx, events)
    })
}

fn frames(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        draw_after(cx, 0);
        cx.update(|w, cx| {
            w.simulate_next_frame(cx);
        });
    }
    draw_after(cx, 0);
}

fn ready(h: Handle, cx: &mut VisualTestContext) -> Check {
    for _ in 0..500 {
        cx.run_until_parked();
        if h.update(cx, |v, _, _| v.pipeline.editor.load == Load::Ready)? {
            frames(cx);
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err("editor read timed out".into())
}

fn control(h: Handle, cx: &mut VisualTestContext, op: Control) -> Check {
    h.update(cx, |v, w, cx| v.activate(Action::Pipeline(op), w, cx))?;
    frames(cx);
    Ok(())
}

fn insert(h: Handle, cx: &mut VisualTestContext, text: &str) -> Check {
    h.update(cx, |v, w, cx| {
        v.fields
            .profile_yaml
            .update(cx, |f, cx| f.replace_text_in_range(None, text, w, cx));
    })?;
    draw_after(cx, 0);
    Ok(())
}

fn complete(h: Handle, cx: &mut VisualTestContext, events: &mut Feed) -> Check {
    deliver(h, cx, events, None, None)
}

fn deliver(
    h: Handle,
    cx: &mut VisualTestContext,
    events: &mut Feed,
    failure: Option<&str>,
    concurrent_activation: Option<usize>,
) -> Check {
    for _ in 0..1000 {
        if let Ok(mut e) = events.try_recv() {
            if let (Event::Snapshot(snapshot), Some(i)) = (&mut e, concurrent_activation) {
                snapshot.settings.active_profile = Some(snapshot.library[i].name.clone());
            }
            let done = matches!(e, Event::Done(_));
            if let Event::Done(reply) = &e {
                assert_eq!(
                    reply.err().map(crate::bridge::CommandError::message),
                    failure
                );
            }
            h.update(cx, |v, w, cx| v.event(e, w, cx))?;
            if done {
                return ready(h, cx);
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Err("preview save timed out".into())
}

fn bounds(
    cx: &mut VisualTestContext,
    id: &'static str,
) -> Result<gpui::Bounds<gpui::Pixels>, String> {
    cx.debug_bounds(id).ok_or_else(|| format!("missing {id}"))
}

fn press(cx: &mut VisualTestContext, id: &'static str) -> Check {
    let p = bounds(cx, id)?.center();
    cx.update(|w, cx| click(w, cx, p.x.into(), p.y.into()));
    frames(cx);
    Ok(())
}

fn key(cx: &mut VisualTestContext, stroke: &'static str) -> Check {
    // GPUI buttons commit only on key-up with unchanged focus.
    let keystroke = gpui::Keystroke::parse(stroke)?;
    cx.update(|w, cx| {
        w.dispatch_event(
            PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        w.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
    });
    frames(cx);
    Ok(())
}

fn diagram(cx: &mut VisualTestContext, scale: f32, height: f32) -> Check {
    use crate::pages::pipeline::connector::Attachments;
    let near = |a: gpui::Pixels, b: gpui::Pixels| {
        assert!(
            (a - b).abs() * scale <= px(0.501),
            "{a:?} vs {b:?} @ {scale}"
        );
    };
    let mut prev = px(0.);
    for (page, id) in Page::ALL.into_iter().zip(NAV_ICONS) {
        let icon = bounds(cx, id)?;
        near(icon.center().y, px(nav_center(page, px(height))));
        assert!(icon.top() > prev);
        prev = icon.bottom();
    }
    let heading = bounds(cx, "page-heading")?;
    let picker = bounds(cx, "pipeline-picker")?;
    near(picker.right(), heading.right());
    near(picker.center().y, heading.center().y);
    let sources = bounds(cx, "pipeline-source")?;
    let left = bounds(cx, "pipeline-profile-source")?;
    let right = bounds(cx, "pipeline-desktop-source")?;
    let merge = bounds(cx, "pipeline-merge")?;
    near(sources.left(), heading.left());
    near(sources.right(), heading.right());
    near(left.left(), sources.left());
    near(right.right(), sources.right());
    near(right.left() - left.right(), px(16.));
    near(left.bottom(), merge.top());
    near(right.bottom(), merge.top());
    let [left_x, center, right_x] = cx
        .update(|_, cx| cx.global::<Attachments>().0.take())
        .ok_or("missing merge path")?;
    near(left_x, left.center().x);
    near(right_x, right.center().x);
    near(center, heading.center().x);
    let mut y = merge.bottom();
    for id in [
        "pipeline-global",
        "pipeline-local",
        "pipeline-settings",
        "pipeline-output",
    ] {
        let b = bounds(cx, id)?;
        assert!(b.top() >= y, "{id} overlaps previous node");
        near(b.center().x, center);
        if id == "pipeline-output" {
            near(b.size.height, px(if height < 640. { 36. } else { 40. }));
            assert!(b.size.width <= px(420.) && b.bottom() <= px(height));
        } else {
            near(b.size.width, (sources.size.width - px(32.)).min(px(560.)));
        }
        y = b.bottom();
    }
    Ok(())
}

fn expanded(h: Handle, cx: &mut VisualTestContext, scale: f32, height: f32) -> Check {
    for (layer, open, closed) in [
        (Layer::Profile, "pipeline-local", "pipeline-global"),
        (Layer::Global, "pipeline-global", "pipeline-local"),
    ] {
        let before = bounds(cx, "pipeline-source")?;
        let heading = bounds(cx, "page-heading")?;
        let merge = bounds(cx, "pipeline-merge")?;
        control(h, cx, Control::Toggle(layer))?;
        assert_eq!(heading, bounds(cx, "page-heading")?);
        assert_eq!(before, bounds(cx, "pipeline-source")?);
        assert_eq!(merge, bounds(cx, "pipeline-merge")?);
        let sources = bounds(cx, "pipeline-source")?;
        let card = bounds(cx, open)?;
        let editor = bounds(cx, "pipeline-editor")?;
        assert_eq!(card.left(), sources.left());
        assert_eq!(card.right(), sources.right());
        assert_eq!(
            editor.size.height,
            px(if height < 640. { 180. } else { 240. })
        );
        assert_eq!(
            editor.size.width,
            card.size.width - px(if height < 640. { 32. } else { 40. })
        );
        for id in [closed, "pipeline-settings"] {
            let b = bounds(cx, id)?;
            assert!(b.size.width < card.size.width);
            assert!((b.center().x - card.center().x).abs() * scale <= px(0.501));
        }
        let max = h.update(cx, |v, _, _| v.scroll.pipeline.handle().max_offset())?;
        assert!(max.y > px(0.) && max.x == px(0.));
    }
    control(h, cx, Control::Toggle(Layer::Global))
}

#[test]
fn pipeline_sidebar_and_five_stages_fit_all_materials() -> Check {
    use crate::pages::pipeline::connector::Attachments;
    fixture(|h, cx, _| {
        assert_eq!(
            Page::ALL,
            [
                Page::Overview,
                Page::Proxies,
                Page::Profiles,
                Page::Pipeline,
                Page::Rules,
                Page::Activity,
                Page::Preferences
            ]
        );
        cx.update(|_, cx| cx.set_global(Attachments::default()));
        for width in [760., 919., 920., 1080., 1280.] {
            for height in [550., 710.] {
                for scale in [1., 1.25, 1.5, 2.] {
                    cx.update(|w, cx| {
                        w.resize(size(px(width), px(height)));
                        w.bounds_changed(cx);
                        w.set_scale_factor(scale);
                    });
                    for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                        cx.update(|_, cx| cx.set_global(Appearance(appearance)));
                        for material in [
                            EffectiveMaterial::Solid,
                            EffectiveMaterial::Mica,
                            EffectiveMaterial::Contrast,
                        ] {
                            h.update(cx, |v, _, cx| {
                                v.set_material(material, cx);
                                v.scroll.pipeline.reset();
                                cx.notify();
                            })?;
                            draw_after(cx, 0);
                            let max = h.update(cx, |v, w, _| {
                                assert_eq!(w.scale_factor(), scale);
                                v.scroll.pipeline.handle().max_offset()
                            })?;
                            assert_eq!(max, point(px(0.), px(0.)), "{width}×{height} @ {scale}");
                            let target = if width < 920. {
                                width - 249.
                            } else {
                                (width - 297.).min(860.)
                            };
                            assert!(
                                (bounds(cx, "pipeline-source")?.size.width - px(target)).abs()
                                    * scale
                                    <= px(1.)
                            );
                            diagram(cx, scale, height)?;
                        }
                    }
                    expanded(h, cx, scale, height)?;
                }
            }
        }
        frames(cx);
        cx.update(|w, cx| assert_eq!(w.simulate_next_frame(cx), 0));
        Ok(())
    })
}

#[test]
fn pipeline_document_preserves_position_and_clamps_on_collapse() -> Check {
    fixture(|h, cx, _| {
        let scroll = h.update(cx, |v, _, _| v.scroll.pipeline.handle())?;
        for (width, height, top, bottom) in [(760., 550., 365., 545.), (1080., 710., 469., 709.)] {
            cx.simulate_resize(size(px(width), px(height)));
            frames(cx);
            let header = bounds(cx, "pipeline-picker")?;
            control(h, cx, Control::Toggle(Layer::Global))?;
            scroll.set_offset(point(px(0.), -px(60.)));
            frames(cx);
            let source = bounds(cx, "pipeline-source")?;
            control(h, cx, Control::Toggle(Layer::Profile))?;
            assert_eq!(scroll.offset().y, -px(60.));
            assert_eq!(bounds(cx, "pipeline-source")?, source);
            assert_eq!(bounds(cx, "pipeline-picker")?, header);
            // Draw while the one-shot read is still outstanding.
            h.update(cx, |v, w, cx| {
                v.activate(Action::Pipeline(Control::Select(1)), w, cx);
                assert_eq!(v.pipeline.editor.load, Load::Loading);
            })?;
            cx.update(|w, cx| w.draw(cx).clear(cx));
            assert_eq!(scroll.offset().y, -px(60.));
            ready(h, cx)?;
            assert_eq!(scroll.offset().y, -px(60.));
            assert_eq!(bounds(cx, "pipeline-source")?, source);
            scroll.set_offset(-scroll.max_offset());
            frames(cx);
            assert!(scroll.offset().y < -px(60.));
            assert_eq!(bounds(cx, "pipeline-picker")?, header);
            h.update(cx, |v, w, cx| {
                v.activate(Action::Navigate(Page::Profiles), w, cx);
            })?;
            frames(cx);
            press(cx, "profile-override-0")?;
            ready(h, cx)?;
            assert_eq!(scroll.offset().y, px(0.));
            let editor = bounds(cx, "pipeline-editor")?;
            assert_eq!((editor.top(), editor.bottom()), (px(top), px(bottom)));
            scroll.set_offset(-scroll.max_offset());
            frames(cx);
            control(h, cx, Control::Toggle(Layer::Profile))?;
            assert_eq!(scroll.max_offset().y, px(0.));
            assert_eq!(scroll.offset().y, px(0.));
            assert_eq!(bounds(cx, "pipeline-picker")?, header);
            cx.update(|w, cx| assert_eq!(w.simulate_next_frame(cx), 0));
        }
        Ok(())
    })
}

#[test]
fn pipeline_deep_link_accordion_selector_and_draft_switch() -> Check {
    fixture(|h, cx, events| {
        h.update(cx, |v, w, cx| {
            v.activate(Action::Navigate(Page::Profiles), w, cx);
        })?;
        frames(cx);
        press(cx, "profile-override-0")?;
        ready(h, cx)?;
        h.update(cx, |v, _, _| {
            assert_eq!(v.model.page, Page::Pipeline);
            assert_eq!(v.pipeline.expanded, Some(Layer::Profile));
            assert_eq!(v.pipeline.summary.as_deref(), Some("2 个节点"));
        })?;
        assert!(bounds(cx, "pipeline-editor")?.bottom() <= px(550.));
        control(h, cx, Control::Toggle(Layer::Global))?;
        assert!(cx.debug_bounds("pipeline-picker").is_some());
        control(h, cx, Control::Toggle(Layer::Global))?;
        assert!(cx.debug_bounds("pipeline-editor").is_none());
        control(h, cx, Control::Toggle(Layer::Profile))?;
        insert(h, cx, "mixed-port: 3210\n")?;
        draw_after(cx, 320);
        draw_after(cx, 0);
        assert!(bounds(cx, "pipeline-hint")?.size.height > px(0.));
        press(cx, "pipeline-picker")?;
        press(cx, "pipeline-choice-1")?;
        h.update(cx, |v, _, _| {
            assert_eq!(
                v.pipeline.editor.switch.as_ref(),
                Some(&v.model.snapshot.library[1].name)
            );
        })?;
        control(h, cx, Control::Cancel)?;
        h.update(cx, |v, _, cx| {
            assert!(v.pipeline.editor.switch.is_none());
            assert!(v.fields.profile_yaml.read(cx).dirty());
        })?;
        control(h, cx, Control::Select(1))?;
        control(h, cx, Control::SaveAndSwitch)?;
        insert(h, cx, "# typed after submit")?;
        complete(h, cx, events)?;
        h.update(cx, |v, _, cx| {
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[0].name)
            );
            assert!(v.pipeline.editor.dirty);
            assert!(
                v.fields
                    .profile_yaml
                    .read(cx)
                    .text()
                    .contains("after submit")
            );
        })?;
        control(h, cx, Control::SaveAndSwitch)?;
        complete(h, cx, events)?;
        h.update(cx, |v, _, cx| {
            assert!(v.model.snapshot.library[0].has_override);
            assert!(!v.model.snapshot.library[1].has_override);
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[1].name)
            );
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "");
        })?;
        insert(h, cx, "# discard")?;
        control(h, cx, Control::Select(0))?;
        control(h, cx, Control::Discard)?;
        ready(h, cx)?;
        h.update(cx, |v, _, cx| {
            assert!(
                v.fields
                    .profile_yaml
                    .read(cx)
                    .text()
                    .contains("after submit")
            );
        })?;
        control(h, cx, Control::Clear(Layer::Profile))?;
        h.update(cx, |v, _, _| {
            assert_eq!(v.pipeline.clear, Some(Layer::Profile));
        })?;
        control(h, cx, Control::ConfirmClear(Layer::Profile))?;
        complete(h, cx, events)?;
        h.update(cx, |v, _, cx| {
            assert!(!v.model.snapshot.library[0].has_override);
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "");
        })?;
        Ok(())
    })
}

#[test]
fn pipeline_viewer_and_editor_reads_are_independent() -> Check {
    fixture(|h, cx, _| {
        h.update(cx, |v, w, cx| {
            v.activate(Action::Pipeline(Control::Select(1)), w, cx);
            v.activate(Action::Pipeline(Control::View), w, cx);
        })?;
        ready(h, cx)?;
        for _ in 0..500 {
            cx.run_until_parked();
            if h.update(cx,|v,_,_|{
                let Overlay::Viewer(viewer)=&v.model.overlay else {return false};
                assert_eq!(viewer.source,Source::Effective);
                assert_eq!(viewer.name.as_ref(), v.pipeline.editor.target.as_ref());
                assert_eq!(
                    viewer.name.as_ref(),
                    Some(&v.model.snapshot.library[1].name)
                );
                matches!(&viewer.data, diagnostics::Load::Ready(doc) if doc.text.contains("Zürich 01"))
            })?{return Ok(());}
            std::thread::sleep(Duration::from_millis(2));
        }
        Err("viewer read timed out".into())
    })
}

#[test]
fn pipeline_wheel_transfers_at_editor_boundary() -> Check {
    fixture(|h, cx, _| {
        control(h, cx, Control::Toggle(Layer::Profile))?;
        h.update(cx, |v, _, cx| {
            v.fields
                .profile_yaml
                .update(cx, |f, cx| f.reset("# line\n".repeat(120), cx));
        })?;
        frames(cx);
        let editor = bounds(cx, "pipeline-editor")?;
        assert_eq!(editor.size.height, px(180.));
        let position = editor.center();
        let scroll = h.update(cx, |v, _, _| v.scroll.pipeline.handle())?;
        let offset = scroll.offset();
        let wheel = |cx: &mut VisualTestContext, delta| {
            cx.update(|w, cx| {
                w.simulate_mouse_move(position, cx);
                w.dispatch_event(
                    PlatformInput::Scroll(gpui::ScrollEvent {
                        position,
                        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta))),
                        ..Default::default()
                    }),
                    cx,
                );
            });
            draw_after(cx, 0);
        };
        wheel(cx, -64.);
        assert_eq!(offset, scroll.offset());
        wheel(cx, -8000.);
        assert_eq!(offset, scroll.offset());
        wheel(cx, -64.);
        assert!(scroll.offset().y < offset.y);
        Ok(())
    })
}

#[test]
fn pipeline_duplicate_names_keyboard_and_external_removal() -> Check {
    fixture(|h, cx, _| {
        h.update(cx, |v, _, _| {
            let mut s = v.model.snapshot.clone();
            s.library[1].display = s.library[0].display.clone();
            v.model.receive(s);
        })?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        h.update(cx, |v, w, cx| v.pipeline.trigger_focus.focus(w, cx))?;
        frames(cx);
        key(cx, "enter")?;
        for id in [
            "pipeline-filename",
            "pipeline-filename-0",
            "pipeline-filename-1",
        ] {
            assert!(bounds(cx, id)?.size.width > px(0.));
        }
        assert!(cx.debug_bounds("pipeline-filename-2").is_none());
        for (stroke, i) in [
            ("tab", 0),
            ("tab", 1),
            ("shift-tab", 0),
            ("down", 1),
            ("up", 0),
            ("down", 1),
        ] {
            key(cx, stroke)?;
            h.update(cx, |v, w, _| {
                assert!(v.pipeline.picker_focus.is_focused(w));
                assert_eq!(v.pipeline.highlighted, Some(i));
            })?;
        }
        key(cx, "enter")?;
        ready(h, cx)?;
        h.update(cx, |v, _, _| {
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[1].name)
            );
        })?;
        insert(h, cx, "# retain this")?;
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.library.swap(0, 1);
            v.event(Event::Snapshot(Box::new(s.clone())), w, cx);
            assert_eq!(v.pipeline.editor.target.as_ref(), Some(&s.library[0].name));
            s.library.clear();
            s.settings.active_profile = None;
            s.profiles = Some(0);
            s.state = crate::bridge::State::Stopped;
            v.event(Event::Snapshot(Box::new(s)), w, cx);
            assert_eq!(v.pipeline.editor.load, Load::Missing);
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "# retain this");
        })?;
        control(h, cx, Control::Save(Layer::Profile))?;
        control(h, cx, Control::View)?;
        h.update(cx, |v, _, _| {
            assert!(!v.model.drawer() && v.model.pending.is_none() && v.pipeline.editor.dirty);
        })?;
        control(h, cx, Control::Discard)?;
        h.update(cx, |v, _, cx| {
            assert_eq!(v.pipeline.editor.load, Load::Empty);
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "");
        })?;
        assert!(cx.debug_bounds("pipeline-editor").is_none());
        Ok(())
    })
}

#[test]
fn pipeline_global_diagnostics_clear_and_idle() -> Check {
    fixture(|h, cx, events| {
        control(h, cx, Control::Toggle(Layer::Global))?;
        control(h, cx, Control::Clear(Layer::Global))?;
        control(h, cx, Control::Cancel)?;
        h.update(cx, |v, _, _| {
            assert!(v.pipeline.clear.is_none() && v.model.pending.is_none());
        })?;
        control(h, cx, Control::Clear(Layer::Global))?;
        control(h, cx, Control::ConfirmClear(Layer::Global))?;
        complete(h, cx, events)?;
        h.update(cx, |v, w, cx| {
            assert_eq!(v.fields.yaml.read(cx).text(), "");
            v.fields.yaml.update(cx, |f, cx| {
                f.replace_text_in_range(None, "append-rules: 7", w, cx);
            });
        })?;
        draw_after(cx, 120);
        assert!(cx.debug_bounds("pipeline-hint").is_none());
        draw_after(cx, 240);
        frames(cx);
        assert!(cx.debug_bounds("pipeline-hint").is_some());
        h.update(cx, |v, _, _| {
            assert!(matches!(
                &v.pipeline.hints.errors[..],
                [(
                    Layer::Global,
                    mihomo_config::diagnostics::Problem::InvalidDirective { .. }
                )]
            ));
        })?;
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            assert_eq!(w.simulate_next_frame(cx), 0);
        });
        Ok(())
    })
}

#[test]
fn pipeline_mode_flight_locks_editor_and_rebinds_only_selected_profile() -> Check {
    use mihomo_backend::ProfileMode::{ExtractNodes, Preserve};
    fixture(|h, cx, events| {
        let original = h.update(cx, |v, _, _| v.model.snapshot.library[0].clone())?;
        control(h, cx, Control::SetMode(Preserve))?;
        h.update(cx, |v, _, _| assert!(v.model.pending.is_none()))?;
        press(cx, "pipeline-enable")?;
        h.update(cx, |v, _, _| {
            assert!(v.pipeline.switching_mode());
            assert_eq!(v.model.snapshot.library[0].mode, Preserve);
        })?;
        complete(h, cx, events)?;
        assert!(cx.debug_bounds("pipeline-enable").is_none());
        h.update(cx, |v, _, _| {
            let p = &v.model.snapshot.library[0];
            assert_ne!(p.revision, original.revision);
            assert_eq!(p.mode, ExtractNodes);
            assert_eq!(v.pipeline.summary.as_deref(), Some("2 个节点"));
            assert!(!v.pipeline.switching_mode());
        })?;
        press(cx, "pipeline-preserve")?;
        complete(h, cx, events)?;
        control(h, cx, Control::Select(1))?;
        ready(h, cx)?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        insert(h, cx, "prepend-rules: ['DOMAIN,example.net,DIRECT']")?;
        control(h, cx, Control::SetMode(ExtractNodes))?;
        h.update(cx, |v, _, _| assert!(v.model.pending.is_none()))?;
        control(h, cx, Control::Save(Layer::Profile))?;
        complete(h, cx, events)?;
        h.update(cx, |v, w, cx| {
            v.fields.profile_yaml.read(cx).focus.clone().focus(w, cx);
        })?;
        control(h, cx, Control::SetMode(ExtractNodes))?;
        assert!(cx.debug_bounds("pipeline-locked").is_some());
        control(h, cx, Control::Select(0))?;
        h.update(cx, |v, w, cx| {
            assert!(v.pipeline.switching_mode());
            assert!(!v.fields.profile_yaml.read(cx).focus.is_focused(w));
            assert_eq!(v.model.snapshot.library[1].mode, Preserve);
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[1].name)
            );
        })?;
        complete(h, cx, events)?;
        h.update(cx, |v, _, cx| {
            let s = &v.model.snapshot;
            assert_eq!(s.settings.active_profile.as_ref(), Some(&original.name));
            assert_eq!(s.library[0].mode, Preserve);
            assert_eq!(s.library[1].mode, ExtractNodes);
            assert!(
                v.fields
                    .profile_yaml
                    .read(cx)
                    .text()
                    .contains("example.net")
            );
            assert!(!v.pipeline.editor.dirty);
        })?;
        assert!(cx.debug_bounds("pipeline-locked").is_none());
        Ok(())
    })
}

#[test]
fn pipeline_invalid_extraction_preserves_confirmed_recipe_and_revision() -> Check {
    use crate::bridge::{Command, catalog::ProfileOp};
    use mihomo_backend::ProfileMode::{ExtractNodes, Preserve};
    fixture(|h, cx, events| {
        let op = ProfileOp::Import {
            name: "direct-only.yaml".parse()?,
            display: "仅直连".into(),
            url: "https://direct.example/fixture".into(),
            options: mihomo_backend::SubscriptionImportOptions {
                mode: Preserve,
                ..Default::default()
            },
        };
        h.update(cx, |v, _, cx| {
            v.dispatch(
                Action::Desk(Task::Submit),
                Command::Profile(Box::new(op)),
                cx,
            );
        })?;
        complete(h, cx, events)?;
        control(h, cx, Control::Select(3))?;
        ready(h, cx)?;
        let previous = h.update(cx, |v, _, _| v.model.snapshot.library[3].revision.clone())?;
        control(h, cx, Control::SetMode(ExtractNodes))?;
        let msg = "没有可提取的代理节点，请检查 proxies 列表或保留原配置";
        deliver(h, cx, events, Some(msg), None)?;
        h.update(cx, |v, _, _| {
            assert_eq!(v.model.notice, Some(msg));
            assert_eq!(v.model.snapshot.library[3].revision, previous);
            assert_eq!(v.model.snapshot.library[3].mode, Preserve);
            assert!(!v.pipeline.switching_mode());
            assert_eq!(v.pipeline.editor.load, Load::Ready);
        })?;
        Ok(())
    })
}

#[test]
fn pipeline_mode_blocks_composition_global_draft_and_switch_confirmation() -> Check {
    use mihomo_backend::ProfileMode::ExtractNodes;
    fixture(|h, cx, _| {
        let switch = Control::SetMode(ExtractNodes);
        control(h, cx, Control::Clear(Layer::Global))?;
        control(h, cx, switch)?;
        h.update(cx, |v, _, _| {
            assert_eq!(v.pipeline.clear, Some(Layer::Global));
        })?;
        control(h, cx, Control::Cancel)?;
        h.update(cx, |v, w, cx| {
            v.fields.yaml.update(cx, |f, cx| {
                f.replace_and_mark_text_in_range(None, "组", None, w, cx);
            });
        })?;
        control(h, cx, switch)?;
        h.update(cx, |v, w, cx| {
            assert!(v.model.pending.is_none());
            v.fields
                .yaml
                .update(cx, |f, cx| f.replace_text_in_range(None, "组装", w, cx));
        })?;
        control(h, cx, switch)?;
        h.update(cx, |v, _, cx| {
            assert!(v.model.pending.is_none());
            assert!(v.fields.yaml.read(cx).dirty());
            v.fields.yaml.update(cx, |f, cx| f.reset(String::new(), cx));
        })?;
        insert(h, cx, "# retain")?;
        control(h, cx, Control::Select(1))?;
        control(h, cx, switch)?;
        h.update(cx, |v, _, cx| {
            assert!(v.model.pending.is_none());
            assert!(v.pipeline.editor.switch.is_some());
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "# retain");
        })?;
        Ok(())
    })
}

#[test]
fn pipeline_runtime_difference_and_output_terminal() -> Check {
    use mihomo_backend::lifecycle::{AppliedConfig, LiveRuntime};
    fixture(|h, cx, _| {
        assert!(cx.debug_bounds("pipeline-live").is_none());
        h.update(cx, |v, _, cx| {
            let s = &mut v.model.snapshot;
            s.applied = Some(AppliedConfig {
                digest: mihomo_backend::update::Sha256Digest([1; 32]),
                runtime: LiveRuntime {
                    mixed_port: s.settings.runtime.mixed_port,
                    mode: s.settings.runtime.mode,
                    tun_enabled: !s.settings.runtime.tun.enable,
                },
            });
            s.sync = crate::bridge::ConfigSync::Pending;
            cx.notify();
        })?;
        frames(cx);
        assert!(cx.debug_bounds("pipeline-live").is_some());
        h.update(cx, |v, _, cx| {
            let scroll = v.scroll.pipeline.handle();
            scroll.set_offset(-scroll.max_offset());
            cx.notify();
        })?;
        frames(cx);
        press(cx, "pipeline-output")?;
        h.update(cx, |v, _, _| {
            assert!(matches!(&v.model.overlay, Overlay::Viewer(viewer)
                if viewer.source == Source::Effective && viewer.name.as_ref() == v.pipeline.editor.target.as_ref()));
        })?;
        Ok(())
    })
}

#[test]
fn pipeline_source_cards_open_raw_and_desktop_base_viewers() -> Check {
    fixture(|h, cx, _| {
        assert!(cx.debug_bounds("pipeline-view-raw").is_some());
        assert!(cx.debug_bounds("pipeline-view-base").is_some());
        press(cx, "pipeline-view-raw")?;
        let mut raw_ready = false;
        for _ in 0..500 {
            cx.run_until_parked();
            if h.update(cx, |v, _, _| {
                matches!(
                    &v.model.overlay,
                    Overlay::Viewer(viewer)
                        if viewer.source == Source::Raw
                            && matches!(viewer.data, diagnostics::Load::Ready(_))
                )
            })? {
                raw_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(raw_ready, "raw viewer read timed out");
        h.update(cx, |v, w, cx| v.activate(Action::Drawer(false), w, cx))?;
        frames(cx);

        press(cx, "pipeline-view-base")?;
        frames(cx);
        assert!(cx.debug_bounds("viewer-base-summary").is_some());
        h.update(cx, |v, _, _| {
            let Overlay::Viewer(viewer) = &v.model.overlay else {
                return Err("expected viewer overlay".to_owned());
            };
            assert_eq!(viewer.source, Source::Base);
            let diagnostics::Load::Ready(doc) = &viewer.data else {
                return Err("expected ready desktop base document".to_owned());
            };
            assert!(doc.text.contains("cn-domains"));
            assert!(doc.text.contains("enhanced-mode: fake-ip"));
            Ok::<_, String>(())
        })??;

        // Standalone Golden Base viewing still works when no profile is selected.
        h.update(cx, |v, w, cx| {
            v.activate(Action::Drawer(false), w, cx);
            v.model.snapshot.library.clear();
            v.pipeline.editor.target = None;
            v.activate(Action::Pipeline(Control::ViewSource(Source::Base)), w, cx);
        })?;
        frames(cx);
        h.update(cx, |v, _, _| {
            assert!(matches!(
                &v.model.overlay,
                Overlay::Viewer(viewer)
                    if viewer.name.is_none()
                        && viewer.source == Source::Base
                        && matches!(viewer.data, diagnostics::Load::Ready(_))
            ));
        })?;
        Ok(())
    })
}
