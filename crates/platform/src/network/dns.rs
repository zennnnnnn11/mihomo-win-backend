//! Both transports use the specified source and outgoing Windows interface.

mod wire;

use std::{
    io,
    net::{IpAddr, SocketAddr},
    os::windows::io::{AsRawSocket, AsSocket},
    sync::atomic::{AtomicU16, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, UdpSocket},
    time::timeout,
};
use windows::Win32::Networking::WinSock::{
    IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, SOCKET, SOCKET_ERROR, WSAEMSGSIZE,
    WSAGetLastError, setsockopt,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalDnsProbe {
    /// A unicast address assigned to the TUN.
    pub source: IpAddr,
    /// The local TUN DNS peer supplied by the caller.
    pub target: SocketAddr,
    pub if_index: u32,
}

impl LocalDnsProbe {
    fn bind_addr(self) -> SocketAddr {
        with_zone(SocketAddr::new(self.source, 0), self.if_index)
    }

    fn valid(self) -> bool {
        self.if_index != 0
            && self.source.is_ipv4() == self.target.is_ipv4()
            && unicast(self.source)
            && unicast(self.target.ip())
            && !matches!(self.target, SocketAddr::V6(peer)
                if peer.scope_id() != 0 && peer.scope_id() != self.if_index)
    }
}

fn with_zone(mut address: SocketAddr, if_index: u32) -> SocketAddr {
    if let SocketAddr::V6(peer) = &mut address
        && peer.ip().is_unicast_link_local()
    {
        peer.set_scope_id(if_index);
    }
    address
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeTransport {
    Ok,
    Timeout,
    UnexpectedAnswer,
    IoError,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalDnsProbeOutcome {
    pub udp: ProbeTransport,
    pub tcp: ProbeTransport,
}

/// Query localhost. IN A over both transports concurrently. No system resolver
/// or fallback interface is used if binding or interface selection fails.
pub async fn probe_local_tun_dns(mut params: LocalDnsProbe) -> LocalDnsProbeOutcome {
    static NEXT_ID: AtomicU16 = AtomicU16::new(1);
    if !params.valid() {
        return LocalDnsProbeOutcome {
            udp: ProbeTransport::IoError,
            tcp: ProbeTransport::IoError,
        };
    }
    params.target = with_zone(params.target, params.if_index);
    let txid = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (udp, tcp) = tokio::join!(
        bounded(Duration::from_secs(1), datagram(params, txid)),
        bounded(Duration::from_millis(1500), stream(params, txid)),
    );
    LocalDnsProbeOutcome { udp, tcp }
}

fn unicast(ip: IpAddr) -> bool {
    !ip.is_unspecified()
        && !ip.is_multicast()
        && match ip {
            IpAddr::V4(addr) => !addr.is_broadcast(),
            IpAddr::V6(addr) => addr.to_ipv4_mapped().is_none(),
        }
}

async fn bounded(
    budget: Duration,
    probe: impl Future<Output = io::Result<bool>>,
) -> ProbeTransport {
    match timeout(budget, probe).await {
        Err(_) => ProbeTransport::Timeout,
        Ok(Ok(true)) => ProbeTransport::Ok,
        Ok(Ok(false)) => ProbeTransport::UnexpectedAnswer,
        Ok(Err(error)) if error.kind() == io::ErrorKind::TimedOut => ProbeTransport::Timeout,
        Ok(Err(error))
            if error.kind() == io::ErrorKind::UnexpectedEof
                || error.raw_os_error() == Some(WSAEMSGSIZE.0) =>
        {
            ProbeTransport::UnexpectedAnswer
        }
        Ok(Err(_)) => ProbeTransport::IoError,
    }
}

fn select_interface(socket: &impl AsSocket, params: LocalDnsProbe) -> io::Result<()> {
    let (level, option, index) = if params.source.is_ipv4() {
        (IPPROTO_IP, IP_UNICAST_IF, params.if_index.to_be())
    } else {
        (IPPROTO_IPV6, IPV6_UNICAST_IF, params.if_index)
    };
    let raw = socket.as_socket().as_raw_socket();
    let handle = SOCKET(usize::try_from(raw).map_err(io::Error::other)?);
    // SAFETY: The socket remains borrowed. Winsock copies the four option bytes
    // synchronously, in network order for IPv4 and native order for IPv6.
    let status = unsafe { setsockopt(handle, level.0, option, Some(&index.to_ne_bytes())) };
    if status == SOCKET_ERROR {
        // SAFETY: Read the calling thread's socket error immediately after failure.
        let code = unsafe { WSAGetLastError() };
        return Err(io::Error::from_raw_os_error(code.0));
    }
    Ok(())
}

async fn datagram(params: LocalDnsProbe, txid: u16) -> io::Result<bool> {
    let socket = UdpSocket::bind(params.bind_addr()).await?;
    select_interface(&socket, params)?;
    let query = wire::query(txid);
    if socket.send_to(&query, params.target).await? != query.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    // One extra byte detects oversized replies even on stacks that truncate silently.
    let mut packet = [0; wire::UDP_MAX + 1];
    let (len, peer) = socket.recv_from(&mut packet).await?;
    Ok(peer.ip() == params.target.ip()
        && peer.port() == params.target.port()
        && wire::valid(&packet[..len], txid, wire::UDP_MAX))
}

async fn stream(params: LocalDnsProbe, txid: u16) -> io::Result<bool> {
    let socket = if params.source.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.bind(params.bind_addr())?;
    select_interface(&socket, params)?;
    let mut stream = socket.connect(params.target).await?;
    let query = wire::query(txid);
    let len = u16::try_from(query.len()).map_err(io::Error::other)?;
    stream.write_u16(len).await?;
    stream.write_all(&query).await?;
    let len = usize::from(stream.read_u16().await?);
    if len > wire::TCP_MAX {
        return Ok(false);
    }
    let mut packet = vec![0; len];
    stream.read_exact(&mut packet).await?;
    Ok(wire::valid(&packet, txid, wire::TCP_MAX))
}

#[cfg(test)]
mod tests;
