//! Bodies on a byte stream: a `u32` big-endian length, then that many bytes (ADR 0026, ADR 0027).
//!
//! The desktop connection (viewer and agent) and the helper pipe (agent and helper) use this
//! framing. Each kind of stream has one [`Limit`], checked when a body is read and when one is
//! written, so neither side sends what the other must refuse.

use devicemesh_protocol::MAX_DESKTOP_MESSAGE;
use std::io::{Error, ErrorKind};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Bytes of the length in front of each body.
const HEADER: usize = 4;

/// The largest body a kind of stream may carry, length prefix not counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    max: usize,
    what: &'static str,
}

impl Limit {
    /// The desktop connection between viewer and agent (ADR 0026).
    pub const DESKTOP: Self = Self {
        max: MAX_DESKTOP_MESSAGE,
        what: "desktop message",
    };

    /// The pipe between agent and helper (ADR 0027). The agent passes the helper's screen bodies
    /// on to the viewer unchanged, so the pipe can never allow more than [`Limit::DESKTOP`].
    pub const PIPE: Self = Self {
        max: MAX_DESKTOP_MESSAGE,
        what: "helper message",
    };

    /// The first body of a connection that is not checked yet: a viewer's `Hello` (17 bytes) or a
    /// helper's `Hello` or `Stream` (two names of at most `MAX_NAME` bytes). Anyone may open such
    /// a connection, so its first body must not make the agent hold [`Limit::DESKTOP`] bytes.
    pub const FIRST: Self = Self {
        max: 4096,
        what: "first message",
    };

    /// The largest body, in bytes.
    pub const fn max(self) -> usize {
        self.max
    }

    fn check(self, len: usize) -> std::io::Result<usize> {
        if len > self.max {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!(
                    "{} of {len} bytes is over the limit of {}",
                    self.what, self.max
                ),
            ));
        }
        Ok(len)
    }
}

// The agent forwards pipe bodies to the viewer, and every limit fits the `u32` length.
const _: () = assert!(Limit::PIPE.max <= Limit::DESKTOP.max);
const _: () = assert!(Limit::FIRST.max <= Limit::DESKTOP.max);
const _: () = assert!(Limit::DESKTOP.max <= u32::MAX as usize);

/// Read one body. `None` at a clean end of the stream, before a length; a stream that ends inside
/// a length or a body is an error. Not safe to cancel: use [`Bodies`] inside `tokio::select!`.
pub async fn read_body(
    r: &mut (impl AsyncRead + Unpin),
    limit: Limit,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; HEADER];
    let mut got = 0;
    while got < HEADER {
        let n = r.read(&mut len[got..]).await?;
        if n == 0 {
            return if got == 0 {
                Ok(None)
            } else {
                Err(ErrorKind::UnexpectedEof.into())
            };
        }
        got += n;
    }
    let len = limit.check(u32::from_be_bytes(len) as usize)?;
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

/// Write one body with its length in front, then flush.
pub async fn write_body(
    w: &mut (impl AsyncWrite + Unpin),
    body: &[u8],
    limit: Limit,
) -> std::io::Result<()> {
    // `check` keeps the length within `u32` (the asserts above).
    let len = limit.check(body.len())? as u32;
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await
}

/// Reads bodies like [`read_body`], but keeps the bytes read so far in its own buffer. So it is
/// safe in `tokio::select!`: a cancelled read loses nothing.
pub struct Bodies<R> {
    r: R,
    buf: Vec<u8>,
    limit: Limit,
}

impl<R: AsyncRead + Unpin> Bodies<R> {
    pub fn new(r: R, limit: Limit) -> Self {
        Self {
            r,
            buf: Vec::new(),
            limit,
        }
    }

    /// The next body. `None` at a clean end of the stream.
    pub async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut want = HEADER;
            if let Some(len) = self.buf.get(..HEADER) {
                let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
                want = HEADER + self.limit.check(len)?;
                if self.buf.len() >= want {
                    let body = self.buf[HEADER..want].to_vec();
                    self.buf.drain(..want);
                    return Ok(Some(body));
                }
            }
            self.buf.reserve(want - self.buf.len());
            if self.r.read_buf(&mut self.buf).await? == 0 {
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(ErrorKind::UnexpectedEof.into())
                };
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::duplex;

    /// The bytes on the wire for one body.
    fn wire(body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        out.extend(body);
        out
    }

