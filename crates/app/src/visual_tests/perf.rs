//! Nightmare-scale GPUI & DirectWrite performance benchmarks and correctness guards.
//! Run in Release mode for authentic CPU + DirectWrite timings:
//! `cargo test --release --locked -p mihomo-app --features visual-tests visual_tests::perf -- --nocapture --test-threads=1`
use super::{
    Action, Clearway, Page, VisualTestContext, WindowHandle, drawers::with_app, point, px,
};
use crate::{
    bridge::{
        Event, Metrics, Stream,
        catalog::{NodeRead, Nodes, Profile},
    },
    diagnostics::{Document, Load as DiagLoad, Source as DiagSource, Viewer},
    model::Overlay,
    monitor::{ConnectionDetail, ConnectionSort, Monitor},
    pipeline::{Control as PipeControl, Layer},
    typography,
};
use gpui::{
    EntityInputHandler, KeyDownEvent, Keystroke, PlatformInput, ScrollDelta, ScrollEvent,
    TestAppContext, TextRun, VisualContext,
};
use mihomo_backend::{
    ConfigName, ProfileMode,
    controller::{
        Connection, ConnectionId, Connections, GroupKind, Network, Proxy, ProxyGroup, Rule,
    },
};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

type Check = Result<(), Box<dyn std::error::Error>>;
type Handle = WindowHandle<Clearway>;

struct Stats {
    p50: f64,
    p95: f64,
    max: f64,
}

fn summarize(label: &str, mut samples: Vec<Duration>) -> Stats {
    samples.sort_unstable();
    let pick = |num: usize, den: usize| -> f64 {
        if samples.is_empty() {
            return 0.;
        }
        let idx = ((samples.len() - 1) * num) / den;
        samples[idx].as_secs_f64() * 1000.
    };
    let stats = Stats {
        p50: pick(50, 100),
        p95: pick(95, 100),
        max: pick(100, 100),
    };
    eprintln!(
        "[PERF] {label:<48} n={:<4} p50={:>7.3}ms  p95={:>7.3}ms  max={:>7.3}ms",
        samples.len(),
        stats.p50,
        stats.p95,
        stats.max
    );
    stats
}

fn directwrite_app() -> TestAppContext {
    let platform = gpui_platform::current_platform(false);
    TestAppContext::build_with_text_system(
        gpui::TestDispatcher::new(0),
        None,
        platform.text_system(),
    )
}

fn assert_real_directwrite(cx: &mut VisualTestContext) {
    let (cjk, latin) = cx.update(|w, _| {
        let shape = |s: &str| {
            let run = TextRun {
                len: s.len(),
                font: typography::ui(),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            w.text_system()
                .shape_line(s.to_owned().into(), px(14.), &[run], None)
                .width
        };
        (shape("配置组装性能验证"), shape("iiiiiiii"))
    });
    assert!(
        cjk > latin * 2.,
        "expected real DirectWrite shaping (cjk={cjk:?}, latin={latin:?}); refusing silent NoopTextSystem fallback"
    );
}

fn resize(cx: &mut VisualTestContext, width: f32, height: f32) {
    let window = cx.window_handle();
    cx.simulate_window_resize(window, gpui::size(px(width), px(height)));
}

fn settle_motion(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    for _ in 0..3 {
        cx.update(|w, cx| {
            w.draw(cx).clear(cx);
            let _ = w.simulate_next_frame(cx);
        });
    }
}

fn draw_timed(cx: &mut VisualTestContext) -> Duration {
    let t0 = Instant::now();
    cx.update(|w, cx| {
        w.refresh();
        w.draw(cx).clear(cx);
    });
    t0.elapsed()
}

fn wheel_frame(cx: &mut VisualTestContext, x: f32, y: f32, dx: f32, dy: f32) -> Duration {
    let t0 = Instant::now();
    // Single GPUI test-mode flush cycle: dispatch notifies dirty regions and flushes once.
    cx.update(|w, cx| {
        let pos = point(px(x), px(y));
        w.simulate_mouse_move(pos, cx);
        w.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: pos,
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                ..Default::default()
            }),
            cx,
        );
    });
    t0.elapsed()
}

fn send_key(
    cx: &mut VisualTestContext,
    key: &'static str,
) -> Result<(), Box<dyn std::error::Error>> {
    let keystroke = Keystroke::parse(key).map_err(|e| e.to_string())?;
    cx.update(|w, cx| {
        w.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke,
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
    });
    cx.run_until_parked();
    Ok(())
}

