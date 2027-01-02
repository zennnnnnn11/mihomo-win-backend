//! A single scrolling document. Both editor entities stay alive, but only
//! the expanded, interactive layer is ever mounted.
pub(crate) mod connector;
use crate::{
    bridge::{ConfigSync, State, catalog::Profile},
    components::{
        ActionButton as Button, Card, InfoBar, PageHeader, Ui, badge, column, divider, row,
    },
    icons::{self, NodeIcon},
    model::{Action, Group, Page, route_label},
    pipeline::{Control, Layer, Load, ModeGate},
    surface,
    typography::{body_strong, caption, label},
};
use gpui::{Div, div, img, prelude::*, px};
use mihomo_backend::ProfileMode;
use mihomo_config::diagnostics::{Owner, Problem};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Projection {
    pub(super) status: &'static str,
    pub(super) save: Option<&'static str>,
    pub(super) clear: bool,
    pub(super) view: Option<&'static str>,
}

pub(super) fn project(
    state: State,
    sync: ConfigSync,
    active: bool,
    configured: bool,
    dirty: bool,
    load: Load,
) -> Projection {
    let running = active && state == State::Running;
    let current = running && sync == ConfigSync::Current;
    let status = if dirty {
        "未保存"
    } else {
        match load {
            Load::Empty => "暂无配置",
            Load::Missing => "配置已删除",
            Load::Stale => "配置已更新",
            Load::Loading => "读取中",
            Load::Failed => "读取失败",
            Load::Ready => match sync {
                ConfigSync::Pending if active => "待应用",
                ConfigSync::Unknown if active => "状态待确认",
                ConfigSync::Current | ConfigSync::Pending | ConfigSync::Unknown => {
                    if !configured {
                        "未配置"
                    } else if current {
                        "已生效"
                    } else {
                        "已保存"
                    }
                }
            },
        }
    };
    let ready = load == Load::Ready;
    let view = match load {
        Load::Empty | Load::Missing => None,
        Load::Ready | Load::Loading | Load::Stale | Load::Failed => {
            Some(if dirty || running && !current {
                "查看已保存配置"
            } else if current {
                "查看生效配置"
            } else {
                "查看编译配置"
            })
        }
    };
    Projection {
        status,
        view,
        save: ready.then_some(if running {
            "保存并应用"
        } else {
            "保存覆写"
        }),
        clear: ready && (configured || dirty),
    }
}

pub(super) fn global_projection(s: &crate::bridge::Snapshot, edited: bool) -> Projection {
    project(
        s.state,
        s.sync,
        true,
        s.settings.override_yaml.is_some(),
        edited,
        Load::Ready,
    )
}

fn action(op: Control) -> Action {
    Action::Pipeline(op)
}

fn note(ui: &Ui<'_, '_>, text: impl Into<gpui::SharedString>) -> Div {
    label(text)
        .text_color(ui.colors.secondary)
        .text_size(px(13.))
        .line_height(px(20.))
}

const FLOW_DETAIL: &str = "从配置来源到最终输出，越靠下的设置优先级越高。";

fn header(ui: &Ui<'_, '_>, gate: ModeGate) -> Div {
    let dirty = gate.drafts.contains(&true);
    let text = if dirty {
        crate::pipeline::DIRTY_MODE
    } else {
        FLOW_DETAIL
    };
    PageHeader::with_actions(ui, Page::Pipeline, text, div())
        .when(dirty && ui.short, |el| el.child(note(ui, text)))
}

fn source_card(
    ui: &Ui<'_, '_>,
    active: bool,
    image: std::sync::Arc<gpui::Image>,
    title: &'static str,
    detail: String,
    footer: Div,
) -> Div {
    let p = ui.colors;
    let surface = if active {
        surface::card(p)
    } else {
        surface::card(p)
            .bg(p.card.opacity(0.35))
            .border_color(p.stroke_elevated)
            .border_dashed()
    };
    column()
        .relative()
        .flex_1()
        .min_w_0()
        .px(px(12.))
        .py(ui.fit(12., 8.))
        .child(surface)
        .when(active, |el| el.child(surface::indicator(p, 24.)))
        .child(
            row()
                .h(px(24.))
                .gap(px(8.))
                .child(img(image).size(px(24.)).flex_none())
                .child(
                    body_strong(title)
                        .min_w_0()
                        .truncate()
                        .text_color(if active { p.primary } else { p.secondary }),
                ),
        )
        .child(
            label(detail)
                .truncate()
                .mt(ui.fit(4., 0.))
                .text_size(ui.fit(14., 12.))
                .line_height(ui.fit(20., 16.))
                .text_color(p.secondary),
        )
        .child(footer.h(px(32.)).justify_between().gap(px(4.)))
}

