//! The header owns the trigger. Only the list is deferred, with its own
//! scroll viewport and keyboard focus independent of the mounted YAML field.
use super::{Control, Profile, Ui, action, column, icons, label, row, surface};
use crate::{
    components::badge,
    model::{Key, Page},
    shell::Meridian,
    theme::mix,
    typography::caption,
};
use gpui::{
    Anchor, AvailableSpace, Div, MouseDownEvent, Role, ScrollEvent, anchored, canvas, div, point,
    prelude::*, px,
};

const ROW: f32 = 36.;

fn identity(ui: &Ui<'_, '_>, profile: &Profile, index: Option<usize>) -> Div {
    let library = &ui.model.snapshot.library;
    let duplicate = if library.len() <= 32 {
        library
            .iter()
            .any(|other| other.name != profile.name && other.display == profile.display)
    } else {
        ui.model.duplicate_displays.contains(&profile.display)
    };
    row()
        .flex_1()
        .min_w_0()
        .gap(px(6.))
        .child(label(profile.display.clone()).min_w_0().truncate())
        .when(duplicate, |el| {
            el.child(
                caption(profile.name.as_str())
                    .debug_selector(move || {
                        index.map_or_else(
                            || "pipeline-filename".into(),
                            |i| format!("pipeline-filename-{i}"),
                        )
                    })
                    .min_w_0()
                    .truncate()
                    .text_color(ui.colors.secondary),
            )
        })
}

fn current(ui: &Ui<'_, '_>) -> Div {
    badge(ui, "当前使用").text_color(ui.colors.accent)
}

fn choice(ui: &Ui<'_, '_>, i: usize) -> Div {
    let s = &ui.model.snapshot;
    let profile = &s.library[i];
    let name = profile.name.clone();
    let selected = ui.pipeline.editor.target.as_ref() == Some(&name);
    let active = s.settings.active_profile.as_ref() == Some(&name);
    let highlighted = ui.pipeline.highlighted == Some(i);
    let p = ui.colors;
    let generation = ui.model.interaction_generation;
    let button = row()
        .id(("pipeline-choice", i))
        .debug_selector(move || format!("pipeline-choice-{i}"))
        .role(Role::ListBoxOption)
        .aria_label(format!("{} · {name}", profile.display))
        .aria_selected(selected)
        .relative()
        .px(px(12.))
        .gap(px(8.))
        .size_full()
        .rounded(px(surface::CONTROL))
        .cursor_pointer()
        .when(selected, |el| {
            el.bg(p.attention_bg)
                .text_color(p.accent)
                .child(surface::indicator(p, 20.))
        })
        .when(highlighted, |el| {
            el.aria_active_descendant().bg(p.subtle_pressed)
        })
        .hover(move |style| style.bg(p.subtle_hover))
        .child(identity(ui, profile, Some(i)))
        .when(active, |el| el.child(current(ui)))
        .on_click(ui.cx.listener(move |view, _, w, cx| {
            if view.pipeline.picker
                && view.model.page == Page::Pipeline
                && !view.model.blocks_page()
                && view.model.interaction_generation == generation
                && view
                    .model
                    .snapshot
                    .library
                    .get(i)
                    .is_some_and(|p| p.name == name)
            {
                view.activate(action(Control::Select(i)), w, cx);
            }
        }));
    div().child(button)
}

fn popup(ui: &Ui<'_, '_>) -> impl IntoElement + use<> {
    let count = ui.model.snapshot.library.len();
    let height = ROW * crate::model::index(count.min(7)) + 8.;
    let outside = ui
        .cx
        .listener(|view, _: &MouseDownEvent, w, cx| view.dismiss_picker(w, cx));
    let wheel = ui
        .cx
        .listener(|view, _: &ScrollEvent, w, cx| view.dismiss_picker(w, cx));
    let menu = column()
        .id("pipeline-menu")
        .debug_selector(|| "pipeline-menu".into())
        .role(Role::ListBox)
        .aria_label("选择配置")
        .key_context("PipelinePicker")
        .track_focus(&ui.pipeline.picker_focus)
        .on_key_down(ui.cx.listener(Meridian::picker_key))
        .relative()
        .flex_none()
        .h(px(height))
        .p(px(4.))
        .occlude()
        .child(surface::flyout(ui.colors))
        .child(super::super::table(
            ui,
            &ui.scroll.picker,
            "pipeline-choices",
            count,
            ROW,
            "暂无配置",
            choice,
        ))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), w, _| {
                    // Capture before the editor or document can consume the outside wheel.
                    w.on_mouse_event(move |event: &ScrollEvent, phase, w, cx| {
                        if phase.capture() && !bounds.contains(&event.position) {
                            wheel(event, w, cx);
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        );

    canvas(
        move |trigger, w, cx| {
            let width = (w.viewport_size().width - px(16.)).clamp(px(0.), px(360.));
            let menu = menu.w(width).on_mouse_down_out(move |event, w, cx| {
                // The trigger's click will toggle once on mouse up.
                if !trigger.contains(&event.position) {
                    outside(event, w, cx);
                }
            });
            let mut flyout = anchored()
                .attach(trigger, Anchor::BottomRight)
                .anchor(Anchor::TopRight)
                .offset(point(px(0.), px(4.)))
                .snap_to_window_with_margin(px(8.))
                .child(menu)
                .into_any_element();
            flyout.layout_as_root(AvailableSpace::min_size(), w, cx);
            w.defer_draw(flyout, gpui::Point::default(), 1, None);
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

pub(super) fn render(ui: &Ui<'_, '_>, selected: Option<&Profile>) -> Div {
    let s = &ui.model.snapshot;
    let empty = s.library.is_empty();
    let interactive =
        !empty && !ui.inert && ui.model.page == Page::Pipeline && !ui.model.blocks_page();
    let open = interactive && ui.pipeline.picker;
    let active = selected.is_some_and(|p| Some(&p.name) == s.settings.active_profile.as_ref());
    let placeholder = if empty {
        "暂无配置"
    } else {
        "选择配置"
    };
    let trigger = if interactive {
        let text = selected.map_or_else(
            || placeholder.to_owned(),
            |p| format!("{} · {}", p.display, p.name),
        );
        ui.button_in("pipeline-picker", 0, text, action(Control::Picker))
            .track_focus(&ui.pipeline.trigger_focus)
            .aria_expanded(open)
    } else {
        row().id("pipeline-picker").text_color(ui.colors.disabled)
    };
    let p = ui.colors;
    let hover = ui.model.value(Key::Hover("pipeline-picker", 0));
    let pressed = ui.model.value(Key::Press("pipeline-picker", 0));
    let fill = mix(
        mix(p.control, p.control_hover, hover),
        p.control_pressed,
        pressed,
    );
    let trigger = trigger
        .relative()
        .w_full()
        .h(px(32.))
        .px(px(12.))
        .gap(px(8.))
        .debug_selector(|| "pipeline-picker".into())
        .child(surface::control(p, fill, false, pressed))
        .child(selected.map_or_else(
            || label(placeholder).flex_1(),
            |profile| identity(ui, profile, None),
        ))
        .when(active, |el| el.child(current(ui)))
        .when(!empty, |el| el.child(icons::chevron(open)));
    div()
        .relative()
        .w(px(if empty { 128. } else { 328. }))
        .min_w_0()
        .child(trigger)
        .when(open, |el| el.child(popup(ui)))
}
