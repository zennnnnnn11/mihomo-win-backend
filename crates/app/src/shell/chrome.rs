use crate::{
    bridge::Snapshot,
    components::{StatusPill, Ui, caption_label, column, progress, row},
    format::{bytes, date, quota},
    icons,
    model::{Action, Key, Page},
    surface::CONTROL,
    theme::{CLOSE, mix},
    typography::{body_strong, label, number, subtitle},
};
use gpui::{Bounds, Div, WindowControlArea, canvas, div, fill, point, prelude::*, px, rgb, size};
use mihomo_backend::{SubscriptionRefreshIssue as Issue, SubscriptionUsage};

pub(crate) const TITLE_HEIGHT: f32 = 48.;
const ITEM_HEIGHT: f32 = 36.;
const PITCH: f32 = 40.;

fn brand(ui: &Ui<'_, '_>) -> Div {
    let hover = ui.model.value(Key::Hover("brand", usize::MAX));
    row()
        .h(px(TITLE_HEIGHT))
        .flex_none()
        .gap(px(4.))
        .child(
            ui.button("brand", "Clearway", Action::Pulse)
                .size(px(36.))
                .child(ui.model.mark.logo(hover)),
        )
        .child(
            body_strong("Clearway")
                .flex_1()
                .window_control_area(WindowControlArea::Drag),
        )
}

fn count(ui: &Ui<'_, '_>, page: Page) -> Option<Div> {
    let s = &ui.model.snapshot;
    let n = match page {
        Page::Proxies if !s.nodes.entries.is_empty() => s.nodes.entries.len(),
        Page::Rules if !s.rules.is_empty() => s.rules.len(),
        Page::Profiles => s.profiles?,
        _ => return None,
    };
    Some(number(n.to_string(), 12.).text_color(ui.colors.secondary))
}

fn item(ui: &Ui<'_, '_>, page: Page) -> impl IntoElement {
    let p = ui.colors;
    let active = ui.model.page == page;
    let id = page.title();
    let press = ui.model.value(Key::Press(id, usize::MAX));
    ui.button(id, id, Action::Navigate(page))
        .aria_selected(active)
        .justify_start()
        .gap(px(12.))
        .px(px(12.))
        .flex_none()
        .h(px(ITEM_HEIGHT))
        .rounded(px(CONTROL))
        .bg(ui.selection_fill(id, active))
        .text_color(mix(p.primary, p.secondary, press))
        .child(icons::nav(page, p.dark))
        .child(label(id).min_w_0().flex_1())
        .children(count(ui, page))
}

fn navigation(ui: &Ui<'_, '_>) -> Div {
    let position = ui.model.value(Key::Navigation);
    let accent = ui.colors.accent;
    column()
        .relative()
        .flex_1()
        .min_h_0()
        .gap(px(PITCH - ITEM_HEIGHT))
        .children(
            Page::ALL
                .into_iter()
                .filter(|&page| page != Page::Preferences)
                .map(|page| item(ui, page)),
        )
        .child(div().flex_1().window_control_area(WindowControlArea::Drag))
        .child(item(ui, Page::Preferences))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    // The final interval spans the flexible space before Settings.
                    let last = f32::from(Page::Preferences as u8);
                    let extra = bounds.size.height - px(ITEM_HEIGHT + PITCH * last);
                    let y = px(position * PITCH + (ITEM_HEIGHT - 16.) / 2.)
                        + extra * (position - last + 1.).max(0.);
                    let pill = Bounds::new(bounds.origin + point(px(0.), y), size(px(3.), px(16.)));
                    window.paint_quad(fill(pill, accent).corner_radii(px(1.5)));
                },
            )
            .absolute()
            .inset_0(),
        )
}

#[derive(Debug, PartialEq, Eq)]
enum Tone {
    Secondary,
    Caution,
    Critical,
}

fn over_quota(u: SubscriptionUsage) -> bool {
    u.total > 0 && u.upload.saturating_add(u.download) > u.total
}

fn footer_status(s: &Snapshot) -> Option<(String, Tone)> {
    let remote = s.active_profile().and_then(|p| p.remote.as_ref());
    match remote.and_then(|r| r.issue) {
        Some(Issue::ReloadUnconfirmed) => return Some(("生效待确认".into(), Tone::Caution)),
        Some(
            Issue::Download(_)
            | Issue::Busy
            | Issue::Stale
            | Issue::NoSubscription
            | Issue::MissingProfile
            | Issue::StorageOrSession
            | Issue::Unknown,
        ) => return Some(("上次刷新失败".into(), Tone::Critical)),
        None => {}
    }
    if let Some(u) = s.usage {
        if over_quota(u) {
            return Some(("已超额".into(), Tone::Critical));
        }
        if u.expire > 0 {
            return Some((format!("至 {}", date(u.expire)), Tone::Secondary));
        }
    }
    let ms = remote?.updated?;
    Some((format!("更新于 {}", date(ms / 1000)), Tone::Secondary))
}

