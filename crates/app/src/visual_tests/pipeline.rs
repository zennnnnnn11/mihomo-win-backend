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

type Check = Result<(), Box<dyn std::error::Error>>;
type Handle = WindowHandle<Meridian>;
type Feed = tokio::sync::mpsc::UnboundedReceiver<Event>;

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
    for _ in 0..1000 {
        if let Ok(e) = events.try_recv() {
            let done = matches!(e, Event::Done(_));
            if let Event::Done(Err(error)) = &e {
                return Err(error.message().into());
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

#[test]
fn pipeline_sidebar_and_five_stages_fit_all_materials() -> Check {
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
        control(h, cx, Control::Toggle(Layer::Profile))?;
        for (width, height) in [(760., 550.), (1080., 710.)] {
            for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
                cx.update(|w, cx| {
                    cx.set_global(Appearance(appearance));
                    w.resize(size(px(width), px(height)));
                    w.bounds_changed(cx);
                });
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
                    frames(cx);
                    let mut prev = px(0.);
                    for (page, id) in Page::ALL.into_iter().zip(NAV_ICONS) {
                        let icon = cx.debug_bounds(id).ok_or("missing sidebar icon")?;
                        assert_eq!(icon.center().y, px(nav_center(page, px(height))));
                        assert!(icon.top() > prev);
                        prev = icon.bottom();
                    }
                    assert_eq!(
                        bounds(cx, "pipeline-editor")?.size.height,
                        px(if height < 640. { 180. } else { 240. })
                    );
                    let heading = bounds(cx, "page-heading")?;
                    let mut y = heading.bottom();
                    for id in [
                        "pipeline-source",
                        "pipeline-global",
                        "pipeline-local",
                        "pipeline-settings",
                        "pipeline-output",
                    ] {
                        let b = bounds(cx, id)?;
                        assert!(b.top() >= y && b.size.height > px(60.), "{id} {b:?}");
                        assert_eq!(b.left(), heading.left());
                        assert_eq!(b.right(), heading.right());
                        y = b.bottom();
                    }
                    h.update(cx, |v, _, cx| {
                        let scroll = v.scroll.pipeline.handle();
                        scroll.set_offset(-scroll.max_offset());
                        cx.notify();
                    })?;
                    frames(cx);
                    assert!(bounds(cx, "pipeline-output")?.bottom() <= px(height));
                }
            }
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
        assert!(cx.debug_bounds("pipeline-picker").is_none());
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
                assert_eq!(Some(&viewer.name),v.pipeline.editor.target.as_ref());
                assert_eq!(viewer.name,v.model.snapshot.library[1].name);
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
            let rows = &mut v.model.snapshot.library;
            rows[1].display = rows[0].display.clone();
        })?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        h.update(cx, |v, w, cx| {
            v.fields.profile_yaml.read(cx).focus.clone().focus(w, cx);
        })?;
        frames(cx);
        cx.simulate_keystrokes("ctrl-shift-tab");
        frames(cx);
        // GPUI button activation requires both a press and a release on the
        // same focus handle. Move from the picker to the second choice.
        for key in ["enter", "tab", "tab", "enter"] {
            let keystroke = gpui::Keystroke::parse(key)?;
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
        }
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
