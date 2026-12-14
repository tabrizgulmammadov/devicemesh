//! A one-sentence note for the owner: under the link field, on the confirm screen, and in a bar
//! on the session screen. A link that the OS hands over during a session and that fails its check
//! leaves its reason here, so the owner sees why nothing happened.

/// What the window tells the owner; `error` draws it in red.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub error: bool,
}

impl Note {
    /// Something went wrong, for example a refused link.
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }

    /// A plain result, for example "Copied.".
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
        }
    }
}

/// The note of a result: its error, or `ok` when it worked.
pub fn of_result(result: Result<(), String>, ok: &str) -> Note {
    match result {
        Ok(()) => Note::info(ok),
        Err(e) => Note::error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_results_keep_their_text() {
        assert_eq!(
            Note::error("refused"),
            Note {
                text: "refused".into(),
                error: true
            }
        );
        assert!(!Note::info("Copied.").error);
        assert_eq!(of_result(Ok(()), "Copied."), Note::info("Copied."));
        assert_eq!(
            of_result(Err("no clipboard".into()), "Copied."),
            Note::error("no clipboard")
        );
    }
}
