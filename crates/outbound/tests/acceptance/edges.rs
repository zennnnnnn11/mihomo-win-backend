use super::{TestResult, verify};
use crate::check;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use mihomo_outbound::{parse_link, parse_subscription};

#[test]
fn naive_https_preserves_headers_credentials_and_explicit_zeroes() -> TestResult {
    let link = concat!(
        "NAIVE+HTTPS://n%3Ame:p%40%2B@[2001:db8::9]:443?protocol=quic&sni=Name.test",
        "&ech=ech.test%2Bhttps%3A%2F%2Fdns.test&insecure-concurrency=0",
        "&extra-headers=X-Test%3A%20One%0D%0AX-Test%3A%20Two%2B",
        "&idle-timeout=2m&tunnel-timeout=0&ca=A%0AB&udp=0&uot=0&udp-over-tcp=1",
        "&udp-over-tcp-version=2#节点🚀"
    );
    check(
        link,
        concat!(
            r#"[{"type":"naive","name":"节点🚀","server":"2001:db8::9","port":443,"#,
            r#""username":"n:me","password":"p@+","protocol":"https","sni":"Name.test","#,
            r#""ech-opts":{"enable":true,"query-server-name":"ech.test"},"insecure-concurrency":0,"#,
            r#""extra-headers":"X-Test: One\r\nX-Test: Two+","idle-timeout":120,"tunnel-timeout":0,"#,
            r#""ca":"A\nB","udp":false,"udp-over-tcp":true,"udp-over-tcp-version":2}]"#,
        ),
    )
}

#[test]
fn naive_quic_has_no_implicit_port_or_udp_defaults() -> TestResult {
    check(
        "naive+quic://:@h?user=user&password=bad&insecure-concurrency=x&insecureConcurrency=1&extraHeaders=&ech-config=Z&ech-enable=0&uot-version=0#",
        concat!(
            r#"[{"type":"naive","name":"","server":"h","username":"","password":"","protocol":"quic","#,
            r#""ech-opts":{"enable":false,"config":"Z"},"extra-headers":"","udp-over-tcp-version":0}]"#,
        ),
    )?;
    for scheme in [
        "naive",
        "naive+http",
        "snell",
        "sudoku",
        "naive+https+quic",
        "naive-https",
    ] {
        assert!(parse_link(&format!("{scheme}://user:pass@h:443")).is_none());
    }
    Ok(())
}

#[test]
fn hysteria_preserves_invalid_or_negative_ports_and_ranks() -> TestResult {
    check(
        concat!(
            "hy://ignored@h:-2?auth=legacy&auth_str=middle&auth-str=&auth-base64=QQ==&protocol=FakeTCP",
            "&ports=3;4&mport=7&obfs=XPLUS&obfs_protocol=custom&up_speed=1&down-speed=0",
            "&pinSHA256=alias&fingerprint=real&recv_window_conn=0&recv-window=-1&fast_open",
            "&disable_mtu_discovery=1&hop-interval=.25m&ech-config=E&insecure=x&allowInsecure=1"
        ),
        concat!(
            r#"[{"type":"hysteria","server":"h","port":-2,"ports":"3,4","protocol":"faketcp","#,
            r#""obfs-protocol":"custom","up-speed":1,"down-speed":0,"auth":"QQ==","auth-str":"","#,
            r#""ech-opts":{"enable":true,"config":"E"},"fingerprint":"real","recv-window-conn":0,"#,
            r#""recv-window":-1,"disable-mtu-discovery":true,"fast-open":true,"hop-interval":15}]"#
        ),
    )?;
    check(
        "hy://h:bad;100-200?ports=456&obfs=Legacy&hop_interval=1.5s",
        r#"[{"type":"hysteria","server":"h","ports":"bad,100-200","obfs":"Legacy"}]"#,
    )
}

