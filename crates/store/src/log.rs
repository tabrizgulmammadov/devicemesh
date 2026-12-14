//! Log lines of both programs (ADR 0016). They go to stderr, or in Windows service mode, where
//! stderr is lost, to a file that is moved to `<name>.1` before it grows past a size cap.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

/// Size cap of the service log. With the one old file, the log uses at most twice this.
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;

struct Sink {
    path: PathBuf,
    file: Option<File>,
    len: u64,
    max: u64,
}

static SINK: Mutex<Option<Sink>> = Mutex::new(None);

/// Send all later log lines to `path` (appended), each with a millisecond Unix time in front.
pub fn to_file(path: PathBuf, max: u64) -> std::io::Result<()> {
    let file = open(&path, false)?;
    let len = file.metadata()?.len();
    *SINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(Sink {
        path,
        file: Some(file),
        len,
        max,
    });
    Ok(())
}

/// Write one line. Use `log_line!`.
pub fn write(args: std::fmt::Arguments<'_>) {
    let mut sink = SINK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(s) = sink.as_mut() else {
        eprintln!("{args}");
        return;
    };
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let line = format!("{ms} {args}\n");
    let size = line.len() as u64;
    if s.len > 0 && s.len + size > s.max {
        rotate(s);
    }
    if let Some(f) = s.file.as_mut()
        && f.write_all(line.as_bytes()).is_ok()
    {
        s.len += size;
    }
}

/// Close the file first: Windows cannot rename an open file. If the move fails, start the file empty.
fn rotate(s: &mut Sink) {
    s.file = None;
    let mut old = s.path.clone().into_os_string();
    old.push(".1");
    let moved = std::fs::rename(&s.path, old).is_ok();
    s.file = open(&s.path, !moved).ok();
    s.len = 0;
}

fn open(path: &Path, truncate: bool) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true);
    if truncate {
        opts.write(true).truncate(true);
    } else {
        opts.append(true);
    }
    crate::make_private(opts.open(path)?)
}

/// `eprintln!` that follows `log::to_file`.
#[macro_export]
macro_rules! log_line {
    ($($arg:tt)*) => {
        $crate::log::write(format_args!($($arg)*))
    };
}