fn build_large_yaml(target_bytes: usize) -> String {
    let mut s = String::with_capacity(target_bytes + 128);
    s.push_str("rules:\n");
    let mut i = 0_usize;
    while s.len() < target_bytes {
        s.push_str("  - DOMAIN-SUFFIX,service-");
        s.push_str(&i.to_string());
        s.push_str("-节点.example.org,DIRECT # 注释\n");
        i += 1;
    }
    s
}

fn build_profiles(count: usize) -> Result<Vec<Profile>, Box<dyn std::error::Error>> {
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let name: ConfigName = format!("sub-{i:04}.yaml").parse()?;
        let display = if i % 2 == 0 {
            format!("香港高速节点组 · {}", i % 17)
        } else {
            format!("Zürich · Alpine #{i:04}")
        };
        out.push(Profile {
            name,
            display,
            mode: if i % 3 == 0 {
                ProfileMode::ExtractNodes
            } else {
                ProfileMode::Preserve
            },
            has_override: i % 5 == 0,
            revision: None,
            remote: None,
        });
    }
    Ok(out)
}

fn build_nodes(groups: usize, nodes_per_primary: usize, delay_shift: u32) -> Nodes {
    let mut entries = HashMap::with_capacity(nodes_per_primary);
    let mut members = Vec::with_capacity(nodes_per_primary);
    let protocols = ["vless", "trojan", "hysteria2", "ss", "tuic", "wireguard"];
    let regions = ["香港", "东京", "新加坡", "法兰克福", "洛杉矶"];
    for i in 0..nodes_per_primary {
        let region = regions[i % regions.len()];
        let name = format!("🇭🇰 {region} IEPL-{i:04} · 节点");
        let alive = (i + delay_shift as usize) % 11 != 0;
        let delay = alive
            .then(|| {
                NonZeroU32::new(
                    15 + u32::try_from((i * 37 + delay_shift as usize * 53) % 420)
                        .unwrap_or_default(),
                )
            })
            .flatten();
        entries.insert(
            name.clone(),
            Proxy {
                name: name.clone(),
                protocol: protocols[i % protocols.len()].into(),
                udp: true,
                alive,
                delay_ms: delay,
            },
        );
        members.push(name);
    }
    let mut group_list = Vec::with_capacity(groups);
    for g in 0..groups {
        let list = if g == 0 {
            members.clone()
        } else {
            members.iter().take(16).cloned().collect()
        };
        group_list.push(ProxyGroup {
            name: format!("策略组-{g:03} · Route"),
            kind: GroupKind::Selector,
            selected: list.first().cloned(),
            fixed: None,
            members: list,
        });
    }
    Nodes {
        read: NodeRead::Ready,
        groups: group_list,
        entries,
    }
}

fn build_rules(count: usize) -> Vec<Rule> {
    let kinds = ["DOMAIN-SUFFIX", "DOMAIN-KEYWORD", "IP-CIDR", "PROCESS-NAME"];
    let targets = ["节点选择", "DIRECT", "REJECT", "流媒体"];
    (0..count)
        .map(|i| Rule {
            index: u32::try_from(i).unwrap_or(u32::MAX),
            kind: kinds[i % kinds.len()].into(),
            payload: format!("sub-{i:06}.cdn-edge.example.org"),
            target: targets[i % targets.len()].into(),
            disabled: i % 7 == 0,
        })
        .collect()
}

fn flow_id(i: usize) -> Result<ConnectionId, Box<dyn std::error::Error>> {
    Ok(format!("00000000-0000-4000-8000-{i:012x}").parse()?)
}

