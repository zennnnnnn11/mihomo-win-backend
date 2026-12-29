mod activity;
mod import;
mod overview;
mod preferences;
mod profiles;
mod proxies;
mod rules;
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
    components::{ActionButton, GlassCard, ToggleSwitch, Ui, column, field, row},
    model::{Action, Page, Setting},
    theme::MUTED,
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
        Page::Activity => activity::render(ui),
        Page::Rules => rules::render(ui),
    };
    let fixed = matches!(
        page,
        Page::Proxies | Page::Profiles | Page::Rules | Page::Activity
    );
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

fn stopped(ui: &Ui<'_, '_>) -> Div {
    let state = ui.model.snapshot.state;
    let start = matches!(
        state,
        crate::bridge::State::Stopped | crate::bridge::State::Failed
    );
    GlassCard::panel()
        .p(px(26.))
        .gap(px(14.))
        .child(crate::typography::display(state.title(), 23.))
        .child(div().text_color(rgb(MUTED)).child("内核运行后可查看此页。"))
        .child(row().child(if start {
            ActionButton::Primary.render(ui, "启动内核", Action::Start)
        } else {
            ActionButton::Secondary.render(ui, "刷新", Action::Refresh)
        }))
}

fn table(
    ui: &Ui<'_, '_>,
    id: String,
    count: usize,
    height: f32,
    empty: &'static str,
    render: fn(&Ui<'_, '_>, usize) -> Div,
) -> Div {
    if count == 0 {
        return column()
            .flex_1()
            .items_center()
            .justify_center()
            .text_color(rgb(MUTED))
            .child(empty);
    }
    let (wide, short, inert) = (ui.wide, ui.short, ui.inert);
    let rows = ui
        .cx
        .processor(move |view, range: std::ops::Range<usize>, _, cx| {
            let ui = Ui {
                wide,
                short,
                inert,
                fields: &view.fields,
                scroll: &view.scroll,
                model: &view.model,
                cx,
            };
            range
                .map(|i| render(&ui, i).w_full().h(px(height)))
                .collect()
        });
    div()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(gpui::uniform_list(gpui::SharedString::from(id), count, rows).size_full())
}
fn search(ui: &Ui<'_, '_>, field: &gpui::Entity<crate::text_field::TextField>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(35.))
        .when(!ui.inert, |el| el.child(field.clone()))
}