#[test]
fn hysteria2_realm_has_independent_auth_tls_and_unsigned_windows() -> TestResult {
    check(
        concat!(
            "HYSTERIA2+REALM://T%3A@h/?auth=&password=p&realm-pinSHA256=pin&realm-skip-cert-verify=1",
            "&realm-insecure=0&realm-alpn=h3,h2&stun=&stun=s&ports=1&mport=5;6&hop-interval=1.5m",
            "&obfs=NONE&pinSHA256=P&fingerprint=F&obfs_password=O&bbr_profile=M&udp_mtu=0",
            "&initial-stream-receive-window=18446744073709551615&max-stream-receive-window=+7",
            "&initial-connection-receive-window=18446744073709551616&max-connection-receive-window=0"
        ),
        concat!(
            r#"[{"type":"hysteria2","server":"h","ports":"5,6","hop-interval":"90","password":"","#,
            r#""obfs":"","obfs-password":"O","fingerprint":"P","bbr-profile":"M","udp-mtu":0,"#,
            r#""realm-opts":{"enable":true,"server-url":"https://h","token":"T:","realm-id":"","#,
            r#""stun-servers":["","s"],"skip-cert-verify":false,"fingerprint":"pin","alpn":["h3","h2"]},"#,
            r#""initial-stream-receive-window":18446744073709551615,"max-connection-receive-window":0}]"#
        ),
    )?;
    check(
        "hy2://@h:bad?stun=x&auth=p&hop_interval=001&obfs=Gecko&realm-sni=x",
        r#"[{"type":"hysteria2","server":"h","hop-interval":"001","password":"","obfs":"gecko"}]"#,
    )
}

#[test]
fn tuic_uses_raw_colon_and_millisecond_precision() -> TestResult {
    check(
        concat!(
            "tuic://u:@h:3?password=P&uuid=alias&token=extra&udp=1&udpRelayMode=QUIC&udp_relay_mode=native",
            "&congestionControl=BBR-META-V2&disableSni&reduce_rtt=bad&reduceRtt=1",
            "&heartbeatInterval=.125s&requestTimeout=1.5ms&fastOpen=1&tfo=0&insecure&allow_insecure=0",
            "&maxOpenStreams=7&maxUdpRelayPacketSize=123&recv_window=2&max_datagram_frame_size=4",
            "&ech-config=test&udp_over_stream=0&udp_over_stream_version=0"
        ),
        concat!(
            r#"[{"type":"tuic","tfo":false,"server":"h","port":3,"token":"extra","uuid":"u","password":"","#,
            r#""heartbeat-interval":125,"udp-relay-mode":"native","congestion-controller":"bbr_meta_v2","#,
            r#""disable-sni":true,"max-udp-relay-packet-size":123,"fast-open":true,"max-open-streams":7,"#,
            r#""skip-cert-verify":false,"recv-window":2,"max-datagram-frame-size":4,"#,
            r#""ech-opts":{"enable":true,"config":"test"},"udp-over-stream":false,"udp-over-stream-version":0}]"#
        ),
    )
}

#[test]
fn anytls_and_http_tls_aliases_keep_raw_values() -> TestResult {
    check(
        concat!(
            "anytls://alice:pw:2@h?fp=MiXeD&idle_session_check_interval=2000ms&idle-session-timeout=3.5s",
            "&idleSessionTimeout=90&disableReuse=1&ech-enable=0&clientMetadata=&fastopen&hpkp=raw"
        ),
        concat!(
            r#"[{"type":"anytls","tfo":true,"server":"h","password":"pw:2","ech-opts":{"enable":false},"#,
            r#""client-fingerprint":"MiXeD","fingerprint":"raw","client-metadata":"","#,
            r#""idle-session-check-interval":2,"disable-reuse":true}]"#
        ),
    )?;
    check(
        "https://@h?user=ignored&password=&tls=0&headers=bad&headers=%7B%7D&allow_insecure&insecure=0",
        r#"[{"type":"http","server":"h","username":"","password":"","tls":true,"skip-cert-verify":false}]"#,
    )?;
    check(
        "socks5+tls://dTpw@h?tls=0&password=Q&udp-relay&fast-open=false",
        r#"[{"type":"socks5","tfo":false,"server":"h","username":"dTpw","password":"Q","tls":true,"udp":true}]"#,
    )
}

