use super::*;
use crate::{
    bridge::{Event, Metrics, Stream},
    desktop::Resume,
    model::Overlay,
    monitor::{ConnectionSort, ConnectionView, Control},
    workspace::Confirm,
};
use gpui::{ClipboardItem, TestAppContext};
use mihomo_backend::controller::{LogEntry, LogSeverity};

type Check = Result<(), Box<dyn std::error::Error>>;

fn click_selector(cx: &mut VisualTestContext, selector: &'static str) -> Check {
    cx.update(|w, cx| w.draw(cx).clear(cx));
    let bounds = cx
        .debug_bounds(selector)
        .ok_or_else(|| format!("missing debug selector `{selector}`"))?;
    let center = bounds.center();
    cx.update(|w, cx| click(w, cx, f32::from(center.x), f32::from(center.y)));
    Ok(())
}

fn finish_command(
    handle: WindowHandle<Clearway>,
    cx: &mut VisualTestContext,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
) -> Check {
    let done = events.blocking_recv().ok_or("missing command completion")?;
    assert!(matches!(done, Event::Done(Ok(_))));
    handle.update(cx, |view, w, cx| {
        view.event(done, w, cx);
        assert!(view.model.pending.is_none());
    })?;
    cx.run_until_parked();
    Ok(())
}

fn wait_for_connections(handle: WindowHandle<Clearway>, cx: &mut VisualTestContext) -> Check {
    for _ in 0..100 {
        cx.run_until_parked();
        let ready = handle.update(cx, |view, _, _| {
            view.model.metrics.active().len() == 12 && view.model.metrics.closed.len() == 3
        })?;
        if ready {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("timed out waiting for preview connections".into())
}

fn check_row_close_and_detail_drawer(
    handle: WindowHandle<Clearway>,
    cx: &mut VisualTestContext,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
) -> Check {
    // 1. Clicking a row's disconnect button disconnects WITHOUT opening the detail drawer.
    let first_id = handle.update(cx, |view, _, _| {
        let idx = view.model.desk.monitor.connections[0];
        view.model.metrics.active()[idx].id
    })?;
    click_selector(cx, "disconnect-0")?;
    handle.update(cx, |view, _, _| {
        assert!(!view.model.drawer());
        assert_eq!(
            view.model.pending,
            Some(Action::Monitor(Control::Close(first_id)))
        );
    })?;
    finish_command(handle, cx, events)?;
    handle.update(cx, |view, _, _| {
        assert_eq!(view.model.desk.monitor.connections.len(), 11);
        assert_eq!(view.model.metrics.closed.len(), 4);
    })?;

    // 2. Clicking the active connection row opens the detail drawer and focuses it.
    let opened_id = handle.update(cx, |view, _, _| {
        let idx = view.model.desk.monitor.connections[0];
        view.model.metrics.active()[idx].id
    })?;
    click_selector(cx, "connection-row-0")?;
    handle.update(cx, |view, w, _| {
        assert!(matches!(
            &view.model.overlay,
            Overlay::Connection(detail) if detail.flow.id == opened_id && detail.closed_at.is_none()
        ));
        assert!(view.fields.viewer_focus.is_focused(w));
    })?;

    click_selector(cx, "copy-details")?;
    handle.update(cx, |view, _, cx| {
        assert_eq!(view.model.notice, Some("已复制连接详情"));
        let text = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        for section in [
            "【基本信息】",
            "【来源与目标】",
            "【流量统计】",
            "【路由链路】",
        ] {
            assert!(text.contains(section), "missing {section}");
        }
        assert!(text.contains(&opened_id.to_string()));
    })?;

    // 3. Disconnecting from the drawer transitions active -> closed in-place, preserving scroll & focus.
    handle.update(cx, |view, _, _| {
        view.scroll
            .form
            .handle()
            .set_offset(point(px(0.), px(-24.)));
    })?;
    click_selector(cx, "detail-close")?;
    finish_command(handle, cx, events)?;
    handle.update(cx, |view, w, cx| {
        assert!(matches!(
            &view.model.overlay,
            Overlay::Connection(detail) if detail.flow.id == opened_id && detail.closed_at.is_some()
        ));
        assert!(view.fields.viewer_focus.contains_focused(w, cx));
        assert_eq!(view.scroll.form.handle().offset().y, px(-24.));
        assert_eq!(view.model.metrics.closed.len(), 5);
    })?;
    cx.update(|w, cx| w.draw(cx).clear(cx));
    assert!(cx.debug_bounds("detail-close").is_none());

    cx.simulate_keystrokes("escape");
    handle.update(cx, |view, _, _| assert!(!view.model.drawer()))?;
    Ok(())
}

fn check_closed_view_and_filtered_close(
    handle: WindowHandle<Clearway>,
    cx: &mut VisualTestContext,
    events: &mut tokio::sync::mpsc::UnboundedReceiver<Event>,
) -> Check {
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionView, 1)), w, cx);
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionSort, 1)), w, cx);
        assert_eq!(view.model.desk.monitor.view, ConnectionView::Closed);
        assert_eq!(view.model.desk.monitor.sort, ConnectionSort::Speed);
        assert_eq!(view.model.desk.monitor.connections.len(), 5);
    })?;
    click_selector(cx, "connection-row-0")?;
    handle.update(cx, |view, _, _| {
        assert!(matches!(
            &view.model.overlay,
            Overlay::Connection(detail) if detail.closed_at.is_some()
        ));
    })?;
    cx.update(|w, cx| {
        w.draw(cx).clear(cx);
        click(w, cx, 80., 200.);
    });
    handle.update(cx, |view, _, _| assert!(!view.model.drawer()))?;

    // Clearing closed history via the toolbar empties the Closed view.
    click_selector(cx, "flow-action")?;
    cx.run_until_parked();
    handle.update(cx, |view, _, _| {
        assert_eq!(view.model.metrics.closed.len(), 0);
        assert_eq!(view.model.desk.monitor.connections.len(), 0);
    })?;

    // Filtered close narrows active set, query edit cancels confirmation, confirmed batch closes matches.
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionView, 0)), w, cx);
        view.fields
            .connections
            .update(cx, |field, cx| field.reset("msedge".into(), cx));
    })?;
    cx.run_until_parked();
    handle.update(cx, |view, w, cx| {
        assert_eq!(view.model.desk.monitor.connections.len(), 2);
        view.activate(Action::Monitor(Control::AskClose), w, cx);
        assert!(matches!(
            &view.model.desk.confirm,
            Confirm::CloseFiltered(ids) if ids.len() == 2
        ));
        view.fields
            .connections
            .update(cx, |field, cx| field.reset("msedge.exe".into(), cx));
    })?;
    cx.run_until_parked();
    handle.update(cx, |view, w, cx| {
        assert!(view.model.desk.confirm == Confirm::None);
        view.activate(Action::Monitor(Control::AskClose), w, cx);
        assert!(matches!(
            &view.model.desk.confirm,
            Confirm::CloseFiltered(ids) if ids.len() == 2
        ));
        view.activate(Action::Monitor(Control::CloseFiltered), w, cx);
        assert_eq!(
            view.model.pending,
            Some(Action::Monitor(Control::CloseFiltered))
        );
    })?;
    finish_command(handle, cx, events)?;
    handle.update(cx, |view, _, _| {
        assert_eq!(view.model.desk.monitor.connections.len(), 0);
        assert_eq!(view.model.metrics.active().len(), 8);
        assert_eq!(view.model.metrics.closed.len(), 2);
    })?;
    Ok(())
}