fn empty_quota(profiles: Option<usize>) -> &'static str {
    if profiles == Some(0) {
        "尚未导入配置"
    } else {
        "暂无用量数据"
    }
}

fn footer(ui: &Ui<'_, '_>) -> Div {
    let s = &ui.model.snapshot;
    let p = ui.colors;
    column()
        .debug_selector(|| "quota-footer".into())
        .flex_none()
        .h(px(92.))
        .mt(px(8.))
        .px(px(12.))
        .pt(px(12.))
        .gap(px(4.))
        .border_t_1()
        .border_color(p.divider)
        .child(caption_label(ui, "流量用量"))
        .map(|el| {
            let Some(u) = s.usage else {
                return el.child(label(empty_quota(s.profiles)).text_color(p.secondary));
            };
            let used = u.upload.saturating_add(u.download);
            if u.total == 0 {
                return el.child(subtitle(bytes(used)));
            }
            let (used, total) = quota(used, u.total);
            let color = if over_quota(u) { p.critical } else { p.accent };
            el.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(
                        subtitle(used)
                            .flex_none()
                            .debug_selector(|| "quota-used".into()),
                    )
                    .child(
                        number(format!("/ {total}"), 12.)
                            .debug_selector(|| "quota-total".into())
                            .min_w_0()
                            .truncate()
                            .text_color(p.secondary),
                    ),
            )
            .child(
                progress(ui, ui.model.value(Key::Quota), color)
                    .debug_selector(|| "quota-bar".into()),
            )
        })
        .child(
            row()
                .mt(px(4.)) // Plus the column gap gives 8 px below the bar.
                .gap(px(4.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when_some(footer_status(s), |el, (text, tone)| {
                            let color = match tone {
                                Tone::Secondary => p.secondary,
                                Tone::Caution => p.caution,
                                Tone::Critical => p.critical,
                            };
                            el.debug_selector(|| "quota-status".into())
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color)
                                .truncate()
                                .child(gpui::text!(text))
                        }),
                )
                .when(ui.model.preview, |el| {
                    el.child(
                        caption_label(ui, "预览模式")
                            .flex_none()
                            .debug_selector(|| "quota-preview".into()),
                    )
                }),
        )
}

pub(super) fn sidebar(ui: &Ui<'_, '_>, small: bool) -> Div {
    column()
        .h_full()
        .flex_none()
        .w(px(if small { 200. } else { 224. }))
        .px(px(8.))
        .pb(px(16.))
        .child(brand(ui))
        .child(navigation(ui).mt(px(8.)))
        .child(footer(ui))
}