#[derive(Clone, Copy)]
struct BranchSpec {
    mode: ProfileMode,
    title: &'static str,
    idle: &'static str,
    card_id: &'static str,
    switch_id: &'static str,
    index: usize,
}

fn source_branch(
    ui: &Ui<'_, '_>,
    spec: BranchSpec,
    image: std::sync::Arc<gpui::Image>,
    selected: Option<&Profile>,
    gate: ModeGate,
    status: &'static str,
    summary: &str,
) -> Div {
    let p = ui.colors;
    let quick = if ui.model.snapshot.library.is_empty() {
        "前往配置订阅"
    } else {
        "配置订阅"
    };
    let active = selected.is_some() && gate.current == Some(spec.mode);
    let switchable = selected.is_some() && gate.current != Some(spec.mode);
    let footer = if active {
        row()
            .child(caption(status).min_w_0().truncate().text_color(p.secondary))
            .child(
                Button::Ghost
                    .render_in(ui, spec.index, quick, Action::ChooseProfile)
                    .map(Button::trailing)
                    .text_color(p.accent),
            )
    } else if switchable {
        let enabled = gate.allows(spec.mode);
        row()
            .child(caption("未参与").text_color(p.secondary))
            .child(
                Button::Ghost
                    .enabled(ui, "启用", action(Control::SetMode(spec.mode)), enabled)
                    .debug_selector(move || spec.switch_id.into())
                    .map(Button::trailing)
                    .when(enabled, |b| b.text_color(p.accent)),
            )
    } else {
        row().child(caption("未参与").text_color(p.secondary)).when(
            spec.mode == ProfileMode::Preserve,
            |el| {
                el.child(
                    Button::Ghost
                        .render_in(ui, spec.index, quick, Action::ChooseProfile)
                        .map(Button::trailing)
                        .text_color(p.accent),
                )
            },
        )
    };
    let detail = if let Some(profile) = selected.filter(|_| active) {
        format!("{} · {summary}", profile.display)
    } else if selected.is_none() && spec.mode == ProfileMode::Preserve {
        summary.to_owned()
    } else {
        spec.idle.to_owned()
    };
    source_card(ui, active, image, spec.title, detail, footer)
        .debug_selector(move || spec.card_id.into())
}

fn sources(ui: &Ui<'_, '_>, selected: Option<&Profile>, gate: ModeGate) -> Div {
    let s = &ui.model.snapshot;
    let status = selected.map_or("未参与", |profile| {
        if s.settings.active_profile.as_ref() == Some(&profile.name) {
            super::profiles::profile_status(s)
        } else {
            "非当前配置"
        }
    });
    let summary = match ui.pipeline.editor.load {
        Load::Empty => "导入配置后即可组装",
        Load::Missing => "原配置已删除",
        Load::Failed | Load::Stale => "节点数未知",
        Load::Loading => "正在统计节点…",
        Load::Ready if ui.pipeline.switching_mode() => "正在切换模式…",
        Load::Ready => ui.pipeline.summary.as_deref().unwrap_or("节点数未知"),
    };
    let left = source_branch(
        ui,
        BranchSpec {
            mode: ProfileMode::Preserve,
            title: "保留原配置",
            idle: "沿用来源的规则、策略组与 DNS",
            card_id: "pipeline-profile-source",
            switch_id: "pipeline-preserve",
            index: 1,
        },
        icons::nav_image(Page::Profiles),
        selected,
        gate,
        status,
        summary,
    );
    let right = source_branch(
        ui,
        BranchSpec {
            mode: ProfileMode::ExtractNodes,
            title: "黄金配置 + 仅提取节点",
            idle: "内置桌面规则、DNS 与策略组",
            card_id: "pipeline-desktop-source",
            switch_id: "pipeline-enable",
            index: 2,
        },
        NodeIcon::Library.image(),
        selected,
        gate,
        status,
        summary,
    );
    let cards = row()
        .w_full()
        .flex_none()
        .gap(px(16.))
        .debug_selector(|| "pipeline-source".into())
        .child(left)
        .child(right);
    connector::sources(ui, cards, gate.current)
}

