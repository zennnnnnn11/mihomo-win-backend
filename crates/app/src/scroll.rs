//! One wheel policy for GPUI viewports and the editor's positive document coordinates.
use crate::{
    components::Ui,
    motion::{Frame, Pace, Track},
};
use gpui::{
    Div, Pixels, Point, ScrollEvent, ScrollHandle, SharedString, Stateful, UniformList,
    UniformListScrollHandle, point, prelude::*, px,
};
use std::{cell::RefCell, rc::Rc, time::Instant};

type Offset = Point<Pixels>;

#[derive(Clone, Copy)]
pub(crate) enum Axis {
    Vertical,
    Horizontal,
    Editor,
}

impl Axis {
    fn delta(self, event: &ScrollEvent) -> Offset {
        let delta = event.delta.pixel_delta(px(if matches!(self, Self::Editor) {
            21.
        } else {
            20.
        }));
        match self {
            Self::Vertical => point(px(0.), delta.y),
            Self::Horizontal => point(if delta.x == px(0.) { delta.y } else { delta.x }, px(0.)),
            Self::Editor if event.modifiers.shift && delta.x == px(0.) => point(delta.y, px(0.)),
            Self::Editor => delta,
        }
    }
}

struct Travel {
    start: Offset,
    last: Offset,
    target: Offset,
    progress: Track,
}

#[derive(Default)]
pub(crate) struct Glide(Option<Travel>);

fn destination(current: Pixels, pending: Pixels, delta: Pixels, limit: Pixels) -> Pixels {
    // Accumulate notches in the same direction. Reverse from what is visible.
    let base = if (pending > current && delta > px(0.)) || (pending < current && delta < px(0.)) {
        current
    } else {
        pending
    };
    (base - delta).clamp(px(0.), limit)
}

impl Glide {
    pub(crate) fn wheel(
        &mut self,
        position: &mut Offset,
        limit: Offset,
        axis: Axis,
        event: &ScrollEvent,
        reduced: bool,
    ) -> bool {
        let delta = axis.delta(event);
        if delta == Offset::default() {
            return false;
        }
        let direct = event.delta.precise() || reduced;
        let pending = self
            .0
            .take()
            .filter(|t| !direct && t.last == *position)
            .map_or(*position, |t| t.target);
        let target = point(
            destination(position.x, pending.x, delta.x, limit.x),
            destination(position.y, pending.y, delta.y, limit.y),
        );
        if target == *position {
            return false;
        }
        if direct {
            *position = target;
        } else {
            let mut progress = Track::new(Pace::Scroll, 0.);
            progress.to(1., Instant::now());
            self.0 = Some(Travel {
                start: *position,
                last: *position,
                target,
                progress,
            });
        }
        true
    }

    pub(crate) fn advance(&mut self, position: &mut Offset, limit: Offset, frame: &mut Frame) {
        let Some(mut travel) = self.0.take() else {
            return;
        };
        // Layout clamps, scroll-to-item and caret navigation always take priority.
        if *position != travel.last {
            return;
        }
        travel.target = travel.target.min(&limit);
        if *position == travel.target {
            return;
        }
        let t = travel.progress.read(frame);
        if t >= 1. {
            *position = travel.target;
        } else {
            *position = travel.start + (travel.target - travel.start) * t;
            travel.last = *position;
            self.0 = Some(travel);
        }
    }
}

/// A virtual list uses this same base offset to pick the visible row range.
/// Keep the handles outside GPUI's ephemeral element tree.
#[derive(Default)]
pub(crate) struct Region {
    list: UniformListScrollHandle,
    identity: RefCell<SharedString>,
    glide: Rc<RefCell<Glide>>,
}

impl Region {
    pub(crate) fn handle(&self) -> ScrollHandle {
        self.list.0.borrow().base_handle.clone()
    }

    pub(crate) fn reveal_row(&self, index: usize) {
        self.cancel_glide();
        self.list
            .scroll_to_item(index, gpui::ScrollStrategy::Nearest);
    }

    pub(crate) fn cancel_glide(&self) {
        self.glide.take();
    }

    pub(crate) fn reset(&self) {
        self.handle().set_offset(Offset::default());
        self.glide.take();
    }

    pub(crate) fn identify(&self, id: &SharedString) {
        if *self.identity.borrow() != *id {
            self.reset();
            self.identity.replace(id.clone());
        }
    }

    pub(crate) fn panel(&self, ui: &Ui<'_, '_>, el: Stateful<Div>, axis: Axis) -> Stateful<Div> {
        self.bind(ui, el.track_scroll(&self.handle()), axis)
    }

    pub(crate) fn list(&self, ui: &Ui<'_, '_>, list: UniformList) -> UniformList {
        self.bind(ui, list.track_scroll(&self.list), Axis::Vertical)
    }

    pub(crate) fn document(&self, ui: &Ui<'_, '_>, list: UniformList) -> UniformList {
        self.bind(
            ui,
            list.with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
                .track_scroll(&self.list),
            Axis::Editor,
        )
    }

    fn bind<E: InteractiveElement + Styled>(&self, ui: &Ui<'_, '_>, el: E, axis: Axis) -> E {
        // Hidden clips and still updates tracked bounds. Scroll would also
        // install GPUI's wheel mutation ahead of our bubble listener.
        let el = el.overflow_hidden();
        if ui.inert {
            return el;
        }
        let handle = self.handle();
        let glide = self.glide.clone();
        el.on_scroll(ui.cx.listener(move |_, event, _, cx| {
            let mut position = handle.offset().map(|p| -p);
            if glide.borrow_mut().wheel(
                &mut position,
                handle.max_offset(),
                axis,
                event,
                cx.reduce_motion(),
            ) {
                handle.set_offset(position.map(|p| -p));
                cx.stop_propagation();
                cx.notify();
            }
        }))
    }

