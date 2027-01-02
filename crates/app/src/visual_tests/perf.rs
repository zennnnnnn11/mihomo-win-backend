//! Nightmare-scale GPUI & DirectWrite performance benchmarks and scaling invariants.
//! Run in Release mode for authentic CPU + DirectWrite timings:
//! `cargo test --release --locked -p mihomo-app --features visual-tests visual_tests::perf -- --nocapture --test-threads=1`
use super::{
    Action, Meridian, Page, VisualTestContext, WindowHandle, drawers::with_app, point, px,
};
use crate::{
    bridge::{
        Metrics, Stream,
        catalog::{NodeRead, Nodes, Profile},
    },
    diagnostics::{Document, Load as DiagLoad, Source as DiagSource, Viewer},
    model::Overlay,
    monitor::{ConnectionDetail, ConnectionSort, Monitor},
    pipeline::{Control as PipeControl, Layer},
    typography,
};
use gpui::{
    EntityInputHandler, PlatformInput, ScrollDelta, ScrollEvent, TestAppContext, TextRun,
    VisualContext,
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
type Handle = WindowHandle<Meridian>;

struct Stats {
    p50: f64,
    p95: f64,
    p99: f64,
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
        p99: pick(99, 100),
        max: pick(100, 100),
    };
    eprintln!(
        "[PERF] {label:<46} n={:<4} p50={:>7.3}ms  p95={:>7.3}ms  p99={:>7.3}ms  max={:>7.3}ms",
        samples.len(),
        stats.p50,
        stats.p95,
        stats.p99,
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
        w.draw(cx).clear(cx);
    });
    t0.elapsed()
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
        // Half share colliding display names to exercise duplicate disambiguation.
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

fn build_nodes(groups: usize, nodes_per_primary: usize) -> Nodes {
    let mut entries = HashMap::with_capacity(nodes_per_primary);
    let mut members = Vec::with_capacity(nodes_per_primary);
    let protocols = ["vless", "trojan", "hysteria2", "ss", "tuic", "wireguard"];
    for i in 0..nodes_per_primary {
        let name = format!("🇭🇰 香港 IEPL-{i:04} · 节点");
        let alive = i % 11 != 0;
        let delay = alive
            .then(|| NonZeroU32::new(15 + u32::try_from((i * 37) % 420).unwrap_or_default()))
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
            upload_bytes: 1_024 * (id_num + tick * 7),
            download_bytes: 65_536 * (id_num + tick * 19),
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
        let _ = draw_timed(cx);
        check(h, cx)
    })
}

