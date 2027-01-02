use crate::{
    components::{Ui, row},
    icons,
    model::{Action, Exit},
    theme::EffectiveMaterial,
    typography::number,
};
use gpui::{Div, Role, div, prelude::*, px};

const PILL: &str = "overview-exit";
const REFRESH: &str = "overview-exit-refresh";

fn country(code: &str) -> &str {
    match code {
        "CN" => "中国",
        "HK" => "香港",
        "TW" => "台湾",
        "MO" => "澳门",
        "JP" => "日本",
        "KR" => "韩国",
        "SG" => "新加坡",
        "US" => "美国",
        "GB" => "英国",
        "DE" => "德国",
        "FR" => "法国",
        "NL" => "荷兰",
        "CA" => "加拿大",
        "AU" => "澳大利亚",
        "CH" => "瑞士",
        "SE" => "瑞典",
        "RU" => "俄罗斯",
        "IN" => "印度",
        "BR" => "巴西",
        other => other,
    }
}

pub(super) fn controls(ui: &Ui<'_, '_>) -> Div {
    let p = ui.colors;
    let contrast = p.material == EffectiveMaterial::Contrast;
    let dot = div().size(px(6.)).flex_none().rounded_full();
    let lift = 0.08 * ui.highlight(PILL);
    let (pill, fill) = match &ui.model.exit {
        Exit::Idle | Exit::Loading => {
            let button = if ui.model.exit == Exit::Loading {
                row()
                    .id((PILL, usize::MAX))
                    .role(Role::Button)
                    .aria_label("检测中…")
                    .child(dot.bg(p.tertiary))
                    .child("检测中…")
            } else {
                ui.button(PILL, "检测出口", Action::CheckExit)
                    .child(dot.bg(p.tertiary))
                    .child("检测出口")
            };
            (button, p.subtle_hover.alpha(p.subtle_hover.a + lift))
        }
        Exit::Ready(exit) => {
            let ip = exit.ip.to_string();
            let region = exit.country.as_deref().map(country);
            let description = format!(
                "{} · {} · {} ms",
                region.unwrap_or("地区未知"),
                exit.source,
                exit.elapsed_ms
            );
            let copy = ui
                .button_in(
                    PILL,
                    usize::MAX,
                    format!("复制出口 IP {ip}"),
                    Action::CopyExit,
                )
                .aria_description(description)
                .child(dot.bg(p.accent))
                .when_some(region, |el, name| {
                    el.child(div().flex_none().child(format!("{name} ·")))
                })
                .child(number(ip, 12.).min_w_0().truncate().text_color(p.primary));
            (
                copy,
                p.accent.alpha(if p.dark { 0.14 } else { 0.08 } + lift),
            )
        }
    };
    let pill = pill
        .debug_selector(|| PILL.into())
        .min_w_0()
        .h(px(28.))
        .rounded_full()
        .px(px(10.))
        .gap(px(6.))
        .whitespace_nowrap()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(p.secondary)
        .when_else(
            contrast,
            |el| el.bg(p.control).border_1().border_color(p.stroke),
            |el| el.bg(fill),
        );
    row()
        .min_w_0()
        .gap(px(4.))
        .child(pill)
        .when(matches!(ui.model.exit, Exit::Ready(_)), |el| {
            el.child(
                ui.button(REFRESH, "重新检测出口", Action::CheckExit)
                    .debug_selector(|| REFRESH.into())
                    .flex_none()
                    .size(px(28.))
                    .rounded_full()
                    .text_color(p.secondary)
                    .bg(ui.selection_fill(REFRESH, false))
                    .when(contrast, |el| el.border_1().border_color(p.stroke))
                    .child(icons::refresh()),
            )
        })
}
