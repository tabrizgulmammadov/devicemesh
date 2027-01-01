//! A file that the owner sends to a device (`file_put`): its name, size and SHA-256.
//!
//! The bot sends the command, then the bytes on a QUIC stream of the same connection; the agent
//! hands them to the desktop helper of the signed-in user, which saves them in Downloads. The name
//! is checked here, on both sides: it becomes a file name on the device.

use crate::{Error, b64};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The largest file: 500 MiB.
pub const MAX_FILE_BYTES: u64 = 500 * 1024 * 1024;
/// The longest file name, in bytes of UTF-8.
pub const MAX_FILE_NAME: usize = 128;
/// [`FileName::sanitize`] cuts to this, so a `_` in front of a reserved name still fits.
const SANITIZE_CUT: usize = 120;

/// Characters that Windows, macOS or Linux refuse in a name, or that split a path.
const FORBIDDEN: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

/// Control characters, and characters that show nothing or turn the text around, so a name
/// cannot look like another one ("invoice\u{202E}txt.exe" shows as "invoiceexe.txt").
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{1f}'
        | '\u{7f}'..='\u{9f}'
        | '\u{ad}'
        | '\u{61c}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}'
        | '\u{feff}')
}

fn bad_char(c: char) -> bool {
    FORBIDDEN.contains(&c) || hidden(c)
}

/// Windows refuses these as a name, with any extension: `CON`, `con.txt`, `CON .txt`.
fn reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let Some(rest) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    else {
        return false;
    };
    let mut chars = rest.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

/// A checked file name: one path component that every OS takes. Stored inline, so
/// [`crate::Op`] stays `Copy`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FileName {
    len: u8,
    bytes: [u8; MAX_FILE_NAME],
}

impl FileName {
    /// The strict check, for a name that came from the network.
    pub fn new(text: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::Malformed(format!("file name: {why}"));
        if text.is_empty() {
            return Err(bad("empty"));
        }
        if text.len() > MAX_FILE_NAME {
            return Err(bad("too long"));
        }
        if text.chars().any(bad_char) {
            return Err(bad("a character that a file name may not have"));
        }
        if text.starts_with('.') {
            return Err(bad("starts with a dot"));
        }
        if text.ends_with('.') || text.ends_with(' ') {
            return Err(bad("ends with a dot or a space"));
        }
        if reserved(text) {
            return Err(bad("a name that Windows keeps for devices"));
        }
        let mut bytes = [0u8; MAX_FILE_NAME];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Ok(Self {
            len: text.len() as u8,
            bytes,
        })
    }

    /// A name that passes [`FileName::new`], made from whatever name the sender's file had.
    pub fn sanitize(text: &str) -> Self {
        let last = text.rsplit(['/', '\\']).next().unwrap_or_default();
        let replaced: String = last
            .chars()
            .map(|c| if bad_char(c) { '_' } else { c })
            .collect();
        let mut cut = replaced.as_str();
        if cut.len() > SANITIZE_CUT {
            let mut end = SANITIZE_CUT;
            while !cut.is_char_boundary(end) {
                end -= 1;
            }
            cut = &cut[..end];
        }
        let trimmed = cut.trim_start_matches('.').trim_end_matches(['.', ' ']);
        let name = if trimmed.is_empty() {
            "file".to_owned()
        } else if reserved(trimmed) {
            format!("_{trimmed}")
        } else {
            trimmed.to_owned()
        };
        // Every step above keeps to the rules of `new`; "file" is the last resort.
        Self::new(&name).unwrap_or_else(|_| {
            Self::new("file").unwrap_or(Self {
                len: 0,
                bytes: [0; MAX_FILE_NAME],
            })
        })
    }

    pub fn as_str(&self) -> &str {
        // Only `new` fills the bytes, and it takes a `&str`.
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or_default()
    }
}