fn centered(content: impl IntoElement, expanded: bool) -> Div {
    column()
        .w_full()
        .flex_none()
        .items_center()
        .when(!expanded, |el| el.px(px(16.)))
        .child(
            column()
                .w_full()
                .flex_none()
                .when(!expanded, |el| el.max_w(px(560.)))
                .child(content),
        )
}

fn profile_label(ui: &Ui<'_, '_>, p: &Profile) -> Div {
    row()
        .flex_1()
        .min_w_0()
        .gap(px(8.))
        .child(label(p.display.clone()).flex_1().min_w_0().truncate())
        .child(note(ui, p.name.to_string()).max_w(px(180.)).truncate())
}

fn selector(ui: &Ui<'_, '_>, selected: Option<&Profile>) -> Div {
    let s = &ui.model.snapshot;
    let display = selected.map_or_else(
        || "选择配置".to_owned(),
        |p| format!("{}  ·  {}", p.display, p.name),
    );
    let trigger = ui
        .button_in("pipeline-picker", 0, display, action(Control::Picker))
        .h(px(32.))
        .w_full()
        .px(px(12.))
        .gap(px(8.))
        .relative()
        .debug_selector(|| "pipeline-picker".into())
        .aria_expanded(ui.pipeline.picker)
        .child(surface::control(ui.colors, ui.colors.control, false, 0.))
        .child(selected.map_or_else(|| label("选择配置").flex_1(), |p| profile_label(ui, p)))
        .child(if ui.pipeline.picker { "▴" } else { "▾" });
    column()
        .gap(px(4.))
        .child(trigger)
        .when(ui.pipeline.picker, |el| {
            el.children(s.library.iter().enumerate().map(|(i, p)| {
                let selected = Some(&p.name) == ui.pipeline.editor.target.as_ref();
                let active = s.settings.active_profile.as_ref() == Some(&p.name);
                let name = format!("{}  ·  {}", p.display, p.name);
                ui.button_in("pipeline-choice", i, name, action(Control::Select(i)))
                    .debug_selector(move || format!("pipeline-choice-{i}"))
                    .aria_selected(selected)
                    .px(px(12.))
                    .gap(px(8.))
                    .h(px(36.))
                    .rounded(px(surface::CONTROL))
                    .when_else(
                        selected,
                        |el| el.bg(ui.colors.attention_bg).text_color(ui.colors.accent),
                        |el| {
                            el.bg(ui
                                .colors
                                .subtle_hover
                                .opacity(ui.highlight_in("pipeline-choice", i)))
                        },
                    )
                    .child(profile_label(ui, p))
                    .when(active, |el| {
                        el.child(
                            badge(ui, super::profiles::profile_status(s))
                                .text_color(ui.colors.accent),
                        )
                    })
            }))
        })
}

fn hint(ui: &Ui<'_, '_>, layer: Layer) -> Option<Div> {
    let hints = &ui.pipeline.hints;
    let mut messages = Vec::new();
    let mut kind = InfoBar::Information;
    for &(_, problem) in hints.errors.iter().filter(|(origin, _)| *origin == layer) {
        kind = InfoBar::Critical;
        messages.push(match problem {
            Problem::InvalidYaml => "YAML 无效，请检查缩进、重复键和顶层映射。".into(),
            Problem::TooLarge => "配置超过 8 MiB 限制。".into(),
            Problem::InvalidRules => "rules 需要字符串列表。".into(),
            Problem::InvalidDirective { kind, index } => index.map_or_else(
                || format!("{kind} 需要字符串列表。"),
                |i| format!("{kind} 第 {} 项需要非空字符串。", i + 1),
            ),
        });
    }
    if messages.is_empty() {
        if hints
            .nonterminal_matches
            .iter()
            .any(|pos| pos.layer == layer)
        {
            kind = InfoBar::Caution;
            messages.push("MATCH 之后的规则可能无法命中。".into());
        }
        for (owner, label) in [
            (Owner::Profile, "独立覆写"),
            (Owner::Runtime, "界面设置"),
            (Owner::Policy, "安全策略"),
        ] {
            let mut entries = hints
                .shadows
                .iter()
                .filter(|v| v.layer == layer && v.immediate == owner);
            if let Some(first) = entries.next() {
                let count = entries.count() + 1;
                let path = first.path.join(" › ");
                let key = if path.chars().count() > 36 {
                    format!("{}…", path.chars().take(36).collect::<String>())
                } else {
                    path
                };
                let suffix = if count > 1 {
                    format!(" 等 {count} 项")
                } else {
                    String::new()
                };
                let final_owner = match first.final_owner {
                    Owner::Runtime if owner == Owner::Profile => "，首项最终由界面设置接管",
                    Owner::Policy if owner == Owner::Profile => "，首项最终由安全策略接管",
                    Owner::Profile | Owner::Runtime | Owner::Policy => "",
                };
                messages.push(format!("{key}{suffix} 由{label}接管{final_owner}。"));
            }
        }
        if let Some(mode) = hints.rules_bypassed {
            messages.push(format!("{}模式下不使用分流规则。", route_label(mode)));
        }
        if hints.truncated {
            messages.push("仅显示部分诊断。".into());
        }
    }
    (!messages.is_empty()).then(|| {
        kind.render(ui, messages.join(" "))
            .debug_selector(|| "pipeline-hint".into())
    })
}