    fn advance(&self, frame: &mut Frame) {
        let mut glide = self.glide.borrow_mut();
        if glide.0.is_none() {
            return;
        }
        let handle = self.handle();
        let mut position = handle.offset().map(|p| -p);
        glide.advance(&mut position, handle.max_offset(), frame);
        handle.set_offset(position.map(|p| -p));
    }
}

#[derive(Default)]
pub(crate) struct Scrolls {
    pub(crate) overview: Region,
    pub(crate) preferences: Region,
    pub(crate) profiles: Region,
    pub(crate) pipeline: Region,
    pub(crate) picker: Region,
    pub(crate) groups: Region,
    pub(crate) nodes: Region,
    pub(crate) providers: Region,
    pub(crate) rules: Region,
    pub(crate) connections: Region,
    pub(crate) logs: Region,
    pub(crate) form: Region,
    pub(crate) uwp: Region,
    pub(crate) inspection: Region,
}

impl Scrolls {
    fn regions(&self) -> [&Region; 14] {
        [
            &self.overview,
            &self.preferences,
            &self.profiles,
            &self.pipeline,
            &self.picker,
            &self.groups,
            &self.nodes,
            &self.providers,
            &self.rules,
            &self.connections,
            &self.logs,
            &self.form,
            &self.uwp,
            &self.inspection,
        ]
    }

    pub(crate) fn advance(&self, frame: &mut Frame) {
        for region in self.regions() {
            region.advance(frame);
        }
    }

    pub(crate) fn cancel(&self) {
        for region in self.regions() {
            region.cancel_glide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, ScrollDelta};
    use std::time::Duration;

    fn lines(y: f32) -> ScrollEvent {
        ScrollEvent {
            delta: ScrollDelta::Lines(point(0., y)),
            ..Default::default()
        }
    }

    #[test]
    fn smooth_wheel_glides_accumulates_reverses_and_settles() {
        let mut glide = Glide::default();
        let mut pos = Offset::default();
        let limit = point(px(0.), px(500.));
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &lines(-3.), false));
        assert_eq!(pos.y, px(0.));

        let start = Instant::now();
        if let Some(travel) = &mut glide.0 {
            travel.progress = Track::new(Pace::Scroll, 0.);
            travel.progress.to(1., start);
        }
        let mut mid = Frame::at(start + Duration::from_millis(60), false);
        glide.advance(&mut pos, limit, &mut mid);
        assert!(mid.is_active());
        assert!(pos.y > px(10.) && pos.y < px(55.));
        let visible = pos.y;

        // Second notch in the same direction extends the pending target.
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &lines(-3.), false));
        let next_start = start + Duration::from_millis(60);
        if let Some(travel) = &mut glide.0 {
            assert_eq!(travel.target.y, px(120.));
            travel.progress = Track::new(Pace::Scroll, 0.);
            travel.progress.to(1., next_start);
        }
        let mut later = Frame::at(next_start + Duration::from_millis(60), false);
        glide.advance(&mut pos, limit, &mut later);
        assert!(pos.y > visible && pos.y < px(120.));

        // Reversing mid-glide pivots immediately from the current visible offset.
        let pivot = pos.y;
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &lines(1.), false));
        if let Some(travel) = &mut glide.0 {
            assert_eq!(travel.target.y, (pivot - px(20.)).max(px(0.)));
            travel.progress = Track::new(Pace::Scroll, 0.);
            travel.progress.to(1., next_start);
        }
        let mut settled = Frame::at(next_start + Duration::from_millis(320), false);
        glide.advance(&mut pos, limit, &mut settled);
        assert!(!settled.is_active());
        assert_eq!(pos.y, (pivot - px(20.)).max(px(0.)));
    }

    #[test]
    fn direct_modes_boundaries_and_external_clamps_behave_cleanly() {
        let mut glide = Glide::default();
        let mut pos = Offset::default();
        let limit = point(px(120.), px(100.));

        // Already at top edge: scrolling further up does not consume the event.
        assert!(!glide.wheel(&mut pos, limit, Axis::Vertical, &lines(3.), false));

        // Precise touchpad delta applies immediately without starting a glide.
        let precise = ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(0.), px(-24.5))),
            ..Default::default()
        };
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &precise, false));
        assert_eq!(pos.y, px(24.5));
        assert!(glide.0.is_none());

        // Reduced motion applies discrete lines immediately.
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &lines(-3.), true));
        assert_eq!(pos.y, px(84.5));
        assert!(glide.0.is_none());

        // Horizontal region maps vertical wheel to X; Shift+wheel in editor does the same.
        assert!(glide.wheel(&mut pos, limit, Axis::Horizontal, &lines(-2.), true));
        assert_eq!(pos.x, px(40.));
        let shifted = ScrollEvent {
            delta: ScrollDelta::Lines(point(0., -1.)),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(glide.wheel(&mut pos, limit, Axis::Editor, &shifted, true));
        assert_eq!(pos.x, px(61.));

        // External scroll mutation (e.g., layout clamp or caret jump) cancels an active glide.
        assert!(glide.wheel(&mut pos, limit, Axis::Vertical, &lines(-3.), false));
        pos.y = px(0.);
        let mut frame = Frame::new(false);
        glide.advance(&mut pos, limit, &mut frame);
        assert!(!frame.is_active());
        assert_eq!(pos.y, px(0.));
    }
}