impl std::fmt::Debug for FileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl std::fmt::Display for FileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for FileName {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for FileName {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        FileName::new(&text).map_err(serde::de::Error::custom)
    }
}

/// A SHA-256 digest; as text, base64url without padding.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sha256Text(pub [u8; 32]);

impl std::fmt::Debug for Sha256Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&b64::encode(&self.0))
    }
}

impl Serialize for Sha256Text {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&b64::encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Sha256Text {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        b64::decode_array::<32>(&text)
            .map(Sha256Text)
            .map_err(serde::de::Error::custom)
    }
}

/// A file that the bot gets from a device (`file_get`): the same as [`MAX_FILE_BYTES`]. The bot
/// sends at most 50 MB of it to the chat (a Telegram limit); the Mini App downloads the rest.
pub const MAX_GET_BYTES: u64 = MAX_FILE_BYTES;
/// Files in one listing (`file_list`, or one page of `file_list_in`), the newest first.
pub const MAX_LISTING: usize = 40;

/// A folder of the signed-in user that the bot may list and copy files from. A fixed set: the bot
/// names one of these, never a path, and the device's desktop helper finds the real folder (the
/// Windows known folder, `~/Documents` on macOS, the XDG user folder on Linux). Files that the
/// owner sends go to Downloads unless the owner picked another of these (agents from 1.10.0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Folder {
    #[default]
    Downloads,
    Desktop,
    Documents,
    Pictures,
}

impl Folder {
    pub const ALL: [Folder; 4] = [
        Folder::Downloads,
        Folder::Desktop,
        Folder::Documents,
        Folder::Pictures,
    ];

    pub fn is_downloads(&self) -> bool {
        *self == Folder::Downloads
    }

    /// The English name, as the folder is called on the device: `Documents`.
    pub fn title(self) -> &'static str {
        match self {
            Folder::Downloads => "Downloads",
            Folder::Desktop => "Desktop",
            Folder::Documents => "Documents",
            Folder::Pictures => "Pictures",
        }
    }

    /// The wire name: `documents`.
    pub fn code(self) -> &'static str {
        match self {
            Folder::Downloads => "downloads",
            Folder::Desktop => "desktop",
            Folder::Documents => "documents",
            Folder::Pictures => "pictures",
        }
    }

    /// The wire name or the English name, in any case. Anything else is None.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|f| f.code().eq_ignore_ascii_case(text))
    }

    /// One byte on the helper pipe.
    pub(crate) fn byte(self) -> u8 {
        match self {
            Folder::Downloads => 0,
            Folder::Desktop => 1,
            Folder::Documents => 2,
            Folder::Pictures => 3,
        }
    }

    pub(crate) fn from_byte(b: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.byte() == b)
    }
}

/// The last page of a listing that the bot asks for: [`MAX_LISTING`] files a page, the newest
/// first, so 100 pages reach the 4000 newest files of a folder.
pub const MAX_PAGE: u16 = 99;

/// What `file_list_in` lists: one page of one folder. Page 0 holds the newest files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FolderPage {
    pub folder: Folder,
    pub page: u16,
}

impl FolderPage {
    pub fn new(folder: Folder, page: u16) -> Result<Self, Error> {
        if page > MAX_PAGE {
            return Err(Error::Malformed(format!("listing page over {MAX_PAGE}")));
        }
        Ok(Self { folder, page })
    }
}

impl<'de> Deserialize<'de> for FolderPage {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            #[serde(default)]
            folder: Folder,
            #[serde(default)]
            page: u16,
        }
        let w = Wire::deserialize(d)?;
        FolderPage::new(w.folder, w.page).map_err(serde::de::Error::custom)
    }
}

/// What `file_get_in` sends: one file of one folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderFile {
    #[serde(default)]
    pub folder: Folder,
    pub name: FileName,
}