fn build_connections(count: usize, tick: u64) -> Result<Connections, Box<dyn std::error::Error>> {
    let mut list = Vec::with_capacity(count);
    for i in 0..count {
        let id_num = u64::try_from(i).unwrap_or_default();
        // Vary per-flow speed across ticks so ConnectionSort::Speed actually reorders flows.
        let speed_factor = ((id_num + tick * 13) % 97) + 1;
        list.push(Connection {
            id: flow_id(i)?,
            network: if i % 4 == 0 {
                Network::Udp
            } else {
                Network::Tcp
            },
            source: Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                u16::try_from(10_000 + (i % 50_000)).unwrap_or(10_000),
            )),
            destination_ip: Some(IpAddr::V4(Ipv4Addr::new(
                198,
                51,
                u8::try_from((i / 256) % 255).unwrap_or(1),
                u8::try_from(i % 255).unwrap_or(1),
            ))),
            destination_port: 443,
            host: Some(format!("edge-{i:04}.video-stream.example.com")),
            process: Some("chrome.exe".into()),
            started_at_unix_ms: 1_700_000_000_000 + id_num * 10,
            upload_bytes: 1_024 * id_num + tick * speed_factor * 4_096,
            download_bytes: 65_536 * id_num + tick * speed_factor * 32_768,
            chains: vec!["节点选择".into(), "🇭🇰 香港 IEPL-0001".into()],
            rule: "DOMAIN-SUFFIX".into(),
            rule_payload: "example.com".into(),
        });
    }
    Ok(Connections {
        upload_total_bytes: 50_000_000 + tick * 120_000,
        download_total_bytes: 900_000_000 + tick * 1_500_000,
        connections: list,
    })
}

fn with_directwrite_page(
    page: Page,
    check: impl FnOnce(Handle, &mut VisualTestContext) -> Check,
) -> Check {
    with_app(directwrite_app(), None, |h, cx| {
        resize(cx, 1080., 710.);
        assert_real_directwrite(cx);
        h.update(cx, |v, w, cx| {
            cx.set_reduce_motion(false);
            v.model.system_motion = true;
            v.model.appearance.motion = true;
            v.activate(Action::Navigate(page), w, cx);
        })?;
        settle_motion(cx);
        check(h, cx)
    })
}

fn verify_n1_pre_repaint_hit_guards(h: Handle, cx: &mut VisualTestContext) -> Check {
    // Verify sparse first-row edit hit-testing never substitutes row 1 before repaint,
    // and full multiline deletion invalidates painted geometry instead of jumping to byte 0.
    h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            f.reset("line0\nline1\nline2\n".into(), cx);
            f.focus.focus(w, cx);
        });
    })?;
    let _ = draw_timed(cx);
    h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            let fallback = gpui::Bounds::default();
            let row0_rect = f.bounds_for_range(0..1, fallback, w, cx);
            f.replace_text_in_range(Some(0..1), "L", w, cx);
            if let Some(rect) = row0_rect {
                let hit = f.character_index_for_point(rect.center(), w, cx);
                assert!(
                    hit.is_some_and(|idx| idx < 6),
                    "sparse row-0 hit-test must not jump to line1 (got {hit:?})"
                );
            }
        });
    })?;
    h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            f.reset("a\nb\nc".into(), cx);
            f.focus.focus(w, cx);
        });
    })?;
    let _ = draw_timed(cx);
    h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            let row2_rect = f.bounds_for_range(4..5, gpui::Bounds::default(), w, cx);
            // Delete second newline ("a\nb\nc" -> "a\nbc") without repainting yet.
            f.replace_text_in_range(Some(3..4), "", w, cx);
            if let Some(rect) = row2_rect {
                let hit = f.character_index_for_point(rect.center(), w, cx);
                assert_eq!(
                    hit,
                    Some(3),
                    "stale painted row after multiline deletion must return head (3), never byte 0"
                );
            }
        });
    })?;
    Ok(())
}