fn controls(ui: &Ui<'_, '_>, layer: Layer, projection: &Projection) -> Div {
    let pipe = ui.pipeline;
    let enabled = ui.model.pending.is_none();
    let local = layer == Layer::Profile;
    if pipe.clear == Some(layer) {
        return row()
            .gap(px(8.))
            .child(note(ui, "确认清空此层覆写？").flex_1())
            .child(Button::Ghost.render(ui, "取消", action(Control::Cancel)))
            .child(Button::Destructive.enabled(
                ui,
                "确认清空",
                action(Control::ConfirmClear(layer)),
                enabled,
            ));
    }
    if local && let Some(target) = &pipe.editor.switch {
        return column()
            .gap(px(8.))
            .child(
                InfoBar::Caution.render(ui, format!("当前配置的覆写尚未保存。切换到 {target}？")),
            )
            .child(
                row()
                    .gap(px(8.))
                    .justify_end()
                    .child(Button::Ghost.render(ui, "取消", action(Control::Cancel)))
                    .child(Button::Destructive.render(ui, "放弃更改", action(Control::Discard)))
                    .child(Button::Primary.enabled(
                        ui,
                        "保存并切换",
                        action(Control::SaveAndSwitch),
                        enabled && projection.save.is_some(),
                    )),
            );
    }
    if local && matches!(pipe.editor.load, Load::Stale | Load::Missing) {
        return column()
            .gap(px(8.))
            .child(
                InfoBar::Caution.render(ui, "原配置已更改或删除，草稿仍保留。请先复制需要的内容。"),
            )
            .child(row().justify_end().child(Button::Destructive.render(
                ui,
                "放弃更改",
                action(Control::Discard),
            )));
    }
    row()
        .justify_between()
        .child(
            Button::Destructive
                .enabled(
                    ui,
                    "清空覆写",
                    action(Control::Clear(layer)),
                    enabled && projection.clear,
                )
                .pl_0(),
        )
        .when_some(projection.save, |el, text| {
            el.child(Button::Primary.enabled(ui, text, action(Control::Save(layer)), enabled))
        })
}

fn editor(ui: &Ui<'_, '_>, layer: Layer, projection: &Projection) -> Div {
    let field = match layer {
        Layer::Global => &ui.fields.yaml,
        Layer::Profile => &ui.fields.profile_yaml,
    };
    let helper = "prepend-rules 前置规则，append-rules 追加到末尾 MATCH 之前。直接填写 rules 会替换整组规则。";
    // Keep a switch decision beside the selector even on a 550 px viewport.
    let switching = layer == Layer::Profile && ui.pipeline.editor.switch.is_some();
    column()
        .gap(px(12.))
        .when(switching, |el| el.child(controls(ui, layer, projection)))
        .child(note(ui, helper))
        .child(
            div()
                .h(ui.fit(240., 180.))
                .flex_none()
                .debug_selector(|| "pipeline-editor".into())
                .when(!ui.inert, |el| {
                    if layer == Layer::Profile && ui.pipeline.switching_mode() {
                        el.child(
                            note(ui, "正在切换模式…").debug_selector(|| "pipeline-locked".into()),
                        )
                    } else {
                        el.child(field.clone())
                    }
                }),
        )
        .when_some(field.read(ui.cx).limit_error(), |el, error| {
            el.child(InfoBar::Critical.render(ui, error))
        })
        .children(hint(ui, layer))
        .when(!switching, |el| el.child(controls(ui, layer, projection)))
}

