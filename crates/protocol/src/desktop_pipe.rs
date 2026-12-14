//! Messages on the local pipe between the agent and the desktop helper (ADR 0027).
//!
//! Each helper keeps one control connection to the agent: it sends [`FromHelper::Hello`] first,
//! then [`FromHelper::Monitors`] whenever its monitors change. To stream, the agent sends
//! [`ToHelper::Open`] on the control connection. The helper opens a second connection, sends
//! [`FromHelper::Stream`] with the same nonce, and gets [`ToHelper::Start`]. On that stream the
//! helper sends [`crate::ToViewer`] bodies (`Screen`, `Frame`, `End`), and the agent sends input
//! bodies in the [`crate::ToAgent`] encoding and [`ToHelper::Monitor`]. Closing the stream
//! connection ends the stream; the control connection stays.
//!
//! Bodies use the same framing as the desktop connection: a `u32` big-endian length, at most
//! [`crate::MAX_DESKTOP_MESSAGE`]. Tags do not overlap the desktop tags.

use crate::Error;
use crate::desktop::{
    DesktopMode, Monitor, Reader, SessionKind, kind_byte, kind_from, malformed, put_monitors,
    put_name,
};
use uuid::Uuid;

/// Helper to agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromHelper {
    /// First body on the control connection. These are the helper's claims; the agent checks
    /// them against the OS before it trusts the connection.
    Hello {
        /// The OS name of the session: the Windows session id or the logind session id.
        os_session: String,
        kind: SessionKind,
        user: String,
    },
    /// The session's monitors, sent after `Hello` and again when they change.
    Monitors(Vec<Monitor>),
    /// First body on a stream connection, answering [`ToHelper::Open`].
    Stream { nonce: u64 },
}

/// Agent to helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToHelper {
    /// On the control connection: open a stream connection with this nonce.
    Open { nonce: u64 },
    /// First body on a stream connection.
    Start {
        session_id: Uuid,
        mode: DesktopMode,
        monitor: u32,
    },
    /// On a stream connection: show another monitor.
    Monitor { id: u32 },
}

const T_HELPER_HELLO: u8 = 0x30;
const T_MONITORS: u8 = 0x31;
const T_STREAM: u8 = 0x32;
const T_OPEN: u8 = 0x40;
const T_START: u8 = 0x41;
const T_MONITOR: u8 = 0x42;

impl FromHelper {
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        match self {
            FromHelper::Hello {
                os_session,
                kind,
                user,
            } => {
                out.push(T_HELPER_HELLO);
                put_name(&mut out, os_session)?;
                out.push(kind_byte(*kind));
                put_name(&mut out, user)?;
            }
            FromHelper::Monitors(monitors) => {
                out.push(T_MONITORS);
                put_monitors(&mut out, monitors)?;
            }
            FromHelper::Stream { nonce } => {
                out.push(T_STREAM);
                out.extend(nonce.to_be_bytes());
            }
        }
        Ok(out)
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(body)?;
        let msg = match r.u8()? {
            T_HELPER_HELLO => FromHelper::Hello {
                os_session: r.name()?,
                kind: kind_from(r.u8()?)?,
                user: r.name()?,
            },
            T_MONITORS => FromHelper::Monitors(r.monitors()?),
            T_STREAM => FromHelper::Stream { nonce: r.u64()? },
            _ => return Err(malformed("helper message tag")),
        };
        r.finish()?;
        Ok(msg)
    }
}

impl ToHelper {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match *self {
            ToHelper::Open { nonce } => {
                out.push(T_OPEN);
                out.extend(nonce.to_be_bytes());
            }
            ToHelper::Start {
                session_id,
                mode,
                monitor,
            } => {
                out.push(T_START);
                out.extend(session_id.as_bytes());
                out.push(u8::from(mode.allows_input()));
                out.extend(monitor.to_be_bytes());
            }
            ToHelper::Monitor { id } => {
                out.push(T_MONITOR);
                out.extend(id.to_be_bytes());
            }
        }
        out
    }

    pub fn decode(body: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(body)?;
        let msg = match r.u8()? {
            T_OPEN => ToHelper::Open { nonce: r.u64()? },
            T_START => {
                let mut id = [0u8; 16];
                id.copy_from_slice(r.bytes(16)?);
                ToHelper::Start {
                    session_id: Uuid::from_bytes(id),
                    mode: if r.bool()? {
                        DesktopMode::Control
                    } else {
                        DesktopMode::View
                    },
                    monitor: r.u32()?,
                }
            }
            T_MONITOR => ToHelper::Monitor { id: r.u32()? },
            _ => return Err(malformed("helper message tag")),
        };
        r.finish()?;
        Ok(msg)
    }
}