pub(super) fn titlebar(ui: &Ui<'_, '_>, window: &gpui::Window) -> Div {
    use WindowControlArea::{Close, Drag, Max, Min};
    let maximized = window.is_maximized();
    let p = ui.colors;
    row()
        .h(px(TITLE_HEIGHT))
        .flex_none()
        .child(div().h_full().flex_1().window_control_area(Drag))
        .child(StatusPill::render(ui))
        .child(div().w(px(12.)).h_full().window_control_area(Drag))
        .children(
            [
                (Min, "caption-min", "最小化"),
                (
                    Max,
                    "caption-max",
                    if maximized { "还原" } else { "最大化" },
                ),
                (Close, "caption-close", "关闭"),
            ]
            .map(|(area, id, label)| {
                // Keep only drag regions non-client (G-028).
                row()
                    .id(id)
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .w(px(46.))
                    .flex_none()
                    .h_full()
                    .justify_center()
                    .text_color(if window.is_window_active() {
                        p.primary
                    } else {
                        p.secondary
                    })
                    .when(window.is_window_hovered(), |button| {
                        if area == Close {
                            button
                                .hover(|s| s.bg(rgb(CLOSE)).text_color(rgb(0xff_ffff)))
                                .active(|s| s.bg(rgb(CLOSE).alpha(0.9)).text_color(rgb(0xff_ffff)))
                        } else {
                            button
                                .hover(|s| s.bg(p.subtle_hover).text_color(p.primary))
                                .active(|s| s.bg(p.subtle_pressed).text_color(p.secondary))
                        }
                    })
                    .child(icons::caption(area, maximized))
                    .on_click(move |_, window, _| match area {
                        Min => window.minimize_window(),
                        Max if window.is_maximized() => mihomo_platform::restore_window(window),
                        Max => window.zoom_window(),
                        Close => window.remove_window(),
                        Drag => {}
                    })
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{
        State,
        catalog::{Profile, Remote},
    };
    use mihomo_backend::{ProfileMode, ProxyStrategy, SubscriptionError};

    #[test]
    fn footer_empty_and_local_profiles() -> Result<(), Box<dyn std::error::Error>> {
        let mut s = Snapshot::empty(State::Connecting);
        assert_eq!(empty_quota(s.profiles), "暂无用量数据");
        assert_eq!(footer_status(&s), None);
        s.profiles = Some(0);
        assert_eq!(empty_quota(s.profiles), "尚未导入配置");
        let name = "local.yaml".parse::<mihomo_backend::ConfigName>()?;
        s.settings.active_profile = Some(name.clone());
        s.library.push(Profile {
            has_override: false,
            revision: None,
            name,
            display: "Local".into(),
            mode: ProfileMode::Preserve,
            remote: None,
        });
        s.profiles = Some(s.library.len());
        assert_eq!(empty_quota(s.profiles), "暂无用量数据");
        assert_eq!(footer_status(&s), None);
        Ok(())
    }

    #[test]
    fn footer_status_priority_and_active_subscription() -> Result<(), Box<dyn std::error::Error>> {
        let mut s = Snapshot::empty(State::Stopped);
        let name = "remote.yaml".parse::<mihomo_backend::ConfigName>()?;
        let updated = 1_797_120_000_987;
        let mut remote = Remote {
            masked_url: String::new(),
            kind: None,
            usage: None,
            strategy: ProxyStrategy::Auto,
            auto: true,
            insecure: false,
            interval: None,
            effective: None,
            updated: Some(updated),
            issue: Some(Issue::Busy),
        };
        s.library.push(Profile {
            has_override: false,
            revision: None,
            name: "inactive.yaml".parse()?,
            display: "Same name".into(),
            mode: ProfileMode::Preserve,
            remote: Some(remote.clone()),
        });
        assert_eq!(footer_status(&s), None);
        s.settings.active_profile = Some(name.clone());
        assert_eq!(footer_status(&s), None);
        remote.issue = None;
        s.library.push(Profile {
            has_override: false,
            revision: None,
            name,
            display: "Same name".into(),
            mode: ProfileMode::Preserve,
            remote: Some(remote),
        });
        let refreshed = Some((format!("更新于 {}", date(updated / 1000)), Tone::Secondary));
        assert_eq!(footer_status(&s), refreshed);
        let mut u = SubscriptionUsage {
            upload: 3,
            download: 7,
            total: 0,
            expire: 0,
        };
        s.usage = Some(u);
        assert_eq!(footer_status(&s), refreshed);
        u.expire = 1_802_908_800;
        for total in [0, 10, 11] {
            u.total = total;
            s.usage = Some(u);
            assert_eq!(
                footer_status(&s),
                Some((format!("至 {}", date(u.expire)), Tone::Secondary))
            );
        }
        u.total = 9;
        s.usage = Some(u);
        assert_eq!(footer_status(&s), Some(("已超额".into(), Tone::Critical)));
        u.upload = u64::MAX;
        s.usage = Some(u);
        assert_eq!(footer_status(&s), Some(("已超额".into(), Tone::Critical)));
        for issue in [
            Issue::Download(SubscriptionError::HttpStatus(403)),
            Issue::Busy,
            Issue::Stale,
            Issue::NoSubscription,
            Issue::MissingProfile,
            Issue::StorageOrSession,
            Issue::Unknown,
            Issue::ReloadUnconfirmed,
        ] {
            s.library[1]
                .remote
                .as_mut()
                .ok_or("missing active subscription")?
                .issue = Some(issue);
            let expected = if issue == Issue::ReloadUnconfirmed {
                ("生效待确认".into(), Tone::Caution)
            } else {
                ("上次刷新失败".into(), Tone::Critical)
            };
            assert_eq!(footer_status(&s), Some(expected));
        }
        s.usage = None;
        assert_eq!(
            footer_status(&s),
            Some(("生效待确认".into(), Tone::Caution))
        );
        let active = s.library[1]
            .remote
            .as_mut()
            .ok_or("missing active subscription")?;
        active.issue = None;
        active.updated = None;
        assert_eq!(footer_status(&s), None);
        Ok(())
    }
}
