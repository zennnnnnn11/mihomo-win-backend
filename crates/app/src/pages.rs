mod activity;
pub(crate) mod connection;
mod import;
mod inspect;
mod overview;
mod preferences;
mod profiles;
#[cfg(test)]
mod projection_tests;
mod providers;
mod proxies;
mod rules;
mod uwp;
pub(crate) fn drawer(ui: &Ui<'_, '_>) -> Div {
    use crate::model::Overlay;
    let card = match &ui.model.overlay {
        Overlay::Connection(detail) => connection::drawer(ui, detail),
        Overlay::Providers => providers::proxies(ui),
        Overlay::Probe => providers::probe(ui),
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
        .bg(gpui::rgba(crate::theme::SMOKE))
        .flex()
        .justify_end()
        .p(ui.fit(22., 12.))
        .pt(px(crate::shell::TITLE_HEIGHT) + ui.fit(22., 12.))
        .child(
            div()
                .id("dismiss-sheet")
                .absolute()
                .inset_0()
                .top(px(crate::shell::TITLE_HEIGHT))
                .occlude()
                .on_click(ui.cx.listener(|this, _, window, cx| {
                    this.activate(Action::Drawer(false), window, cx);
                    cx.stop_propagation();
                })),
        )
        .child(card)
}

fn panel(ui: &Ui<'_, '_>, width: f32, title: impl Into<gpui::SharedString>) -> Div {
    column()
        .relative()
        .occlude()
        .w(px(width))
        .h_full()
        .p(ui.fit(24., 16.))
        .gap(ui.fit(16., 12.))
        .child(crate::surface::flyout(ui.colors))
        .child(
            row()
                .flex_none()
                .gap(px(12.))
                .child(
                    crate::typography::subtitle(title)
                        .min_w_0()
                        .flex_1()
                        .truncate(),
                )
                .child(crate::components::close_button(
                    ui,
                    "drawer-close",
                    usize::MAX,
                    "关闭",
                    Action::Drawer(false),
                )),
        )
}

use crate::{
    bridge::{ConfigSync, Snapshot, State},
    components::{ActionButton, Card, InfoBar, ToggleSwitch, Ui, column, field, row},
    model::{Action, Page, Setting},
};
use gpui::{Div, Stateful, div, prelude::*, px};
use mihomo_backend::{lifecycle::CoreFailure, windows::ProxyOwnership};

fn footer(ui: &Ui<'_, '_>) -> Div {
    row()
        .flex_none()
        .border_t_1()
        .border_color(ui.colors.divider)
        .pt(ui.fit(16., 12.))
        .gap(px(8.))
}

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
        None | Some(ProxyOwnership::Owned | ProxyOwnership::Unowned) => None,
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

fn sync_action(sync: ConfigSync) -> Option<(&'static str, Action)> {
    match sync {
        ConfigSync::Current => None,
        ConfigSync::Pending => Some(("应用更改", Action::Reload)),
        ConfigSync::Unknown => Some(("刷新状态", Action::Refresh)),
    }
}

fn sync_banner(ui: &Ui<'_, '_>) -> Option<Div> {
    let sync = ui.model.snapshot.sync;
    let (kind, message) = match sync {
        ConfigSync::Current => return None,
        ConfigSync::Pending => (InfoBar::Caution, "设置已保存，应用更改后生效。"),
        ConfigSync::Unknown => (InfoBar::Information, "无法核对运行配置，请刷新状态。"),
    };
    let (text, action) = sync_action(sync)?;
    Some(kind.with_actions(
        ui,
        message,
        ActionButton::Secondary.render(ui, text, action),
    ))
}

fn core_action(s: &Snapshot) -> (&'static str, Action) {
    let start = |label| {
        if s.profiles == Some(0) {
            ("导入配置", Action::ChooseProfile)
        } else {
            (label, Action::Start)
        }
    };
    match s.state {
        State::Running => ("停止内核", Action::Stop),
        State::Failed(reason) => match reason {
            CoreFailure::StopTimeout => ("重试停止", Action::Stop),
            CoreFailure::InvalidConfig
            | CoreFailure::IntegrityCheck
            | CoreFailure::Spawn
            | CoreFailure::HealthCheck
            | CoreFailure::CrashLoop => start("重新启动"),
        },
        State::Starting | State::Reloading | State::Stopping => ("刷新状态", Action::Refresh),
        State::Offline | State::Connecting => ("重新连接", Action::Refresh),
        State::Retrying => start("立即启动"),
        State::Stopped => start("启动内核"),
    }
}

fn secondary_action(s: &Snapshot) -> Option<(&'static str, Action)> {
    match s.state {
        State::Running => Some(sync_action(s.sync).unwrap_or(("重载配置", Action::Reload))),
        State::Retrying => Some(("取消重试", Action::Stop)),
        State::Connecting
        | State::Offline
        | State::Stopped
        | State::Starting
        | State::Reloading
        | State::Stopping
        | State::Failed(_) => None,
    }
}

fn core_buttons(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let (label, action) = core_action(s);
    row()
        .gap(px(8.))
        .child(ActionButton::Primary.render(ui, label, action))
        .when(action == Action::Start && s.library.len() > 1, |el| {
            el.child(ActionButton::Ghost.render(ui, "切换配置", Action::ChooseProfile))
        })
        .when_some(secondary_action(s), |el, (text, a)| {
            el.child(ActionButton::Ghost.render(ui, text, a))
        })
}

fn core_hint(state: State) -> &'static str {
    match state {
        State::Offline => "请检查 Windows 服务，再尝试连接",
        State::Connecting => "正在检查本机服务",
        State::Retrying => "将自动重试，立即启动会使用已保存的配置",
        State::Failed(reason) => match reason {
            CoreFailure::InvalidConfig => "请检查配置和全局覆写，或启用其他配置",
            CoreFailure::IntegrityCheck => "请修复 Meridian 安装后再启动",
            CoreFailure::Spawn => "请检查内核文件和访问权限后重试",
            CoreFailure::HealthCheck => "请检查端口占用和 TUN 设置后重试",
            CoreFailure::CrashLoop => "已暂停自动重试，请检查配置或换用其他配置",
            CoreFailure::StopTimeout => "请先重试停止，内核退出后才能重新启动",
        },
        State::Stopped | State::Running | State::Starting | State::Reloading | State::Stopping => {
            "内核运行后可查看此页"
        }
    }
}

fn stopped(ui: &Ui<'_, '_>) -> Div {
    let state = ui.model.snapshot.state;
    Card::panel(ui)
        .p(px(26.))
        .gap(px(14.))
        .child(crate::typography::subtitle(state.title()))
        .child(
            div()
                .text_color(ui.colors.secondary)
                .child(core_hint(state)),
        )
        .child(core_buttons(ui))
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
            .text_color(ui.colors.secondary)
            .child(empty);
    }
    let colors = ui.colors;
    let (wide, short, inert) = (ui.wide, ui.short, ui.inert);
    let rows = ui
        .cx
        .processor(move |view, range: std::ops::Range<usize>, _, cx| {
            let ui = Ui {
                colors,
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
        .h(px(32.))
        .when(!ui.inert, |el| el.child(field.clone()))
}
