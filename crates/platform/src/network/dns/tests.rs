use super::*;
use crate::network::capture_snapshot;
use std::net::Ipv4Addr;
use tokio::net::TcpListener;

const ID: u16 = 0x1234;
const ANSWER: &[u8] = b"\xc0\x0c\x00\x01\x00\x01\x00\x00\x00\x3c\x00\x04\x7f\x00\x00\x01";

fn reply(txid: u16) -> Vec<u8> {
    let mut packet = wire::query(txid).to_vec();
    packet[2] = 0x81;
    packet[3] = 0x80;
    packet[7] = 1;
    packet.extend_from_slice(ANSWER);
    packet
}

fn accepts(packet: &[u8]) -> bool {
    wire::valid(packet, ID, wire::UDP_MAX)
}

#[test]
fn link_local_endpoints_share_the_selected_zone() -> Result<(), std::net::AddrParseError> {
    let mut params = LocalDnsProbe {
        source: "fe80::1".parse()?,
        target: "[fe80::2]:53".parse()?,
        if_index: 7,
    };
    assert!(params.valid());
    assert_eq!(params.bind_addr(), "[fe80::1%7]:0".parse::<SocketAddr>()?);
    params.target = with_zone(params.target, params.if_index);
    assert_eq!(params.target, "[fe80::2%7]:53".parse::<SocketAddr>()?);
    params.if_index = 8;
    assert!(!params.valid());
    Ok(())
}

#[test]
fn exact_query_and_both_encodings_of_the_answer_owner() {
    assert_eq!(
        &wire::query(ID),
        b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x09localhost\x00\x00\x01\x00\x01"
    );
    let mut packet = reply(ID);
    assert!(accepts(&packet));
    packet.truncate(wire::query(ID).len());
    packet.extend_from_slice(b"\x09LOCALHOST\x00");
    packet.extend_from_slice(&ANSWER[2..]);
    assert!(accepts(&packet));
    packet[28] = b'x';
    assert!(!accepts(&packet));
}

#[test]
fn rejects_wrong_header_question_class_and_address() {
    let good = reply(ID);
    for (index, bad) in [
        (0, 0),
        (2, 0x01), // QR clear
        (2, 0x89), // non-query opcode
        (2, 0x83), // TC
        (3, 0x82), // SERVFAIL
        (3, 0x83), // NXDOMAIN
        (5, 2),
        (7, 0),
        (13, b'x'),
        (24, 28),
        (26, 3),
        (30, 28),
        (32, 3),
        (38, 3),
        (39, 10),
        (42, 2),
    ] {
        let mut packet = good.clone();
        packet[index] = bad;
        assert!(!accepts(&packet), "accepted mutation at {index}");
    }
    for len in 0..good.len() {
        assert!(!accepts(&good[..len]));
    }
    let mut conflict = good;
    conflict[7] = 2;
    conflict.extend_from_slice(ANSWER);
    assert!(accepts(&conflict));
    let second_ip = conflict.len() - 4;
    conflict[second_ip] = 192;
    assert!(!accepts(&conflict));
}

#[test]
fn rejects_invalid_compression_chains() -> Result<(), std::num::TryFromIntError> {
    for target in [0, 11, 27, 29, 255] {
        let mut packet = reply(ID);
        packet[28] = target;
        assert!(!accepts(&packet));
    }
    let mut packet = reply(ID);
    packet[27..29].copy_from_slice(&[0xff, 0xff]);
    assert!(!accepts(&packet));
    packet[27] = 64;
    assert!(!accepts(&packet));

    let mut chain = reply(ID);
    for count in 2..=17 {
        let previous = chain.len() - ANSWER.len();
        let offset = u16::try_from(previous)?;
        chain.extend_from_slice(&(0xc000 | offset).to_be_bytes());
        chain.extend_from_slice(&ANSWER[2..]);
        chain[7] = count;
        assert_eq!(accepts(&chain), count <= 16);
    }
    Ok(())
}

#[test]
fn size_limits_apply_even_to_well_framed_replies() -> Result<(), std::num::TryFromIntError> {
    for limit in [wire::UDP_MAX, wire::TCP_MAX] {
        for len in [limit, limit + 1] {
            let mut packet = reply(ID);
            packet[11] = 1;
            packet.extend_from_slice(b"\x00\x00\x10\x00\x01\x00\x00\x00\x00");
            let padding = u16::try_from(len - packet.len() - 2)?;
            packet.extend_from_slice(&padding.to_be_bytes());
            packet.resize(len, 0);
            assert_eq!(wire::valid(&packet, ID, limit), len == limit);
        }
    }
    Ok(())
}