#[test]
fn wireguard_resolves_families_separately_and_reads_amnezia_json() -> TestResult {
    check(
        concat!(
            "wireguard://x/y+z@h:51820?privateKey=alias&private-key=K&public_key=P&preshared-key=S",
            "&address=1.1.1.1/32,[::2]/64&ip=2.2.2.2/32&ipv6=::3&allowedIps=0.0.0.0/0,::/0",
            "&keepalive=1&persistentKeepalive=0&workers=1&mtu=0&reserved=AAEC&remote_dns_resolve=false",
            "&dns=&refresh_server_ip_interval=10&amnezia-wg-option=%7B%22jc%22%3A0%2C%22h1%22%3A123",
            "%2C%22random-trailers%22%3Afalse%2C%22header-protection-key%22%3A%22K%22%7D"
        ),
        concat!(
            r#"[{"type":"wireguard","server":"h","port":51820,"public-key":"P","pre-shared-key":"S","#,
            r#""reserved":"AAEC","allowed-ips":["0.0.0.0/0","::/0"],"ip":"1.1.1.1/32","ipv6":"::3","#,
            r#""private-key":"K","workers":1,"mtu":0,"persistent-keepalive":0,"amnezia-wg-option":{"jc":0,"#,
            r#""h1":"123","header-protection-key":"K","random-trailers":false},"remote-dns-resolve":false,"#,
            r#""dns":[],"refresh-server-ip-interval":10}]"#
        ),
    )?;
    for (input, expected) in [
        ("", "[]"),
        ("+012", "[12]"),
        ("1, 255,-0", "[1,255,0]"),
        ("256", r#""256""#),
        ("1,,2", r#""1,,2""#),
        ("Z+//", r#""Z+//""#),
    ] {
        check(
            &format!("wg://x/y@h?reserved={input}&amnezia-wg-option=bad"),
            &format!(
                r#"[{{"type":"wireguard","server":"h","reserved":{expected},"private-key":"x/y"}}]"#
            ),
        )?;
    }
    Ok(())
}

#[test]
fn mieru_zips_in_place_and_keeps_unpaired_transports() -> TestResult {
    let line = concat!(
        "MIERUS://h:123?transport=ignored&protocol=tcp&port=-1&protocol=QuIc&user=U",
        "&multiplexing=multiplexing_high&handshake_mode=handshake_no_wait&trafficPattern=T&profile=Prof#"
    );
    let expected = concat!(
        r#"{"type":"mieru","name":"","server":"h","port":-1,"transport":"TCP","username":"U","#,
        r#""multiplexing":"MULTIPLEXING_HIGH","handshake-mode":"HANDSHAKE_NO_WAIT","traffic-pattern":"T"},"#,
        r#"{"type":"mieru","name":"","server":"h","transport":"QuIc","username":"U","#,
        r#""multiplexing":"MULTIPLEXING_HIGH","handshake-mode":"HANDSHAKE_NO_WAIT","traffic-pattern":"T"}"#
    );
    check(line, &format!("[{expected}]"))?;
    let mixed = format!("http://a\n{line}\ninvalid\r\nmieru://h:8-9?transport=udp\nhttp://b");
    let all = format!(
        r#"[{{"type":"http","server":"a"}},{expected},{{"type":"mieru","server":"h","port-range":"8-9","transport":"UDP"}},{{"type":"http","server":"b"}}]"#
    );
    verify(&parse_subscription(&mixed), &all)?;
    verify(&parse_subscription(&URL_SAFE_NO_PAD.encode(mixed)), &all)
}

pub(super) const DUPLICATES: &str = "http://127.0.0.1:80#same\nhttp://127.0.0.2:80#same";
pub(super) const RESERVED: &str = "http://127.0.0.1:80#DIRECT";

#[test]
fn duplicate_and_reserved_names_survive_until_kernel_validation() -> TestResult {
    verify(
        &parse_subscription(DUPLICATES),
        concat!(
            r#"[{"type":"http","name":"same","server":"127.0.0.1","port":80},"#,
            r#"{"type":"http","name":"same","server":"127.0.0.2","port":80}]"#
        ),
    )?;
    verify(
        &parse_subscription(RESERVED),
        r#"[{"type":"http","name":"DIRECT","server":"127.0.0.1","port":80}]"#,
    )
}
