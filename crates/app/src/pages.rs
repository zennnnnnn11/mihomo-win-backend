mod activity;
pub(crate) mod connection;
mod import;
mod inspect;
mod overview;
pub(crate) mod pipeline;
mod preferences;
mod profiles;
#[cfg(test)]
mod projection_tests;
mod providers;
pub(crate) mod proxies;
mod rules;
mod uwp;

const DRAWER_COMPACT: f32 = 480.;
const DRAWER_STANDARD: f32 = 520.;
const DRAWER_WIDE: f32 = 680.;

impl ExitFace {
    pub(crate) fn width(self) -> f32 {
        match self {
            Self::Connection | Self::Dns => DRAWER_STANDARD,
            Self::Viewer => DRAWER_WIDE,
            Self::Providers | Self::Probe | Self::Profile { .. } | Self::Loopback => DRAWER_COMPACT,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Connection => "连接详情",
            Self::Viewer => "配置预览",
            Self::Dns => "DNS 诊断",
            Self::Providers => "代理集合",
            Self::Probe => "测速设置",
            Self::Loopback => "回环豁免",
            Self::Profile { editing: true } => "编辑配置",
            Self::Profile { editing: false } => "从链接导入",
        }
    }
}

fn drawer_geometry(viewport: f32, width: f32, presence: f32) -> (f32, f32) {
    let gutter = 24_f32.min(viewport * 0.5);
    (
        width.min((viewport - 2. * gutter).max(0.)),
        gutter * presence,
    )
}

#[test]
fn drawer_stays_within_the_viewport() {
    for viewport in [0., 40., 400., 700., 760., 960., 1080.] {
        for width in [DRAWER_COMPACT, DRAWER_STANDARD, DRAWER_WIDE] {
            for q in [0., 0.5, 1.] {
                let (w, right) = drawer_geometry(viewport, width, q);
                assert!(right >= 0. && w >= 0. && w + right <= viewport);
                if viewport >= 760. {
                    assert!((w - width).abs() < f32::EPSILON);
                    assert!((right - 24. * q).abs() < f32::EPSILON);
                }
            }
        }
    }
}

pub(crate) fn drawer(ui: &Ui<'_, '_>, viewport: gpui::Pixels) -> Div {
    let motion = &ui.model.drawer_motion;
    let q = motion.presence.value;
    let generation = motion.generation;
    let (width, right) = drawer_geometry(viewport.into(), motion.pixels, q);
    let gap = ui.fit(20., 12.);
    let card = match &ui.model.overlay {
        Overlay::Connection(detail) => connection::drawer(ui, detail),
        Overlay::Providers => providers::proxies(ui),
        Overlay::Probe => providers::probe(ui),
        Overlay::Profile => import::render(ui),
        Overlay::Loopback => uwp::drawer(ui),
        Overlay::Viewer(viewer) => inspect::viewer(ui, viewer),
        Overlay::Dns(lookup) => inspect::dns(ui, lookup),
        Overlay::Closed => {
            // Share the real frame and separator. No live fields, list processors,
            // focus handles, document contents or action listeners survive.
            let Some(face) = motion.outgoing else {
                return div();
            };
            let shell = panel(ui).child(div().min_h_0().flex_1());
            match face {
                ExitFace::Profile { .. } | ExitFace::Probe | ExitFace::Connection => {
                    shell.child(footer(ui).child(div().h(px(32.))))
                }
                ExitFace::Viewer => shell.child(footer(ui).child(div().h(px(20.)))),
                ExitFace::Dns | ExitFace::Providers | ExitFace::Loopback => shell,
            }
        }
    };
    // Paint one continuous scrim. Only the area below the native title strip
    // blocks input. The panel and dismiss target are independent siblings.
    div()
        .absolute()
        .inset_0()
        .bg(gpui::rgba(crate::theme::SMOKE).opacity(q))
        .child(
            div()
                .id(("dismiss-sheet", generation))
                .absolute()
                .inset_0()
                .top(px(crate::shell::TITLE_HEIGHT))
                .occlude()
                .when(!ui.inert, |el| {
                    el.on_click(ui.cx.listener(move |this, _, window, cx| {
                        if this.model.drawer_motion.generation == generation {
                            this.activate(Action::Drawer(false), window, cx);
                        }
                        cx.stop_propagation();
                    }))
                }),
        )
        .child(
            card.id(("drawer", generation))
                .absolute()
                .top(px(crate::shell::TITLE_HEIGHT) + gap)
                .bottom(gap)
                .right(px(right))
                .w(px(width))
                .opacity(q),
        )
}

fn panel(ui: &Ui<'_, '_>) -> Div {
    let title = if let Overlay::Viewer(viewer) = &ui.model.overlay {
        viewer.display.clone().into()
    } else {
        gpui::SharedString::from(
            ui.model
                .face()
                .or(ui.model.drawer_motion.outgoing)
                .map_or("", ExitFace::title),
        )
    };
    column()
        .debug_selector(|| "drawer-panel".into())
        .occlude()
        .px(ui.fit(24., 16.))
        .py(px(16.))
        .gap(px(12.))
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
                .child(
                    crate::components::close_button(
                        ui,
                        "drawer-close",
                        usize::MAX,
                        "关闭",
                        Action::Drawer(false),
                    )
                    .mr(px(-8.)),
                ),
        )
}

