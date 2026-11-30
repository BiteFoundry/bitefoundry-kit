//! Bounded newline-delimited JSON framing over async IPC streams.

use std::{io, time::Duration};

use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};

use super::ipc::{connect_ipc, IpcTransportConfig};

/// Default timeout for writing a single IPC frame.
pub const DEFAULT_IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(3);
/// Default maximum JSON-line IPC frame size (4 MiB).
pub const DEFAULT_MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Reads one newline-delimited frame bounded by [`DEFAULT_MAX_IPC_FRAME_BYTES`] (4 MiB),
/// stripping trailing `\r\n` or `\n`. Returns `Ok(None)` on clean EOF.
pub async fn read_limited_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<String>> {
    read_limited_line_with_max(reader, DEFAULT_MAX_IPC_FRAME_BYTES).await
}

/// Same as [`read_limited_line`] with an explicit maximum byte limit.
pub async fn read_limited_line_with_max<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut line = String::new();
    let mut limited = reader.take(max_bytes as u64 + 1);
    let n = limited.read_line(&mut line).await?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC frame exceeds {max_bytes} byte limit"),
        ));
    }
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(Some(line))
}

/// Serializes `frame` into a newline-terminated JSON byte buffer.
pub(crate) fn serialize_json_line<T: Serialize>(frame: &T) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(frame)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Writes and flushes a pre-serialized byte buffer within `timeout`.
pub(crate) async fn write_raw_line_with_timeout<W: AsyncWrite + Unpin>(
    writer: &mut W,
    bytes: Vec<u8>,
    timeout: Duration,
) -> Result<()> {
    tokio::time::timeout(timeout, async {
        writer.write_all(&bytes).await?;
        writer.flush().await?;
        Ok::<_, io::Error>(())
    })
    .await
    .context("IPC write timed out")??;
    Ok(())
}

/// Serializes `frame` as a single JSON line and flushes it within [`DEFAULT_IPC_WRITE_TIMEOUT`].
pub async fn write_json_line<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    frame: &T,
) -> Result<()> {
    write_json_line_with_timeout(writer, frame, DEFAULT_IPC_WRITE_TIMEOUT).await
}

/// Same as [`write_json_line`] with an explicit timeout.
pub async fn write_json_line_with_timeout<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    frame: &T,
    timeout: Duration,
) -> Result<()> {
    let bytes = serialize_json_line(frame)?;
    write_raw_line_with_timeout(writer, bytes, timeout).await
}

/// Performs a single request/response JSON-line roundtrip over a local IPC endpoint.
pub async fn ipc_json_roundtrip<Req: Serialize, Resp: DeserializeOwned>(
    config: &IpcTransportConfig,
    transport: &str,
    endpoint: &str,
    request: &Req,
    timeout: Duration,
) -> Result<Resp> {
    let stream = connect_ipc(config, transport, endpoint, timeout).await?;
    let (read_half, mut write_half) = tokio::io::split(stream);
    write_json_line_with_timeout(&mut write_half, request, timeout).await?;

    let mut reader = BufReader::new(read_half);
    let line = tokio::time::timeout(timeout, read_limited_line(&mut reader))
        .await
        .context("IPC read timed out")??
        .ok_or_else(|| anyhow::anyhow!("IPC peer closed connection before replying"))?;
    serde_json::from_str(&line).context("Invalid JSON IPC reply")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn read_limited_line_strips_crlf_and_enforces_limit() {
        let mut cursor = BufReader::new(&b"hello world\r\nsecond\n"[..]);
        assert_eq!(
            read_limited_line(&mut cursor).await.unwrap().as_deref(),
            Some("hello world")
        );
        assert_eq!(
            read_limited_line(&mut cursor).await.unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(read_limited_line(&mut cursor).await.unwrap(), None);

        let oversized = format!("{}\n", "x".repeat(64));
        let mut over_cursor = BufReader::new(oversized.as_bytes());
        let err = read_limited_line_with_max(&mut over_cursor, 32)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
