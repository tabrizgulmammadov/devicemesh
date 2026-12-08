//! Local persistence shared by the agent and the bot (ADR 0008):
//! atomic JSON state files with a `.bak` fallback, and an append-only
//! JSON-lines journal with a CRC32 per line.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    /// A record that is not the last one is damaged. Data after it would be lost
    /// by a silent repair, so the caller must decide (the bot stops, ADR 0008).
    Corrupt {
        path: PathBuf,
        line: usize,
    },
    Encode(serde_json::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "i/o error: {e}"),
            StoreError::Corrupt { path, line } => {
                write!(f, "{} is damaged at line {line}", path.display())
            }
            StoreError::Encode(e) => write!(f, "encode error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Replace `path` with `bytes` so that a crash leaves either the old or the new
/// content readable: in `path`, or in `path.bak` (see [`load_json`]).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let tmp = with_suffix(path, ".tmp");
    {
        let mut f = create_private(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if path.exists() {
        fs::rename(path, with_suffix(path, ".bak"))?;
    }
    fs::rename(&tmp, path)?;
    sync_dir(path);
    Ok(())
}

#[cfg(unix)]
fn sync_dir(path: &Path) {
    if let Some(dir) = path.parent() {
        // Best effort: some file systems refuse fsync on a directory.
        let _ = File::open(dir).and_then(|d| d.sync_all());
    }
}

#[cfg(not(unix))]
fn sync_dir(_path: &Path) {}

pub fn save_json(path: &Path, value: &impl Serialize) -> Result<(), StoreError> {
    let bytes = serde_json::to_vec_pretty(value).map_err(StoreError::Encode)?;
    write_atomic(path, &bytes)
}

/// Result of loading a state file.
#[derive(Debug, PartialEq, Eq)]
pub enum Loaded<T> {
    /// Neither the file nor its backup exists.
    Missing,
    Primary(T),
    /// The main file was missing or damaged. The previous version was used.
    Backup(T),
    /// Both files exist in some form, and none parses.
    Corrupt,
}

pub fn load_json<T: DeserializeOwned>(path: &Path) -> Result<Loaded<T>, StoreError> {
    let parse = |p: &Path| -> Result<Option<Option<T>>, StoreError> {
        match fs::read(p) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).ok())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    };
    let main = parse(path)?;
    if let Some(Some(v)) = main {
        return Ok(Loaded::Primary(v));
    }
    match (main, parse(&with_suffix(path, ".bak"))?) {
        (_, Some(Some(v))) => Ok(Loaded::Backup(v)),
        (None, None) => Ok(Loaded::Missing),
        _ => Ok(Loaded::Corrupt),
    }
}

/// CRC-32 (IEEE 802.3), bitwise. Journal lines are short, so speed does not matter.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Append-only journal. One record per line: `<crc32 hex> <json>\n`.
pub struct Journal {
    path: PathBuf,
    file: File,
}

impl Journal {
    /// Open the journal and read all records. A damaged last line (a write that
    /// a crash cut off) is removed. A damaged earlier line is an error.
    pub fn open<T: DeserializeOwned>(path: &Path) -> Result<(Self, Vec<T>), StoreError> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let mut records = Vec::new();
        let mut good_len = 0usize;
        let mut rest = &bytes[..];
        let mut line_no = 0usize;
        while !rest.is_empty() {
            line_no += 1;
            let (line, complete) = match rest.iter().position(|&b| b == b'\n') {
                Some(i) => (&rest[..i], true),
                None => (rest, false),
            };
            let consumed = line.len() + usize::from(complete);
            match parse_line(line).filter(|_| complete) {
                Some(rec) => {
                    records.push(rec);
                    good_len += consumed;
                }
                None if consumed == rest.len() => break,
                None => {
                    return Err(StoreError::Corrupt {
                        path: path.to_owned(),
                        line: line_no,
                    });
                }
            }
            rest = &rest[consumed..];
        }
        if good_len < bytes.len() {
            // A separate write handle: Windows refuses set_len on an append-only handle.
            let f = OpenOptions::new().write(true).open(path)?;
            f.set_len(good_len as u64)?;
            f.sync_all()?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok((
            Self {
                path: path.to_owned(),
                file,
            },
            records,
        ))
    }

    /// Append one record and flush it to disk before returning.
    pub fn append(&mut self, record: &impl Serialize) -> Result<(), StoreError> {
        let json = serde_json::to_vec(record).map_err(StoreError::Encode)?;
        let mut line = format!("{:08x} ", crc32(&json)).into_bytes();
        line.extend_from_slice(&json);
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn parse_line<T: DeserializeOwned>(line: &[u8]) -> Option<T> {
    let (crc, json) = (line.get(..8)?, line.get(9..)?);
    let crc = u32::from_str_radix(std::str::from_utf8(crc).ok()?, 16).ok()?;
    if line.get(8) != Some(&b' ') || crc32(json) != crc {
        return None;
    }
    serde_json::from_slice(json).ok()
}

/// Create a file that only the owner account can read (mode 0600 on Unix).
// shortcut: on Windows the file inherits the directory ACL; the installer sets that ACL (ADR 0007), phase 1 step 9.
fn create_private(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)
}
