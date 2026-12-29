use crate::{
    components::{ActionButton as Button, SegmentedControl, Ui, column, divider, row},
    diagnostics::{self as diag, Load, Lookup, Operation as Op, Source, TYPES, Viewer},
    model::{Action, Key, Overlay},
    squircle::Surface,
    theme::{INK, MUTED, RED},
    typography::{mono, number},
};
use gpui::{Div, Role, div, prelude::*, px, rgb, rgba, uniform_list};
use mihomo_backend::controller::{DnsAnswer, DnsResponse};

fn note(text: &'static str, error: bool) -> Div {
    column()
        .flex_1()
        .justify_center()
        .items_center()
        .px(px(18.))
        .text_size(px(13.))
        .text_color(rgb(if error { RED } else { MUTED }))
        .child(text)
}

pub(super) fn viewer(ui: &Ui<'_, '_>, viewer: &Viewer) -> Div {
    let buttons = SegmentedControl::buttons(
        ui,
        &["最终配置", "原始文件"],
        92.,
        Key::Source,
        usize::from(viewer.source == Source::Raw),
        |i| {
            Action::Inspect(Op::Source(if i == 0 {
                Source::Effective
            } else {
                Source::Raw
            }))
        },
    );
    let tools = row()
        .justify_between()
        .flex_none()
        .child(buttons)
        .when(matches!(viewer.data, Load::Ready(_)), |bar| {
            bar.child(Button::Secondary.render(ui, "复制", Action::Inspect(Op::Copy)))
        });
    let content = match &viewer.data {
        Load::Idle | Load::Loading => note("正在读取配置…", false),
        Load::Error(error) => note(error, true),
        Load::Ready(doc) => yaml(ui, doc.len()),
    };
    super::panel(
        ui,
        if ui.wide { 680. } else { 568. },
        viewer.display.clone(),
    )
    .track_focus(&ui.fields.viewer_focus)
    .child(tools)
    .child(
        column()
            .relative()
            .flex_1()
            .min_h_0()
            .p(px(12.))
            .child(Surface::flat(rgba(crate::theme::CONTROL)).layer(14.))
            .child(content),
    )
    .child(
        row()
            .flex_none()
            .justify_between()
            .text_color(rgb(MUTED))
            .text_size(px(12.))
            .child(number(viewer.name.to_string(), 12.).min_w_0().truncate())
            .child("只读  ·  可能包含敏感信息"),
    )
}

// GPUI measures one item, then builds just the visible range. Every row
// reports the document width. Counter-translate the gutter as text pans.
fn yaml(ui: &Ui<'_, '_>, count: usize) -> Div {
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
                let gutter = if doc.len() > 99_999 { px(70.) } else { px(48.) };
                range
                    .map(|i| {
                        let (start, fragment) = doc.fragment(i, |col| cell * col <= shift);
                        row()
                            .relative()
                            .left(shift)
                            .w(gutter + cell * doc.columns + px(10.))
                            .h(px(21.))
                            .child(
                                number((i + 1).to_string(), 12.)
                                    .w(gutter)
                                    .pr(px(14.))
                                    .text_right()
                                    .flex_none()
                                    .text_color(rgb(MUTED)),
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
                                                        rgb(INK).into(),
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
                .gap(px(5.))
                .children(group.iter().map(|&(kind, label, _)| {
                    let selected = lookup.kind == kind;
                    ui.button(label, label, Action::Inspect(Op::Kind(kind)))
                        .role(Role::RadioButton)
                        .aria_toggled(selected.into())
                        .relative()
                        .w(px(70.))
                        .h(px(29.))
                        .child(
                            Surface::flat(rgb(INK).alpha(if selected {
                                0.10
                            } else {
                                0.016 + 0.10 * ui.highlight(label)
                            }))
                            .layer(9.),
                        )
                        .text_color(rgb(if selected {
                            INK
                        } else {
                            crate::theme::GRAPHITE
                        }))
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
        note(diag::STOPPED, false)
    } else if invalid {
        note(diag::INVALID, true)
    } else {
        match &lookup.data {
            Load::Ready(result) => answers(ui, result),
            Load::Loading => note("正在查询…", false),
            Load::Error(error) => note(error, true),
            Load::Idle => note(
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
    super::panel(ui, 500., "DNS 诊断")
        .child(
            row()
                .flex_none()
                .gap(px(10.))
                .child(super::search(ui, &ui.fields.domain))
                .child(
                    Button::Primary
                        .render(
                            &Ui {
                                inert: !enabled,
                                ..*ui
                            },
                            if loading { "查询中" } else { "查询" },
                            Action::Inspect(Op::Query),
                        )
                        .when(!enabled, |el| el.opacity(0.5)),
                ),
        )
        .child(types(ui, lookup))
        .child(divider())
        .child(content)
}

fn answers(ui: &Ui<'_, '_>, result: &DnsResponse) -> Div {
    let summary = row()
        .flex_none()
        .justify_between()
        .child(
            number(diag::status(result), 13.).text_color(rgb(if result.rcode == 0 {
                INK
            } else {
                RED
            })),
        )
        .child(Button::Ghost.render(ui, "复制全部", Action::Inspect(Op::Copy)));
    let list = if result.answers.is_empty() {
        note(diag::empty(result.rcode), false)
    } else {
        super::table(
            ui,
            &ui.scroll.inspection,
            "dns-results".into(),
            result.answers.len(),
            74.,
            "暂无应答",
            record_row,
        )
    };
    column()
        .flex_1()
        .min_h_0()
        .gap(px(6.))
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
        .gap(px(6.))
        .border_b_1()
        .border_color(rgba(crate::theme::LINE))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .gap(px(5.))
                .child(number(data.clone(), 14.).truncate())
                .child(
                    row()
                        .gap(px(8.))
                        .text_color(rgb(MUTED))
                        .child(
                            number(diag::record(*record_type), 12.)
                                .w(px(84.))
                                .flex_none(),
                        )
                        .child(
                            number(format!("TTL {ttl_seconds} s"), 12.)
                                .w(px(102.))
                                .flex_none(),
                        )
                        .child(number(name.clone(), 12.).min_w_0().truncate()),
                ),
        )
        .child(
            Button::Ghost
                .render_in(ui, index, "复制", Action::Inspect(Op::CopyAnswer(index)))
                .min_w(px(50.))
                .px(px(7.)),
        )
}
