use crate::{
    bridge::{
        ConfigSync, Snapshot, State,
        catalog::{Profile, Remote},
    },
    components::{
        ActionButton as Button, Card, PageHeader, SegmentedControl, Ui, badge, column, divider, row,
    },
    format::date,
    model::{Action, Page},
    theme::Palette,
    typography::{body_strong, number},
    workspace::{Confirm, Strip, Task},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::{SourceKind, SubscriptionError as Failure, SubscriptionRefreshIssue as Issue};
pub(super) fn quota(ui: &Ui<'_, '_>, used: u64, total: u64, expire: u64) -> Div {
    let fraction = u128::from(used.min(total)) * 10000 / u128::from(total.max(1));
    let (amount, limit) = crate::format::quota(used, total);
    column()
        .gap(px(8.))
        .child(
            row()
                .justify_between()
                .text_color(ui.colors.secondary)
                .child(number(
                    if total == 0 {
                        amount
                    } else {
                        format!("{amount} / {limit}")
                    },
                    13.,
                ))
                .when(expire != 0, |el| {
                    el.child(number(format!("至 {}", date(expire)), 12.))
                }),
        )
        .when(total > 0, |el| {
            el.child(crate::components::progress(
                ui,
                f32::from(u16::try_from(fraction).unwrap_or(10_000)) / 10000.,
                ui.colors.accent,
            ))
        })
}
fn refresh_status(
    issue: Option<Issue>,
    updated: Option<u64>,
    colors: &Palette,
) -> (String, gpui::Rgba) {
    let Some(issue) = issue else {
        let status = updated.map_or_else(
            || "尚未刷新".into(),
            |ms| format!("更新于 {}", date(ms / 1000)),
        );
        return (status, colors.secondary);
    };
    let message = match issue {
        Issue::Download(Failure::InvalidUrl) => "刷新失败 · 链接无效",
        Issue::Download(Failure::InvalidHeader) => "刷新失败 · HTTP 头无效",
        Issue::Download(Failure::InvalidTimeout) => "刷新失败 · 超时设置无效",
        Issue::Download(Failure::InvalidProxy) => "刷新失败 · 代理不可用",
        Issue::Download(Failure::Transport) => "刷新失败 · 网络传输异常",
        Issue::Download(Failure::HttpStatus(code)) => {
            return (format!("刷新失败 · HTTP {code}"), colors.critical);
        }
        Issue::Download(Failure::InvalidRedirect) => "刷新失败 · 重定向无效",
        Issue::Download(Failure::RedirectLimit) => "刷新失败 · 重定向次数过多",
        Issue::Download(Failure::TooLarge) => "刷新失败 · 内容超过 8 MiB",
        Issue::Download(Failure::InvalidEncoding) => "刷新失败 · 编码异常",
        Issue::Download(Failure::HtmlResponse) => "刷新失败 · 返回了网页",
        Issue::Download(Failure::EmptyNodes) => "刷新失败 · 无可用节点",
        Issue::Download(Failure::InvalidProfile) => "刷新失败 · 配置未通过检查",
        Issue::Busy => "刷新未完成 · 系统正忙",
        Issue::Stale => "刷新未完成 · 配置已更改",
        Issue::NoSubscription => "刷新未完成 · 订阅不存在",
        Issue::MissingProfile => "刷新未完成 · 配置不存在",
        Issue::StorageOrSession => "刷新未完成 · 存储或会话异常",
        Issue::ReloadUnconfirmed => return ("已更新 · 生效待确认".into(), colors.caution),
        Issue::Unknown
        | Issue::Download(
            Failure::SubscriptionUrl | Failure::YamlInput | Failure::InvalidDisplayName,
        ) => "上次刷新未完成 · 请重试",
    };
    (message.into(), colors.critical)
}
fn details(ui: &Ui<'_, '_>, r: &Remote) -> Div {
    let schedule = if r.auto {
        r.effective
            .map_or_else(|| "跟随提供商".into(), |m| format!("每 {m} 分钟"))
    } else {
        "手动更新".into()
    };
    let (status, color) = refresh_status(r.issue, r.updated, ui.colors);
    column()
        .gap(px(8.))
        .child(
            div()
                .truncate()
                .text_size(px(13.))
                .text_color(ui.colors.secondary)
                .child(r.masked_url.clone()),
        )
        .when_some(r.usage, |el, u| {
            el.child(quota(
                ui,
                u.upload.saturating_add(u.download),
                u.total,
                u.expire,
            ))
        })
        .child(
            row()
                .min_w_0()
                .gap(px(12.))
                .text_size(px(12.))
                .text_color(ui.colors.secondary)
                .child(number(schedule, 12.).flex_none().whitespace_nowrap())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_color(color)
                        .child(status),
                ),
        )
}
pub(super) fn override_status(s: &Snapshot, edited: bool) -> &'static str {
    if edited {
        return "未保存";
    }
    match s.sync {
        ConfigSync::Pending => "配置有更改待应用",
        ConfigSync::Unknown => "配置状态待确认",
        ConfigSync::Current if s.settings.override_yaml.is_none() => "未配置",
        ConfigSync::Current if s.state == State::Running => "已生效",
        ConfigSync::Current => "已保存",
    }
}