fn verify_n1_sparse_hit_and_single_line_bomb(h: Handle, cx: &mut VisualTestContext) -> Check {
    verify_n1_pre_repaint_hit_guards(h, cx)?;

    // 200 KB printable-ASCII single-line bomb: focus, press End (jumps 0 -> 200,000),
    // verify first painted frame after End genuinely renders tail slice + hit-test.
    let mut bomb = String::with_capacity(200_100);
    bomb.push_str("payload: \"");
    bomb.push_str(&"A".repeat(200_000));
    bomb.push_str("\"\n");
    let bomb_len = bomb.len() - 1;
    h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            f.reset(bomb, cx);
            f.focus.focus(w, cx);
        });
    })?;
    let _ = draw_timed(cx);

    let initial_home_rect = h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            f.bounds_for_range(0..0, gpui::Bounds::default(), w, cx)
        })
    })?;
    let initial_home_rect = initial_home_rect.ok_or("missing initial byte-0 bounds")?;

    let jump_t0 = Instant::now();
    send_key(cx, "end")?;
    let _ = draw_timed(cx);
    let jump_dt = jump_t0.elapsed();
    let (sel_range, caret_bounds, tail_hit) = h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            let sel = f.selected_text_range(false, w, cx).map(|s| s.range);
            let rect = f.bounds_for_range(bomb_len..bomb_len, gpui::Bounds::default(), w, cx);
            let hit = rect.and_then(|r| f.character_index_for_point(r.center(), w, cx));
            (sel, rect, hit)
        })
    })?;
    assert_eq!(sel_range, Some(bomb_len..bomb_len));
    let rect = caret_bounds.ok_or("missing caret bounds after End jump")?;
    assert!(rect.origin.x >= initial_home_rect.origin.x && rect.origin.x <= px(1080.));
    assert!(
        tail_hit.is_some_and(|idx| idx + 4 >= bomb_len),
        "tail hit-test after End jump must resolve near EOF (got {tail_hit:?} vs {bomb_len})"
    );
    summarize("N1-200KB single-line End jump (DW)", vec![jump_dt]);

    // Press Home -> symmetric return to exact byte-0 geometry, then return to tail.
    send_key(cx, "home")?;
    let _ = draw_timed(cx);
    let (home_sel, home_rect, home_hit) = h.update(cx, |v, w, cx| {
        v.fields.yaml.update(cx, |f, cx| {
            let sel = f.selected_text_range(false, w, cx).map(|s| s.range);
            let rect = f.bounds_for_range(0..0, gpui::Bounds::default(), w, cx);
            let hit = rect.and_then(|r| f.character_index_for_point(r.center(), w, cx));
            (sel, rect, hit)
        })
    })?;
    assert_eq!(home_sel, Some(0..0));
    let home_rect = home_rect.ok_or("missing caret bounds after Home jump")?;
    assert_eq!(home_rect, initial_home_rect);
    assert!(
        home_hit.is_some_and(|idx| idx <= 4),
        "head hit-test after Home jump must resolve near byte 0 (got {home_hit:?})"
    );
    send_key(cx, "end")?;
    let _ = draw_timed(cx);

    let mut bomb_frames = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        h.update(cx, |v, w, cx| {
            v.fields.yaml.update(cx, |f, cx| {
                f.replace_text_in_range(None, "Z", w, cx);
            });
        })?;
        let _ = draw_timed(cx);
        bomb_frames.push(t0.elapsed());
    }
    summarize("N1-200KB single-line tail typing (DW)", bomb_frames);
    Ok(())
}

#[test]
fn nightmare_n1_yaml_editor_4mib_and_200kb_single_line() -> Check {
    with_directwrite_page(Page::Pipeline, |h, cx| {
        let large_yaml = build_large_yaml(4 * 1024 * 1024);
        h.update(cx, |v, w, cx| {
            v.activate(Action::Pipeline(PipeControl::Toggle(Layer::Global)), w, cx);
            v.fields.yaml.update(cx, |f, cx| {
                f.reset(large_yaml.clone(), cx);
                f.focus.focus(w, cx);
            });
        })?;
        let _ = draw_timed(cx);

        // Focused edits at FRONT (worst-case byte & line shift), MIDDLE, and END of 4 MiB YAML.
        for (label, mode) in [
            ("N1-4MiB YAML focused FRONT typing (DW)", 0_u8),
            ("N1-4MiB YAML focused MID typing (DW)", 1_u8),
            ("N1-4MiB YAML focused END typing (DW)", 2_u8),
        ] {
            h.update(cx, |v, w, cx| {
                v.fields.yaml.update(cx, |f, cx| {
                    let len = f.text_length_utf16(w, cx).unwrap_or(0);
                    let pos = match mode {
                        0 => 10,
                        1 => len / 2,
                        _ => len.saturating_sub(2),
                    };
                    f.focus.focus(w, cx);
                    f.set_selected_text_range(pos..pos, w, cx);
                });
            })?;
            let _ = draw_timed(cx);
            let mut times = Vec::with_capacity(20);
            for _ in 0..20 {
                let t0 = Instant::now();
                h.update(cx, |v, w, cx| {
                    v.fields.yaml.update(cx, |f, cx| {
                        f.replace_text_in_range(None, "x", w, cx);
                        let _ = f.selected_text_range(false, w, cx);
                        let _ = f.text_length_utf16(w, cx);
                    });
                })?;
                let _ = draw_timed(cx);
                times.push(t0.elapsed());
            }
            summarize(label, times);
        }

        verify_n1_sparse_hit_and_single_line_bomb(h, cx)
    })
}

