use crate::{
    components::{ActionButton as Button, SegmentedControl, Ui, column, divider, row},
    diagnostics::{self as diag, Load, Lookup, Operation as Op, Source, TYPES, Viewer},
    model::{Action, Key, Overlay},
    typography::{mono, number},
};
use gpui::{Div, Role, div, prelude::*, px, uniform_list};
use mihomo_backend::controller::{DnsAnswer, DnsResponse};

fn note(ui: &Ui<'_, '_>, text: &'static str, error: bool) -> Div {
    column()
        .flex_1()
        .justify_center()
        .items_center()
        .px(px(16.))
        .text_size(px(13.))
        .text_color(if error {
            ui.colors.critical
        } else {
            ui.colors.secondary
        })
        .child(text)
}

pub(super) fn viewer(ui: &Ui<'_, '_>, viewer: &Viewer) -> Div {
    let tools = row()
        .justify_between()
        .flex_none()
        .child(if viewer.name.is_some() {
            SegmentedControl::buttons(
                ui,
                &["最终配置", "原始文件", "黄金底座"],
                84.,
                Key::Source,
                viewer.source.index(),
                |i| Action::Inspect(Op::Source(Source::from_index(i))),
            )
            .into_any_element()
        } else {
            crate::components::badge(ui, "黄金底座").into_any_element()
        })
        .when(matches!(viewer.data, Load::Ready(_)), |bar| {
            bar.child(Button::Secondary.render(ui, "复制", Action::Inspect(Op::Copy)))
        });
    let content = match &viewer.data {
        Load::Idle | Load::Loading => note(ui, "正在读取配置…", false),
        Load::Error(error) => note(ui, error, true),
        Load::Ready(doc) => yaml(ui, doc.len()),
    };
    let (footer_left, footer_right) = if viewer.source == Source::Base {
        (
            "desktop.yaml · 内置黄金底座".to_owned(),
            "只读  ·  仅提取节点时套用",
        )
    } else {
        (
            viewer
                .name
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            "只读  ·  可能包含敏感信息",
        )
    };
    super::panel(ui)
        .track_focus(&ui.fields.viewer_focus)
        .child(tools)
        .when(viewer.source == Source::Base, |panel| {
            panel.child(
                div()
                    .debug_selector(|| "viewer-base-summary".into())
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(crate::surface::CONTROL))
                    .bg(ui.colors.subtle_hover)
                    .border_1()
                    .border_color(ui.colors.card_stroke)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(ui.colors.secondary)
                    .child("内置底座 · 2 组策略（节点选择 / 自动测速）· 国内/海外分流 DoH · 11 套 .mrs 规则 · Fake-IP 与嗅探"),
            )
        })
        .child(
            column()
                .relative()
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .bg(ui.colors.subtle_hover)
                .border_1()
                .border_color(ui.colors.card_stroke)
                .rounded(px(crate::surface::CONTROL))
                .child(content),
        )
        .child(
            super::footer(ui)
                .justify_between()
                .text_color(ui.colors.secondary)
                .text_size(px(12.))
                .child(number(footer_left, 12.).min_w_0().truncate())
                .child(footer_right),
        )
}

// GPUI measures one item, then builds just the visible range. Every row
// reports the document width. Counter-translate the gutter as text pans.
fn yaml(ui: &Ui<'_, '_>, count: usize) -> Div {
    let colors = ui.colors;
    let rows =
        ui.cx
            .processor(move |view, range: std::ops::Range<usize>, window, _| {
                let Overlay::Viewer(Viewer {
                    data: Load::Ready(doc),
                    ..
                }) = &view.model.overlay
                else {
                    return Vec::new();
                };
                let system = window.text_system();
                let cell = system
                    .ch_advance(system.resolve_font(&mono()), px(13.))
                    .unwrap_or(px(7.2));
                let shift = -view.scroll.inspection.handle().offset().x;
                let gutter = if doc.len() > 99_999 { px(72.) } else { px(48.) };
                range
                    .map(|i| {
                        let (start, fragment) = doc.fragment(i, |col| cell * col <= shift);
                        row()
                            .relative()
                            .left(shift)
                            .w(gutter + cell * doc.columns + px(12.))
                            .h(px(21.))
                            .child(
                                number((i + 1).to_string(), 12.)
                                    .w(gutter)
                                    .pr(px(12.))
                                    .text_right()
                                    .flex_none()
                                    .text_color(colors.tertiary),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .relative()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .absolute()
                                            .left(cell * start - shift)
                                            .font(mono())
                                            .text_size(px(13.))
                                            .line_height(px(21.))
                                            .whitespace_nowrap()
                                            .child(
                                                gpui::StyledText::new(fragment.to_owned())
                                                    .with_runs(crate::typography::code_runs(
                                                        fragment,
                                                        colors.primary.into(),
                                                    )),
                                            ),
                                    ),
                            )
                    })
                    .collect::<Vec<_>>()
            });
    let list = uniform_list("yaml-preview", count, rows).size_full();
    div()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(ui.scroll.inspection.document(ui, list))
}