pub(super) fn profile_status(s: &Snapshot) -> &'static str {
    if s.state != State::Running {
        return "上次使用";
    }
    match s.sync {
        ConfigSync::Current => "当前使用",
        ConfigSync::Pending => "使用中 · 更改待应用",
        ConfigSync::Unknown => "使用中 · 配置待确认",
    }
}

pub(super) fn profile_action(
    s: &Snapshot,
    active: bool,
    i: usize,
) -> Option<(&'static str, Action)> {
    if active && s.state == State::Running {
        super::sync_action(s.sync)
    } else if s.state.can_start() || s.state == State::Running {
        Some(("启用", Action::Desk(Task::Activate(i))))
    } else {
        None
    }
}

fn card(ui: &Ui<'_, '_>, p: &Profile, i: usize) -> Div {
    let s = &ui.model.snapshot;
    let active = s.settings.active_profile.as_ref() == Some(&p.name);
    let source = match p.remote.as_ref().map(|r| r.kind) {
        None => "本地配置",
        Some(Some(SourceKind::ShareLinks)) => "远程订阅 · 分享链接",
        Some(Some(SourceKind::ClashProxiesFragment)) => "远程订阅 · 节点片段",
        Some(_) => "远程订阅 · 完整配置",
    };
    let button = |kind: Button, label, t| kind.render_in(ui, i, label, Action::Desk(t));
    let deleting = matches!(&ui.model.desk.confirm, Confirm::Delete(target) if target == &p.name);
    let actions = if deleting {
        row()
            .justify_between()
            .child(div().text_size(px(13.)).child("删除此配置及其订阅记录？"))
            .child(
                row()
                    .gap(px(8.))
                    .child(button(Button::Ghost, "取消", Task::Cancel))
                    .child(button(Button::Destructive, "确认删除", Task::ConfirmDelete)),
            )
    } else {
        let activate =
            profile_action(s, active, i).filter(|_| !(active && s.state == State::Running));
        row()
            .justify_between()
            .child(
                row()
                    .gap(px(4.))
                    .when_some(activate, |el, (label, action)| {
                        el.child(Button::Secondary.render_in(ui, i, label, action))
                    })
                    .child(
                        button(Button::Ghost, "检查", Task::Validate(i))
                            .when(activate.is_none(), gpui::Styled::pl_0),
                    )
                    .when(p.remote.is_some(), |el| {
                        el.child(button(Button::Ghost, "刷新", Task::Refresh(i)))
                    }),
            )
            .child(
                row()
                    .gap(px(4.))
                    .child(Button::Ghost.render_in(
                        ui,
                        i,
                        "查看",
                        Action::Inspect(crate::diagnostics::Operation::View(i)),
                    ))
                    .child(button(Button::Ghost, "编辑", Task::Edit(i)))
                    .child(
                        button(Button::Destructive, "删除", Task::Remove(i)).map(Button::trailing),
                    ),
            )
    };
    Card::panel(ui)
        .px(px(20.))
        .pt(ui.fit(16., 12.))
        .pb(px(8.))
        .gap(ui.fit(12., 8.))
        .when(active, |el| {
            el.child(crate::surface::indicator(ui.colors, 32.))
        })
        .child(
            row()
                .gap(px(8.))
                .child(body_strong(p.display.clone()).min_w_0().truncate())
                .when(active, |el| {
                    el.child(
                        badge(ui, profile_status(s))
                            .bg(ui.colors.accent.alpha(0.08))
                            .text_color(ui.colors.accent),
                    )
                })
                .when(p.mode == mihomo_backend::ProfileMode::ExtractNodes, |el| {
                    el.child(badge(ui, "仅提取节点"))
                })
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .text_color(ui.colors.secondary)
                        .text_size(px(12.))
                        .child(source),
                ),
        )
        .when_some(p.remote.as_ref(), |el, r| el.child(details(ui, r)))
        .child(divider(ui))
        .child(actions)
}
fn profiles(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    column()
        .min_h_0()
        .flex_1()
        .gap(ui.fit(16., 12.))
        .child(
            row()
                .flex_none()
                .gap(px(8.))
                .child(Button::Primary.render(ui, "从链接导入", Action::Desk(Task::Import)))
                .child(Button::Secondary.render(ui, "导入本地 YAML", Action::Desk(Task::Local)))
                .child(div().flex_1())
                .child(
                    Button::Ghost
                        .render(ui, "全部刷新", Action::Desk(Task::RefreshAll))
                        .map(Button::trailing),
                ),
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
                .gap(px(8.))
                .pb(px(8.))
                .when(
                    s.state == State::Failed(mihomo_backend::lifecycle::CoreFailure::StopTimeout),
                    |el| el.child(super::stopped(ui)),
                )
                .when(s.library.is_empty(), |el| {
                    let (title, detail) = if s.profiles.is_some() {
                        ("暂无配置", "请从链接或本地 YAML 导入。")
                    } else {
                        ("无法读取配置列表", "请检查文件权限后刷新。")
                    };
                    el.child(crate::components::empty_state(
                        ui,
                        title,
                        Some(detail),
                        None,
                    ))
                })
                .children(s.library.iter().enumerate().map(|(i, p)| card(ui, p, i))),
        )
}
fn editor(ui: &Ui<'_, '_>) -> Div {
    let d = &ui.model.desk;
    let s = &ui.model.snapshot;
    let edited = ui.fields.yaml.read(ui.cx).dirty();
    Card::panel(ui)
        .p(px(16.))
        .min_h_0()
        .flex_1()
        .gap(px(12.))
        .child(
            row()
                .flex_none()
                .justify_between()
                .child(body_strong("YAML 覆写"))
                .child(badge(ui, override_status(s, edited)).when(edited, |el| {
                    el.bg(ui.colors.caution_bg).text_color(ui.colors.caution)
                })),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .when(!ui.inert, |el| el.child(ui.fields.yaml.clone())),
        )
        .when_some(d.error, |el, msg| {
            el.child(
                div()
                    .text_color(ui.colors.critical)
                    .text_size(px(13.))
                    .child(msg),
            )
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
                let save = if s.state == State::Running {
                    "保存并应用"
                } else {
                    "保存覆写"
                };
                el.child(
                    Button::Destructive
                        .render(ui, "清空覆写", Action::Desk(Task::Clear))
                        .pl_0(),
                )
                .when(edited || s.sync == ConfigSync::Current, |el| {
                    el.child(Button::Primary.render(ui, save, Action::Desk(Task::SaveYaml)))
                })
            },
        ))
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let yaml = ui.model.desk.tab == 1;
    column()
        .child(PageHeader::with_actions(
            ui,
            Page::Profiles,
            super::sync_banner(ui).unwrap_or_else(|| {
                div().child(if yaml {
                    "先应用全局覆写，再应用界面设置。留空可清除覆写。"
                } else {
                    "启用配置时会同时应用全局覆写和已保存的设置。"
                })
            }),
            SegmentedControl::strip(ui, Strip::Tab),
        ))
        .child(if yaml { editor(ui) } else { profiles(ui) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mihomo_backend::lifecycle::CoreFailure;

    #[test]
    fn card_diagnostics_are_specific_and_distinguish_a_saved_update() {
        let fallback = "上次刷新未完成 · 请重试";
        for appearance in [gpui::WindowAppearance::Light, gpui::WindowAppearance::Dark] {
            let colors = Palette::for_appearance(appearance);
            let status = |issue| refresh_status(Some(issue), Some(1_797_120_000_000), colors);
            for (error, text) in [
                (Failure::InvalidUrl, "刷新失败 · 链接无效"),
                (Failure::InvalidHeader, "刷新失败 · HTTP 头无效"),
                (Failure::InvalidTimeout, "刷新失败 · 超时设置无效"),
                (Failure::InvalidProxy, "刷新失败 · 代理不可用"),
                (Failure::Transport, "刷新失败 · 网络传输异常"),
                (Failure::HttpStatus(206), "刷新失败 · HTTP 206"),
                (Failure::HttpStatus(u16::MAX), "刷新失败 · HTTP 65535"),
                (Failure::InvalidRedirect, "刷新失败 · 重定向无效"),
                (Failure::RedirectLimit, "刷新失败 · 重定向次数过多"),
                (Failure::TooLarge, "刷新失败 · 内容超过 8 MiB"),
                (Failure::InvalidEncoding, "刷新失败 · 编码异常"),
                (Failure::HtmlResponse, "刷新失败 · 返回了网页"),
                (Failure::EmptyNodes, "刷新失败 · 无可用节点"),
                (Failure::InvalidProfile, "刷新失败 · 配置未通过检查"),
                (Failure::SubscriptionUrl, fallback),
                (Failure::YamlInput, fallback),
                (Failure::InvalidDisplayName, fallback),
            ] {
                assert_eq!(
                    status(Issue::Download(error)),
                    (text.into(), colors.critical)
                );
            }
            for (issue, text) in [
                (Issue::Busy, "刷新未完成 · 系统正忙"),
                (Issue::Stale, "刷新未完成 · 配置已更改"),
                (Issue::NoSubscription, "刷新未完成 · 订阅不存在"),
                (Issue::MissingProfile, "刷新未完成 · 配置不存在"),
                (Issue::StorageOrSession, "刷新未完成 · 存储或会话异常"),
                (Issue::Unknown, fallback),
            ] {
                assert_eq!(status(issue), (text.into(), colors.critical));
            }
            assert_eq!(
                status(Issue::ReloadUnconfirmed),
                ("已更新 · 生效待确认".into(), colors.caution)
            );
            assert_eq!(
                refresh_status(None, None, colors),
                ("尚未刷新".into(), colors.secondary)
            );
            assert_eq!(
                refresh_status(None, Some(1000), colors),
                (format!("更新于 {}", date(1)), colors.secondary)
            );
        }
    }

    #[test]
    fn recovery_actions_agree_across_pages() {
        let mut s = Snapshot::empty(State::Retrying);
        let activate = Some(("启用", Action::Desk(Task::Activate(0))));
        assert_eq!(super::super::core_action(&s), ("立即启动", Action::Start));
        assert_eq!(profile_action(&s, false, 0), activate);
        for reason in [
            CoreFailure::InvalidConfig,
            CoreFailure::IntegrityCheck,
            CoreFailure::Spawn,
            CoreFailure::HealthCheck,
            CoreFailure::CrashLoop,
        ] {
            s.state = State::Failed(reason);
            assert_eq!(super::super::core_action(&s).1, Action::Start);
            assert_eq!(profile_action(&s, true, 0), activate);
        }
        s.state = State::Failed(CoreFailure::StopTimeout);
        s.profiles = Some(0);
        assert_eq!(super::super::core_action(&s), ("重试停止", Action::Stop));
        assert_eq!(profile_action(&s, false, 0), None);
        s.state = State::Stopped;
        assert_eq!(super::super::core_action(&s).1, Action::ChooseProfile);
    }

    #[test]
    fn apply_targets_the_current_profile_and_includes_cleared_overrides() {
        let mut s = Snapshot::empty(State::Running);
        s.settings.override_yaml = Some("{}".into());
        assert_eq!(override_status(&s, false), "已生效");
        assert_eq!(profile_action(&s, true, 0), None);
        s.sync = ConfigSync::Pending;
        assert!(profile_status(&s).contains("待应用"));
        assert!(override_status(&s, false).contains("待应用"));
        assert_eq!(
            profile_action(&s, true, 0),
            Some(("应用更改", Action::Reload))
        );
        assert_eq!(
            profile_action(&s, false, 1),
            Some(("启用", Action::Desk(Task::Activate(1))))
        );
        s.settings.override_yaml = None;
        assert!(override_status(&s, false).contains("待应用"));
        s.sync = ConfigSync::Unknown;
        assert!(override_status(&s, false).contains("待确认"));
        assert_eq!(
            profile_action(&s, true, 0),
            Some(("刷新状态", Action::Refresh))
        );
    }
}
