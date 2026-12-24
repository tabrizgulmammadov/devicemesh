//! The Mini App's confirm questions fit Telegram's popup. `showConfirm` (Bot API 6.2) takes at
//! most 256 characters and throws past that, so the page vibrated and did nothing (the Delete
//! button in 1.1.9). Each question here must fit with the longest name and fingerprint.
#![allow(clippy::unwrap_used, clippy::expect_used)]

/// Telegram's limit for a popup message, in JavaScript string length (UTF-16 units).
const POPUP_MAX: usize = 256;

/// The longest values the page puts in: a 64-character name (`MAX_ALIAS`), a 19-character
/// fingerprint (`fingerprint`), a version with room to spare.
fn filled(template: &str) -> String {
    template
        .replace("{name}", &"n".repeat(devicemesh_protocol::MAX_ALIAS))
        .replace("{fp}", "0000-0000-0000-0000")
        .replace("{v}", "10.10.10")
}

/// The text of every string literal up to the `]` that ends the entry.
fn strings(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = src.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some(o) => s.push(o),
                            None => break,
                        },
                        '"' => break,
                        o => s.push(o),
                    }
                }
                out.push(s);
            }
            ']' => break,
            _ => {}
        }
    }
    out
}

#[test]
fn every_confirm_question_fits_telegrams_popup() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("miniapp/i18n.js"),
    )
    .unwrap();
    let mut checked = 0;
    for (at, _) in src.match_indices('\n') {
        let rest = &src[at + 1..];
        let key = rest.trim_start().split(':').next().unwrap_or("");
        let is_question =
            key.starts_with("warn") || matches!(key, "botUpdateAsk" | "viewerRemoveAsk");
        if !is_question || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let texts = strings(&rest[rest.find('[').unwrap()..]);
        assert_eq!(texts.len(), 3, "{key}: one text per language");
        for t in texts {
            let n = filled(&t).encode_utf16().count();
            assert!(
                n <= POPUP_MAX,
                "{key} is {n} characters with the longest values: {t}"
            );
        }
        checked += 1;
    }
    assert!(checked >= 10, "found only {checked} questions");
}