fn types(ui: &Ui<'_, '_>, lookup: &Lookup) -> Div {
    column()
        .gap(px(4.))
        .flex_none()
        .children(TYPES.chunks(6).map(|group| {
            row()
                .gap(px(4.))
                .children(group.iter().map(|&(kind, label, _)| {
                    let selected = lookup.kind == kind;
                    ui.button(label, label, Action::Inspect(Op::Kind(kind)))
                        .role(Role::RadioButton)
                        .aria_toggled(selected.into())
                        .relative()
                        .flex_1()
                        .h(px(32.))
                        .rounded(px(crate::surface::CONTROL))
                        .bg(if selected {
                            ui.colors.accent
                        } else {
                            ui.colors.subtle_hover.opacity(0.6 + ui.highlight(label))
                        })
                        .text_color(if selected {
                            ui.colors.on_accent
                        } else {
                            ui.colors.primary
                        })
                        .child(number(label, 13.))
                }))
        }))
}

pub(super) fn dns(ui: &Ui<'_, '_>, lookup: &Lookup) -> Div {
    let running = ui.model.snapshot.state == crate::bridge::State::Running;
    let loading = matches!(lookup.data, Load::Loading);
    let domain = ui.fields.domain.read(ui.cx).text();
    let invalid = !domain.is_empty() && !mihomo_backend::controller::valid_dns(domain);
    let content = if !running {
        note(ui, diag::STOPPED, false)
    } else if invalid {
        note(ui, diag::INVALID, true)
    } else {
        match &lookup.data {
            Load::Ready(result) => answers(ui, result),
            Load::Loading => note(ui, "正在查询…", false),
            Load::Error(error) => note(ui, error, true),
            Load::Idle => note(
                ui,
                if ui.model.preview {
                    "预览示例  ·  example.org 或 missing.invalid"
                } else {
                    "输入域名，按 Enter 查询。"
                },
                false,
            ),
        }
    };
    let enabled = running && !loading && !invalid;
    super::panel(ui)
        .child(
            row()
                .flex_none()
                .gap(px(8.))
                .child(super::search(ui, &ui.fields.domain))
                .child(Button::Primary.enabled(
                    ui,
                    if loading { "查询中" } else { "查询" },
                    Action::Inspect(Op::Query),
                    enabled,
                )),
        )
        .child(types(ui, lookup))
        .child(divider(ui))
        .child(content)
}

fn answers(ui: &Ui<'_, '_>, result: &DnsResponse) -> Div {
    let summary = row()
        .flex_none()
        .justify_between()
        .child(
            number(diag::status(result), 13.).text_color(if result.rcode == 0 {
                ui.colors.primary
            } else {
                ui.colors.critical
            }),
        )
        .child(
            Button::Ghost
                .render(ui, "复制全部", Action::Inspect(Op::Copy))
                .map(Button::trailing),
        );
    let list = if result.answers.is_empty() {
        note(ui, diag::empty(result.rcode), false)
    } else {
        super::table(
            ui,
            &ui.scroll.inspection,
            "dns-results",
            result.answers.len(),
            76.,
            "暂无应答",
            record_row,
        )
    };
    column()
        .flex_1()
        .min_h_0()
        .gap(px(8.))
        .child(summary)
        .child(list)
}

fn record_row(ui: &Ui<'_, '_>, index: usize) -> Div {
    let Overlay::Dns(Lookup {
        data: Load::Ready(result),
        ..
    }) = &ui.model.overlay
    else {
        return div();
    };
    let Some(DnsAnswer {
        name,
        record_type,
        ttl_seconds,
        data,
    }) = result.answers.get(index)
    else {
        return div();
    };
    row()
        .gap(px(8.))
        .border_b_1()
        .border_color(ui.colors.divider)
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(number(data.clone(), 14.).font(mono()).truncate())
                .child(
                    row()
                        .gap(px(8.))
                        .text_color(ui.colors.secondary)
                        .child(
                            number(diag::record(*record_type), 12.)
                                .w(px(84.))
                                .flex_none(),
                        )
                        .child(
                            number(format!("TTL {ttl_seconds} s"), 12.)
                                .w(px(104.))
                                .flex_none(),
                        )
                        .child(number(name.clone(), 12.).min_w_0().truncate()),
                ),
        )
        .child(
            Button::Ghost
                .render_in(ui, index, "复制", Action::Inspect(Op::CopyAnswer(index)))
                .map(Button::trailing),
        )
}