fn disclosure(
    ui: &Ui<'_, '_>,
    layer: Layer,
    selected: Option<&Profile>,
    projection: &Projection,
) -> Div {
    let expanded = ui.pipeline.expanded == Some(layer);
    let (title, id, image) = match layer {
        Layer::Global => (
            "全局覆写".to_owned(),
            "pipeline-global",
            icons::nav_image(Page::Proxies),
        ),
        Layer::Profile => (
            selected.map_or_else(
                || "独立覆写".to_owned(),
                |p| format!("独立覆写 · {}", p.display),
            ),
            "pipeline-local",
            NodeIcon::Edit.image(),
        ),
    };
    let p = ui.colors;
    let status = match projection.status {
        "未保存" | "待应用" | "配置已更新" => p.caution,
        "读取失败" | "配置已删除" => p.critical,
        _ => p.secondary,
    };
    let header = ui
        .button_in(
            "pipeline-disclose",
            layer as usize,
            format!("{title}，{}", projection.status),
            action(Control::Toggle(layer)),
        )
        .aria_expanded(expanded)
        .w_full()
        .flex_none()
        .h(ui.fit(56., 48.))
        .px(ui.fit(20., 16.))
        .gap(px(12.))
        .rounded(px(surface::OVERLAY))
        .bg(p
            .subtle_hover
            .opacity(ui.highlight_in("pipeline-disclose", layer as usize)))
        .child(img(image).size(px(24.)).flex_none())
        .child(body_strong(title).flex_1().min_w_0().truncate())
        .child(caption(projection.status).text_color(status).flex_none())
        .child(icons::chevron(expanded));
    let card = Card::panel(ui)
        .id(id)
        .debug_selector(move || id.into())
        .anchor_scroll(Some(ui.pipeline.anchor(layer)))
        .child(header)
        .when(expanded, |el| {
            let body = column()
                .px(ui.fit(20., 16.))
                .pb(ui.fit(16., 12.))
                .gap(px(12.))
                .child(divider(ui));
            el.child(if layer == Layer::Global {
                body.child(editor(ui, layer, projection))
            } else {
                let body = body.when(!ui.model.snapshot.library.is_empty(), |el| {
                    el.child(selector(ui, selected))
                });
                match ui.pipeline.editor.load {
                    Load::Empty => body.child(
                        row()
                            .justify_between()
                            .child(note(ui, "尚无可编辑的配置。"))
                            .child(Button::Secondary.render_in(
                                ui,
                                3,
                                "前往配置订阅",
                                Action::ChooseProfile,
                            )),
                    ),
                    Load::Loading => body.child(note(ui, "正在读取独立覆写…")),
                    Load::Failed => body.child(
                        row()
                            .justify_between()
                            .child(note(ui, "无法读取配置，请刷新后重试。"))
                            .child(Button::Secondary.render(
                                ui,
                                "重新读取",
                                action(Control::Retry),
                            )),
                    ),
                    Load::Ready | Load::Missing | Load::Stale => {
                        body.child(editor(ui, layer, projection))
                    }
                }
            })
        });
    centered(card, expanded)
}

fn runtime_values(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let r = &s.settings.runtime;
    let on = |enabled| if enabled { "开启" } else { "关闭" };
    let mut summary = column().gap(ui.fit(4., 0.));
    if s.settings_readable {
        let values = [
            ("混合端口", r.mixed_port.to_string()),
            ("路由模式", route_label(r.mode).to_owned()),
            (
                "TUN",
                format!("{} · {}", on(r.tun.enable), Group::Stack.label(s)),
            ),
            ("IPv6", on(r.ipv6).to_owned()),
            (
                "域名嗅探",
                if r.sniffer.enable {
                    "开启"
                } else {
                    "沿用配置"
                }
                .to_owned(),
            ),
            ("日志级别", Group::Log.label(s).to_owned()),
        ];
        summary = summary.children(values.chunks(3).map(|group| {
            row().gap(px(8.)).children(group.iter().map(|(key, value)| {
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .h(ui.fit(20., 16.))
                    .child(caption(key).text_color(ui.colors.secondary))
                    .child(
                        label(value.clone())
                            .text_size(ui.fit(14., 12.))
                            .line_height(ui.fit(20., 16.))
                            .truncate(),
                    )
            }))
        }));
    } else {
        summary = summary.child(note(ui, "无法读取已保存的设置。"));
    }
    if let Some(live) = s.applied.map(|a| a.runtime)
        && (!s.settings_readable
            || (r.mixed_port, r.mode, r.tun.enable)
                != (live.mixed_port, live.mode, live.tun_enabled))
    {
        summary = summary.child(
            note(
                ui,
                format!(
                    "当前运行配置 · 混合端口 {} · 路由模式 {} · TUN {}",
                    live.mixed_port,
                    route_label(live.mode),
                    on(live.tun_enabled)
                ),
            )
            .debug_selector(|| "pipeline-live".into()),
        );
    }
    summary
}

