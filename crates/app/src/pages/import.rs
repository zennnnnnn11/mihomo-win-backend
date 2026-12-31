use crate::{
    components::{ActionButton as Button, SegmentedControl, ToggleSwitch, Ui, column, row},
    model::{Action, Key},
    typography::label,
    workspace::{Strip, Task},
};
use gpui::{Div, Role, div, prelude::*, px};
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
                .child(ToggleSwitch::track(
                    ui,
                    ui.model.value(key),
                    title,
                    usize::MAX,
                )),
        )
}
fn form_body(ui: &Ui<'_, '_>, edit: bool, remote: bool) -> gpui::Stateful<Div> {
    let d = &ui.model.desk;
    let f = ui.fields;
    let mut body = column()
        .id("subscription-form")
        .min_h_0()
        .flex_1()
        .map(|el| ui.scroll.form.panel(ui, el, crate::scroll::Axis::Vertical))
        .gap(ui.fit(16., 12.));
    let input = |title, field: &gpui::Entity<crate::text_field::TextField>| {
        column()
            .gap(px(6.))
            .flex_none()
            .child(label(title))
            .child(field.clone())
    };
    if !edit {
        body = body.child(input("订阅链接", &f.url));
    }
    body = body.child(input("显示名称", &f.display));
    if !edit {
        body = body.child(input("配置标识", &f.slug));
    }
    body = body.child(crate::components::divider(ui)).child(
        column()
            .flex_none()
            .gap(px(6.))
            .child(
                row()
                    .justify_between()
                    .child(label("配置模式"))
                    .child(SegmentedControl::strip(ui, Strip::Compilation)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(ui.colors.secondary)
                    .child(match d.mode {
                        mihomo_backend::ProfileMode::Preserve => {
                            "沿用原配置的分组与规则，可随时切换。"
                        }
                        mihomo_backend::ProfileMode::ExtractNodes => {
                            "仅使用节点，分组、解析与分流由 Meridian 提供。原文件不变。"
                        }
                    }),
            ),
    );
    if remote {
        body = body
            .child(crate::components::divider(ui))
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
                    .text_color(if d.insecure {
                        ui.colors.critical
                    } else {
                        ui.colors.secondary
                    })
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
    super::panel(
        ui,
        478.,
        if edit {
            "编辑配置"
        } else {
            "从链接导入"
        },
    )
    .child(body)
    .when_some(d.error, |el, msg| {
        el.child(
            div()
                .text_color(ui.colors.critical)
                .text_size(px(12.))
                .child(msg),
        )
    })
    .child(
        super::footer(ui)
            .justify_end()
            .child(Button::Secondary.render(ui, "取消", Action::Drawer(false)))
            .child(Button::Primary.render(
                ui,
                if edit { "保存更改" } else { "导入订阅" },
                Action::Desk(Task::Submit),
            )),
    )
}
