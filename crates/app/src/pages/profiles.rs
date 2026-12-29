use crate::bridge::State;
use crate::{
    bridge::catalog::{Profile, Remote},
    components::{
        ActionButton as Button, CatalogHeader, GlassCard, SegmentedControl, Ui, column, divider,
        row,
    },
    model::{Action, Page},
    theme::{COBALT, GRAPHITE, MUTED, RED},
    typography::{display, number},
    workspace::{Confirm, Strip, Task},
};
use gpui::{Div, div, prelude::*, px, relative, rgb};
use mihomo_backend::SourceKind;
fn date(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|v| time::OffsetDateTime::from_unix_timestamp(v).ok())
        .map_or_else(
            || "—".into(),
            |v| format!("{:04}.{:02}.{:02}", v.year(), u8::from(v.month()), v.day()),
        )
}
fn quota(r: &Remote) -> Div {
    let Some(u) = r.usage else { return div() };
    let total = u.total;
    let used = u.upload.saturating_add(u.download);
    let fraction = u128::from(used.min(total)) * 10000 / u128::from(total.max(1));
    let gb = |n: u64| format!("{}.{}", n / 1_000_000_000, n % 1_000_000_000 / 100_000_000);
    column()
        .gap(px(7.))
        .child(
            row()
                .justify_between()
                .text_color(rgb(GRAPHITE))
                .child(number(
                    if total == 0 {
                        format!("{} GB", gb(used))
                    } else {
                        format!("{} / {} GB", gb(used), gb(total))
                    },
                    13.,
                ))
                .when(u.expire != 0, |el| {
                    el.child(number(format!("至 {}", date(u.expire)), 12.))
                }),
        )
        .when(total > 0, |el| {
            el.child(
                div()
                    .h(px(3.))
                    .rounded_full()
                    .bg(rgb(MUTED).alpha(0.14))
                    .child(
                        div()
                            .h_full()
                            .w(relative(
                                f32::from(u16::try_from(fraction).unwrap_or_default()) / 10000.,
                            ))
                            .rounded_full()
                            .bg(rgb(COBALT)),
                    ),
            )
        })
}
fn details(r: &Remote) -> Div {
    let schedule = if r.auto {
        r.effective
            .map_or_else(|| "跟随提供商".into(), |m| format!("每 {m} 分钟"))
    } else {
        "手动更新".into()
    };
    let status = if r.failed {
        "上次刷新未完成 · 请重试".into()
    } else {
        r.updated.map_or_else(
            || "尚未刷新".into(),
            |ms| format!("更新于 {}", date(ms / 1000)),
        )
    };
    column()
        .gap(px(10.))
        .child(
            div()
                .truncate()
                .text_size(px(13.))
                .text_color(rgb(MUTED))
                .child(r.masked_url.clone()),
        )
        .when(r.usage.is_some(), |el| el.child(quota(r)))
        .child(
            row()
                .justify_between()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .child(number(schedule, 12.))
                .child(
                    div()
                        .text_color(rgb(if r.failed { RED } else { MUTED }))
                        .child(status),
                ),
        )
}
fn badge(text: &'static str) -> Div {
    div()
        .rounded_full()
        .px(px(10.))
        .py(px(2.))
        .flex_none()
        .text_size(px(12.))
        .bg(rgb(COBALT).alpha(0.07))
        .text_color(rgb(COBALT))
        .child(text)
}
fn card(ui: &Ui<'_, '_>, p: &Profile, i: usize) -> Div {
    let m = ui.model;
    let active = m.snapshot.settings.active_profile.as_ref() == Some(&p.name);
    let source = match p.remote.as_ref().map(|r| r.kind) {
        None => "本地配置",
        Some(Some(SourceKind::ShareLinks)) => "远程订阅 · 分享链接",
        Some(Some(SourceKind::ClashProxiesFragment)) => "远程订阅 · 节点片段",
        Some(_) => "远程订阅 · 完整配置",
    };
    let button = |kind: Button, label, t| {
        kind.render_in(ui, i, label, Action::Desk(t))
            .min_w(px(58.))
            .px(px(10.))
    };
    let deleting = matches!(&m.desk.confirm, Confirm::Delete(target) if target == &p.name);
    let actions = if deleting {
        row()
            .justify_between()
            .child(div().text_size(px(13.)).child("删除此配置及其订阅记录？"))
            .child(
                row()
                    .gap(px(6.))
                    .child(button(Button::Ghost, "取消", Task::Cancel))
                    .child(button(Button::Destructive, "确认删除", Task::ConfirmDelete)),
            )
    } else {
        row()
            .justify_between()
            .child(
                row()
                    .gap(px(6.))
                    .when(!active || m.snapshot.state != State::Running, |el| {
                        el.child(button(Button::Secondary, "启用", Task::Activate(i)))
                    })
                    .child(button(Button::Ghost, "预检", Task::Validate(i)))
                    .when(p.remote.is_some(), |el| {
                        el.child(button(Button::Ghost, "刷新", Task::Refresh(i)))
                    }),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        Button::Ghost
                            .render_in(
                                ui,
                                i,
                                "查看",
                                Action::Inspect(crate::diagnostics::Operation::View(i)),
                            )
                            .min_w(px(58.))
                            .px(px(10.)),
                    )
                    .child(button(Button::Ghost, "编辑", Task::Edit(i)))
                    .child(button(Button::Destructive, "删除", Task::Remove(i))),
            )
    };
    GlassCard::panel()
        .px(px(21.))
        .py(ui.fit(17., 13.))
        .gap(ui.fit(12., 9.))
        .child(
            row()
                .gap(px(10.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(17.))
                        .child(p.display.clone()),
                )
                .when(active, |el| el.child(badge("当前使用")))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(MUTED))
                        .text_size(px(12.))
                        .child(source),
                ),
        )
        .when_some(p.remote.as_ref(), |el, r| el.child(details(r)))
        .child(divider())
        .child(div().id(("profile", i)).child(actions))
}
fn profiles(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    column()
        .min_h_0()
        .flex_1()
        .gap(ui.fit(16., 11.))
        .child(
            row()
                .flex_none()
                .gap(px(9.))
                .child(Button::Primary.render(ui, "从链接导入", Action::Desk(Task::Import)))
                .child(Button::Secondary.render(ui, "导入本地 YAML", Action::Desk(Task::Local)))
                .child(div().flex_1())
                .child(Button::Ghost.render(ui, "全部刷新", Action::Desk(Task::RefreshAll))),
        )
        .child(
            column()
                .id("profiles-list")
                .min_h_0()
                .flex_1()
                .map(|el| {
                    ui.scroll
                        .profiles
                        .panel(ui, el, crate::scroll::Axis::Vertical)
                })
                .gap(px(15.))
                .pb(px(8.))
                .when(s.library.is_empty(), |el| {
                    el.child(
                        GlassCard::panel()
                            .p(px(24.))
                            .child("暂无配置，请从链接或本地 YAML 导入。"),
                    )
                })
                .children(s.library.iter().enumerate().map(|(i, p)| card(ui, p, i))),
        )
}
fn editor(ui: &Ui<'_, '_>) -> Div {
    let d = &ui.model.desk;
    let configured = ui.model.snapshot.settings.override_yaml.is_some();
    let active = configured && ui.model.snapshot.state == State::Running;
    column()
        .min_h_0()
        .flex_1()
        .gap(px(13.))
        .child(
            row()
                .flex_none()
                .justify_between()
                .child(display("Override YAML", 20.))
                .child(badge(if !configured {
                    "未配置"
                } else if active {
                    "已生效"
                } else {
                    "已保存"
                })),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .when(!ui.inert, |el| el.child(ui.fields.yaml.clone())),
        )
        .when_some(d.error, |el, msg| {
            el.child(div().text_color(rgb(RED)).text_size(px(13.)).child(msg))
        })
        .child(row().flex_none().justify_between().when_else(
            d.confirm == Confirm::ClearYaml,
            |el| {
                el.child(Button::Destructive.render(
                    ui,
                    "确认清空",
                    Action::Desk(Task::ConfirmClear),
                ))
                .child(Button::Ghost.render(
                    ui,
                    "取消",
                    Action::Desk(Task::Cancel),
                ))
            },
            |el| {
                el.child(Button::Destructive.render(ui, "清空覆写", Action::Desk(Task::Clear)))
                    .child(Button::Primary.render(ui, "保存并应用", Action::Desk(Task::SaveYaml)))
            },
        ))
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let yaml = ui.model.desk.tab == 1;
    column()
        .child(CatalogHeader::render(
            ui,
            Page::Profiles,
            if yaml {
                "优先级：全局覆写 > 界面设置 > 原始配置；留空即清除覆写。"
            } else {
                "管理本地配置、远程订阅与全局覆写。"
            },
        ))
        .child(
            row()
                .flex_none()
                .mb(ui.fit(18., 12.))
                .child(SegmentedControl::strip(ui, Strip::Tab)),
        )
        .child(if yaml { editor(ui) } else { profiles(ui) })
}
