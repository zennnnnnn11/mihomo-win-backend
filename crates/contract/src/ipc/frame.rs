use std::{io, time::Duration};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

use super::{Envelope, FRAME_TIMEOUT, Request, RequestId, Response, StreamEvent, VERSION};

/// Client-to-service JSON bytes, excluding the header.
pub const MAX_REQUEST_FRAME_SIZE: usize = 64 * 1024;
/// Service-to-client JSON bytes, including events but excluding the header.
pub const MAX_RESPONSE_FRAME_SIZE: usize = 4 * 1024 * 1024;
const HEADER_SIZE: usize = size_of::<u32>();

mod private {
    pub trait Sealed {}
    impl Sealed for super::Request {}
    impl Sealed for super::Response {}
    impl Sealed for super::StreamEvent {}
}

/// The local message type selects the limit before decoding untrusted bytes.
pub trait FrameBody: private::Sealed + Serialize + DeserializeOwned {
    const MAX_PAYLOAD: usize;
}

impl FrameBody for Request {
    const MAX_PAYLOAD: usize = MAX_REQUEST_FRAME_SIZE;
}

impl FrameBody for Response {
    const MAX_PAYLOAD: usize = MAX_RESPONSE_FRAME_SIZE;
}

impl FrameBody for StreamEvent {
    const MAX_PAYLOAD: usize = MAX_RESPONSE_FRAME_SIZE;
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("IPC transport failed")]
    Io(#[from] io::Error),
    #[error("EOF within the frame header")]
    TruncatedHeader,
    #[error("EOF before all {expected} payload bytes arrived")]
    TruncatedPayload { expected: usize },
    #[error("zero-length frame")]
    Empty,
    #[error("frame exceeds {limit} bytes")]
    TooLarge { limit: usize },
    #[error("expected a JSON object as the IPC envelope")]
    InvalidEnvelope,
    #[error("invalid IPC JSON")]
    Json(#[from] serde_json::Error),
    #[error("unsupported IPC version {received}, expected {VERSION}")]
    VersionMismatch { id: RequestId, received: u16 },
    #[error("frame deadline expired")]
    Timeout,
}

fn check_version<T>(frame: &Envelope<T>) -> Result<(), FrameError> {
    if frame.version != VERSION {
        return Err(FrameError::VersionMismatch {
            id: frame.id,
            received: frame.version,
        });
    }
    Ok(())
}

/// Read one envelope. Clean EOF between frames returns `None`. The budget
/// covers the whole read, including the first byte. Requires a Tokio timer.
///
/// # Errors
/// A timeout, transport error, bad length, incompatible version or invalid
/// message ends the connection. After cancellation also discard the stream.
pub async fn read_frame<T: FrameBody>(
    reader: &mut (impl AsyncRead + Unpin + ?Sized),
    budget: Duration,
) -> Result<Option<Envelope<T>>, FrameError> {
    timeout(budget, read_one(reader))
        .await
        .map_err(|_| FrameError::Timeout)?
}

async fn read_one<T: FrameBody>(
    reader: &mut (impl AsyncRead + Unpin + ?Sized),
) -> Result<Option<Envelope<T>>, FrameError> {
    let mut header = [0; HEADER_SIZE];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    read_remaining(reader, &mut header[1..], FrameError::TruncatedHeader).await?;
    let size = u32::from_be_bytes(header) as usize;
    if size == 0 {
        return Err(FrameError::Empty);
    }
    if size > T::MAX_PAYLOAD {
        return Err(FrameError::TooLarge {
            limit: T::MAX_PAYLOAD,
        });
    }
    let mut payload = vec![0; size];
    read_remaining(
        reader,
        &mut payload,
        FrameError::TruncatedPayload { expected: size },
    )
    .await?;

    // Serde also accepts positional arrays for structs. V1 requires named fields.
    if !payload.trim_ascii_start().starts_with(b"{") {
        return Err(FrameError::InvalidEnvelope);
    }
    // Decode the version before interpreting a possibly incompatible body.
    let raw: Envelope<&RawValue> = serde_json::from_slice(&payload)?;
    check_version(&raw)?;
    let body = serde_json::from_str(raw.body.get())?;
    Ok(Some(Envelope::new(raw.id, body)))
}

async fn read_remaining(
    reader: &mut (impl AsyncRead + Unpin + ?Sized),
    bytes: &mut [u8],
    truncated: FrameError,
) -> Result<(), FrameError> {
    match reader.read_exact(bytes).await {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Err(truncated),
        Err(err) => Err(err.into()),
    }
}

/// Keep the header and payload in one allocation for a single transport write.
struct BoundedWriter {
    bytes: Vec<u8>,
    limit: usize,
}

impl BoundedWriter {
    fn new(max_payload: usize) -> Self {
        let mut bytes = Vec::with_capacity(256);
        bytes.extend_from_slice(&[0; HEADER_SIZE]);
        Self {
            bytes,
            limit: HEADER_SIZE + max_payload,
        }
    }

    fn encode<T: FrameBody>(frame: &Envelope<T>) -> Result<Vec<u8>, FrameError> {
        let mut writer = Self::new(T::MAX_PAYLOAD);
        let too_large = FrameError::TooLarge {
            limit: T::MAX_PAYLOAD,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, frame) {
            return Err(if error.io_error_kind() == Some(io::ErrorKind::WriteZero) {
                too_large
            } else {
                FrameError::Json(error)
            });
        }
        let mut bytes = writer.bytes;
        let size = u32::try_from(bytes.len() - HEADER_SIZE).map_err(|_| too_large)?;
        bytes[..HEADER_SIZE].copy_from_slice(&size.to_be_bytes());
        Ok(bytes)
    }
}

impl io::Write for BoundedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let remaining = self.limit - self.bytes.len();
        if buf.len() > remaining {
            return Err(io::ErrorKind::WriteZero.into());
        }
        // Avoid doubling a near-limit allocation just to fit the final bytes.
        let capacity = self.bytes.capacity();
        if buf.len() > capacity - self.bytes.len() && capacity > self.limit / 2 {
            self.bytes.reserve_exact(remaining);
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Serialize into bounded storage before emitting any bytes. Requires a Tokio timer.
///
/// # Errors
/// Rejects oversized, incompatible or unserializable envelopes. Discard the
/// stream after any I/O error, timeout or cancellation to avoid desynchronization.
pub async fn write_frame<T: FrameBody>(
    writer: &mut (impl AsyncWrite + Unpin + ?Sized),
    frame: &Envelope<T>,
) -> Result<(), FrameError> {
    check_version(frame)?;
    let bytes = BoundedWriter::encode(frame)?;
    timeout(FRAME_TIMEOUT, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| FrameError::Timeout)??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use super::{BoundedWriter, Envelope, HEADER_SIZE, RequestId, Response};

    #[test]
    fn small_replies_stay_in_the_initial_buffer() {
        let bytes = BoundedWriter::encode(&Envelope::new(RequestId::MIN, Response::Hello)).unwrap();
        assert_eq!(bytes.capacity(), 256);
        assert!(bytes.len() < bytes.capacity());
    }

    #[test]
    fn overflowing_chunk_is_rejected_without_accepting_a_prefix() {
        let mut writer = BoundedWriter::new(3);
        writer.write_all(b"ab").unwrap();
        assert_eq!(
            writer.write(b"cd").unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        writer.write_all(b"c").unwrap();
        assert_eq!(writer.write(b"").unwrap(), 0);
        assert_eq!(
            writer.write(b"d").unwrap_err().kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(&writer.bytes[HEADER_SIZE..], b"abc");
    }
}