#[test]
fn nightmare_n1_yaml_editor_4mib_and_200kb_single_line() -> Check {
    with_directwrite_page(Page::Pipeline, |h, cx| {
        let large_yaml = build_large_yaml(4 * 1024 * 1024);
        h.update(cx, |v, w, cx| {
            v.activate(Action::Pipeline(PipeControl::Toggle(Layer::Global)), w, cx);
            v.fields
                .yaml
                .update(cx, |f, cx| f.reset(large_yaml.clone(), cx));
        })?;
        let _ = draw_timed(cx);

        // Move cursor to the END of the 4 MiB YAML so UTF-16 offset & byte shift hit worst case.
        h.update(cx, |v, w, cx| {
            v.fields.yaml.update(cx, |f, cx| {
                let len = f.text_length_utf16(w, cx).unwrap_or(0);
                f.set_selected_text_range(len..len, w, cx);
            });
        })?;
        // 30 keystrokes + Windows TSF/IME UTF-16 selection & length queries + full draw on 4 MiB YAML
        let mut typing = Vec::with_capacity(30);
        for _ in 0..30 {
            let t0 = Instant::now();
            h.update(cx, |v, w, cx| {
                v.fields.yaml.update(cx, |f, cx| {
                    f.replace_text_in_range(None, "x", w, cx);
                    let _ = f.selected_text_range(false, w, cx);
                    let _ = f.text_length_utf16(w, cx);
                });
            })?;
            cx.update(|w, cx| w.draw(cx).clear(cx));
            typing.push(t0.elapsed());
        }
        summarize("N1-4MiB YAML typing+UTF16+draw (DW)", typing);

        let mut scroll_4m = Vec::with_capacity(60);
        for _ in 0..60 {
            scroll_4m.push(wheel_frame(cx, 540., 360., 0., -90.));
        }
        summarize("N1-4MiB YAML 60-frame scroll (DW)", scroll_4m);

        // 200 KB single-line bomb (e.g. Base64 share link / minified YAML value)
        let mut bomb = String::with_capacity(200_100);
        bomb.push_str("payload: \"");
        bomb.push_str(&"A".repeat(200_000));
        bomb.push_str("\"\n");
        h.update(cx, |v, _, cx| {
            v.fields.yaml.update(cx, |f, cx| f.reset(bomb, cx));
        })?;
        let mut bomb_frames = Vec::with_capacity(15);
        for _ in 0..15 {
            let t0 = Instant::now();
            h.update(cx, |v, w, cx| {
                v.fields.yaml.update(cx, |f, cx| {
                    f.replace_text_in_range(None, "Z", w, cx);
                });
            })?;
            cx.update(|w, cx| w.draw(cx).clear(cx));
            bomb_frames.push(t0.elapsed());
        }
        summarize("N1-200KB single-line bomb typing+draw (DW)", bomb_frames);
        Ok(())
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
            v.model.receive(s);
            v.activate(Action::Pipeline(PipeControl::Picker), w, cx);
            assert!(v.pipeline.picker, "picker should be open");
        })?;
        cx.run_until_parked();
        let _ = draw_timed(cx);
        cx.update(|w, cx| {
            let _ = w.simulate_next_frame(cx);
        });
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
        let nodes = build_nodes(150, 5_000);
        h.update(cx, |v, _, _| {
            let mut s = v.model.snapshot.clone();
            s.nodes = Arc::new(nodes);
            v.model.receive(s);
        })?;
        let _ = draw_timed(cx);

        let mut vscroll = Vec::with_capacity(60);
        for _ in 0..60 {
            vscroll.push(wheel_frame(cx, 620., 420., 0., -110.));
        }
        summarize("N3-Proxies 150grp+5000node vscroll (DW)", vscroll);

        let mut hscroll = Vec::with_capacity(30);
        for _ in 0..30 {
            hscroll.push(wheel_frame(cx, 620., 175., -90., 0.));
        }
        summarize("N3-Proxies 150grp hscroll (DW)", hscroll);

        let mut storm = Vec::with_capacity(20);
        for tick in 0..20_u32 {
            let t0 = Instant::now();
            h.update(cx, |v, _, _| {
                v.model.desk.filter = if tick % 2 == 0 { "香港" } else { "IEPL" }.into();
                v.model.desk.sort = crate::workspace::Sort::Latency;
                v.model.reorder();
            })?;
            cx.update(|w, cx| w.draw(cx).clear(cx));
            storm.push(t0.elapsed());
        }
        summarize("N3-Proxies 5000node filter+sort+draw (DW)", storm);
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
            })?;
            let _ = draw_timed(cx);
            let mut frames = Vec::with_capacity(60);
            for _ in 0..60 {
                frames.push(wheel_frame(cx, 620., 420., 0., -140.));
            }
            summarize(label, frames);
        }

        // Layer A pure filter_rules worst-case scans on 100,000 rules
        let rules = build_rules(100_000);
        let mut monitor = Monitor::default();
        let mut filter_times = Vec::new();
        for query in ["a", "zzzzz", "#99999", "cdn-edge", ""] {
            monitor.query = query.into();
            let t0 = Instant::now();
            monitor.filter_rules(&rules);
            filter_times.push(t0.elapsed());
        }
        summarize("N4-A filter_rules 100,000 pure CPU", filter_times);
        Ok(())
    })
}

#[test]
fn nightmare_n5_activity_2000_flows_10hz_burst_and_drawer() -> Check {
    with_directwrite_page(Page::Activity, |h, cx| {
        let mut data = Metrics::fixture(Stream::Connections);
        data.flows = Some(Arc::new(build_connections(2_000, 0)?));
        let target_id = flow_id(1_999)?;
        h.update(cx, |v, _, _| {
            v.model.desk.monitor.sort = ConnectionSort::Speed;
            v.model.samples(data.clone());
            if let Some(detail) = ConnectionDetail::find(&v.model.metrics, target_id) {
                v.model.overlay = Overlay::Connection(Box::new(detail));
            }
        })?;
        let _ = draw_timed(cx);

        let mut bursts = Vec::with_capacity(20);
        for tick in 1..=20_u64 {
            let t0 = Instant::now();
            let mut next = data.clone();
            next.flows = Some(Arc::new(build_connections(2_000, tick)?));
            next.observed_at += 100;
            h.update(cx, |v, _, _| {
                v.model.samples(next);
            })?;
            let _ = wheel_frame(cx, 540., 400., 0., -80.);
            bursts.push(t0.elapsed());
        }
        summarize("N5-Activity 2000flows 10Hz+drawer+scroll (DW)", bursts);
        Ok(())
    })
}