#[test]
fn nightmare_n2_pipeline_picker_2000_duplicate_profiles() -> Check {
    with_directwrite_page(Page::Pipeline, |h, cx| {
        let library = build_profiles(2_000)?;
        let active = library[0].name.clone();
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.profiles = Some(library.len());
            s.settings.active_profile = Some(active);
            s.library = library;
            v.event(Event::Snapshot(Box::new(s)), w, cx);
            assert!(
                !v.model.duplicate_displays.is_empty(),
                "duplicate display cache must populate on receive"
            );
            v.activate(Action::Pipeline(PipeControl::Picker), w, cx);
            assert!(v.pipeline.picker, "picker should be open");
        })?;
        let _ = draw_timed(cx);
        let mut scroll_frames = Vec::with_capacity(60);
        for _ in 0..60 {
            scroll_frames.push(wheel_frame(cx, 900., 200., 0., -120.));
        }
        let moved = h.update(cx, |v, _, _| {
            assert!(
                v.pipeline.picker,
                "picker should stay open during internal scroll"
            );
            v.scroll.picker.handle().offset().y
        })?;
        assert!(moved < px(0.), "picker list must scroll under wheel input");
        summarize("N2-2000-profile floating picker scroll (DW)", scroll_frames);
        Ok(())
    })
}

#[test]
fn nightmare_n3_proxies_150_groups_5000_nodes_latency_storm() -> Check {
    with_directwrite_page(Page::Proxies, |h, cx| {
        let nodes = build_nodes(150, 5_000, 0);
        h.update(cx, |v, w, cx| {
            let mut s = v.model.snapshot.clone();
            s.nodes = Arc::new(nodes);
            v.event(Event::Snapshot(Box::new(s)), w, cx);
        })?;
        let _ = draw_timed(cx);

        let mut vscroll = Vec::with_capacity(60);
        for _ in 0..60 {
            vscroll.push(wheel_frame(cx, 620., 420., 0., -110.));
        }
        let v_offset = h.update(cx, |v, _, _| v.scroll.nodes.handle().offset().y)?;
        assert!(v_offset < px(0.), "node grid must scroll vertically");
        summarize("N3-Proxies 150grp+5000node vscroll (DW)", vscroll);

        let mut hscroll = Vec::with_capacity(30);
        for _ in 0..30 {
            hscroll.push(wheel_frame(cx, 620., 175., -90., 0.));
        }
        let h_offset = h.update(cx, |v, _, _| v.scroll.groups.handle().offset().x)?;
        assert!(h_offset < px(0.), "group strip must scroll horizontally");
        summarize("N3-Proxies 150grp hscroll (DW)", hscroll);

        // Persistent keyboard focus survives far-end reveal, Home reveal of already-selected
        // off-screen group 0, and catalog shrink (150 -> 5).
        h.update(cx, |v, w, cx| {
            v.fields.group_focus.focus(w, cx);
            crate::pages::proxies::reveal_group(&v.scroll.groups, 149, w);
        })?;
        let _ = draw_timed(cx);
        send_key(cx, "home")?;
        h.update(cx, |v, w, _| {
            assert!(v.fields.group_focus.is_focused(w));
            assert_eq!(v.model.desk.group, 0);
            assert_eq!(v.scroll.groups.handle().offset().x, px(0.));
        })?;
        send_key(cx, "right")?;
        h.update(cx, |v, w, _| {
            assert!(v.fields.group_focus.is_focused(w));
            assert_eq!(v.model.desk.group, 1);
        })?;

        // Restore group 0 (5,000 members!) BEFORE timing the 5,000-node selective latency storm.
        send_key(cx, "home")?;
        h.update(cx, |v, _, _| {
            assert_eq!(v.model.desk.group, 0);
            assert_eq!(
                v.model.snapshot.nodes.groups[v.model.desk.group]
                    .members
                    .len(),
                5_000
            );
        })?;

        let catalogs: Vec<_> = (1..=12_u32)
            .map(|t| Arc::new(build_nodes(150, 5_000, t)))
            .collect();
        let filters = ["香港", "东京", "新加坡", "法兰克福"];
        let mut storm = Vec::with_capacity(catalogs.len());
        for (i, nodes) in catalogs.into_iter().enumerate() {
            let filter = filters[i % filters.len()];
            let t0 = Instant::now();
            h.update(cx, |v, _, _| {
                v.model.desk.filter = filter.into();
                v.model.desk.sort = crate::workspace::Sort::Latency;
                let mut s = v.model.snapshot.clone();
                s.nodes = nodes;
                // Single receive() performs reorder() once with the updated filter & sort.
                v.model.receive(s);
                assert_eq!(v.model.desk.order.len(), 1_000);
            })?;
            cx.update(|w, cx| w.draw(cx).clear(cx));
            storm.push(t0.elapsed());
        }
        summarize("N3-Proxies 5000node selective storm+draw (DW)", storm);

        // Exercise catalog shrink (150 -> 5 groups) while scrolled to far end.
        h.update(cx, |v, w, cx| {
            crate::pages::proxies::reveal_group(&v.scroll.groups, 149, w);
            let mut s = v.model.snapshot.clone();
            s.nodes = Arc::new(build_nodes(5, 16, 0));
            v.event(Event::Snapshot(Box::new(s)), w, cx);
        })?;
        let _ = draw_timed(cx);
        h.update(cx, |v, _, _| {
            assert_eq!(v.model.snapshot.nodes.groups.len(), 5);
        })?;
        Ok(())
    })
}

