use super::*;

fn repeat_snapshot(h: Handle, cx: &mut VisualTestContext, target: usize) -> Check {
    h.update(cx, |v, w, cx| {
        let s = v.model.snapshot.clone();
        assert_eq!(
            v.pipeline.editor.target.as_ref(),
            Some(&s.library[target].name)
        );
        v.event(Event::Snapshot(Box::new(s.clone())), w, cx);
        assert_eq!(
            v.pipeline.editor.target.as_ref(),
            Some(&s.library[target].name)
        );
        assert_eq!(v.pipeline.editor.load, Load::Ready);
    })?;
    Ok(())
}

#[test]
fn clean_binding_follows_activation_even_away_from_pipeline() -> Check {
    fixture(|h, cx, events| {
        repeat_snapshot(h, cx, 0)?;
        h.update(cx, |v, w, cx| {
            v.activate(Action::Navigate(Page::Profiles), w, cx);
            v.activate(Action::Desk(Task::Activate(1)), w, cx);
        })?;
        complete(h, cx, events)?;
        repeat_snapshot(h, cx, 1)?;
        press(cx, "profile-override-0")?;
        ready(h, cx)?;
        repeat_snapshot(h, cx, 0)?;
        press(cx, "pipeline-picker")?;
        press(cx, "pipeline-choice-2")?;
        ready(h, cx)?;
        repeat_snapshot(h, cx, 2)?;
        h.update(cx, |v, w, cx| {
            let s = v.model.snapshot.clone();
            let mut unavailable = s.clone();
            unavailable.settings_readable = false;
            unavailable.settings.active_profile = None;
            v.event(Event::Snapshot(Box::new(unavailable)), w, cx);
            v.event(Event::Snapshot(Box::new(s)), w, cx);
            v.activate(Action::Navigate(Page::Profiles), w, cx);
            v.activate(Action::Navigate(Page::Pipeline), w, cx);
        })?;
        repeat_snapshot(h, cx, 2)?;
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.settings.active_profile = Some(s.library[0].name.clone());
            v.event(Event::Snapshot(Box::new(s)), w, cx);
        })?;
        ready(h, cx)?;
        repeat_snapshot(h, cx, 0)
    })
}

#[test]
fn dirty_activation_is_consumed_without_a_delayed_switch() -> Check {
    fixture(|h, cx, events| {
        control(h, cx, Control::Toggle(Layer::Profile))?;
        insert(h, cx, "mixed-port: 4321")?;
        h.update(cx, |v, w, cx| {
            v.activate(Action::Navigate(Page::Profiles), w, cx);
            v.activate(Action::Desk(Task::Activate(1)), w, cx);
        })?;
        complete(h, cx, events)?;
        h.update(cx, |v, w, cx| {
            v.activate(Action::Navigate(Page::Pipeline), w, cx);
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "mixed-port: 4321");
            assert!(v.pipeline.editor.dirty && v.pipeline.editor.switch.is_none());
        })?;
        control(h, cx, Control::Save(Layer::Profile))?;
        complete(h, cx, events)?;
        h.update(cx, |v, _, _| assert!(!v.pipeline.editor.dirty))?;
        repeat_snapshot(h, cx, 0)
    })
}

#[test]
fn activation_cannot_replace_a_preedit_before_observer_delivery() -> Check {
    fixture(|h, cx, _| {
        h.update(cx, |v, w, cx| {
            v.fields.profile_yaml.update(cx, |f, cx| {
                f.replace_and_mark_text_in_range(None, "草", None, w, cx);
            });
            let mut s = v.model.snapshot.clone();
            s.settings.active_profile = Some(s.library[1].name.clone());
            v.event(Event::Snapshot(Box::new(s)), w, cx);
            assert_eq!(v.fields.profile_yaml.read(cx).text(), "草");
            assert!(v.pipeline.editor.switch.is_none());
        })?;
        repeat_snapshot(h, cx, 0)
    })
}

#[test]
fn activation_during_write_never_replays_on_done() -> Check {
    for op in [
        Control::Save(Layer::Profile),
        Control::SetMode(mihomo_backend::ProfileMode::ExtractNodes),
    ] {
        fixture(|h, cx, events| {
            control(h, cx, op)?;
            h.update(cx, |v, _, _| {
                assert!(v.pipeline.editor.saving() || v.pipeline.switching_mode());
            })?;
            deliver(h, cx, events, None, Some(1))?;
            h.update(cx, |v, _, _| {
                assert!(!v.pipeline.editor.saving() && !v.pipeline.switching_mode());
                assert_eq!(
                    v.model.snapshot.settings.active_profile.as_ref(),
                    Some(&v.model.snapshot.library[1].name)
                );
            })?;
            repeat_snapshot(h, cx, 0)
        })?;
    }
    Ok(())
}

#[test]
fn pinned_switch_and_nested_clear_survive_collapsed_editor() -> Check {
    fixture(|h, cx, events| {
        control(h, cx, Control::Toggle(Layer::Profile))?;
        insert(h, cx, "mixed-port: 3456")?;
        control(h, cx, Control::Save(Layer::Profile))?;
        complete(h, cx, events)?;
        h.update(cx, |v, w, cx| {
            v.fields.profile_yaml.update(cx, |f, cx| {
                let end = f.text().encode_utf16().count();
                f.replace_text_in_range(Some(0..end), "", w, cx);
            });
        })?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        press(cx, "pipeline-picker")?;
        press(cx, "pipeline-choice-1")?;
        assert!(cx.debug_bounds("pipeline-editor").is_none());
        assert!(bounds(cx, "pipeline-switch")?.bottom() <= bounds(cx, "pipeline-document")?.top());
        press(cx, "pipeline-switch-cancel")?;
        assert!(cx.debug_bounds("pipeline-switch").is_none());
        control(h, cx, Control::Toggle(Layer::Global))?;
        press(cx, "pipeline-picker")?;
        press(cx, "pipeline-choice-1")?;
        let pinned = bounds(cx, "pipeline-switch")?;
        h.update(cx, |v, _, cx| {
            assert_eq!(v.pipeline.expanded, Some(Layer::Global));
            let scroll = v.scroll.pipeline.handle();
            scroll.set_offset(-scroll.max_offset());
            cx.notify();
        })?;
        frames(cx);
        assert_eq!(bounds(cx, "pipeline-switch")?, pinned);
        press(cx, "pipeline-switch-save")?;
        assert!(cx.debug_bounds("pipeline-switch-clear").is_some());
        press(cx, "pipeline-switch-cancel")?;
        assert!(cx.debug_bounds("pipeline-switch-save").is_some());
        press(cx, "pipeline-switch-save")?;
        press(cx, "pipeline-switch-clear")?;
        complete(h, cx, events)?;
        assert!(cx.debug_bounds("pipeline-switch").is_none());
        h.update(cx, |v, _, _| {
            assert!(!v.model.snapshot.library[0].has_override);
            assert_eq!(v.pipeline.expanded, Some(Layer::Global));
        })?;
        repeat_snapshot(h, cx, 1)?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        insert(h, cx, "# discard")?;
        control(h, cx, Control::Toggle(Layer::Profile))?;
        press(cx, "pipeline-picker")?;
        press(cx, "pipeline-choice-0")?;
        press(cx, "pipeline-switch-discard")?;
        ready(h, cx)?;
        assert!(cx.debug_bounds("pipeline-editor").is_none());
        repeat_snapshot(h, cx, 0)
    })
}
