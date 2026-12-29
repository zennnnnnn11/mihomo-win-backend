use crate::{
    components::{ToggleSwitch, Ui, row},
    model::{Action, Setting},
    theme::LINE,
};
use gpui::{Div, Role, div, prelude::*, px, rgba};
fn app_row(ui: &Ui<'_, '_>, position: usize) -> Div {
    let model = ui.model;
    let Some(&index) = model.desk.apps.get(position) else {
        return div();
    };
    let Some(app) = model
        .snapshot
        .apps
        .as_ref()
        .and_then(|apps| apps.get(index))
    else {
        return div();
    };
    let setting = Setting::Uwp(app.id);
    row().border_b_1().border_color(rgba(LINE)).child(
        ui.button_in("uwp", index, "回环豁免", Action::Toggle(setting))
            .role(Role::Switch)
            .aria_label(app.name.clone())
            .aria_toggled(app.exempt.into())
            .w_full()
            .h(px(51.))
            .px(px(2.))
            .child(div().flex_1().min_w_0().truncate().child(app.name.clone()))
            .child(ToggleSwitch::track(
                model.switch_value(setting, app.exempt),
                ui.highlight_in("uwp", index),
            )),
    )
}

pub(crate) fn drawer(ui: &Ui<'_, '_>) -> Div {
    let desk = &ui.model.desk;
    let empty = if ui.model.pending == Some(Action::Drawer(true)) {
        "正在读取应用…"
    } else {
        "没有可显示的应用"
    };
    super::panel(ui, 430., "回环豁免")
        .child(ui.fields.search.clone())
        .child(super::table(
            ui,
            &ui.scroll.uwp,
            format!("uwp-{}", desk.app_query),
            desk.apps.len(),
            52.,
            empty,
            app_row,
        ))
}
