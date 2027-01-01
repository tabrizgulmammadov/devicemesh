//! Messages on the local pipe between the agent and the desktop helper (ADR 0027).
//!
//! Each helper keeps one control connection to the agent: it sends [`FromHelper::Hello`] first,
//! then [`FromHelper::Monitors`] whenever its monitors change. To stream, the agent sends
//! [`ToHelper::Open`] on the control connection. The helper opens a second connection, sends
//! [`FromHelper::Stream`] with the same nonce, and gets [`ToHelper::Consent`], then
//! [`ToHelper::Start`]. On that stream the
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
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Whether the person at the device is asked before a session (ADR 0026, Decision 6). It is the
/// device's own setting, `remote_desktop_consent` in the agent's `config.toml`; nothing remote
/// changes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consent {
    /// Ask each time: a dialog with Allow and Deny, Deny after 30 seconds. The default.
    #[default]
    Ask,
    /// Allow the owner without a dialog ("unattended"). The indicator still shows.
    Allow,
}

impl Consent {
    pub fn is_ask(&self) -> bool {
        *self == Consent::Ask
    }
}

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
    /// On the control connection after `Hello`: what this helper can do beyond tiles. `video`:
    /// it encodes H.264 when the viewer asks (ADR 0034). An older helper never sends it.
    Features { video: bool },
    /// On the control connection: this helper saves files ([`ToHelper::Receive`]). An older
    /// agent skips it; a helper in a sign-in session never sends it.
    Files,
    /// On a file stream, after [`ToHelper::File`]: the helper can write the file; send the bytes.
    Ready,
    /// On a file stream, after [`ToHelper::FileEnd`] `ok`: the file's name in the folder.
    Saved { name: String },
    /// On a file stream: the helper did not save the file, and why. It may come at any time.
    NotSaved { reason: String },
    /// On a file stream, after [`ToHelper::List`]: the newest files, at most
    /// [`crate::MAX_LISTING`].
    Listing(Vec<crate::FileEntry>),
    /// On a file stream, after [`ToHelper::Get`]: the file is open; `size` bytes follow in data
    /// bodies. [`FromHelper::NotSaved`] may still come instead of the rest.
    Sending { size: u64 },
    /// On a file stream, after a [`ToHelper::List`] that named a page: at most
    /// [`crate::MAX_LISTING`] files of that page, and how many files the folder has. An older
    /// agent never asks for a page, so it never gets this.
    Page {
        total: u32,
        files: Vec<crate::FileEntry>,
    },
    /// On the control connection: this helper types text and reads the clipboard
    /// ([`crate::ToAgent::Type`], [`crate::ToAgent::ReadClipboard`]) and answers with
    /// [`crate::ToViewer::Text`]. An older agent skips it; to a helper that never sent it the
    /// agent passes neither request, as an older helper ends the stream on them.
    Text,
}

/// Agent to helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToHelper {
    /// On the control connection: open a stream connection with this nonce.
    Open { nonce: u64 },
    /// First body on a stream connection: the device's consent setting for this stream. A helper
    /// that gets `Start` first is newer than the agent and refuses the stream.
    Consent(Consent),
    /// Second body on a stream connection.
    Start {
        session_id: Uuid,
        mode: DesktopMode,
        monitor: u32,
    },
    /// On a stream connection: show another monitor.
    Monitor { id: u32 },
    /// On the control connection: open a file stream with this nonce. Sent only to a helper
    /// that sent [`FromHelper::Files`]: an older helper ends the control connection on it.
    Receive { nonce: u64 },
    /// On a file stream, after [`ToHelper::Consent`]: the file that comes, and the folder it goes
    /// to. Data bodies ([`encode_file_data`]) follow once the helper sent [`FromHelper::Ready`].
    /// Downloads has the older form, without the folder byte; a helper before 1.10.0 refuses
    /// another folder.
    File {
        name: crate::FileName,
        size: u64,
        folder: crate::Folder,
    },
    /// Last body on a file stream: `ok` keeps the file, otherwise the helper deletes it.
    FileEnd { ok: bool },
    /// On a file stream, after [`ToHelper::Consent`]: list a folder of the user. `None` is the
    /// older form: the newest files of Downloads, answered with [`FromHelper::Listing`]. A page is
    /// answered with [`FromHelper::Page`]; an older helper refuses it.
    List { at: Option<crate::FolderPage> },
    /// On a file stream, after [`ToHelper::Consent`]: send this file from that folder. Downloads
    /// has the older form, without the folder byte; an older helper refuses another folder.
    Get {
        name: crate::FileName,
        folder: crate::Folder,
    },
}

