mod activity;
mod import;
mod inspect;
mod overview;
mod preferences;
mod profiles;
mod proxies;
mod rules;
mod uwp;
pub(crate) fn drawer(ui: &Ui<'_, '_>) -> Div {
    use crate::model::Overlay;
    let card = match &ui.model.overlay {
        Overlay::Closed => return div(),
        Overlay::Profile => import::render(ui),
        Overlay::Loopback => uwp::drawer(ui),
        Overlay::Viewer(viewer) => inspect::viewer(ui, viewer),
        Overlay::Dns(lookup) => inspect::dns(ui, lookup),
    };
    // One continuous scrim. Reserve the title strip for native dragging and
    // window controls. The card and dismiss target are siblings, so clicks
    // inside the sheet (including whitespace) never bubble to the backdrop.
    div()
        .absolute()
        .inset_0()
        .bg(gpui::rgba(0x151c_352e))
        .flex()
        .justify_end()
        .p(ui.fit(22., 12.))
        .pt(px(48.) + ui.fit(22., 12.))
        .child(
            div()
                .id("dismiss-sheet")
                .absolute()
                .inset_0()
                .top(px(48.))
                .occlude()
                .on_click(ui.cx.listener(|this, _, window, cx| {
                    this.activate(Action::Drawer(false), window, cx);
                    cx.stop_propagation();
                })),
        )
        .child(card)
}

fn panel(
    ui: &Ui<'_, '_>,
    width: f32,
    catalog: &'static str,
    title: impl Into<gpui::SharedString>,
) -> Div {
    column()
        .relative()
        .occlude()
        .w(px(width))
        .h_full()
        .p(ui.fit(26., 18.))
        .gap(ui.fit(16., 9.))
        .child(
            crate::squircle::Surface {
                fill: gpui::rgba(0xfdfd_fdfc).into(),
                ..crate::squircle::Surface::glass(1.)
            }
            .layer(22.),
        )
        .child(crate::components::section(catalog))
        .child(
            crate::typography::display(title, 26.)
                .truncate()
                .flex_none(),
        )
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
    let overview = page == Page::Overview;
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
        .map(|el| match page {
            Page::Preferences => ui
                .scroll
                .preferences
                .panel(ui, el, crate::scroll::Axis::Vertical),
            Page::Overview => ui
                .scroll
                .overview
                .panel(ui, el, crate::scroll::Axis::Vertical),
            _ => el.overflow_hidden(),
        })
        .when(
            !ui.inert || ui.model.drawer(),
            gpui::InteractiveElement::occlude,
        )
        .items_center()
        .px(px(if small { 23. } else { 38. }))
        .when_else(
            overview,
            |el| el.py(ui.fit(23., 14.)),
            |el| el.pt(ui.fit(31., 16.)).pb(ui.fit(32., 15.)),
        )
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
    region: &crate::scroll::Region,
    id: String,
    count: usize,
    height: f32,
    empty: &'static str,
    render: fn(&Ui<'_, '_>, usize) -> Div,
) -> Div {
    let id = gpui::SharedString::from(id);
    region.identify(&id);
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
        .child(region.list(ui, gpui::uniform_list(id, count, rows).size_full()))
}
fn search(ui: &Ui<'_, '_>, field: &gpui::Entity<crate::text_field::TextField>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(35.))
        .when(!ui.inert, |el| el.child(field.clone()))
}
