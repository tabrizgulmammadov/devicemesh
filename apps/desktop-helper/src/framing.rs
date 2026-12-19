//! Bodies on the helper pipe: a `u32` big-endian length, then the body, at most
//! [`MAX_DESKTOP_MESSAGE`] bytes (ADR 0027, the same framing as the desktop connection).

use devicemesh_protocol::MAX_DESKTOP_MESSAGE;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Reads length-prefixed bodies and keeps the bytes read so far in its own buffer. So it is safe
/// in `tokio::select!`: a cancelled read loses nothing.
pub struct Bodies<R> {
    r: R,
    buf: Vec<u8>,
}

impl<R: AsyncRead + Unpin> Bodies<R> {
    pub fn new(r: R) -> Self {
        Self { r, buf: Vec::new() }
    }

    /// The next body. `None` at a clean end of the stream.
    pub async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut want = 4;
            if let Some(len) = self.buf.get(..4) {
                let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
                if len > MAX_DESKTOP_MESSAGE {
                    return Err(std::io::Error::other("desktop message too large"));
                }
                want = 4 + len;
                if self.buf.len() >= want {
                    let body = self.buf[4..want].to_vec();
                    self.buf.drain(..want);
                    return Ok(Some(body));
                }
            }
            self.buf.reserve(want - self.buf.len());
            if self.r.read_buf(&mut self.buf).await? == 0 {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(std::io::ErrorKind::UnexpectedEof.into())
                };
            }
        }
    }
}

/// Write one body with its length in front.
pub async fn write_body(w: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> std::io::Result<()> {
    if body.len() > MAX_DESKTOP_MESSAGE {
        return Err(std::io::Error::other("desktop message too large"));
    }
    let len = body.len() as u32;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_cancelled_read_keeps_the_partial_body() {
        let (mut a, b) = tokio::io::duplex(64);
        let mut bodies = Bodies::new(b);
        // Half a body, then a read that times out: nothing may be lost.
        a.write_all(&[0, 0, 0, 5, 1, 2]).await.unwrap();
        let cut = tokio::time::timeout(Duration::from_millis(50), bodies.next()).await;
        assert!(cut.is_err());
        a.write_all(&[3, 4, 5]).await.unwrap();
        write_body(&mut a, &[9]).await.unwrap();
        assert_eq!(bodies.next().await.unwrap(), Some(vec![1, 2, 3, 4, 5]));
        assert_eq!(bodies.next().await.unwrap(), Some(vec![9]));
        drop(a);
        assert_eq!(bodies.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_body_over_the_limit_is_not_written() {
        let (mut a, b) = tokio::io::duplex(64);
        let mut bodies = Bodies::new(b);
        assert!(
            write_body(&mut a, &vec![0; MAX_DESKTOP_MESSAGE + 1])
                .await
                .is_err()
        );
        drop(a);
        assert_eq!(bodies.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_too_large_length_and_a_cut_body_are_errors() {
        let (mut a, b) = tokio::io::duplex(64);
        let mut bodies = Bodies::new(b);
        let len = (MAX_DESKTOP_MESSAGE as u32 + 1).to_be_bytes();
        a.write_all(&len).await.unwrap();
        assert!(bodies.next().await.is_err());

        let (mut a, b) = tokio::io::duplex(64);
        let mut bodies = Bodies::new(b);
        a.write_all(&[0, 0, 0, 3, 1]).await.unwrap();
        drop(a);
        assert!(bodies.next().await.is_err());
    }
}