const T_HELPER_HELLO: u8 = 0x30;
const T_MONITORS: u8 = 0x31;
const T_STREAM: u8 = 0x32;
const T_FEATURES: u8 = 0x33;
const T_FILES: u8 = 0x34;
const T_SAVED: u8 = 0x35;
const T_NOT_SAVED: u8 = 0x36;
const T_READY: u8 = 0x37;
const T_LISTING: u8 = 0x38;
const T_SENDING: u8 = 0x39;
const T_PAGE: u8 = 0x3A;
const T_TEXT: u8 = 0x3B;
const T_OPEN: u8 = 0x40;
const T_START: u8 = 0x41;
const T_MONITOR: u8 = 0x42;
const T_CONSENT: u8 = 0x43;
const T_RECEIVE: u8 = 0x44;
const T_FILE: u8 = 0x45;
const T_FILE_DATA: u8 = 0x46;
const T_FILE_END: u8 = 0x47;
const T_LIST: u8 = 0x48;
const T_GET: u8 = 0x49;

/// Bytes of a file in one data body.
pub const FILE_CHUNK: usize = 64 * 1024;
/// A `NotSaved` reason is cut to this before it is sent.
pub const MAX_REASON: usize = 200;

/// One data body of a file stream: at most [`FILE_CHUNK`] bytes.
pub fn encode_file_data(bytes: &[u8]) -> Result<Vec<u8>, Error> {
    if bytes.len() > FILE_CHUNK {
        return Err(Error::TooLarge);
    }
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.push(T_FILE_DATA);
    out.extend(bytes);
    Ok(out)
}

/// The bytes of a data body, or an error for any other body.
pub fn decode_file_data(body: &[u8]) -> Result<&[u8], Error> {
    match body.split_first() {
        Some((&T_FILE_DATA, rest)) if rest.len() <= FILE_CHUNK => Ok(rest),
        Some((&T_FILE_DATA, _)) => Err(Error::TooLarge),
        _ => Err(malformed("file data tag")),
    }
}

