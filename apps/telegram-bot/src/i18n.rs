//! The language of the chat and the page: English, Azerbaijani or Russian. Each text stands
//! at its place in the code in all three languages, so a new text cannot miss one.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    Az,
    Ru,
}

impl Lang {
    pub const ALL: [Lang; 3] = [Lang::Az, Lang::Ru, Lang::En];

    /// Telegram's `language_code` (IETF, "az", "ru-RU") or the page's choice. Others: English.
    pub fn from_code(code: &str) -> Lang {
        let base = code.split(['-', '_']).next().unwrap_or("");
        match base.to_ascii_lowercase().as_str() {
            "az" => Lang::Az,
            "ru" => Lang::Ru,
            _ => Lang::En,
        }
    }

    /// Only an exact code: for input from the page or a button.
    pub fn parse(code: &str) -> Option<Lang> {
        match code {
            "en" => Some(Lang::En),
            "az" => Some(Lang::Az),
            "ru" => Some(Lang::Ru),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Az => "az",
            Lang::Ru => "ru",
        }
    }

    /// The language's own name, for the choice.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Az => "Azərbaycanca",
            Lang::Ru => "Русский",
        }
    }
}

/// A text in three languages: `t!(lang, "English {x}", "Azərbaycanca {x}", "Русский {x}")`.
/// Each is a `format!` string, so `{name}` takes the variable from the place of use.
#[macro_export]
macro_rules! t {
    ($l:expr, $en:literal, $az:literal, $ru:literal $(,)?) => {
        match $l {
            $crate::i18n::Lang::En => format!($en),
            $crate::i18n::Lang::Az => format!($az),
            $crate::i18n::Lang::Ru => format!($ru),
        }
    };
}

/// A fixed text in three languages, without formatting.
#[macro_export]
macro_rules! ts {
    ($l:expr, $en:expr, $az:expr, $ru:expr $(,)?) => {
        match $l {
            $crate::i18n::Lang::En => $en,
            $crate::i18n::Lang::Az => $az,
            $crate::i18n::Lang::Ru => $ru,
        }
    };
}

#[cfg(test)]
mod tests {
    use super::Lang;

    #[test]
    fn telegram_codes_map_to_the_three_languages() {
        assert_eq!(Lang::from_code("az"), Lang::Az);
        assert_eq!(Lang::from_code("ru-RU"), Lang::Ru);
        assert_eq!(Lang::from_code("RU"), Lang::Ru);
        assert_eq!(Lang::from_code("en-GB"), Lang::En);
        assert_eq!(Lang::from_code("tr"), Lang::En);
        assert_eq!(Lang::from_code(""), Lang::En);
        assert_eq!(Lang::parse("az"), Some(Lang::Az));
        assert_eq!(Lang::parse("AZ"), None);
        for l in Lang::ALL {
            assert_eq!(Lang::parse(l.code()), Some(l));
        }
    }

    #[test]
    fn a_text_takes_its_variables_in_every_language() {
        let name = "pc";
        let out: Vec<String> = Lang::ALL
            .iter()
            .map(|&l| t!(l, "{name} on", "{name} açıq", "{name} вкл"))
            .collect();
        assert_eq!(out, ["pc açıq", "pc вкл", "pc on"]);
        assert_eq!(ts!(Lang::Ru, "Yes", "Bəli", "Да"), "Да");
    }
}