#[test]
fn nightmare_n4_rules_100k_filter_and_scroll_scaling() -> Check {
    with_directwrite_page(Page::Rules, |h, cx| {
        for (label, count) in [
            ("N4-Rules 1,000 scroll (DW)", 1_000_usize),
            ("N4-Rules 100,000 scroll (DW)", 100_000_usize),
        ] {
            let rules = Arc::new(build_rules(count));
            h.update(cx, |v, _, _| {
                let mut s = v.model.snapshot.clone();
                s.rules = rules;
                v.model.receive(s);
                v.scroll.rules.reset();
            })?;
            let _ = draw_timed(cx);
            let mut frames = Vec::with_capacity(60);
            for _ in 0..60 {
                frames.push(wheel_frame(cx, 620., 420., 0., -140.));
            }
            let y = h.update(cx, |v, _, _| v.scroll.rules.handle().offset().y)?;
            assert!(y < px(0.), "rules list must scroll");
            summarize(label, frames);
        }

        // Layer A pure filter_rules: benchmark each query class separately with warm-up.
        let rules = build_rules(100_000);
        let mut monitor = Monitor::default();
        for (label, query, expected) in [
            (
                "N4-A filter_rules 100k ASCII miss ('zzzzz')",
                "zzzzz",
                0_usize,
            ),
            (
                "N4-A filter_rules 100k numeric ('#99999')",
                "#99999",
                1_usize,
            ),
            (
                "N4-A filter_rules 100k CJK ('流媒体')",
                "流媒体",
                25_000_usize,
            ),
        ] {
            monitor.query = query.into();
            monitor.filter_rules(&rules);
            assert_eq!(monitor.rules.len(), expected);
            let mut runs = Vec::with_capacity(15);
            for _ in 0..15 {
                let t0 = Instant::now();
                monitor.filter_rules(&rules);
                runs.push(t0.elapsed());
            }
            summarize(label, runs);
        }
        Ok(())
    })
}