/// `text` cut to [`MAX_REASON`] bytes on a character boundary.
pub fn short_reason(text: &str) -> String {
    let mut end = text.len().min(MAX_REASON);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn folder_from(b: u8) -> Result<crate::Folder, Error> {
    crate::Folder::from_byte(b).ok_or_else(|| malformed("folder"))
}

fn put_files(out: &mut Vec<u8>, files: &[crate::FileEntry]) -> Result<(), Error> {
    if files.len() > crate::MAX_LISTING {
        return Err(Error::TooLarge);
    }
    out.push(files.len() as u8);
    for f in files {
        put_name(out, &f.name)?;
        out.extend(f.size.to_be_bytes());
        out.extend(f.modified.to_be_bytes());
    }
    Ok(())
}

fn read_files(r: &mut Reader<'_>) -> Result<Vec<crate::FileEntry>, Error> {
    let n = usize::from(r.u8()?);
    if n > crate::MAX_LISTING {
        return Err(malformed("listing"));
    }
    let mut files = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.name()?;
        // Only names that a `Get` can carry back.
        crate::FileName::new(&name)?;
        files.push(crate::FileEntry {
            name,
            size: r.u64()?,
            modified: r.u64()?,
        });
    }
    Ok(files)
}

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
            FromHelper::Features { video } => {
                out.push(T_FEATURES);
                out.push(u8::from(*video));
            }
            FromHelper::Files => out.push(T_FILES),
            FromHelper::Text => out.push(T_TEXT),
            FromHelper::Ready => out.push(T_READY),
            FromHelper::Saved { name } => {
                out.push(T_SAVED);
                put_name(&mut out, name)?;
            }
            FromHelper::NotSaved { reason } => {
                out.push(T_NOT_SAVED);
                put_name(&mut out, &short_reason(reason))?;
            }
            FromHelper::Listing(files) => {
                out.push(T_LISTING);
                put_files(&mut out, files)?;
            }
            FromHelper::Sending { size } => {
                out.push(T_SENDING);
                out.extend(size.to_be_bytes());
            }
            FromHelper::Page { total, files } => {
                out.push(T_PAGE);
                out.extend(total.to_be_bytes());
                put_files(&mut out, files)?;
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
            T_FEATURES => FromHelper::Features { video: r.bool()? },
            T_FILES => FromHelper::Files,
            T_TEXT => FromHelper::Text,
            T_READY => FromHelper::Ready,
            T_SAVED => FromHelper::Saved { name: r.name()? },
            T_NOT_SAVED => FromHelper::NotSaved { reason: r.name()? },
            T_LISTING => FromHelper::Listing(read_files(&mut r)?),
            T_SENDING => FromHelper::Sending { size: r.u64()? },
            T_PAGE => FromHelper::Page {
                total: r.u32()?,
                files: read_files(&mut r)?,
            },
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
            ToHelper::Consent(consent) => {
                out.push(T_CONSENT);
                out.push(match consent {
                    Consent::Ask => 0,
                    Consent::Allow => 1,
                });
            }
            ToHelper::Receive { nonce } => {
                out.push(T_RECEIVE);
                out.extend(nonce.to_be_bytes());
            }
            ToHelper::File { name, size, folder } => {
                out.push(T_FILE);
                // A file name is at most MAX_FILE_NAME (128) bytes, under MAX_NAME.
                let name = name.as_str();
                out.extend((name.len() as u16).to_be_bytes());
                out.extend(name.as_bytes());
                out.extend(size.to_be_bytes());
                if !folder.is_downloads() {
                    out.push(folder.byte());
                }
            }
            ToHelper::FileEnd { ok } => {
                out.push(T_FILE_END);
                out.push(u8::from(ok));
            }
            ToHelper::List { at } => {
                out.push(T_LIST);
                if let Some(at) = at {
                    out.push(at.folder.byte());
                    out.extend(at.page.to_be_bytes());
                }
            }
            ToHelper::Get { name, folder } => {
                out.push(T_GET);
                let name = name.as_str();
                out.extend((name.len() as u16).to_be_bytes());
                out.extend(name.as_bytes());
                if !folder.is_downloads() {
                    out.push(folder.byte());
                }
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
            T_CONSENT => ToHelper::Consent(match r.u8()? {
                0 => Consent::Ask,
                1 => Consent::Allow,
                _ => return Err(malformed("consent setting")),
            }),
            T_RECEIVE => ToHelper::Receive { nonce: r.u64()? },
            T_FILE => {
                let name = crate::FileName::new(&r.name()?)?;
                let size = r.u64()?;
                let folder = if r.at_end() {
                    crate::Folder::Downloads
                } else {
                    folder_from(r.u8()?)?
                };
                ToHelper::File { name, size, folder }
            }
            T_FILE_END => ToHelper::FileEnd { ok: r.bool()? },
            T_LIST if r.at_end() => ToHelper::List { at: None },
            T_LIST => {
                let folder = folder_from(r.u8()?)?;
                let at = crate::FolderPage::new(folder, r.u16()?)?;
                ToHelper::List { at: Some(at) }
            }
            T_GET => {
                let name = crate::FileName::new(&r.name()?)?;
                let folder = if r.at_end() {
                    crate::Folder::Downloads
                } else {
                    folder_from(r.u8()?)?
                };
                ToHelper::Get { name, folder }
            }
            _ => return Err(malformed("helper message tag")),
        };
        r.finish()?;
        Ok(msg)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn file_messages_round_trip() {
        for m in [
            FromHelper::Files,
            FromHelper::Ready,
            FromHelper::Saved {
                name: "a (1).txt".into(),
            },
            FromHelper::NotSaved {
                reason: "no space".into(),
            },
        ] {
            assert_eq!(FromHelper::decode(&m.encode().unwrap()).unwrap(), m);
        }
        let name = crate::FileName::new("Hesabat.pdf").unwrap();
        for m in [
            ToHelper::Receive { nonce: 9 },
            ToHelper::File {
                name,
                size: 12345,
                folder: crate::Folder::Downloads,
            },
            ToHelper::File {
                name,
                size: 12345,
                folder: crate::Folder::Pictures,
            },
            ToHelper::FileEnd { ok: true },
            ToHelper::FileEnd { ok: false },
        ] {
            assert_eq!(ToHelper::decode(&m.encode()).unwrap(), m);
        }
        let listing = FromHelper::Listing(vec![crate::FileEntry {
            name: "IMG_5702.jpeg".into(),
            size: 2_345_678,
            modified: 1_798_000_000,
        }]);
        assert_eq!(
            FromHelper::decode(&listing.encode().unwrap()).unwrap(),
            listing
        );
        let sending = FromHelper::Sending { size: 7 };
        assert_eq!(
            FromHelper::decode(&sending.encode().unwrap()).unwrap(),
            sending
        );
        let get = ToHelper::Get {
            name: crate::FileName::new("a.txt").unwrap(),
            folder: crate::Folder::Downloads,
        };
        for m in [ToHelper::List { at: None }, get] {
            assert_eq!(ToHelper::decode(&m.encode()).unwrap(), m);
        }
        // A listing with a name that a Get could not carry back does not decode.
        let bad = FromHelper::Listing(vec![crate::FileEntry {
            name: "a/b".into(),
            size: 1,
            modified: 0,
        }]);
        assert!(FromHelper::decode(&bad.encode().unwrap()).is_err());
        // An older `Features` still decodes the same.
        let f = FromHelper::Features { video: true };
        assert_eq!(FromHelper::decode(&f.encode().unwrap()).unwrap(), f);
        // Text: one byte that an older agent skips as an unknown tag.
        assert_eq!(FromHelper::Text.encode().unwrap(), vec![T_TEXT]);
        assert_eq!(
            FromHelper::decode(&FromHelper::Text.encode().unwrap()).unwrap(),
            FromHelper::Text
        );
    }

    #[test]
    fn a_file_for_downloads_keeps_the_older_form_and_another_folder_adds_one_byte() {
        use crate::{FileName, Folder};
        let name = FileName::new("a.txt").unwrap();
        // What an agent before 1.10.0 sends, byte for byte.
        let mut old = vec![T_FILE];
        old.extend(5u16.to_be_bytes());
        old.extend(b"a.txt");
        old.extend(7u64.to_be_bytes());
        let downloads = ToHelper::File {
            name,
            size: 7,
            folder: Folder::Downloads,
        };
        assert_eq!(downloads.encode(), old);
        assert_eq!(ToHelper::decode(&old).unwrap(), downloads);
        for folder in Folder::ALL {
            let m = ToHelper::File {
                name,
                size: 7,
                folder,
            };
            assert_eq!(ToHelper::decode(&m.encode()).unwrap(), m);
        }
        let mut bad = old.clone();
        bad.push(4);
        assert!(ToHelper::decode(&bad).is_err(), "no such folder");
        let mut long = old;
        long.extend([1, 1]);
        assert!(ToHelper::decode(&long).is_err());
    }

    #[test]
    fn folders_and_pages_keep_the_older_forms_for_downloads() {
        use crate::{FileEntry, FileName, Folder, FolderPage};
        // What an agent before 1.9.0 sends, byte for byte.
        assert_eq!(ToHelper::List { at: None }.encode(), vec![T_LIST]);
        let name = FileName::new("a.txt").unwrap();
        let get = ToHelper::Get {
            name,
            folder: Folder::Downloads,
        };
        let mut old = vec![T_GET];
        old.extend(5u16.to_be_bytes());
        old.extend(b"a.txt");
        assert_eq!(get.encode(), old);
        assert_eq!(ToHelper::decode(&old).unwrap(), get);
        for folder in Folder::ALL {
            for page in [0, 1, crate::MAX_PAGE] {
                let at = FolderPage::new(folder, page).unwrap();
                let m = ToHelper::List { at: Some(at) };
                assert_eq!(ToHelper::decode(&m.encode()).unwrap(), m);
            }
            let m = ToHelper::Get { name, folder };
            assert_eq!(ToHelper::decode(&m.encode()).unwrap(), m);
        }
        // An unknown folder or a page past the last one does not decode.
        assert!(ToHelper::decode(&[T_LIST, 4, 0, 0]).is_err());
        assert!(ToHelper::decode(&[T_LIST, 1, 0, 100]).is_err());
        assert!(ToHelper::decode(&[T_LIST, 1, 0]).is_err());
        let mut bad = old.clone();
        bad.push(9);
        assert!(ToHelper::decode(&bad).is_err());
        let mut long = old;
        long.extend([1, 1]);
        assert!(ToHelper::decode(&long).is_err());
        let page = FromHelper::Page {
            total: 1234,
            files: vec![FileEntry {
                name: "IMG_1.jpeg".into(),
                size: 9,
                modified: 1,
            }],
        };
        assert_eq!(FromHelper::decode(&page.encode().unwrap()).unwrap(), page);
        let too_many = FromHelper::Page {
            total: 99,
            files: vec![
                FileEntry {
                    name: "a".into(),
                    size: 1,
                    modified: 1,
                };
                crate::MAX_LISTING + 1
            ],
        };
        assert!(too_many.encode().is_err());
    }

    #[test]
    fn a_file_message_with_a_bad_name_does_not_decode() {
        let mut body = vec![T_FILE];
        body.extend(5u16.to_be_bytes());
        body.extend(b"../ab");
        body.extend(1u64.to_be_bytes());
        assert!(ToHelper::decode(&body).is_err());
    }

    #[test]
    fn data_bodies_hold_at_most_one_chunk() {
        let body = encode_file_data(b"abc").unwrap();
        assert_eq!(decode_file_data(&body).unwrap(), b"abc");
        assert!(encode_file_data(&vec![0; FILE_CHUNK + 1]).is_err());
        assert!(encode_file_data(&vec![0; FILE_CHUNK]).is_ok());
        let mut big = vec![T_FILE_DATA];
        big.extend(vec![0; FILE_CHUNK + 1]);
        assert!(decode_file_data(&big).is_err());
        assert!(decode_file_data(&ToHelper::FileEnd { ok: true }.encode()).is_err());
        assert!(decode_file_data(&[]).is_err());
    }

    #[test]
    fn a_long_reason_is_cut_on_a_character_boundary() {
        let reason = "я".repeat(300);
        let body = FromHelper::NotSaved { reason }.encode().unwrap();
        let FromHelper::NotSaved { reason } = FromHelper::decode(&body).unwrap() else {
            panic!("not NotSaved");
        };
        assert!(reason.len() <= MAX_REASON);
        assert!(reason.chars().all(|c| c == 'я'));
    }
}
