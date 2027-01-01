use crate::{
    bridge::{ConfigSync, Snapshot, Sniff, State},
    components::{
        ActionButton, PageHeader, SegmentedControl, SettingsCard, SettingsExpander, ToggleSwitch,
        Ui, column, field, row,
    },
    model::{Action, Form, Group, Page, Setting},
    theme::EffectiveMaterial,
    typography::{label, number},
};
use gpui::{Div, div, prelude::*, px};
use mihomo_backend::{
    update::{Asset, UpdateStage},
    windows::{FirewallRuleState, StartupApproval},
};

fn form(ui: &Ui<'_, '_>, kind: Form) -> Div {
    let f = ui.fields;
    let (title, first, second, save) = match kind {
        Form::Mrs => ("MRS 规则集", &f.mrs, None, "更新 MRS"),
        Form::Listener => ("混合端口与绕过列表", &f.port, Some(&f.bypass), "保存端口"),
        Form::Mtu => ("MTU", &f.mtu, None, "保存 MTU"),
        Form::Dns => (
            "首选与备用 DNS  ·  仅补充缺失的解析设置",
            &f.primary,
            Some(&f.additional),
            "保存 DNS",
        ),
    };
    let entry = |e: &gpui::Entity<crate::text_field::TextField>| {
        let input = div().min_w_0().overflow_hidden().h(px(32.));
        if ui.inert {
            input.child(number(e.read(ui.cx).text().to_owned(), 13.).truncate())
        } else {
            input.child(e.clone())
        }
    };
    let inline = kind == Form::Mrs;
    let inputs = row()
        .gap(px(8.))
        .child(match kind {
            Form::Mrs | Form::Dns => entry(first).flex_1(),
            Form::Listener => entry(first).w(px(88.)).flex_none(),
            Form::Mtu => entry(first).w(px(112.)).flex_none(),
        })
        .when_some(second, |el, e| el.child(entry(e).flex_1()))
        .child(ActionButton::Secondary.render(ui, save, Action::Save(kind)));
    let mut group = if kind == Form::Mtu {
        column().child(field(ui, title, "留空沿用配置或内核默认值", inputs))
    } else {
        column()
            .gap(px(8.))
            .when(!inline, |el| el.px(px(20.)).py(px(16.)))
            .child(label(title))
            .child(inputs)
    };
    if (!inline || !first.read(ui.cx).text().is_empty())
        && let Err(msg) = f.validate(kind, ui.cx)
    {
        group = group.child(
            div()
                .text_color(ui.colors.critical)
                .text_size(px(12.))
                .when(kind == Form::Mtu, |el| el.px(px(20.)).pb(px(12.)))
                .child(msg),
        );
    }
    if kind == Form::Listener {
        let current = ui
            .model
            .snapshot
            .proxy
            .as_ref()
            .and_then(|s| s.current.bypass.as_deref())
            .unwrap_or("—");
        group = group.child(
            div()
                .text_size(px(12.))
                .text_color(ui.colors.secondary)
                .truncate()
                .child(format!("当前绕过  ·  {current}")),
        );
    }
    group
}
fn network(ui: &Ui<'_, '_>) -> Div {
    let advanced = ui.model.advanced;
    let header = SettingsExpander::header(
        ui,
        "高级 TUN 设置",
        format!("{}  ·  路由与 MTU", Group::Stack.label(&ui.model.snapshot)),
        advanced,
        Action::Advanced,
    );
    let tun = if advanced {
        SettingsExpander::render(
            ui,
            header,
            [
                field(
                    ui,
                    "协议栈",
                    "TUN Stack",
                    SegmentedControl::render(ui, Group::Stack),
                ),
                ToggleSwitch::render(ui, Setting::AutoRoute, "自动路由", "自动为虚拟网卡配置路由"),
                ToggleSwitch::render(
                    ui,
                    Setting::StrictRoute,
                    "严格路由",
                    "限制绕过虚拟网卡的连接",
                ),
                form(ui, Form::Mtu),
            ],
        )
    } else {
        header
    };
    let sniff = |option, title, detail: &'static str| {
        ToggleSwitch::render(ui, Setting::Sniffer(option), title, detail)
    };
    let header = sniff(Sniff::Enable, "域名嗅探", "关闭时沿用配置文件的嗅探策略");
    let sniffer = if ui.model.snapshot.settings.runtime.sniffer.enable {
        SettingsExpander::render(
            ui,
            header,
            [
                sniff(
                    Sniff::Destination,
                    "覆盖目标地址",
                    "使用嗅探到的域名重新确定连接目标",
                ),
                sniff(
                    Sniff::Mapping,
                    "强制 DNS 映射",
                    "对已有 DNS 映射的连接继续嗅探",
                ),
                sniff(Sniff::PureIp, "纯 IP 嗅探", "尝试识别未携带域名的连接"),
            ],
        )
    } else {
        header
    };
    SettingsCard::stack(
        ui,
        [
            super::proxy(ui),
            ToggleSwitch::render(
                ui,
                Setting::Tun,
                "TUN 虚拟网卡模式",
                ui.model
                    .snapshot
                    .tun_difference()
                    .unwrap_or("接管终端、桌面应用与 UDP 流量"),
            ),
            tun,
            sniffer,
            ToggleSwitch::render(ui, Setting::Lan, "局域网共享", "允许同一网络下的设备接入"),
            ToggleSwitch::render(ui, Setting::Ipv6, "IPv6 支持", "允许使用 IPv6 地址连接"),
            form(ui, Form::Listener),
        ],
    )
}
fn firewall(ui: &Ui<'_, '_>) -> Div {
    let status = ui.model.snapshot.firewall;
    let rule = |state| match state {
        Some(FirewallRuleState::Enabled) => "放行",
        Some(FirewallRuleState::Missing) => "未配置",
        Some(FirewallRuleState::Disabled) => "已禁用",
        Some(FirewallRuleState::Conflicting) => "冲突",
        None => "未知",
    };
    let info = format!(
        "TCP {}  ·  UDP {}",
        rule(status.map(|v| v.inbound_tcp)),
        rule(status.map(|v| v.inbound_udp))
    );
    row()
        .justify_between()
        .px(px(20.))
        .py(px(16.))
        .child(
            column()
                .gap(px(8.))
                .child(label("Windows 防火墙放行"))
                .child(row().child(crate::components::badge(ui, info))),
        )
        .child(
            row()
                .gap(px(8.))
                .child(ActionButton::Secondary.render(ui, "配置放行", Action::Firewall(true)))
                .child(
                    ActionButton::Destructive
                        .render(ui, "移除规则", Action::Firewall(false))
                        .map(ActionButton::trailing),
                ),
        )
}
fn windows(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let startup = match s.startup.map(|v| v.approval) {
        Some(StartupApproval::Disabled) => "Windows 已禁用此启动项，请在任务管理器中启用",
        None => "无法读取 Windows 启动项",
        _ => "登录 Windows 后最小化启动 Meridian",
    };
    let count = s.apps.as_ref().map_or_else(
        || "打开列表以查看豁免状态".into(),
        |_| format!("已豁免 {} 个应用", ui.model.desk.exempt),
    );
    let mut rows = vec![ToggleSwitch::render(
        ui,
        Setting::Autostart,
        "开机静默启动",
        startup,
    )];
    if s.capabilities.as_ref().is_some_and(|c| c.allow_firewall) {
        rows.push(firewall(ui));
    }
    if s.capabilities
        .as_ref()
        .is_some_and(|c| c.allow_uwp_loopback)
    {
        rows.push(field(
            ui,
            "UWP 应用回环豁免",
            count,
            ActionButton::Secondary.render(ui, "管理应用", Action::Drawer(true)),
        ));
    }
    rows.extend([
        field(
            ui,
            "进程匹配",
            "Find Process Mode",
            SegmentedControl::render(ui, Group::Process),
        ),
        field(
            ui,
            "日志级别",
            "Log Level",
            SegmentedControl::render(ui, Group::Log),
        ),
    ]);
    SettingsCard::stack(ui, rows)
}
fn resolution(ui: &Ui<'_, '_>) -> Div {
    let probe = &ui.model.snapshot.settings.delay_probe;
    let timeout = probe
        .timeout_ms
        .map_or_else(|| "默认超时".to_owned(), |value| format!("{value} ms"));
    let address = probe.url.as_deref().unwrap_or("默认地址");
    SettingsCard::stack(
        ui,
        [
            field(
                ui,
                "测速地址与超时",
                format!("{timeout}  ·  {address}"),
                ActionButton::Secondary.render(ui, "配置", Action::Probe),
            ),
            form(ui, Form::Dns),
            field(
                ui,
                "DNS 解析",
                "查询记录与清理缓存",
                row()
                    .child(ActionButton::Secondary.render(
                        ui,
                        "DNS 诊断",
                        Action::Inspect(crate::diagnostics::Operation::Dns),
                    ))
                    .child(ActionButton::Ghost.render(ui, "清空 DNS", Action::FlushDns))
                    .child(
                        ActionButton::Ghost
                            .render(ui, "清空 FakeIP", Action::FlushFakeip)
                            .map(ActionButton::trailing),
                    ),
            ),
        ],
    )
}
fn appearance(ui: &Ui<'_, '_>) -> Div {
    SettingsCard::stack(
        ui,
        [
            ToggleSwitch::render(
                ui,
                Setting::Mica,
                "Mica 窗口材质",
                match ui.colors.material {
                    EffectiveMaterial::Contrast => "高对比度模式已启用，当前使用纯色背景",
                    EffectiveMaterial::Solid if ui.model.appearance.mica => {
                        "当前系统或会话无法使用 Mica，已切换为纯色背景"
                    }
                    EffectiveMaterial::Mica | EffectiveMaterial::Solid => {
                        "让桌面壁纸的色调融入窗口背景"
                    }
                },
            ),
            ToggleSwitch::render(
                ui,
                Setting::Motion,
                "界面动画",
                if ui.model.system_motion {
                    "平滑切换页面、选项与进度条"
                } else {
                    "Windows 已关闭动画，所有更改将立即显示"
                },
            ),
        ],
    )
}
fn update(s: &Snapshot) -> String {
    let Some(p) = &s.update else {
        return if s.update_known {
            "暂无更新任务"
        } else {
            "更新状态不可用"
        }
        .into();
    };
    let stage = match p.stage {
        UpdateStage::Downloading {
            received_bytes,
            total_bytes,
        } => {
            format!(
                "下载中  ·  {}%",
                u128::from(received_bytes.min(total_bytes.get())) * 100
                    / u128::from(total_bytes.get())
            )
        }
        UpdateStage::Verifying => "正在验证".into(),
        UpdateStage::Staged => "已准备".into(),
        UpdateStage::Installing => "正在安装".into(),
        UpdateStage::Restarting => "正在重启".into(),
        UpdateStage::RollingBack => "正在回滚".into(),
        UpdateStage::Failed { .. } => "更新失败".into(),
        UpdateStage::Complete => "更新完成".into(),
    };
    let name = match &p.asset {
        Asset::Core => "内核",
        Asset::GeoIp => "GeoIP",
        Asset::GeoSite => "GeoSite",
        Asset::CountryMmdb => "Country",
        Asset::AsnMmdb => "ASN",
        Asset::Mrs { key } => return format!("MRS  ·  {stage}  ·  {}", key.as_ref()),
    };
    format!("{name}  ·  {stage}")
}
fn core(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let detail = match &s.version {
        Some(version) => format!("{}  ·  {version}", s.state.title()),
        None => s.state.title().to_owned(),
    };
    let service = field(
        ui,
        "服务与内核",
        detail,
        row()
            .when(s.sync != ConfigSync::Unknown, |el| {
                el.child(ActionButton::Ghost.render(ui, "刷新状态", Action::Refresh))
            })
            .when(s.state == State::Running, |el| {
                el.child(ActionButton::Ghost.render(ui, "释放内存", Action::Collect))
                    .child(ActionButton::Secondary.render(ui, "重启内核", Action::Restart))
            }),
    );
    let Some(caps) = s.capabilities.as_deref().filter(|c| !c.assets.is_empty()) else {
        let hint = if s.capabilities.is_some() {
            "随 Meridian 版本一同更新"
        } else {
            "服务能力未知，请刷新状态"
        };
        return SettingsCard::stack(ui, [service, field(ui, "内核与数据库", hint, div())]);
    };
    let mut controls = column()
        .px(px(20.))
        .py(px(16.))
        .gap(px(12.))
        .child(label("选择要更新的资产"));
    let buttons = [
        (Asset::Core, "更新内核", Action::UpdateCore),
        (Asset::GeoIp, "GeoIP", Action::UpdateGeoIp),
        (Asset::GeoSite, "GeoSite", Action::UpdateGeoSite),
        (Asset::CountryMmdb, "Country", Action::UpdateCountry),
        (Asset::AsnMmdb, "ASN", Action::UpdateAsn),
    ];
    if caps
        .assets
        .iter()
        .any(|asset| !matches!(asset, Asset::Mrs { .. }))
    {
        controls = controls.child(
            row().flex_wrap().gap(px(8.)).children(
                buttons
                    .into_iter()
                    .filter(|(asset, _, _)| caps.assets.contains(asset))
                    .map(|(_, title, action)| ActionButton::Secondary.render(ui, title, action)),
            ),
        );
    }
    if caps
        .assets
        .iter()
        .any(|asset| matches!(asset, Asset::Mrs { .. }))
    {
        controls = controls.child(form(ui, Form::Mrs));
    }
    SettingsCard::stack(
        ui,
        [
            service,
            field(
                ui,
                "更新状态",
                update(s),
                ActionButton::Secondary.render(ui, "刷新进度", Action::UpdateStatus),
            ),
            controls,
        ],
    )
}
pub(super) fn render(ui: &Ui<'_, '_>) -> Div {
    let description = super::sync_banner(ui).unwrap_or_else(|| {
        div().child(if ui.model.preview {
            "预览模式使用示例数据，不会写入系统设置。"
        } else {
            "调整网络接管、Windows 集成与窗口外观。"
        })
    });
    column()
        .child(PageHeader::with_actions(
            ui,
            Page::Preferences,
            description,
            div(),
        ))
        .children(
            [
                ("网络接管", network(ui)),
                ("测速与解析", resolution(ui)),
                ("系统集成", windows(ui)),
                ("外观与体验", appearance(ui)),
                ("内核与资产", core(ui)),
            ]
            .into_iter()
            .map(|(name, cards)| SettingsCard::section(name, cards).mb(px(24.))),
        )
}