#[test]
fn nightmare_n5_activity_2000_flows_10hz_burst_and_drawer() -> Check {
    with_directwrite_page(Page::Activity, |h, cx| {
        // Pre-generate all 20 snapshots OUTSIDE the timed loop with real changing rates.
        let mut snapshots = Vec::with_capacity(20);
        let mut base = Metrics::fixture(Stream::Connections);
        let mut rate_map = HashMap::with_capacity(2_000);
        for tick in 0..=20_u64 {
            let conns = Arc::new(build_connections(2_000, tick)?);
            rate_map.clear();
            for (i, flow) in conns.connections.iter().enumerate() {
                let speed =
                    ((u64::try_from(i).unwrap_or_default() + tick * 17) % 1_000).max(1) * 1024;
                rate_map.insert(
                    flow.id,
                    crate::bridge::FlowRate {
                        upload_rate: speed,
                        download_rate: speed * 8,
                    },
                );
            }
            let mut next = base.clone();
            next.flows = Some(conns);
            next.flow_rates = Arc::new(rate_map.clone());
            next.observed_at = 1_700_000_000_000 + tick * 100;
            base = next.clone();
            snapshots.push(next);
        }
        let target_id = flow_id(1_999)?;
        let initial = snapshots.remove(0);
        let opened = h.update(cx, |v, _, _| {
            v.model.desk.monitor.sort = ConnectionSort::Speed;
            v.model.samples(initial);
            assert_eq!(v.model.desk.monitor.connections.len(), 2_000);
            if let Some(detail) = ConnectionDetail::find(&v.model.metrics, target_id) {
                v.model.open_overlay(Overlay::Connection(Box::new(detail)));
            }
            v.model.drawer()
        })?;
        assert!(opened, "connection detail drawer must open");
        settle_motion(cx);

        // Synthetic UI burst: varying precomputed rates + open connection detail drawer.
        let mut bursts = Vec::with_capacity(snapshots.len());
        for next in snapshots {
            let t0 = Instant::now();
            h.update(cx, |v, _, _| {
                v.model.samples(next);
            })?;
            let _ = wheel_frame(cx, 800., 400., 0., -80.);
            bursts.push(t0.elapsed());
        }
        summarize("N5-Activity 2000flows synth burst+drawer (DW)", bursts);
        Ok(())
    })
}

#[test]
fn nightmare_n6_n7_overview_sparkline_and_inspect_viewer() -> Check {
    with_directwrite_page(Page::Overview, |h, cx| {
        let mut overview_frames = Vec::with_capacity(60);
        for i in 0..60_u32 {
            let t0 = Instant::now();
            if i % 6 == 0 {
                // Include real window resize inside the timed sample.
                let wide = (i / 6) % 2 == 0;
                let (w_px, h_px) = if wide { (1080., 710.) } else { (1280., 820.) };
                resize(cx, w_px, h_px);
            }
            cx.update(|w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            });
            overview_frames.push(t0.elapsed());
        }
        summarize(
            "N6-Overview spark+kinetic+real resize (DW)",
            overview_frames,
        );

        // N7: ~6 MiB Inspect Viewer (500 x 10k-col lines = 5 MB + 19,500 normal lines = ~1 MB)
        // exercising dense horizontal + vertical fragment slicing.
        resize(cx, 1080., 710.);
        let mut doc_text = String::with_capacity(6 * 1024 * 1024);
        let long_chunk = "X".repeat(10_000);
        for i in 0..20_000_usize {
            if i % 40 == 0 {
                doc_text.push_str("long_line: \"");
                doc_text.push_str(&long_chunk);
                doc_text.push_str("\"\n");
            } else {
                doc_text.push_str("  - DOMAIN-SUFFIX,item-");
                doc_text.push_str(&i.to_string());
                doc_text.push_str(".example.org,DIRECT\n");
            }
        }
        assert!(doc_text.len() >= 5 * 1024 * 1024 && doc_text.len() <= 7 * 1024 * 1024);
        let doc = Document::new(doc_text);
        let name: ConfigName = "big.yaml".parse()?;
        h.update(cx, |v, _, _| {
            v.model.open_overlay(Overlay::Viewer(Viewer {
                name: Some(name),
                display: "Big".into(),
                source: DiagSource::Effective,
                data: DiagLoad::Ready(doc),
            }));
        })?;
        settle_motion(cx);
        let mut viewer_frames = Vec::with_capacity(60);
        for _ in 0..60 {
            viewer_frames.push(wheel_frame(cx, 720., 360., -120., -140.));
        }
        let offset = h.update(cx, |v, _, _| v.scroll.inspection.handle().offset())?;
        assert!(offset.y < px(0.), "viewer must scroll vertically");
        assert!(offset.x < px(0.), "viewer must scroll horizontally");
        summarize(
            "N7-Viewer 6MiB+dense 10k-col diag scroll (DW)",
            viewer_frames,
        );
        Ok(())
    })
}

