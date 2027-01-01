use crate::{
    bridge::{
        State,
        providers::{Job, Kind, List},
    },
    components::{ActionButton as Button, PageHeader, Ui, column, row},
    format::updated,
    model::{Action, Page},
    typography::{body_strong, label, number},
};
use gpui::{Div, div, prelude::*, px};

fn empty<T>(list: &List<T>, hint: &'static str) -> &'static str {
    match list {
        List::Unloaded => "正在读取集合…",
        List::Failed(e) => e,
        List::Ready(_) => hint,
    }
}

pub(super) fn actions(ui: &Ui<'_, '_>) -> Div {
    let n = ui.model.snapshot.providers.proxies.items().len();
    row()
        .gap(px(8.))
        .child(Button::Ghost.render(ui, "测速设置", Action::Probe))
        .child(
            Button::Secondary
                .render(ui, "代理集合", Action::Providers)
                .when(n > 0, |el| {
                    el.gap(px(8.))
                        .child(number(n.to_string(), 12.).text_color(ui.colors.secondary))
                }),
        )
}

fn update_all(ui: &Ui<'_, '_>, kind: Kind) -> Div {
    row().child(Button::Secondary.render(
        ui,
        "全部更新",
        Action::Maintain(Job::Refresh(kind, None)),
    ))
}
fn tools(ui: &Ui<'_, '_>, kind: Kind, i: usize) -> Div {
    let busy = matches!(ui.model.pending,Some(Action::Maintain(job)) if job.kind()==kind && job.index().or(ui.model.provider_row)==Some(i));
    row()
        .gap(px(4.))
        .flex_none()
        .when(busy, |el| el.child(ui.model.mark.indicator()))
        .when(kind == Kind::Proxies, |el| {
            el.child(Button::Ghost.render_in(ui, i, "测速", Action::Maintain(Job::Health(i))))
        })
        .child(Button::Secondary.render_in(
            ui,
            i,
            "刷新",
            Action::Maintain(Job::Refresh(kind, Some(i))),
        ))
}

fn title(name: &str) -> Div {
    body_strong(name.to_owned()).min_w_0().truncate()
}

fn format_label(format: Option<&str>) -> String {
    match format.map(str::trim).filter(|s| !s.is_empty()) {
        None => "—".into(),
        Some(raw) => {
            let upper = raw.to_ascii_uppercase();
            upper
                .strip_suffix("RULE")
                .filter(|s| !s.is_empty())
                .unwrap_or(&upper)
                .to_owned()
        }
    }
}

fn rule(ui: &Ui<'_, '_>, i: usize) -> Div {
    let list = &ui.model.snapshot.providers.rules;
    let Some(item) = list.items().get(i) else {
        return div();
    };
    let format = format_label(item.format.as_deref());
    let info = format!(
        "{}   ·   {format}   ·   {}",
        item.vehicle_type,
        item.behavior.to_ascii_lowercase()
    );
    column()
        .relative()
        .px(px(20.))
        .pb(px(4.))
        .child(crate::surface::card(ui.colors).bottom(px(4.)))
        .child(
            row()
                .flex_1()
                .gap(px(12.))
                .child(
                    column()
                        .min_w_0()
                        .flex_1()
                        .gap(px(4.))
                        .child(row().gap(px(12.)).child(title(&item.name)).child(
                            crate::components::badge(ui, format!("{} 条规则", item.rule_count)),
                        ))
                        .child(
                            row()
                                .gap(px(16.))
                                .text_color(ui.colors.secondary)
                                .child(number(info, 12.).truncate())
                                .child(
                                    number(updated(item.updated_at.as_deref()), 12.).flex_none(),
                                ),
                        ),
                )
                .child(tools(ui, Kind::Rules, i)),
        )
}

pub(super) fn rules(ui: &Ui<'_, '_>, switch: Div) -> Div {
    let s = &ui.model.snapshot;
    let list = &s.providers.rules;
    let n = list.items().len();
    let running = s.state == State::Running;
    let page = column().child(PageHeader::with_actions(
        ui,
        Page::Rules,
        "查看当前配置加载的规则集与最近更新时间。",
        row()
            .gap(px(12.))
            .when(running && n > 0, |el| el.child(update_all(ui, Kind::Rules)))
            .child(switch),
    ));
    if !running {
        return page.child(super::stopped(ui));
    }
    page.child(super::table(
        ui,
        &ui.scroll.providers,
        "rule-providers",
        n,
        if ui.short { 72. } else { 80. },
        empty(list, "当前配置没有规则集"),
        rule,
    ))
}

fn proxy(ui: &Ui<'_, '_>, i: usize) -> Div {
    let list = &ui.model.snapshot.providers.proxies;
    let Some(item) = list.items().get(i) else {
        return div();
    };
    column()
        .gap(px(8.))
        .px(px(16.))
        .py(px(12.))
        .relative()
        .child(
            crate::surface::card(ui.colors)
                .bg(ui.colors.subtle_hover)
                .bottom(px(4.)),
        )
        .child(
            row()
                .flex_1()
                .gap(px(12.))
                .child(
                    column()
                        .min_w_0()
                        .flex_1()
                        .gap(px(4.))
                        .child(title(&item.name))
                        .child(
                            number(
                                format!(
                                    "{}   ·   {} 个节点",
                                    item.vehicle_type,
                                    item.proxies.len()
                                ),
                                13.,
                            )
                            .text_color(ui.colors.secondary)
                            .truncate(),
                        )
                        .child(
                            number(updated(item.updated_at.as_deref()), 12.)
                                .text_color(ui.colors.secondary),
                        ),
                )
                .child(tools(ui, Kind::Proxies, i)),
        )
        .when_some(item.usage, |el, u| {
            el.child(
                super::profiles::quota(ui, u.upload.saturating_add(u.download), u.total, u.expire)
                    .mb(px(8.)),
            )
        })
}

pub(super) fn proxies(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let list = &s.providers.proxies;
    let n = list.items().len();
    let panel = super::panel(ui).track_focus(&ui.fields.viewer_focus);
    if s.state != State::Running {
        return panel.child(crate::components::empty_state(
            ui,
            "启动内核后即可查看代理集合",
            None,
            None,
        ));
    }
    panel
        .child(
            row()
                .justify_between()
                .child(
                    number(format!("来自当前配置  ·  {n} 个集合"), 13.)
                        .text_color(ui.colors.secondary),
                )
                .when(n > 0, |el| el.child(update_all(ui, Kind::Proxies))),
        )
        .child(super::table(
            ui,
            &ui.scroll.form,
            "proxy-providers",
            n,
            144.,
            empty(list, "当前配置没有外部代理集合"),
            proxy,
        ))
}

pub(super) fn probe(ui: &Ui<'_, '_>) -> Div {
    let error = ui.fields.probe(ui.cx).err();
    let disabled = error.is_some() || ui.model.pending.is_some();
    let form = column()
        .id("probe-settings")
        .min_h_0()
        .flex_1()
        .map(|el| ui.scroll.form.panel(ui, el, crate::scroll::Axis::Vertical))
        .gap(px(8.))
        .child(
            div()
                .text_color(ui.colors.secondary)
                .text_size(px(13.))
                .child("应用于单节点与策略组测速。留空的项目沿用服务默认值。"),
        )
        .child(label("测速地址").mt(px(12.)))
        .child(ui.fields.probe_url.clone())
        .child(label("超时（毫秒）").mt(px(12.)))
        .child(ui.fields.timeout.clone())
        .when_some(error, |el, msg| {
            el.child(
                div()
                    .text_size(px(13.))
                    .text_color(ui.colors.critical)
                    .child(msg),
            )
        });
    super::panel(ui).child(form).child(
        super::footer(ui)
            .justify_between()
            .child(
                Button::Ghost
                    .render(ui, "恢复默认", Action::ResetProbe)
                    .pl_0(),
            )
            .child(Button::Primary.enabled(ui, "保存更改", Action::SaveProbe, !disabled)),
    )
}

#[cfg(test)]
mod tests {
    use super::format_label;

    #[test]
    fn normalizes_mihomo_rule_format_enum_names() {
        assert_eq!(format_label(Some("YamlRule")), "YAML");
        assert_eq!(format_label(Some("TextRule")), "TEXT");
        assert_eq!(format_label(Some("MrsRule")), "MRS");
        assert_eq!(format_label(Some("mrs")), "MRS");
        assert_eq!(format_label(Some("Rule")), "RULE");
        assert_eq!(format_label(None), "—");
    }
}