    #[tokio::test]
    async fn the_wire_format_is_a_big_endian_length_then_the_body() {
        let mut out = Vec::new();
        write_body(&mut out, &[7, 8, 9], Limit::DESKTOP)
            .await
            .unwrap();
        write_body(&mut out, &[], Limit::DESKTOP).await.unwrap();
        assert_eq!(out, [0, 0, 0, 3, 7, 8, 9, 0, 0, 0, 0]);
    }

    #[tokio::test]
    async fn both_readers_return_each_body_and_none_at_the_end() {
        let mut bytes = wire(&[1, 2, 3]);
        bytes.extend(wire(&[]));
        bytes.extend(wire(&[4]));

        let mut r = &bytes[..];
        assert_eq!(
            read_body(&mut r, Limit::DESKTOP).await.unwrap(),
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            read_body(&mut r, Limit::DESKTOP).await.unwrap(),
            Some(vec![])
        );
        assert_eq!(
            read_body(&mut r, Limit::DESKTOP).await.unwrap(),
            Some(vec![4])
        );
        assert_eq!(read_body(&mut r, Limit::DESKTOP).await.unwrap(), None);

        let mut bodies = Bodies::new(&bytes[..], Limit::DESKTOP);
        assert_eq!(bodies.next().await.unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(bodies.next().await.unwrap(), Some(vec![]));
        assert_eq!(bodies.next().await.unwrap(), Some(vec![4]));
        assert_eq!(bodies.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_stream_cut_inside_a_length_or_a_body_is_an_error() {
        for cut in [&[0u8, 0][..], &[0, 0, 0, 3, 1][..]] {
            let mut r = cut;
            let e = read_body(&mut r, Limit::DESKTOP).await.unwrap_err();
            assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
            let e = Bodies::new(cut, Limit::DESKTOP).next().await.unwrap_err();
            assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
        }
    }

    #[tokio::test]
    async fn a_length_over_the_limit_is_refused_before_the_body_comes() {
        for limit in [Limit::DESKTOP, Limit::PIPE, Limit::FIRST] {
            let over = u32::try_from(limit.max() + 1).unwrap().to_be_bytes();
            // Only the length: the reader must not wait for (or allocate) the body.
            let mut r = &over[..];
            let e = read_body(&mut r, limit).await.unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidData);
            let e = Bodies::new(&over[..], limit).next().await.unwrap_err();
            assert_eq!(e.kind(), ErrorKind::InvalidData);

            let at = wire(&vec![5; limit.max()]);
            let mut r = &at[..];
            assert_eq!(
                read_body(&mut r, limit).await.unwrap().unwrap().len(),
                limit.max()
            );
        }
        let huge = u32::MAX.to_be_bytes();
        assert!(read_body(&mut &huge[..], Limit::DESKTOP).await.is_err());
    }

    #[tokio::test]
    async fn a_body_over_the_limit_is_not_written() {
        let mut out = Vec::new();
        let big = vec![0; Limit::FIRST.max() + 1];
        let e = write_body(&mut out, &big, Limit::FIRST).await.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
        assert!(out.is_empty(), "nothing goes on the wire");
        write_body(&mut out, &big, Limit::DESKTOP).await.unwrap();
        assert_eq!(out.len(), 4 + big.len());
    }

    #[tokio::test]
    async fn a_cancelled_read_keeps_the_partial_body() {
        let (mut a, b) = duplex(64);
        let mut bodies = Bodies::new(b, Limit::PIPE);
        // Half a body, then a read that times out: nothing may be lost.
        a.write_all(&[0, 0, 0, 5, 1, 2]).await.unwrap();
        let cut = tokio::time::timeout(Duration::from_millis(50), bodies.next()).await;
        assert!(cut.is_err());
        a.write_all(&[3, 4, 5]).await.unwrap();
        write_body(&mut a, &[9], Limit::PIPE).await.unwrap();
        assert_eq!(bodies.next().await.unwrap(), Some(vec![1, 2, 3, 4, 5]));
        assert_eq!(bodies.next().await.unwrap(), Some(vec![9]));
        drop(a);
        assert_eq!(bodies.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_length_that_comes_in_pieces_is_put_together() {
        let (mut a, mut b) = duplex(64);
        let reader = tokio::spawn(async move { read_body(&mut b, Limit::DESKTOP).await });
        for byte in [0u8, 0, 0, 2, 6, 7] {
            a.write_all(&[byte]).await.unwrap();
            tokio::task::yield_now().await;
        }
        assert_eq!(reader.await.unwrap().unwrap(), Some(vec![6, 7]));
    }
}