fn check_logs_copy(handle: WindowHandle<Clearway>, cx: &mut VisualTestContext) -> Check {
    let long_payload = format!("[TCP] dial {} failed", "very-long-domain-".repeat(25));
    let mut log_data = Metrics::default();
    log_data.push_log(LogEntry {
        received_at_unix_ms: 1_798_973_700_000,
        severity: LogSeverity::Info,
        payload: "[TCP] normal info".into(),
    });
    log_data.push_log(LogEntry {
        received_at_unix_ms: 1_798_973_705_000,
        severity: LogSeverity::Error,
        payload: long_payload.clone(),
    });
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Activity, 1)), w, cx);
        view.activate(Action::Monitor(Control::Pause), w, cx);
        view.model.samples(log_data);
        assert_eq!(view.model.desk.monitor.logs.len(), 2);
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    })?;
    click_selector(cx, "log-row-0")?;
    handle.update(cx, |view, _, cx| {
        assert_eq!(view.model.notice, Some("已复制日志"));
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert!(copied.contains("[ERROR]") && copied.ends_with(&long_payload));
    })?;
    click_selector(cx, "copy-logs")?;
    handle.update(cx, |view, _, cx| {
        assert_eq!(view.model.notice, Some("已复制全部日志"));
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let lines: Vec<_> = copied.split("\r\n").collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[ERROR]") && lines[0].ends_with(&long_payload));
        assert!(lines[1].contains("[INFO]") && lines[1].ends_with("[TCP] normal info"));
    })?;
    Ok(())
}

