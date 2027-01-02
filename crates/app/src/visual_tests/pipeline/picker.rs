use super::*;

fn wheel(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>, delta: f32) {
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
    frames(cx);
}

fn closed(cx: &mut VisualTestContext) {
    assert!(cx.debug_bounds("pipeline-menu").is_none());
    assert!(cx.debug_bounds("pipeline-choice-0").is_none());
}

#[test]
fn menu_occludes_mode_action_and_scrolls_independently() -> Check {
    fixture(|h, cx, events| {
        for _ in 0..9 {
            h.update(cx, |v, w, cx| v.activate(Action::Desk(Task::Local), w, cx))?;
            complete(h, cx, events)?;
        }
        control(h, cx, Control::Toggle(Layer::Global))?;
        let (page, list) = h.update(cx, |v, _, _| {
            assert_eq!(v.model.snapshot.library.len(), 12);
            (v.scroll.pipeline.handle(), v.scroll.picker.handle())
        })?;
        let before = bounds(cx, "pipeline-source")?;
        let limit = page.max_offset();
        let trigger = bounds(cx, "pipeline-picker")?;
        press(cx, "pipeline-picker")?;
        let menu = bounds(cx, "pipeline-menu")?;
        assert_eq!(menu.right(), trigger.right());
        assert_eq!(menu.top(), trigger.bottom() + px(4.));
        assert_eq!(menu.size, size(px(360.), px(260.)));
        assert_eq!(bounds(cx, "pipeline-source")?, before);
        assert_eq!(page.max_offset(), limit);
        cx.update(|w, cx| assert_eq!(w.simulate_next_frame(cx), 0));
        assert!(limit.y > px(0.));
        assert_eq!(list.max_offset().y, px(180.));
        assert!(cx.debug_bounds("pipeline-choice-11").is_none());
        assert_eq!(bounds(cx, "pipeline-choice-0")?.size.height, px(36.));
        wheel(cx, menu.center(), -500.);
        assert_eq!(list.offset().y, -px(180.));
        assert!(bounds(cx, "pipeline-choice-11")?.bottom() <= menu.bottom());
        wheel(cx, menu.center(), -500.);
        assert_eq!(page.offset().y, px(0.));
        key(cx, "shift-tab")?;
        key(cx, "enter")?;
        ready(h, cx)?;
        closed(cx);
        h.update(cx, |v, _, _| {
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[11].name)
            );
            assert_eq!(v.pipeline.expanded, Some(Layer::Global));
        })?;
        press(cx, "pipeline-picker")?;
        assert!(cx.debug_bounds("pipeline-choice-11").is_some());
        key(cx, "tab")?;
        assert_eq!(list.offset().y, px(0.));
        press(cx, "pipeline-choice-0")?;
        ready(h, cx)?;
        let enable = bounds(cx, "pipeline-enable")?.center();
        press(cx, "pipeline-picker")?;
        assert!(bounds(cx, "pipeline-choice-1")?.contains(&enable));
        press(cx, "pipeline-enable")?;
        ready(h, cx)?;
        closed(cx);
        h.update(cx, |v, _, _| {
            assert!(v.model.pending.is_none());
            assert_eq!(
                v.pipeline.editor.target.as_ref(),
                Some(&v.model.snapshot.library[1].name)
            );
            assert_eq!(
                v.model.snapshot.library[0].mode,
                mihomo_backend::ProfileMode::Preserve
            );
        })?;
        Ok(())
    })
}

#[test]
fn dismissal_preserves_outside_input_and_focus() -> Check {
    fixture(|h, cx, _| {
        press(cx, "pipeline-picker")?;
        assert!(cx.debug_bounds("pipeline-menu").is_some());
        press(cx, "pipeline-picker")?;
        closed(cx);
        press(cx, "pipeline-picker")?;
        key(cx, "escape")?;
        closed(cx);
        h.update(cx, |v, w, _| {
            assert!(v.pipeline.trigger_focus.is_focused(w));
        })?;
        key(cx, "enter")?;
        assert!(cx.debug_bounds("pipeline-menu").is_some());
        press(cx, "pipeline-global")?;
        closed(cx);
        let page = h.update(cx, |v, _, _| {
            assert_eq!(v.pipeline.expanded, Some(Layer::Global));
            v.scroll.pipeline.handle()
        })?;
        press(cx, "pipeline-picker")?;
        let source = bounds(cx, "pipeline-source")?;
        wheel(cx, point(source.left() + px(8.), source.center().y), -48.);
        closed(cx);
        assert_eq!(page.offset().y, -px(48.));
        press(cx, "pipeline-picker")?;
        cx.deactivate_window();
        frames(cx);
        closed(cx);
        cx.update(|w, _| w.activate_window());
        frames(cx);
        press(cx, "pipeline-picker")?;
        h.update(cx, |v, w, cx| {
            assert!(v.pipeline.picker);
            v.activate(Action::Inspect(diagnostics::Operation::View(0)), w, cx);
            assert!(v.model.blocks_page() && !v.pipeline.picker);
        })?;
        frames(cx);
        closed(cx);
        key(cx, "escape")?;
        h.update(cx, |v, _, _| assert!(!v.model.blocks_page()))?;
        press(cx, "pipeline-picker")?;
        h.update(cx, |v, w, cx| {
            assert!(v.pipeline.picker);
            v.activate(Action::Navigate(Page::Profiles), w, cx);
            assert!(!v.pipeline.picker);
        })?;
        frames(cx);
        closed(cx);
        Ok(())
    })
}

#[test]
fn changed_library_retires_popup_before_next_paint() -> Check {
    fixture(|h, cx, _| {
        press(cx, "pipeline-picker")?;
        let old = bounds(cx, "pipeline-choice-1")?.center();
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.library.swap(1, 2);
            v.event(Event::Snapshot(Box::new(s)), w, cx);
            assert!(!v.pipeline.picker);
        })?;
        cx.update(|w, cx| click(w, cx, old.x.into(), old.y.into()));
        frames(cx);
        closed(cx);
        h.update(cx, |v, _, _| {
            assert_eq!(
                v.pipeline.editor.target,
                v.model.snapshot.settings.active_profile
            );
        })?;
        press(cx, "pipeline-picker")?;
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.library.clear();
            s.profiles = Some(0);
            s.settings.active_profile = None;
            v.event(Event::Snapshot(Box::new(s)), w, cx);
        })?;
        frames(cx);
        press(cx, "pipeline-picker")?;
        closed(cx);
        h.update(cx, |v, _, _| {
            assert_eq!(v.pipeline.editor.load, Load::Empty);
        })?;
        Ok(())
    })
}