#[test]
fn nightmare_n6_n7_overview_sparkline_and_inspect_viewer() -> Check {
    with_directwrite_page(Page::Overview, |h, cx| {
        let mut overview_frames = Vec::with_capacity(60);
        for i in 0..60_u32 {
            let w_px = if i % 2 == 0 { 1080. } else { 1280. };
            let h_px = if i % 2 == 0 { 710. } else { 820. };
            if i % 6 == 0 {
                resize(cx, w_px, h_px);
            }
            overview_frames.push(draw_timed(cx));
        }
        summarize("N6-Overview spark+kinetic+resize (DW)", overview_frames);

        // N7: 6 MiB / ~120,000-line Inspect Viewer with 10,000-col long lines
        let mut doc_text = String::with_capacity(6 * 1024 * 1024);
        for i in 0..120_000_usize {
            if i % 500 == 0 {
                doc_text.push_str("long_line: \"");
                doc_text.push_str(&"X".repeat(10_000));
                doc_text.push_str("\"\n");
            } else {
                doc_text.push_str("  - DOMAIN-SUFFIX,item-");
                doc_text.push_str(&i.to_string());
                doc_text.push_str(".example.org,DIRECT\n");
            }
        }
        let doc = Document::new(doc_text);
        let name: ConfigName = "big.yaml".parse()?;
        h.update(cx, |v, _, _| {
            v.model.overlay = Overlay::Viewer(Viewer {
                name,
                display: "Big".into(),
                source: DiagSource::Effective,
                data: DiagLoad::Ready(doc),
            });
        })?;
        let _ = draw_timed(cx);
        let mut viewer_frames = Vec::with_capacity(60);
        for _ in 0..60 {
            viewer_frames.push(wheel_frame(cx, 720., 360., -120., -140.));
        }
        summarize(
            "N7-Viewer 120k lines+10k-col diag scroll (DW)",
            viewer_frames,
        );
        Ok(())
    })
}

#[test]
fn nightmare_n8_n9_glyph_cache_cliff_and_dpi_transitions() -> Check {
    with_directwrite_page(Page::Overview, |_, cx| {
        // N8: Shape 20,000 unique multilingual lines (CJK + Latin + Emoji + digits)
        // crossing GPUI's 16,384 foreground glyph cache clear cliff.
        let mut shape_times = Vec::with_capacity(2_000);
        for batch in 0..2_000_u32 {
            let t0 = Instant::now();
            cx.update(|w, _| {
                let ts = w.text_system();
                for sub in 0..10_u32 {
                    let idx = batch * 10 + sub;
                    let cjk = char::from_u32(0x4E00 + (idx % 18_000)).unwrap_or('中');
                    let text = format!("{cjk} 节点-{idx:05} · edge-{idx}.example.org · 🇭🇰");
                    let run = TextRun {
                        len: text.len(),
                        font: typography::ui(),
                        color: gpui::black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let _ = ts.shape_line(text.into(), px(14.), &[run], None);
                }
            });
            shape_times.push(t0.elapsed());
        }
        summarize("N8-20k unique CJK/Emoji shaping (10/batch DW)", shape_times);

        // N9: Measure cold re-shape across DPI scales (1.0 -> 1.25 -> 1.5 -> 2.0)
        let mut dpi_times = Vec::new();
        for scale in [1.0_f32, 1.25, 1.5, 2.0, 1.0, 1.5] {
            let t0 = Instant::now();
            cx.update(|w, cx| {
                w.set_scale_factor(scale);
                w.refresh();
                w.draw(cx).clear(cx);
            });
            dpi_times.push(t0.elapsed());
        }
        summarize("N9-DPI scale transition redraw (DW)", dpi_times);
        Ok(())
    })
}

#[test]
fn nightmare_n10_1000_frame_marathon_and_zero_idle_frames() -> Check {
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
        let total_frames = if cfg!(debug_assertions) { 140 } else { 1_000 };
        let started = Instant::now();
        let mut all = Vec::with_capacity(total_frames);
        for i in 0..total_frames {
            if i % 50 == 0 {
                let target = pages[(i / 50) % pages.len()];
                h.update(cx, |v, w, cx| {
                    v.activate(Action::Navigate(target), w, cx);
                })?;
            }
            all.push(draw_timed(cx));
        }
        let slice = (total_frames / 5).max(1);
        summarize("N10-marathon (first slice)", all[..slice].to_vec());
        summarize(
            "N10-marathon (last slice)",
            all[total_frames - slice..].to_vec(),
        );

        // Advance the test executor clock past wall elapsed + every transition, then assert ZERO idle frames.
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
