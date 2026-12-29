use crate::{
    components::{
        ActionButton as Button, SegmentedControl, ToggleSwitch, Ui, column, row, section,
    },
    model::{Action, Key},
    squircle::Surface,
    theme::{MUTED, RED},
    typography::{display, label},
    workspace::{Strip, Task},
};
use gpui::{Div, Role, div, prelude::*, px, rgb, rgba};
fn switch(ui: &Ui<'_, '_>, title: &'static str, t: Task, key: Key, on: bool) -> Div {
    row()
        .justify_between()
        .flex_none()
        .child(label(title))
        .child(
            ui.button(title, title, Action::Desk(t))
                .role(Role::Switch)
                .aria_toggled(on.into())
                .h(px(32.))
                .child(ToggleSwitch::track(ui.model.value(key), 0.)),
        )
}
fn form_body(ui: &Ui<'_, '_>, edit: bool, remote: bool) -> gpui::Stateful<Div> {
    let d = &ui.model.desk;
    let f = ui.fields;
    let mut body = column()
        .id("subscription-form")
        .min_h_0()
        .flex_1()
        .overflow_y_scroll()
        .gap(ui.fit(14., 10.));
    if !edit {
        body = body.child(f.url.clone());
    }
    body = body.child(f.display.clone());
    if !edit {
        body = body.child(f.slug.clone());
    }
    if remote {
        body = body
            .child(
                row()
                    .flex_none()
                    .justify_between()
                    .child(label("下载方式"))
                    .child(SegmentedControl::strip(ui, Strip::Strategy)),
            )
            .child(switch(ui, "自动更新", Task::Auto, Key::Auto, d.automatic))
            .child(
                row()
                    .flex_none()
                    .gap(px(18.))
                    .child(label("更新间隔"))
                    .child(div().flex_1().child(f.interval.clone())),
            )
            .child(switch(
                ui,
                "允许无效证书",
                Task::Insecure,
                Key::Insecure,
                d.insecure,
            ))
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(rgb(if d.insecure { RED } else { MUTED }))
                    .child(if d.insecure {
                        "证书验证已关闭，订阅内容可能被篡改。"
                    } else {
                        "默认验证 HTTPS 证书。订阅地址仅以脱敏形式显示。"
                    }),
            );
    }
    body
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let d = &ui.model.desk;
    let edit = d.edit.is_some();
    let remote = !edit
        || ui
            .model
            .snapshot
            .library
            .iter()
            .any(|p| Some(&p.name) == d.edit.as_ref() && p.remote.is_some());
    let body = form_body(ui, edit, remote);
    div()
        .absolute()
        .inset_0()
        .top(px(48.))
        .flex()
        .justify_end()
        .bg(rgba(0x151c_352e))
        .occlude()
        .p(ui.fit(22., 12.))
        .child(
            column()
                .relative()
                .w(px(478.))
                .h_full()
                .p(ui.fit(26., 18.))
                .gap(ui.fit(16., 9.))
                .child(
                    Surface {
                        fill: rgba(0xfdfd_fdfc).into(),
                        ..Surface::glass(1.)
                    }
                    .layer(22.),
                )
                .child(section("PROFILES  /  SUBSCRIPTION"))
                .child(
                    row()
                        .justify_between()
                        .child(display(
                            if edit {
                                "编辑配置"
                            } else {
                                "从链接导入"
                            },
                            26.,
                        ))
                        .child(Button::Ghost.render(ui, "取消", Action::Drawer(false))),
                )
                .child(body)
                .when_some(d.error, |el, msg| {
                    el.child(div().text_color(rgb(RED)).text_size(px(12.)).child(msg))
                })
                .child(row().justify_end().child(Button::Primary.render(
                    ui,
                    if edit { "保存更改" } else { "导入订阅" },
                    Action::Desk(Task::Submit),
                ))),
        )
}