/// The output of `file_list_in`, as JSON: one page of a folder and how many files it has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePage {
    pub folder: Folder,
    pub page: u16,
    /// Plain files in the folder that a listing can show, on every page.
    pub total: u32,
    pub files: Vec<FileEntry>,
}

impl FilePage {
    /// Pages of [`MAX_LISTING`] files, at least one, at most [`MAX_PAGE`] + 1.
    pub fn pages(&self) -> u16 {
        let n = (self.total as usize).div_ceil(MAX_LISTING).max(1);
        u16::try_from(n).unwrap_or(u16::MAX).min(MAX_PAGE + 1)
    }

    /// A later page has files.
    pub fn has_next(&self) -> bool {
        self.page + 1 < self.pages()
    }
}

/// One file in a Downloads listing: a name that [`FileName::new`] takes, its size and when it
/// last changed (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub modified: u64,
}

/// What `file_put` sends: the bytes follow on their own stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FileOffer {
    pub name: FileName,
    pub size: u64,
    pub sha256: Sha256Text,
    /// The folder the file goes to. Not on the wire for Downloads, so an agent before 1.10.0,
    /// which refuses an unknown field, gets the same bytes as before; the bot sends another
    /// folder only to an agent from 1.10.0.
    #[serde(skip_serializing_if = "Folder::is_downloads")]
    pub folder: Folder,
}

impl FileOffer {
    pub fn new(name: FileName, size: u64, sha256: [u8; 32]) -> Result<Self, Error> {
        if size == 0 {
            return Err(Error::Malformed("file: empty".into()));
        }
        if size > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        Ok(Self {
            name,
            size,
            sha256: Sha256Text(sha256),
            folder: Folder::Downloads,
        })
    }

    /// The same offer for another folder.
    pub fn in_folder(mut self, folder: Folder) -> Self {
        self.folder = folder;
        self
    }
}

