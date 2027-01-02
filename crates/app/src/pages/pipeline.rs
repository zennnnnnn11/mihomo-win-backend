//! A single scrolling document. Both editor entities stay alive, but only
//! the expanded, interactive layer is ever mounted.
use crate::{
    bridge::{ConfigSync, State, catalog::Profile},
    components::{
        ActionButton as Button, Card, InfoBar, PageHeader, Ui, badge, column, divider, row,
    },
    model::{Action, Group, Page, route_label},
    pipeline::{Control, Layer, Load},
    surface,
    typography::{body_strong, label, number},
};
use gpui::{Div, div, prelude::*, px};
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

fn heading(ui: &Ui<'_, '_>, index: &'static str, title: &'static str) -> Div {
    row()
        .gap(px(12.))
        .flex_none()
        .child(
            number(index, 12.)
                .text_color(ui.colors.accent)
                .font(crate::typography::semibold())
                .flex()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded(px(surface::OVERLAY))
                .bg(ui.colors.attention_bg),
        )
        .child(body_strong(title).text_size(px(16.)).line_height(px(24.)))
}

fn stage(ui: &Ui<'_, '_>) -> Div {
    Card::panel(ui)
        .px(ui.fit(20., 16.))
        .py(ui.fit(16., 12.))
        .gap(px(12.))
}

fn connector(ui: &Ui<'_, '_>, text: &'static str) -> Div {
    row()
        .h(ui.fit(36., 32.))
        .flex_none()
        .pl(ui.fit(28., 24.))
        .gap(px(12.))
        .child(body_strong("↓").text_color(ui.colors.accent))
        .child(crate::typography::caption(text).text_color(ui.colors.secondary))
}

fn branch(ui: &Ui<'_, '_>, mode: ProfileMode, selected: Option<&Profile>, small: bool) -> Div {
    let active = selected.is_some_and(|p| p.mode == mode);
    let (title, detail) = match mode {
        ProfileMode::Preserve => ("保留原配置", "沿用来源的规则与策略组"),
        ProfileMode::ExtractNodes => ("黄金配置 + 仅提取节点", "使用桌面规则与策略组"),
    };
    column()
        .relative()
        .flex_1()
        .min_w_0()
        .p(px(12.))
        .gap(px(4.))
        .rounded(px(surface::OVERLAY))
        .border_1()
        .border_color(ui.colors.card_stroke)
        .bg(ui.colors.control)
        .when(active, |el| {
            el.bg(ui.colors.attention_bg)
                .child(surface::indicator(ui.colors, 28.))
        })
        .child(
            row()
                .gap(px(8.))
                .justify_between()
                .child(body_strong(title).when(active, |el| el.text_color(ui.colors.accent)))
                .when(active && !small, |el| {
                    el.child(badge(ui, "当前使用").text_color(ui.colors.accent))
                }),
        )
        .child(note(
            ui,
            if small && active {
                "当前使用"
            } else {
                detail
            },
        ))
}

