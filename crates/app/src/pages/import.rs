use crate::{
    components::{ActionButton as Button, SegmentedControl, ToggleSwitch, Ui, column, row},
    model::{Action, Key},
    typography::label,
    workspace::{Desk, ImportSource, Strip, Task},
};
use gpui::{Div, Role, div, prelude::*, px};

struct Presentation {
    source: Option<ImportSource>,
    remote: bool,
    submit: &'static str,
}

fn presentation(desk: &Desk) -> Presentation {
    let source = desk.creation_source();
    let (remote, submit) = match source {
        Some(ImportSource::Remote) => (true, "导入订阅"),
        Some(ImportSource::Links) => (false, "导入节点"),
        None => (
            desk.edit.as_ref().is_some_and(|target| target.remote),
            "保存更改",
        ),
    };
    Presentation {
        source,
        remote,
        submit,
    }
}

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
fn links_input(ui: &Ui<'_, '_>) -> Div {
    let f = ui.fields;
    column()
        .flex_none()
        .gap(px(4.))
        .child(
            row().justify_between().child(label("链接内容")).child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(ui.colors.secondary)
                    .child("明文显示 · 支持多行或 Base64"),
            ),
        )
        .child(
            div()
                .w_full()
                .flex_none()
                .min_w_0()
                .h(ui.fit(184., 104.))
                .child(f.links.clone()),
        )
}

fn input(title: &'static str, field: &gpui::Entity<crate::text_field::TextField>) -> Div {
    column()
        .gap(px(4.))
        .flex_none()
        .child(label(title))
        .child(field.clone())
}

fn remote_options(ui: &Ui<'_, '_>) -> Div {
    let d = &ui.model.desk;
    column()
        .flex_none()
        .gap(px(12.))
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
                .gap(px(16.))
                .child(label("更新间隔"))
                .child(div().flex_1().child(ui.fields.interval.clone())),
        )
        .child(
            column()
                .flex_none()
                .gap(px(4.))
                .child(switch(
                    ui,
                    "允许无效证书",
                    Task::Insecure,
                    Key::Insecure,
                    d.insecure,
                ))
                .child(
                    div()
                        .debug_selector(|| "edit-cert-hint".into())
                        .flex_none()
                        .text_size(px(12.))
                        .line_height(px(16.))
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
                ),
        )
}

fn form_body(ui: &Ui<'_, '_>, form: &Presentation) -> gpui::Stateful<Div> {
    let d = &ui.model.desk;
    let f = ui.fields;
    let mut body = column()
        .id("subscription-form")
        .debug_selector(|| "import-form-viewport".into())
        .min_h_0()
        .flex_1()
        .map(|el| ui.scroll.form.panel(ui, el, crate::scroll::Axis::Vertical))
        .gap(px(12.));
    if form.source == Some(ImportSource::Links) {
        return body
            .child(links_input(ui))
            .child(input("显示名称", &f.links_display))
            .child(input("配置标识", &f.links_slug));
    }
    if form.source.is_some() {
        body = body.child(input("订阅链接", &f.url));
    }
    body = body.child(input("显示名称", &f.display));
    if form.source.is_some() {
        body = body.child(input("配置标识", &f.slug));
    } else if form.remote {
        body = body.child(
            input("新订阅链接（可选）", &f.edit_url).child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(ui.colors.secondary)
                    .child("保存后点「刷新」即可从新链接下载。"),
            ),
        );
    }
    body = body.child(crate::components::divider(ui)).child(
        column()
            .flex_none()
            .gap(px(4.))
            .child(
                row()
                    .justify_between()
                    .child(label("配置模式"))
                    .child(SegmentedControl::strip(ui, Strip::Compilation)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(ui.colors.secondary)
                    .child(match d.mode {
                        mihomo_backend::ProfileMode::Preserve => {
                            "沿用原配置的分组与规则，可随时切换。"
                        }
                        mihomo_backend::ProfileMode::ExtractNodes => {
                            "仅使用节点，分组、解析与分流由 Clearway 提供。原文件不变。"
                        }
                    }),
            ),
    );
    if form.remote {
        body = body.child(remote_options(ui));
    }
    body
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let d = &ui.model.desk;
    let form = presentation(d);
    let error = if form.source == Some(ImportSource::Links) {
        ui.fields.links.read(ui.cx).limit_error().or(d.error)
    } else {
        d.error
    };
    super::panel(ui)
        .when(form.source.is_some(), |el| {
            el.child(
                row()
                    .flex_none()
                    .child(SegmentedControl::strip(ui, Strip::ImportSource)),
            )
        })
        .child(form_body(ui, &form))
        .when_some(error, |el, msg| {
            el.child(
                div()
                    .flex_none()
                    .text_color(ui.colors.critical)
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .child(msg),
            )
        })
        .child(
            super::footer(ui)
                .justify_end()
                .child(Button::Secondary.render(ui, "取消", Action::Drawer(false)))
                .child(Button::Primary.render(ui, form.submit, Action::Desk(Task::Submit))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_source_presentation_is_creation_only() {
        for import_source in [ImportSource::Remote, ImportSource::Links] {
            for editing in [false, true] {
                for remote in [false, true] {
                    let desk = Desk {
                        import_source,
                        edit: editing.then(|| crate::workspace::EditTarget {
                            name: "work.yaml".parse().unwrap(),
                            remote,
                        }),
                        ..Desk::default()
                    };
                    let form = presentation(&desk);
                    assert_eq!(form.source, (!editing).then_some(import_source));
                    let expected = if editing {
                        (remote, "保存更改")
                    } else if import_source == ImportSource::Links {
                        (false, "导入节点")
                    } else {
                        (true, "导入订阅")
                    };
                    assert_eq!((form.remote, form.submit), expected);
                }
            }
        }
    }
}
