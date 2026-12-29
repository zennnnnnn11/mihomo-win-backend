//! F1 intentionally keeps all network editing controls local.
use crate::{
    components::{
        ActionButton, CatalogHeader, GlassCard, SegmentedControl, ToggleSwitch, Ui, column, field,
        row, section,
    },
    icons,
    model::{Action, Page, Setting},
    theme::{COBALT, GRAPHITE, MUTED},
    typography::{catalog, display},
};
use gpui::{Div, Stateful, div, prelude::*, px, rgb};
use mihomo_backend::lifecycle::BackendState;

pub(crate) fn sheet(
    ui: &Ui<'_, '_>,
    page: Page,
    opacity: f32,
    offset: f32,
    small: bool,
) -> Stateful<Div> {
    let content = match page {
        Page::Overview => overview(ui),
        Page::Preferences => preferences(ui),
        _ => placeholder(ui, page),
    };
    column()
        .id(page.title())
        .absolute()
        .top(px(offset))
        .left_0()
        .size_full()
        .opacity(opacity)
        .when(!ui.inert, |el| el.overflow_y_scroll().occlude())
        .items_center()
        .px(px(if small { 23. } else { 38. }))
        .pt(ui.fit(31., 16.))
        .pb(ui.fit(32., 15.))
        .child(content.w_full().max_w(px(990.)).flex_none())
}

fn overview(ui: &Ui<'_, '_>) -> Div {
    let model = ui.model;
    let (title, detail) = match model.snapshot.state {
        BackendState::Ready if model.preview => ("已连接", "苏黎世  ·  Zürich  04"),
        BackendState::Ready => ("已连接", "内核正在运行"),
        BackendState::Connecting => ("正在连接", "正在检查本机服务"),
        BackendState::Recovering => ("正在恢复", "等待网络恢复"),
        BackendState::Suspended => ("已暂停", "系统唤醒后将恢复连接"),
        BackendState::Failed => ("连接失败", "请检查服务或其他正在运行的会话"),
        BackendState::Offline => ("未连接", "等待本机服务和内核就绪"),
        BackendState::ShuttingDown => ("正在关闭", "正在结束会话"),
    };
    let description = if model.preview {
        "预览模式使用示例数据，不会更改系统网络。"
    } else {
        "查看本机服务与代理端口的连接状态。"
    };
    let hero = GlassCard::panel().child(
        row()
            .justify_between()
            .px(px(26.))
            .py(ui.fit(15., 11.))
            .child(
                column()
                    .gap(px(6.))
                    .child(catalog("NETWORK  /  01").text_color(rgb(COBALT)))
                    .child(display(title, 30.))
                    .child(div().text_color(rgb(GRAPHITE)).child(detail)),
            )
            .child(icons::atlas().size(ui.fit(138., 102.))),
    );
    let controls = GlassCard::group([
        field(
            ui,
            "路由模式",
            "仅预览分流方式",
            SegmentedControl::render(ui),
        ),
        ToggleSwitch::render(
            ui,
            Setting::Proxy,
            "系统代理",
            "仅预览开关，不会接管 Windows 流量",
        ),
    ]);
    column()
        .child(CatalogHeader::render(ui, Page::Overview, description))
        .child(hero)
        .child(
            div()
                .mt(ui.fit(23., 14.))
                .mb(ui.fit(10., 8.))
                .child(section("CONTROL PREVIEW")),
        )
        .child(controls)
        .child(
            row()
                .justify_end()
                .gap(px(10.))
                .mt(ui.fit(20., 14.))
                .child(ActionButton::Secondary.render(ui, "刷新状态", Action::Refresh))
                .child(ActionButton::Primary.render(
                    ui,
                    "偏好设置",
                    Action::Navigate(Page::Preferences),
                )),
        )
}

fn preferences(ui: &Ui<'_, '_>) -> Div {
    let motion = if ui.model.system_motion {
        "平滑切换页面、选项与进度条"
    } else {
        "Windows 已关闭动画，所有更改将立即显示"
    };
    let appearance = GlassCard::group([
        ToggleSwitch::render(
            ui,
            Setting::Mica,
            "Mica 半透明窗口",
            "让桌面壁纸的色调融入窗口背景",
        ),
        ToggleSwitch::render(ui, Setting::Grain, "细微颗粒", "为瓷白表面添加一层细腻纹理"),
        ToggleSwitch::render(ui, Setting::Motion, "界面动画", motion),
    ]);
    column()
        .child(CatalogHeader::render(
            ui,
            Page::Preferences,
            "调整窗口外观与动效，更改仅在本次会话中生效。",
        ))
        .child(appearance)
        .child(
            div()
                .mt(ui.fit(23., 14.))
                .mb(ui.fit(10., 8.))
                .child(section("CONTROL PREVIEW")),
        )
        .child(GlassCard::group([field(
            ui,
            "路由模式",
            "预览选择器，不会更改网络配置",
            SegmentedControl::render(ui),
        )]))
        .child(
            row()
                .justify_between()
                .mt(ui.fit(20., 14.))
                .child(ActionButton::Ghost.render(ui, "返回概览", Action::Navigate(Page::Overview)))
                .child(ActionButton::Destructive.render(ui, "恢复预览默认值", Action::Reset)),
        )
}

fn placeholder(ui: &Ui<'_, '_>, page: Page) -> Div {
    let (subtitle, label, caption) = match page {
        Page::Proxies => (
            "按策略组查看可用线路与延迟。",
            "PROXY GROUPS",
            "节点选择与延迟测试将在后续版本开放。",
        ),
        Page::Profiles => (
            "在本地管理配置、订阅与覆写。",
            "PROFILES  /  OVERRIDE",
            "订阅导入、更新与覆写编辑将在后续版本开放。",
        ),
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
        Page::Overview | Page::Preferences => return column(),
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
