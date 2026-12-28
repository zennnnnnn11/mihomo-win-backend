use std::{io, net::SocketAddr, time::Duration};

use mihomo_subscription::{Result, SubscriptionUrl};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
    time::timeout,
};

use crate::common::TestResult;

// Each listener accepts exactly one new socket per scripted response. Read
// through the header terminator even if the client splits it across writes.
pub(super) struct Server {
    pub(super) address: SocketAddr,
    pub(super) task: JoinHandle<io::Result<Vec<String>>>,
}

impl Server {
    pub(super) async fn start(replies: Vec<Vec<u8>>) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await?;
                let mut request = Vec::new();
                let mut buf = [0; 2048];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = socket.read(&mut buf).await?;
                    if n == 0 || request.len() + n > 16384 {
                        return Err(io::Error::other("missing or oversized request headers"));
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                requests.push(String::from_utf8(request).map_err(io::Error::other)?);
                socket.write_all(&reply).await?;
                socket.shutdown().await?;
            }
            Ok(requests)
        });
        Ok(Self { address, task })
    }

    pub(super) async fn requests(self) -> TestResult<Vec<String>> {
        Ok(timeout(Duration::from_secs(5), self.task).await???)
    }

    pub(super) fn source(&self) -> Result<SubscriptionUrl> {
        format!(
            "http://user:pass@{}/sub/data&key=hidden#title",
            self.address
        )
        .parse()
    }
}

pub(super) fn reply(status: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "HTTP/1.1 {status} Test\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}