fn settings(ui: &Ui<'_, '_>) -> Div {
    let card = Card::panel(ui)
        .debug_selector(|| "pipeline-settings".into())
        .px(ui.fit(20., 16.))
        .py(px(8.))
        .gap(ui.fit(4., 0.))
        .child(
            row()
                .gap(px(8.))
                .h(px(32.))
                .child(
                    img(icons::nav_image(Page::Preferences))
                        .size(px(24.))
                        .flex_none(),
                )
                .child(body_strong("界面设置"))
                .when(ui.model.snapshot.settings_readable, |el| {
                    el.child(caption("已保存").text_color(ui.colors.secondary))
                })
                .child(div().flex_1())
                .child(
                    Button::Ghost
                        .render(ui, "前往偏好设置", Action::Navigate(Page::Preferences))
                        .map(Button::trailing)
                        .text_color(ui.colors.accent),
                ),
        )
        .child(runtime_values(ui));
    centered(card, false)
}

fn terminal(ui: &Ui<'_, '_>, view: Option<&'static str>, dirty: bool) -> Div {
    let id = "pipeline-output";
    let p = ui.colors;
    let viewer = if dirty {
        "查看已保存配置"
    } else {
        view.unwrap_or("查看编译配置")
    };
    let text = format!("最终输出 · active.yaml · {viewer}");
    let icon = if viewer == "查看生效配置" {
        NodeIcon::Confirmed
    } else {
        NodeIcon::Document
    };
    let button = if view.is_some() {
        ui.button_in(id, 0, text.clone(), action(Control::View))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(p.subtle_hover.opacity(ui.highlight_in(id, 0))),
            )
    } else {
        row()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(text.clone())
            .text_color(p.disabled)
    };
    let button = button.relative().debug_selector(move || id.into())
        .aria_description("安全策略校验与命名管道注入后生成 active.yaml。查看器展示注入私有控制参数之前的编译结果。")
        .h(ui.fit(40., 36.)).max_w(px(420.)).flex_none().px(px(16.)).gap(px(8.))
        .bg(p.card).border_1().border_color(p.card_stroke).rounded_full()
        .child(img(icon.image()).size(px(20.)).flex_none())
        .child(body_strong(text).whitespace_nowrap())
        .child(icons::forward());
    column()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .child(button)
        .when(dirty, |el| {
            el.child(note(ui, "预览仅包含已保存的更改，未保存的草稿不会显示。"))
        })
}

pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let selected = ui.pipeline.selected(s);
    let active = selected.is_some_and(|p| s.settings.active_profile.as_ref() == Some(&p.name));
    let gate = ui.pipeline.mode_gate(ui.model, ui.fields, ui.cx);
    let global = global_projection(s, gate.drafts[0]);
    let local = project(
        s.state,
        s.sync,
        active,
        selected.is_some_and(|p| p.has_override),
        gate.drafts[1],
        gate.load,
    );
    column()
        .child(header(ui, gate))
        .when(active, |el| {
            el.children(super::sync_banner(ui).map(|b| b.mb(px(12.))))
        })
        .child(sources(ui, selected, gate))
        .child(disclosure(ui, Layer::Global, selected, &global))
        .child(connector::step(ui, "局部优先"))
        .child(disclosure(ui, Layer::Profile, selected, &local))
        .child(connector::step(ui, "界面接管"))
        .child(settings(ui))
        .child(connector::step(ui, "安全校验"))
        .child(terminal(
            ui,
            selected.and(local.view),
            gate.drafts.contains(&true),
        ))
}