impl<'de> Deserialize<'de> for FileOffer {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            name: FileName,
            size: u64,
            sha256: Sha256Text,
            #[serde(default)]
            folder: Folder,
        }
        let w = Wire::deserialize(d)?;
        FileOffer::new(w.name, w.size, w.sha256.0)
            .map(|o| o.in_folder(w.folder))
            .map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn new_takes_ordinary_names() {
        for good in [
            "report.pdf",
            "Hesabat 2026.xlsx",
            "фото.jpg",
            "a",
            "a.b.c",
            "x (1).txt",
            "COM10.txt",
            "console.log",
        ] {
            assert_eq!(FileName::new(good).unwrap().as_str(), good);
        }
        assert!(FileName::new(&"a".repeat(MAX_FILE_NAME)).is_ok());
    }

    #[test]
    fn new_refuses_what_a_device_could_trip_on() {
        let long = "a".repeat(MAX_FILE_NAME + 1);
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "..\\x",
            "a:b",
            "a*",
            "a?",
            "a\"",
            "a<",
            "a>",
            "a|",
            "a\n",
            "a\u{7}",
            "a\u{85}",
            "invoice\u{202E}txt.exe",
            "a\u{200b}b",
            "a\u{feff}",
            "end.",
            "end ",
            "CON",
            "con.txt",
            "CON .txt",
            "Nul",
            "aux.tar.gz",
            "COM1",
            "lpt9.doc",
            "COM¹",
            "LPT0",
            long.as_str(),
        ] {
            assert!(FileName::new(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn sanitize_always_gives_a_name_that_new_takes() {
        let cases = [
            ("report.pdf", "report.pdf"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\x\\a.txt", "a.txt"),
            ("", "file"),
            ("...", "file"),
            ("..hidden", "hidden"),
            ("CON .txt", "_CON .txt"),
            ("nul", "_nul"),
            ("a:b*c", "a_b_c"),
            ("invoice\u{202E}txt.exe", "invoice_txt.exe"),
            ("dir/", "file"),
        ];
        for (input, want) in cases {
            assert_eq!(FileName::sanitize(input).as_str(), want, "{input:?}");
        }
        let tricky = format!("{}. b", "a".repeat(127));
        let long_utf8 = "я".repeat(100);
        let reserved_long = format!("con{}", " ".repeat(200));
        for input in [
            tricky.as_str(),
            long_utf8.as_str(),
            reserved_long.as_str(),
            "\u{0}\u{1}",
            "   ",
            "a\u{200b}",
        ] {
            let s = FileName::sanitize(input);
            assert!(FileName::new(s.as_str()).is_ok(), "{input:?} -> {s:?}");
            assert!(s.as_str().len() <= MAX_FILE_NAME);
        }
    }

    #[test]
    fn folders_have_fixed_names_and_pages_a_limit() {
        for f in Folder::ALL {
            assert_eq!(Folder::parse(f.code()), Some(f));
            assert_eq!(Folder::parse(f.title()), Some(f));
            assert_eq!(Folder::from_byte(f.byte()), Some(f));
            let json = serde_json::to_string(&f).unwrap();
            assert_eq!(json, format!("\"{}\"", f.code()));
        }
        for bad in ["", "..", "Music", "/home", "C:\\", "documents/x", "Docs"] {
            assert_eq!(Folder::parse(bad), None, "{bad}");
        }
        assert!(serde_json::from_str::<Folder>(r#""music""#).is_err());
        let at: FolderPage = serde_json::from_str(r#"{"folder":"pictures","page":2}"#).unwrap();
        assert_eq!(at, FolderPage::new(Folder::Pictures, 2).unwrap());
        assert_eq!(
            serde_json::from_str::<FolderPage>("{}").unwrap(),
            FolderPage::default()
        );
        for bad in [
            r#"{"folder":"pictures","page":100}"#,
            r#"{"folder":"../etc"}"#,
            r#"{"folder":"desktop","path":"/"}"#,
        ] {
            assert!(serde_json::from_str::<FolderPage>(bad).is_err(), "{bad}");
        }
        assert!(
            serde_json::from_str::<FolderFile>(r#"{"folder":"desktop","name":"../a"}"#).is_err()
        );
        let page = FilePage {
            folder: Folder::Documents,
            page: 1,
            total: 81,
            files: Vec::new(),
        };
        assert_eq!((page.pages(), page.has_next()), (3, true));
        let last = FilePage {
            page: 2,
            ..page.clone()
        };
        assert!(!last.has_next());
        let empty = FilePage::default();
        assert_eq!((empty.pages(), empty.has_next()), (1, false));
        let huge = FilePage {
            total: u32::MAX,
            ..FilePage::default()
        };
        assert_eq!(huge.pages(), MAX_PAGE + 1);
    }

    #[test]
    fn offer_round_trip_and_refusals() {
        let offer = FileOffer::new(FileName::new("a.txt").unwrap(), 5, [7; 32]).unwrap();
        let json = serde_json::to_string(&offer).unwrap();
        assert_eq!(serde_json::from_str::<FileOffer>(&json).unwrap(), offer);
        let sha = b64::encode(&[7u8; 32]);
        for bad in [
            format!(r#"{{"name":"a.txt","size":0,"sha256":"{sha}"}}"#),
            format!(
                r#"{{"name":"a.txt","size":{},"sha256":"{sha}"}}"#,
                MAX_FILE_BYTES + 1
            ),
            r#"{"name":"a.txt","size":5,"sha256":"AAAA"}"#.to_owned(),
            format!(r#"{{"name":"../a","size":5,"sha256":"{sha}"}}"#),
            format!(r#"{{"name":"a.txt","size":5,"sha256":"{sha}","x":1}}"#),
        ] {
            assert!(serde_json::from_str::<FileOffer>(&bad).is_err(), "{bad}");
        }
        assert!(FileOffer::new(FileName::new("a").unwrap(), MAX_FILE_BYTES, [0; 32]).is_ok());
    }
}
