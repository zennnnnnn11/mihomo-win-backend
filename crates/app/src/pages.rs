mod import;
mod overview;
mod preferences;
mod profiles;
mod proxies;
mod uwp;
pub(crate) fn drawer(ui: &Ui<'_, '_>) -> Div {
    if ui.model.overlay == crate::model::Overlay::Profile {
        import::render(ui)
    } else {
        uwp::drawer(ui)
    }
}

use crate::{
    bridge::Snapshot,
    components::{
        ActionButton, CatalogHeader, GlassCard, ToggleSwitch, Ui, column, field, row, section,
    },
    icons,
    model::{Action, Page, Setting},
    theme::{COBALT, MUTED},
};
use gpui::{Div, Stateful, div, prelude::*, px, rgb};
use mihomo_backend::windows::ProxyOwnership;

fn proxy_label(s: &Snapshot) -> &'static str {
    match s.ownership() {
        Some(ProxyOwnership::Owned) => "已接管",
        Some(ProxyOwnership::Unowned) => "未接管",
        Some(ProxyOwnership::Pending | ProxyOwnership::RestorePending) => "待恢复",
        Some(ProxyOwnership::ExternallyChanged) => "外部已更改",
        None => "状态未知",
    }
}
fn recovery(s: &Snapshot) -> Option<(&'static str, Action)> {
    match s.ownership() {
        Some(ProxyOwnership::Pending | ProxyOwnership::RestorePending) => {
            Some(("恢复", Action::Recover))
        }
        Some(ProxyOwnership::ExternallyChanged) => {
            Some(("重新接管", Action::Toggle(Setting::Proxy)))
        }
        _ => None,
    }
}
fn proxy(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let server = s
        .proxy
        .as_ref()
        .and_then(|p| p.current.server.clone())
        .or_else(|| s.endpoint())
        .unwrap_or_else(|| format!("混合端口 {}", s.settings.runtime.mixed_port));
    let detail = format!("{}  ·  {server}", proxy_label(s));
    if let Some((label, a)) = recovery(s) {
        field(
            ui,
            "系统代理",
            detail,
            ActionButton::Secondary.render(ui, label, a),
        )
    } else {
        ToggleSwitch::render(ui, Setting::Proxy, "系统代理", detail)
    }
}
pub(crate) fn sheet(
    ui: &Ui<'_, '_>,
    page: Page,
    opacity: f32,
    offset: f32,
    small: bool,
) -> Stateful<Div> {
    let content = match page {
        Page::Proxies => proxies::render(ui),
        Page::Profiles => profiles::render(ui),
        Page::Overview => overview::render(ui, small),
        Page::Preferences => preferences::render(ui),
        _ => placeholder(ui, page),
    };
    let fixed = matches!(page, Page::Proxies | Page::Profiles);
    column()
        .id(page.title())
        .absolute()
        .top(px(offset))
        .left_0()
        .size_full()
        .opacity(opacity)
        .when(page == Page::Preferences, |el| el.track_scroll(ui.scroll))
        .when(!ui.inert || ui.model.drawer(), |el| {
            el.when_else(
                fixed,
                gpui::Styled::overflow_hidden,
                gpui::StatefulInteractiveElement::overflow_y_scroll,
            )
            .occlude()
        })
        .items_center()
        .px(px(if small { 23. } else { 38. }))
        .pt(ui.fit(31., 16.))
        .pb(ui.fit(32., 15.))
        .child(content.w_full().max_w(px(990.)).when_else(
            fixed,
            |e| e.flex_1().min_h_0().overflow_hidden(),
            gpui::Styled::flex_none,
        ))
}

fn placeholder(ui: &Ui<'_, '_>, page: Page) -> Div {
    let (subtitle, label, caption) = match page {
        Page::Rules => (
            "按匹配顺序查看网络请求的去向。",
            "ROUTING TABLE",
            "规则列表与匹配详情将在后续版本开放。",
        ),
        Page::Activity => (
            "查看活跃连接与内核日志。",
            "CONNECTIONS  /  LOGS",
            "实时连接与日志视图将在后续版本开放。",
        ),
        Page::Proxies | Page::Profiles | Page::Overview | Page::Preferences => return column(),
    };
    column()
        .child(CatalogHeader::render(ui, page, subtitle))
        .child(
            GlassCard::panel()
                .p(px(28.))
                .gap(px(15.))
                .child(
                    row()
                        .gap(px(12.))
                        .child(icons::nav(page, rgb(COBALT)))
                        .child(section(label)),
                )
                .child(div().text_color(rgb(MUTED)).child(caption))
                .child(row().child(ActionButton::Secondary.render(
                    ui,
                    "返回概览",
                    Action::Navigate(Page::Overview),
                ))),
        )
}