#[test]
fn activity_drawer_filtered_close_and_log_copy() -> Check {
    let (bridge, connection) = BackendBridge::start(crate::Options {
        preview: true,
        ..Default::default()
    })?;
    let mut events = connection.events;
    let initial = events.blocking_recv().ok_or("missing preview snapshot")?;
    let mut app = TestAppContext::single();
    app.update(crate::keyboard);
    let handle = app.open_window(size(px(1080.), px(710.)), |w, cx| {
        Clearway::new(
            connection.client,
            connection.metrics,
            Resume::default(),
            true,
            w,
            cx,
        )
    });
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    cx.update(|w, _| w.activate_window());
    cx.simulate_accessibility_activation();

    handle.update(&mut cx, |view, w, cx| {
        view.event(initial, w, cx);
        view.model.appearance.motion = false;
        view.activate(Action::Navigate(Page::Activity), w, cx);
    })?;
    wait_for_connections(handle, &mut cx)?;
    handle.update(&mut cx, |view, w, cx| {
        view.activate(Action::Monitor(Control::Pause), w, cx);
    })?;

    check_row_close_and_detail_drawer(handle, &mut cx, &mut events)?;
    check_closed_view_and_filtered_close(handle, &mut cx, &mut events)?;
    check_logs_copy(handle, &mut cx)?;
    check_responsive_layout_bounds(handle, &mut cx)?;

    cx.update(|w, _| w.remove_window());
    app.quit();
    bridge.shutdown()?;
    Ok(())
}

fn check_responsive_layout_bounds(
    handle: WindowHandle<Clearway>,
    cx: &mut VisualTestContext,
) -> Check {
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Desk(Task::Strip(Strip::Activity, 0)), w, cx);
        view.fields
            .connections
            .update(cx, |field, cx| field.reset(String::new(), cx));
    })?;
    cx.run_until_parked();
    for (width, height, min_search) in [(1080., 710., 260.), (960., 710., 160.), (760., 550., 300.)]
    {
        cx.update(|w, cx| {
            w.resize(size(px(width), px(height)));
            w.bounds_changed(cx);
            w.draw(cx).clear(cx);
        });
        let search = cx
            .debug_bounds("flow-search")
            .ok_or("missing flow-search bounds")?;
        let action = cx
            .debug_bounds("flow-action")
            .ok_or("missing flow-action bounds")?;
        let row = cx
            .debug_bounds("connection-row-0")
            .ok_or("missing connection-row-0 bounds")?;
        let close = cx
            .debug_bounds("disconnect-0")
            .ok_or("missing disconnect-0 bounds")?;
        assert!(
            search.size.width >= px(min_search),
            "search too narrow at {width}px: {:?}",
            search.size.width
        );
        assert!(
            action.right() <= px(width),
            "flow-action overflows at {width}px: {:?}",
            action.right()
        );
        assert!(
            row.right() <= close.left(),
            "connection row overlaps disconnect button at {width}px: row={row:?} close={close:?}"
        );
        assert!(
            close.right() <= px(width),
            "disconnect button overflows at {width}px: {:?}",
            close.right()
        );
    }
    Ok(())
}

pub(super) fn capture_activity_states(handle: WindowHandle<Clearway>, cx: &mut AsyncApp) -> Check {
    handle.update(cx, |view, w, cx| {
        view.model.samples(Metrics::fixture(Stream::Connections));
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionView, 1)), w, cx);
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionSort, 1)), w, cx);
    })?;
    capture(handle, "ActivityClosed", cx)?;
    let closed_id = handle.update(cx, |view, _, _| {
        let idx = view.model.desk.monitor.connections[0];
        view.model.metrics.closed[idx].flow.id
    })?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Monitor(Control::OpenConnection(closed_id)), w, cx);
    })?;
    capture(handle, "ConnectionDetailClosed", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Drawer(false), w, cx);
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionView, 0)), w, cx);
        view.activate(Action::Desk(Task::Strip(Strip::ConnectionSort, 0)), w, cx);
    })?;
    let active_id = handle.update(cx, |view, _, _| {
        let idx = view.model.desk.monitor.connections[0];
        view.model.metrics.active()[idx].id
    })?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Monitor(Control::OpenConnection(active_id)), w, cx);
    })?;
    capture(handle, "ConnectionDetailActive", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Drawer(false), w, cx);
        view.fields
            .connections
            .update(cx, |field, cx| field.reset("chrome".into(), cx));
        view.activate(Action::Monitor(Control::AskClose), w, cx);
    })?;
    capture(handle, "CloseFilteredConfirm", cx)?;
    handle.update(cx, |view, w, cx| {
        view.activate(Action::Monitor(Control::Cancel), w, cx);
        view.fields
            .connections
            .update(cx, |field, cx| field.reset(String::new(), cx));
    })?;
    Ok(())
}