use crate::{
    bridge::{ConfigSync, Snapshot, State},
    components::{ActionButton, Card, InfoBar, ToggleSwitch, Ui, column, field, row},
    model::{Action, ExitFace, Key, Overlay, Page, Setting},
};
use gpui::{Div, Stateful, div, prelude::*, px};
use mihomo_backend::{lifecycle::CoreFailure, windows::ProxyOwnership};

fn footer(ui: &Ui<'_, '_>) -> Div {
    row()
        .flex_none()
        .border_t_1()
        .border_color(ui.colors.divider)
        .pt(px(12.))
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
pub(crate) fn sheet(ui: &Ui<'_, '_>, small: bool) -> Stateful<Div> {
    let page = ui.model.page;
    let step = ui.model.value(Key::Page);
    let overview = page == Page::Overview;
    let sheet = column()
        .id(page.title())
        .debug_selector(|| format!("sheet-{page:?}"))
        .absolute()
        .top(px(8. * (1. - step)))
        .left_0()
        .size_full()
        .opacity(step)
        .when(
            !ui.inert || ui.model.drawer(),
            gpui::InteractiveElement::occlude,
        )
        .items_center();
    let gutter = px(if small { 24. } else { 36. });
    let content = match page {
        Page::Proxies => proxies::render(ui),
        Page::Profiles => profiles::render(ui),
        Page::Pipeline => {
            let (header, document) = pipeline::render(ui);
            let panel = column()
                .id("pipeline-document")
                .debug_selector(|| "pipeline-document".into())
                .flex_1()
                .min_h_0()
                .w_full()
                .items_center()
                .px(gutter)
                .pb(ui.fit(32., 16.))
                .child(document.w_full().max_w(px(860.)).flex_none());
            return sheet
                .overflow_hidden()
                .pt(ui.fit(32., 16.))
                .child(
                    column()
                        .w_full()
                        .flex_none()
                        .items_center()
                        .px(gutter)
                        .child(header.w_full().max_w(px(860.))),
                )
                .child(
                    ui.scroll
                        .pipeline
                        .panel(ui, panel, crate::scroll::Axis::Vertical),
                );
        }
        Page::Overview => overview::render(ui, small),
        Page::Preferences => preferences::render(ui),
        Page::Activity => activity::render(ui),
        Page::Rules => rules::render(ui),
    };
    let fixed = matches!(
        page,
        Page::Proxies | Page::Profiles | Page::Rules | Page::Activity
    );
    sheet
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
        .px(gutter)
        .when_else(
            overview,
            // The content border already occupies the first pixel on each leading edge.
            |el| {
                el.pl(px(if small { 23. } else { 35. }))
                    .pt(ui.fit(23., 15.))
                    .pb(ui.fit(24., 16.))
            },
            |el| el.pt(ui.fit(32., 16.)).pb(ui.fit(32., 16.)),
        )
        .child(content.w_full().max_w(px(992.)).when_else(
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum CoreButtons {
    Inline,
    Hero,
    HeroRecovery,
}

fn core_buttons(ui: &Ui<'_, '_>, placement: CoreButtons) -> Div {
    let s = &ui.model.snapshot;
    let (label, action) = core_action(s);
    let secondary = secondary_action(s);
    let ghost = |title, action, last| {
        ActionButton::Ghost
            .render(ui, title, action)
            .when(
                last && placement != CoreButtons::Inline,
                ActionButton::trailing,
            )
            .debug_selector(|| format!("core-{title}"))
    };
    row()
        .when(placement != CoreButtons::HeroRecovery, |el| {
            el.gap(px(8.)).child(
                ActionButton::Primary
                    .render(ui, label, action)
                    .debug_selector(|| format!("core-{label}")),
            )
        })
        .when(action == Action::Start && s.library.len() > 1, |el| {
            el.child(ghost(
                "切换配置",
                Action::ChooseProfile,
                secondary.is_none(),
            ))
        })
        .when_some(secondary, |el, (text, a)| el.child(ghost(text, a, true)))
}

fn core_hint(state: State) -> &'static str {
    match state {
        State::Offline => "请检查 Windows 服务，再尝试连接",
        State::Connecting => "正在检查本机服务",
        State::Retrying => "将自动重试，立即启动会使用已保存的配置",
        State::Failed(reason) => match reason {
            CoreFailure::InvalidConfig => "请检查配置和全局覆写，或启用其他配置",
            CoreFailure::IntegrityCheck => "请修复 Clearway 安装后再启动",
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
        .p(px(24.))
        .gap(px(12.))
        .child(crate::typography::subtitle(state.title()))
        .child(
            div()
                .text_color(ui.colors.secondary)
                .child(core_hint(state)),
        )
        .child(core_buttons(ui, CoreButtons::Inline))
}

fn table(
    ui: &Ui<'_, '_>,
    region: &crate::scroll::Region,
    id: impl Into<gpui::SharedString>,
    count: usize,
    height: f32,
    empty: &'static str,
    render: fn(&Ui<'_, '_>, usize) -> Div,
) -> Div {
    let id = id.into();
    region.identify(&id);
    if count == 0 {
        return crate::components::empty_state(ui, empty, None, None);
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
                pipeline: &view.pipeline,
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
