use crate::{
    components::{ToggleSwitch, Ui, column, row},
    model::{Action, Setting},
    theme::{LINE, MUTED},
};
use gpui::{Div, Role, div, prelude::*, px, rgb, rgba};
pub(crate) fn drawer(ui: &Ui<'_, '_>) -> Div {
    let query = ui.fields.search.read(ui.cx).text().trim().to_lowercase();
    let id = gpui::SharedString::from(format!("uwp-list-{query}"));
    ui.scroll.uwp.identify(&id);
    let mut list = column()
        .id(id)
        .flex_1()
        .min_h_0()
        .map(|el| ui.scroll.uwp.panel(ui, el, crate::scroll::Axis::Vertical));
    let mut count = 0;
    if let Some(apps) = &ui.model.snapshot.apps {
        for (i, app) in apps
            .iter()
            .enumerate()
            .filter(|(_, a)| a.name.to_lowercase().contains(&query))
        {
            count += 1;
            let setting = Setting::Uwp(app.id);
            list = list.child(
                row()
                    .id(("uwp", i))
                    .tab_index(0)
                    .role(Role::Switch)
                    .aria_label(app.name.clone())
                    .aria_toggled(app.exempt.into())
                    .cursor_pointer()
                    .h(px(52.))
                    .flex_none()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgba(LINE))
                    .focus_visible(|s| s.bg(rgba(0x194b_b711)))
                    .child(div().flex_1().min_w_0().truncate().child(app.name.clone()))
                    .child(ToggleSwitch::track(
                        ui.model.switch_value(setting, app.exempt),
                        0.,
                    ))
                    .on_click(ui.cx.listener(move |this, _, w, cx| {
                        this.activate(Action::Toggle(setting), w, cx);
                    })),
            );
        }
    }
    if count == 0 {
        list = list.child(div().mt(px(18.)).text_color(rgb(MUTED)).child(
            if ui.model.pending.is_some() {
                "正在读取应用…"
            } else {
                "没有可显示的应用"
            },
        ));
    }
    super::panel(ui, 430., "WINDOWS  /  LOOPBACK", "回环豁免")
        .child(ui.fields.search.clone())
        .child(list)
}