#[test]
fn nightmare_n8_glyph_cache_16k_eviction_cliff() -> Check {
    use gpui::{IntoElement, Render, canvas, prelude::*};

    struct GlyphStorm {
        batch: u32,
    }
    impl Render for GlyphStorm {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let batch = self.batch;
            canvas(
                |_, _, _| (),
                move |bounds, (), w, cx| {
                    for sub in 0..50_u32 {
                        let idx = batch * 50 + sub;
                        let c1 = char::from_u32(0x4E00 + (idx % 18_500)).unwrap_or('中');
                        let c2 = char::from_u32(0x4E00 + ((idx + 7_000) % 18_500)).unwrap_or('文');
                        let text = format!("{c1}{c2}-{idx:05}");
                        let run = TextRun {
                            len: text.len(),
                            font: typography::ui(),
                            color: gpui::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = w
                            .text_system()
                            .shape_line(text.into(), px(14.), &[run], None);
                        assert!(
                            shaped
                                .paint(bounds.origin, px(20.), gpui::TextAlign::Left, None, w, cx,)
                                .is_ok()
                        );
                    }
                },
            )
            .size_full()
        }
    }

    // Mount a real GPUI view that paints >17,000 distinct CJK glyphs inside the paint phase,
    // genuinely crossing GPUI's 16,384 foreground glyph cache eviction threshold.
    let mut app = directwrite_app();
    let handle = app.open_window(gpui::size(px(640.), px(240.)), |_, _| GlyphStorm {
        batch: 0,
    });
    let mut cx = VisualTestContext::from_window(handle.into(), &app);
    assert_real_directwrite(&mut cx);
    let batches = if cfg!(debug_assertions) {
        40_u32
    } else {
        400_u32
    };
    let mut times = Vec::with_capacity(batches as usize);
    for batch in 0..batches {
        handle.update(&mut cx, |view, _, _| view.batch = batch)?;
        times.push(draw_timed(&mut cx));
    }
    cx.update(|w, _| w.remove_window());
    app.quit();
    summarize("N8-Painted >16.3k glyphs eviction cliff (DW)", times);
    Ok(())
}

#[test]
fn nightmare_n9_isolated_dpi_scale_transitions() -> Check {
    // Isolated context (uncontaminated by N8) using GPUI's official scale-factor simulation API.
    with_directwrite_page(Page::Pipeline, |_, cx| {
        let mut dpi_times = Vec::new();
        for scale in [1.25_f32, 1.5, 2.0, 1.0, 1.5, 2.0] {
            let t0 = Instant::now();
            cx.simulate_scale_factor_change(scale);
            cx.update(|w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            });
            dpi_times.push(t0.elapsed());
        }
        summarize("N9-Isolated DPI scale change redraw (DW)", dpi_times);
        Ok(())
    })
}

#[test]
fn nightmare_n10_equal_cycle_marathon_and_zero_idle_frames() -> Check {
    with_directwrite_page(Page::Overview, |h, cx| {
        let pages = [
            Page::Overview,
            Page::Proxies,
            Page::Profiles,
            Page::Pipeline,
            Page::Rules,
            Page::Activity,
            Page::Preferences,
        ];
        // Run identical full 7-page cycles so first-cycle vs last-cycle mix is 100% comparable.
        let cycles = if cfg!(debug_assertions) {
            2_usize
        } else {
            10_usize
        };
        let frames_per_page = 10_usize;
        let cycle_frames = pages.len() * frames_per_page;
        let started = Instant::now();
        let mut all = Vec::with_capacity(cycles * cycle_frames);
        for _ in 0..cycles {
            for &target in &pages {
                h.update(cx, |v, w, cx| {
                    v.activate(Action::Navigate(target), w, cx);
                })?;
                for _ in 0..frames_per_page {
                    cx.executor().advance_clock(Duration::from_millis(16));
                    all.push(draw_timed(cx));
                }
            }
        }
        summarize(
            "N10-marathon (first full 7-page cycle)",
            all[..cycle_frames].to_vec(),
        );
        summarize(
            "N10-marathon (last full 7-page cycle)",
            all[all.len() - cycle_frames..].to_vec(),
        );

        cx.executor()
            .advance_clock(started.elapsed() + Duration::from_secs(5));
        for _ in 0..4 {
            let _ = draw_timed(cx);
            cx.update(|w, cx| {
                let _ = w.simulate_next_frame(cx);
            });
        }
        cx.update(|w, cx| {
            assert_eq!(
                w.simulate_next_frame(cx),
                0,
                "idle UI must request 0 animation frames at rest"
            );
        });
        Ok(())
    })
}