fn source(ui: &Ui<'_, '_>, selected: Option<&Profile>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let quick = if s.library.is_empty() {
        "前往配置订阅"
    } else {
        "配置订阅"
    };
    stage(ui)
        .debug_selector(|| "pipeline-source".into())
        .child(
            row()
                .justify_between()
                .child(heading(ui, "01", "配置来源"))
                .child(
                    Button::Ghost
                        .render(ui, quick, Action::ChooseProfile)
                        .map(Button::trailing),
                ),
        )
        .child(row().gap(px(8.)).when_else(
            selected.is_some(),
            |el| {
                el.when_some(selected, |el, p| {
                    let active = s.settings.active_profile.as_ref() == Some(&p.name);
                    let status = if active {
                        super::profiles::profile_status(s)
                    } else {
                        "非当前配置"
                    };
                    el.child(body_strong(p.display.clone()).min_w_0().truncate())
                        .child(badge(ui, status))
                        .child(div().flex_1())
                        .child(
                            note(
                                ui,
                                ui.pipeline.summary.clone().unwrap_or_else(|| {
                                    if ui.pipeline.editor.load == Load::Loading {
                                        "正在统计节点…".into()
                                    } else {
                                        "节点数未知".into()
                                    }
                                }),
                            )
                            .flex_none(),
                        )
                })
            },
            |el| {
                el.child(note(
                    ui,
                    if s.library.is_empty() {
                        "导入配置后即可组装规则与节点。"
                    } else {
                        "原配置已删除，请选择其他配置。"
                    },
                ))
            },
        ))
        .child(
            row()
                .gap(px(12.))
                .child(branch(ui, ProfileMode::Preserve, selected, small))
                .child(branch(ui, ProfileMode::ExtractNodes, selected, small)),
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
                .when(!ui.inert, |el| el.child(field.clone())),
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
) -> gpui::Stateful<Div> {
    let expanded = ui.pipeline.expanded == Some(layer);
    let (index, title, detail, id) = match layer {
        Layer::Global => (
            "02",
            "全局覆写",
            "为所有配置提供通用设置。",
            "pipeline-global",
        ),
        Layer::Profile => (
            "03",
            "独立覆写",
            "仅作用于所选配置，订阅刷新后保留。",
            "pipeline-local",
        ),
    };
    let header = row()
        .justify_between()
        .child(row().gap(px(12.)).child(heading(ui, index, title)).child(
            badge(ui, projection.status).when(projection.status == "未保存", |el| {
                el.text_color(ui.colors.caution).bg(ui.colors.caution_bg)
            }),
        ))
        .child(
            Button::Ghost
                .render_in(
                    ui,
                    layer as usize,
                    if expanded { "收起" } else { "展开" },
                    action(Control::Toggle(layer)),
                )
                .aria_expanded(expanded)
                .map(Button::trailing),
        );
    stage(ui)
        .id(id)
        .debug_selector(move || id.into())
        .anchor_scroll(Some(ui.pipeline.anchor(layer)))
        .child(header)
        .when_else(
            expanded,
            |el| {
                let body = el.child(divider(ui));
                if layer == Layer::Global {
                    return body.child(editor(ui, layer, projection));
                }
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
            },
            |el| el.child(note(ui, detail).pl(px(40.))),
        )
}

fn settings(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let r = &s.settings.runtime;
    let on = |enabled| if enabled { "开启" } else { "关闭" };
    let live = s.applied.map(|a| a.runtime);
    let values = [
        (
            "混合端口",
            live.map_or(r.mixed_port, |a| a.mixed_port).to_string(),
        ),
        ("路由模式", route_label(s.mode()).to_owned()),
        (
            "TUN",
            format!(
                "{} · {}",
                on(live.map_or(r.tun.enable, |a| a.tun_enabled)),
                Group::Stack.label(s)
            ),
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
    let caption = if live.is_some() {
        "端口、路由模式和 TUN 开关为运行值，其余为已保存设置。"
    } else {
        "显示已保存的设置。"
    };
    stage(ui)
        .debug_selector(|| "pipeline-settings".into())
        .child(
            row()
                .justify_between()
                .child(heading(ui, "04", "界面设置"))
                .child(
                    Button::Ghost
                        .render(ui, "前往偏好设置", Action::Navigate(Page::Preferences))
                        .map(Button::trailing),
                ),
        )
        .children(values.chunks(3).map(|group| {
            row()
                .gap(px(12.))
                .children(group.iter().map(|(key, value)| {
                    column()
                        .min_w_0()
                        .flex_1()
                        .gap(px(4.))
                        .child(note(ui, *key))
                        .child(body_strong(value.clone()))
                }))
        }))
        .child(divider(ui))
        .child(note(ui, caption))
}

pub(super) fn render(ui: &Ui<'_, '_>, small: bool) -> Div {
    let s = &ui.model.snapshot;
    let selected = ui.pipeline.selected(s);
    let active = selected.is_some_and(|p| s.settings.active_profile.as_ref() == Some(&p.name));
    let global_dirty = ui.fields.yaml.read(ui.cx).dirty();
    let local_dirty = ui.pipeline.editor.dirty;
    let global = global_projection(s, global_dirty);
    let local = project(
        s.state,
        s.sync,
        active,
        selected.is_some_and(|p| p.has_override),
        local_dirty,
        ui.pipeline.editor.load,
    );
    let dirty = global_dirty || local_dirty;
    let viewer = if dirty {
        "查看已保存配置"
    } else {
        local.view.unwrap_or("查看编译配置")
    };
    column()
        .child(PageHeader::render(
            ui,
            Page::Pipeline,
            "从配置来源到最终输出，越靠下的设置优先级越高。",
        ))
        .children(super::sync_banner(ui).map(|el| el.mb(px(12.))))
        .child(source(ui, selected, small))
        .child(connector(ui, "深度合并 · 通用基线"))
        .child(disclosure(ui, Layer::Global, selected, &global))
        .child(connector(ui, "深度合并 · 局部优先"))
        .child(disclosure(ui, Layer::Profile, selected, &local))
        .child(connector(ui, "强制接管 · 界面开关"))
        .child(settings(ui))
        .child(connector(ui, "安全校验 · 编译输出"))
        .child(
            stage(ui)
                .debug_selector(|| "pipeline-output".into())
                .child(
                    row()
                        .justify_between()
                        .child(heading(ui, "05", "最终配置"))
                        .child(Button::Secondary.enabled(
                            ui,
                            viewer,
                            action(Control::View),
                            selected.is_some() && local.view.is_some(),
                        )),
                )
                .child(note(ui, "安全策略校验与命名管道注入 → active.yaml"))
                .child(note(ui, "查看器展示注入私有控制参数之前的编译结果。"))
                .when(dirty, |el| {
                    el.child(
                        InfoBar::Information
                            .render(ui, "预览仅包含已保存的更改，未保存的草稿不会显示。"),
                    )
                }),
        )
}