fn answer(query: &[u8]) -> Vec<u8> {
    let txid = u16::from_be_bytes([query[0], query[1]]);
    assert_eq!(query, wire::query(txid));
    reply(txid)
}

async fn serve_udp(socket: &UdpSocket, wrong_port: bool) -> io::Result<()> {
    let mut query = [0; 64];
    let (size, peer) = socket.recv_from(&mut query).await?;
    assert_eq!(peer.ip(), Ipv4Addr::LOCALHOST);
    let response = answer(&query[..size]);
    let written = if wrong_port {
        let other = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        other.send_to(&response, peer).await?
    } else {
        socket.send_to(&response, peer).await?
    };
    assert_eq!(written, response.len());
    Ok(())
}

async fn serve_tcp(listener: &TcpListener, oversized: bool) -> io::Result<()> {
    let (mut client, peer) = listener.accept().await?;
    assert_eq!(peer.ip(), Ipv4Addr::LOCALHOST);
    let len = usize::from(client.read_u16().await?);
    assert_eq!(len, wire::query(ID).len());
    let mut query = vec![0; len];
    client.read_exact(&mut query).await?;
    let response = answer(&query);
    if oversized {
        client.write_u16(4097).await?;
    } else {
        let len = u16::try_from(response.len()).map_err(io::Error::other)?;
        client.write_u16(len).await?;
        client.write_all(&response).await?;
    }
    Ok(())
}

// Windows can exclude different contiguous port ranges for TCP and UDP.
// Spread candidate pairs over the dynamic range. Only retry fixture binding.
async fn loopback_pair(source: IpAddr) -> io::Result<(TcpListener, UdpSocket)> {
    use std::hash::{BuildHasher, RandomState};
    let ports = RandomState::new();
    let mut attempt = 0;
    loop {
        let port =
            0xc000 | u16::try_from(ports.hash_one(attempt) & 0x3fff).map_err(io::Error::other)?;
        let target = SocketAddr::new(source, port);
        let pair = async {
            let listener = TcpListener::bind(target).await?;
            Ok::<_, io::Error>((listener, UdpSocket::bind(target).await?))
        }
        .await;
        match pair {
            Err(e) if attempt < 15 && matches!(e.raw_os_error(), Some(10013 | 10048)) => {
                attempt += 1;
            }
            result => return result,
        }
    }
}

#[tokio::test]
async fn loopback_probes_check_peers_and_framing() -> Result<(), Box<dyn std::error::Error>> {
    let snapshot = capture_snapshot()?;
    let source = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let loopback = snapshot
        .adapters
        .iter()
        .find(|adapter| adapter.unicast.iter().any(|addr| addr.addr == source))
        .ok_or("no loopback interface")?;
    let (listener, socket) = loopback_pair(source).await?;
    let target = listener.local_addr()?;
    let params = LocalDnsProbe {
        source,
        target,
        if_index: loopback.index,
    };
    for (bad, expected) in [
        (false, ProbeTransport::Ok),
        (true, ProbeTransport::UnexpectedAnswer),
    ] {
        let servers =
            async { tokio::try_join!(serve_udp(&socket, bad), serve_tcp(&listener, bad)) };
        let (outcome, served) = tokio::join!(
            probe_local_tun_dns(params),
            timeout(Duration::from_secs(3), servers),
        );
        assert_eq!(outcome.udp, expected);
        assert_eq!(outcome.tcp, expected);
        served??;
    }
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn bounded_probes_distinguish_timeout_and_local_failure() {
    let pending = std::future::pending::<io::Result<bool>>();
    assert_eq!(
        bounded(Duration::from_secs(1), pending).await,
        ProbeTransport::Timeout
    );
    let params = LocalDnsProbe {
        source: Ipv4Addr::LOCALHOST.into(),
        target: SocketAddr::from((Ipv4Addr::LOCALHOST, 53)),
        if_index: 0,
    };
    let result = probe_local_tun_dns(params).await;
    assert_eq!(result.udp, ProbeTransport::IoError);
    assert_eq!(result.tcp, ProbeTransport::IoError);
}
