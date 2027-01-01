//! The owner's ready actions (`action_list`, `run_action`, `action_output`): programs that the
//! `[actions]` table of this device's `config.toml` names. The bot sends a name, and from 1.11.0
//! values for the parameters that the entry declares; the program, its arguments, the rules for
//! each value and its time come from the file on this device, which only someone with the right
//! to change it can write. The program starts directly, without a shell, as the agent's own
//! account. At its time the program and what it started stop together ([`Tree`]).
//!
//! ```toml
//! [actions.restart-web]
//! program = "/usr/bin/systemctl"
//! args = ["--no-ask-password", "restart", "nginx.service"]
//! timeout_secs = 120
//!
//! [actions.restart-service]
//! program = "/usr/bin/systemctl"
//! args = ["--no-ask-password", "restart", "{unit}"]
//! description = "Restart one of the web services"
//! [actions.restart-service.params.unit]
//! kind = "choice"
//! values = ["nginx.service", "php-fpm.service"]
//! ```
//!
//! On Linux the unit's `NoNewPrivileges=yes` keeps `sudo` and other set-user-ID programs from
//! getting root rights; systemctl asks systemd over D-Bus instead, and a polkit rule of the owner
//! allows that one unit and verb (README, Ready actions; checked in the agent-service workflow).

use crate::{AgentError, Paths};
use devicemesh_protocol::{
    ACTION_DEFAULT_TIMEOUT_SECS, ACTION_MAX_TIMEOUT_SECS, ActionInfo, ActionListing, ActionName,
    ActionValue, MAX_ACTION_OUTPUT, MAX_ACTIONS, MAX_BAD, MAX_BAD_REASON, MAX_CHOICE, MAX_CHOICES,
    MAX_DESCRIPTION, MAX_HINT, MAX_LABEL, MAX_LISTING_ESCAPED, MAX_PARAMS, MAX_VALUE, NOT_MATCHING,
    OpState, ParamInfo, ParamKind, TEXT_DEFAULT_MAX_LEN, resolve_values, text_value_allowed,
    valid_param_key, value_refusal,
};
use devicemesh_store::StoreError;
use serde::Deserialize;
use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most arguments of one entry, and the longest argument in bytes.
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG: usize = 4096;
/// After the program ended, how long its output may still come (a child it started can hold the
/// pipes open).
const DRAIN: Duration = Duration::from_secs(2);
/// The longest `max_len` of a `text` parameter.
const MAX_TEXT_LEN: u16 = 200;
/// The compiled pattern of a `text` parameter may take at most this much memory.
const PATTERN_SIZE_LIMIT: usize = 100 * 1024;

/// One entry of `[actions]` as written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    program: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    timeout_secs: Option<u64>,
    description: Option<String>,
    params: Option<toml::Table>,
    confirm: Option<bool>,
}

/// One parameter of an entry as written; which keys a kind may have is checked after.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawParam {
    kind: String,
    label: Option<String>,
    hint: Option<String>,
    values: Option<Vec<String>>,
    default: Option<toml::Value>,
    min: Option<i64>,
    max: Option<i64>,
    pattern: Option<String>,
    max_len: Option<i64>,
}

/// The pattern of a `text` parameter, compiled as `\A(?:PATTERN)\z`.
#[derive(Clone, Debug)]
struct Rule(regex::Regex);

impl Rule {
    /// The whole value matches, not a part of it.
    fn whole(&self, value: &str) -> bool {
        self.0
            .find(value)
            .is_some_and(|m| m.start() == 0 && m.end() == value.len())
    }
}

impl PartialEq for Rule {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

impl Eq for Rule {}

/// A checked parameter: what the bot sees, and for `text` the rule that only the agent knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub info: ParamInfo,
    rule: Option<Rule>,
}

/// A piece of an argument of an entry with parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    /// The value of the parameter at this index of [`Action::params`].
    Value(usize),
}

/// A checked action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub name: ActionName,
    pub program: PathBuf,
    /// As written in the file.
    pub args: Vec<String>,
    pub timeout: Duration,
    pub description: Option<String>,
    /// Sorted by key.
    pub params: Vec<Param>,
    pub confirm: bool,
    /// The arguments with their placeholders; only for an entry with a `params` table. An entry
    /// without one keeps its arguments as written, braces too, as before 1.11.0.
    template: Option<Vec<Vec<Piece>>>,
}

impl Action {
    /// An action without parameters, description or confirm setting: as an entry of 1.10.
    pub fn plain(name: ActionName, program: PathBuf, args: Vec<String>, timeout: Duration) -> Self {
        Self {
            name,
            program,
            args,
            timeout,
            description: None,
            params: Vec::new(),
            confirm: true,
            template: None,
        }
    }

    /// What the bot sees of this action.
    pub fn info(&self) -> ActionInfo {
        ActionInfo {
            name: self.name,
            description: self.description.clone(),
            params: self.params.iter().map(|p| p.info.clone()).collect(),
            confirm: self.confirm,
        }
    }

    /// The arguments with these values put in, the defaults for the ones not sent; or why the
    /// values are refused. Each value goes into its place once: it is never read again for
    /// placeholders.
    pub fn args_for(&self, values: &[ActionValue]) -> Result<Vec<String>, String> {
        let infos: Vec<ParamInfo> = self.params.iter().map(|p| p.info.clone()).collect();
        let resolved = resolve_values(&infos, values)?;
        for (param, (_, value)) in self.params.iter().zip(&resolved) {
            if let Some(rule) = &param.rule
                && !rule.whole(value)
            {
                return Err(value_refusal(&param.info.key, NOT_MATCHING));
            }
        }
        let Some(template) = &self.template else {
            return Ok(self.args.clone());
        };
        Ok(template
            .iter()
            .map(|pieces| {
                pieces
                    .iter()
                    .map(|piece| match piece {
                        Piece::Text(t) => t.as_str(),
                        Piece::Value(i) => resolved.get(*i).map_or("", |(_, v)| v.as_str()),
                    })
                    .collect()
            })
            .collect())
    }
}

/// The valid actions of an `[actions]` table, by name, and a short reason for each entry left
/// out. A bad entry never stops the agent or the other entries.
#[derive(Debug, Default)]
pub struct Parsed {
    pub actions: Vec<Action>,
    pub bad: Vec<String>,
    /// Valid entries that did not fit in the listing ([`MAX_LISTING_ESCAPED`]): they cannot run.
    pub too_large: Vec<ActionName>,
}

impl Parsed {
    /// The output of `action_list`.
    pub fn listing(&self) -> ActionListing {
        ActionListing {
            names: self.actions.iter().map(|a| a.name).collect(),
            actions: self.actions.iter().map(Action::info).collect(),
            bad: self.bad.clone(),
        }
    }
}

/// The reason when a valid entry does not fit in the listing.
pub const TOO_LARGE: &str = "listing too large";

/// The length of the listing as it sits in a result: JSON inside the JSON of the output.
fn escaped_len(listing: &ActionListing) -> usize {
    serde_json::to_string(listing)
        .and_then(|json| serde_json::to_string(&json))
        .map_or(usize::MAX, |s| s.len())
}

/// A reason for a bad entry, if there is room: at most [`MAX_BAD`] reasons of at most
/// [`MAX_BAD_REASON`] characters, without control characters, within the listing's budget.
fn add_bad(listing: &mut ActionListing, reason: &str) {
    if listing.bad.len() >= MAX_BAD {
        return;
    }
    let clean: String = reason
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    listing.bad.push(short(&clean, MAX_BAD_REASON));
    if escaped_len(listing) > MAX_LISTING_ESCAPED {
        listing.bad.pop();
    }
}

/// Check the entries in table order. The listing stays within [`MAX_LISTING_ESCAPED`]: an entry
/// that would pass it is left out with [`TOO_LARGE`], so `list` and `run_named` agree.
pub fn parse(table: &toml::Table) -> Parsed {
    let mut parsed = Parsed::default();
    let mut listing = ActionListing::default();
    for (key, value) in table {
        match check(key, value) {
            Ok(_) if parsed.actions.len() >= MAX_ACTIONS => add_bad(
                &mut listing,
                &format!("{}: more than {MAX_ACTIONS} actions", short(key, 40)),
            ),
            Ok(a) => {
                listing.names.push(a.name);
                listing.actions.push(a.info());
                if escaped_len(&listing) > MAX_LISTING_ESCAPED {
                    listing.names.pop();
                    listing.actions.pop();
                    parsed.too_large.push(a.name);
                    add_bad(&mut listing, &format!("{}: {TOO_LARGE}", a.name));
                } else {
                    parsed.actions.push(a);
                }
            }
            Err(why) => add_bad(&mut listing, &format!("{}: {why}", short(key, 40))),
        }
    }
    parsed.bad = listing.bad;
    parsed
}

/// The reason for an entry with parameters whose program is a shell or a script interpreter.
pub const SHELL: &str = "values may not go to a shell or script interpreter";

/// Programs that read an argument as code: a value must never reach one of them.
const INTERPRETERS: [&str; 23] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "cmd",
    "powershell",
    "pwsh",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "php",
    "osascript",
    "wscript",
    "cscript",
    "env",
    "xargs",
];

/// The program's file name is one of [`INTERPRETERS`]: lower-cased, without `.exe`, and also
/// without what follows its first dot (`python3.12`). Both `/` and `\` separate folders.
pub fn is_interpreter(program: &str) -> bool {
    let file = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_lowercase();
    let file = file.strip_suffix(".exe").unwrap_or(&file);
    let before_dot = file.split('.').next().unwrap_or(file);
    INTERPRETERS.contains(&file) || INTERPRETERS.contains(&before_dot)
}

fn check(key: &str, value: &toml::Value) -> Result<Action, String> {
    let name = ActionName::new(key)
        .map_err(|_| "the name must be 1 to 32 characters: a-z, 0-9 and -".to_owned())?;
    // A word that starts with `-` is a flag in the chat (`--output`, `--history`).
    if key.starts_with('-') {
        return Err("the name may not start with -".into());
    }
    let entry: Entry = value
        .clone()
        .try_into()
        .map_err(|e: toml::de::Error| short(e.message(), 120))?;
    if !entry.program.is_absolute() {
        return Err("program must be a full path".into());
    }
    if entry.args.len() > MAX_ARGS {
        return Err(format!("more than {MAX_ARGS} arguments"));
    }
    if entry
        .args
        .iter()
        .any(|a| a.len() > MAX_ARG || a.contains('\0'))
    {
        return Err("an argument is too long or holds a NUL".into());
    }
    let secs = entry.timeout_secs.unwrap_or(ACTION_DEFAULT_TIMEOUT_SECS);
    if !(1..=ACTION_MAX_TIMEOUT_SECS).contains(&secs) {
        return Err(format!(
            "timeout_secs must be 1 to {ACTION_MAX_TIMEOUT_SECS}"
        ));
    }
    let description = entry
        .description
        .as_deref()
        .map(check_description)
        .transpose()?;
    let (params, template) = match &entry.params {
        None => (Vec::new(), None),
        Some(table) => {
            // Also the file that a link points to: `/usr/local/bin/run` may be bash.
            let target = std::fs::canonicalize(&entry.program).ok();
            if is_interpreter(&entry.program.to_string_lossy())
                || target.is_some_and(|t| is_interpreter(&t.to_string_lossy()))
            {
                return Err(SHELL.into());
            }
            let params = check_params(table)?;
            let template = entry
                .args
                .iter()
                .map(|a| template(a, &params))
                .collect::<Result<Vec<_>, _>>()?;
            for (i, p) in params.iter().enumerate() {
                if !template.iter().flatten().any(|x| *x == Piece::Value(i)) {
                    return Err(format!(
                        "params.{}: no argument uses {{{}}}",
                        p.info.key, p.info.key
                    ));
                }
            }
            (params, Some(template))
        }
    };
    Ok(Action {
        name,
        program: entry.program,
        args: entry.args,
        timeout: Duration::from_secs(secs),
        description,
        params,
        confirm: entry.confirm.unwrap_or(true),
        template,
    })
}

fn check_description(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_DESCRIPTION {
        return Err(format!(
            "description: must be 1 to {MAX_DESCRIPTION} characters"
        ));
    }
    if text.chars().any(char::is_control) {
        return Err("description: may not hold control characters".into());
    }
    Ok(text.to_owned())
}

/// One argument of an entry with parameters: `{key}` is a placeholder, `{{` and `}}` are braces.
fn template(arg: &str, params: &[Param]) -> Result<Vec<Piece>, String> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut rest = arg;
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        match c {
            '{' if rest.starts_with('{') => {
                rest = &rest[1..];
                text.push('{');
            }
            '}' if rest.starts_with('}') => {
                rest = &rest[1..];
                text.push('}');
            }
            '{' => {
                let Some(end) = rest.find('}') else {
                    return Err("an argument has a { without its }".into());
                };
                let key = &rest[..end];
                if !valid_param_key(key) {
                    return Err(
                        "an argument has a single { or }: write {{ and }} for braces".into(),
                    );
                }
                let Some(i) = params.iter().position(|p| p.info.key == key) else {
                    return Err(format!("the argument's {{{key}}} names no parameter"));
                };
                rest = &rest[end + 1..];
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Value(i));
            }
            '}' => {
                return Err("an argument has a single { or }: write {{ and }} for braces".into());
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() || pieces.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(pieces)
}

fn check_params(table: &toml::Table) -> Result<Vec<Param>, String> {
    if table.len() > MAX_PARAMS {
        return Err(format!("more than {MAX_PARAMS} params"));
    }
    let mut params = Vec::new();
    for (key, value) in table {
        if !valid_param_key(key) {
            return Err(format!(
                "params: the key {} must be 1 to 32 characters: a-z, 0-9 and -",
                short(key, 40)
            ));
        }
        let raw: RawParam = value
            .clone()
            .try_into()
            .map_err(|e: toml::de::Error| format!("params.{key}: {}", short(e.message(), 100)))?;
        params.push(check_param(key, raw).map_err(|why| format!("params.{key}: {why}"))?);
    }
    params.sort_by(|a, b| a.info.key.cmp(&b.info.key));
    Ok(params)
}

fn no_control(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

fn check_param(key: &str, raw: RawParam) -> Result<Param, String> {
    let label = match raw.label {
        None => key.to_owned(),
        Some(l) if (1..=MAX_LABEL).contains(&l.len()) && no_control(&l) => l,
        Some(_) => {
            return Err(format!(
                "label must be 1 to {MAX_LABEL} bytes without control characters"
            ));
        }
    };
    // The keys that this kind may not have.
    let present = [
        ("hint", raw.hint.is_some()),
        ("values", raw.values.is_some()),
        ("min", raw.min.is_some()),
        ("max", raw.max.is_some()),
        ("pattern", raw.pattern.is_some()),
        ("max_len", raw.max_len.is_some()),
    ];
    let allowed: &[&str] = match raw.kind.as_str() {
        "choice" => &["values"],
        "int" => &["min", "max"],
        "text" => &["hint", "pattern", "max_len"],
        _ => return Err("kind must be choice, int or text".into()),
    };
    if let Some((other, _)) = present
        .iter()
        .find(|(k, there)| *there && !allowed.contains(k))
    {
        return Err(format!("{other} is not for kind {}", raw.kind));
    }
    let default_text = |d: &toml::Value| {
        d.as_str()
            .map(str::to_owned)
            .ok_or_else(|| "default must be a string".to_owned())
    };
    let (kind, rule) = match raw.kind.as_str() {
        "choice" => {
            let values = raw.values.ok_or("values is required for kind choice")?;
            if values.is_empty() || values.len() > MAX_CHOICES {
                return Err(format!("values must hold 1 to {MAX_CHOICES} choices"));
            }
            let mut seen = HashSet::new();
            for v in &values {
                if v.is_empty() || v.len() > MAX_CHOICE || !no_control(v) {
                    return Err(format!(
                        "each of values must be 1 to {MAX_CHOICE} bytes without control characters"
                    ));
                }
                if !seen.insert(v.as_str()) {
                    return Err("values holds the same choice twice".into());
                }
            }
            let default = raw.default.as_ref().map(default_text).transpose()?;
            if default.as_ref().is_some_and(|d| !values.contains(d)) {
                return Err("default must be one of values".into());
            }
            (ParamKind::Choice { values, default }, None)
        }
        "int" => {
            let (Some(min), Some(max)) = (raw.min, raw.max) else {
                return Err("min and max are required for kind int".into());
            };
            if min > max {
                return Err("min must not be more than max".into());
            }
            let default = match &raw.default {
                None => None,
                Some(d) => Some(
                    d.as_integer()
                        .filter(|d| (min..=max).contains(d))
                        .ok_or("default must be a whole number from min to max")?,
                ),
            };
            (ParamKind::Int { min, max, default }, None)
        }
        _ => {
            let pattern = raw.pattern.ok_or("pattern is required for kind text")?;
            let rule = compile(&pattern)?;
            let max_len = match raw.max_len {
                None => TEXT_DEFAULT_MAX_LEN,
                Some(n) => u16::try_from(n)
                    .ok()
                    .filter(|n| (1..=MAX_TEXT_LEN).contains(n))
                    .ok_or(format!("max_len must be 1 to {MAX_TEXT_LEN}"))?,
            };
            let hint = match raw.hint {
                None => None,
                Some(h) if (1..=MAX_HINT).contains(&h.chars().count()) && no_control(&h) => Some(h),
                Some(_) => {
                    return Err(format!(
                        "hint must be 1 to {MAX_HINT} characters without control characters"
                    ));
                }
            };
            let default = raw.default.as_ref().map(default_text).transpose()?;
            if let Some(d) = &default
                && (d.len() > usize::from(max_len) || !text_value_allowed(d) || !rule.whole(d))
            {
                return Err("default does not pass the rules for this value".into());
            }
            (
                ParamKind::Text {
                    max_len,
                    hint,
                    default,
                },
                Some(rule),
            )
        }
    };
    let info = ParamInfo {
        key: key.to_owned(),
        label,
        kind,
    };
    debug_assert!(usize::from(MAX_TEXT_LEN) <= MAX_VALUE);
    Ok(Param { info, rule })
}

/// A `text` pattern: valid on its own (so `a)|(b` cannot close the group around it), then
/// compiled whole as `\A(?:PATTERN)\z` within [`PATTERN_SIZE_LIMIT`].
fn compile(pattern: &str) -> Result<Rule, String> {
    let alone = regex::RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build();
    match alone {
        Ok(_) => {}
        Err(regex::Error::CompiledTooBig(_)) => {
            return Err("pattern: not valid or too complex".into());
        }
        Err(_) => return Err("pattern: not valid".into()),
    }
    regex::RegexBuilder::new(&format!(r"\A(?:{pattern})\z"))
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
        .map(Rule)
        .map_err(|_| "pattern: not valid or too complex".into())
}

fn short(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}

/// The `[actions]` table of `config.toml` as it is on disk now: a change needs no restart.
pub fn load(paths: &Paths) -> Result<Parsed, AgentError> {
    let text = std::fs::read_to_string(paths.config()).map_err(StoreError::Io)?;
    parse_config(&text)
}

/// The `[actions]` table of a `config.toml`'s text.
pub fn parse_config(text: &str) -> Result<Parsed, AgentError> {
    let file: toml::Table = toml::from_str(text)
        .map_err(|e| AgentError::Usage(format!("config.toml: {}", short(e.message(), 120))))?;
    Ok(match file.get("actions") {
        Some(toml::Value::Table(t)) => parse(t),
        Some(_) => Parsed {
            bad: vec!["actions: must be a table".into()],
            ..Parsed::default()
        },
        None => Parsed::default(),
    })
}

/// The output of `action_list`.
pub fn list(paths: &Paths) -> OpState {
    match load(paths) {
        Ok(parsed) => OpState::Completed {
            output: Some(serde_json::to_string(&parsed.listing()).unwrap_or_default()),
        },
        Err(e) => OpState::Failed {
            reason: e.to_string(),
        },
    }
}

/// The reason when the device's config has no action of the name.
pub const UNKNOWN: &str = "no action of this name in the device's config.toml";
/// The reason when the same action still runs.
pub const RUNNING: &str = "this action is still running";
/// The reason when the kept output of a run is not there (another run, 30 minutes, a restart).
pub const GONE: &str = "this output is gone; run the action again";

/// A run's final state, and for a run that started its ID and whether the result's output is
/// only the end of what the program wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub state: OpState,
    pub run_id: Option<u64>,
    pub cut: Option<bool>,
}

impl Ran {
    fn refused(reason: impl Into<String>) -> Self {
        Self {
            state: OpState::Failed {
                reason: reason.into(),
            },
            run_id: None,
            cut: None,
        }
    }
}

/// `run_action`: look the name up in the file as it is now, check the values against its
/// entry and run it.
pub fn run_named(paths: &Paths, name: ActionName, values: &[ActionValue]) -> Ran {
    match load(paths) {
        Ok(parsed) => {
            if parsed.too_large.contains(&name) {
                return Ran::refused(TOO_LARGE);
            }
            match parsed.actions.into_iter().find(|a| a.name == name) {
                Some(a) => match a.args_for(values) {
                    Ok(args) => run_with(&a, args),
                    Err(reason) => Ran::refused(reason),
                },
                None => Ran::refused(UNKNOWN),
            }
        }
        Err(e) => Ran::refused(e.to_string()),
    }
}

/// Actions that run now: one run of each name at a time.
static RUNNING_NOW: Mutex<Option<HashSet<ActionName>>> = Mutex::new(None);

struct Slot(ActionName);

impl Slot {
    fn take(name: ActionName) -> Option<Self> {
        let mut set = RUNNING_NOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Lazy: a `Slot` made and dropped here would lock the set again and free the name.
        set.get_or_insert_with(HashSet::new)
            .insert(name)
            .then(|| Self(name))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut set = RUNNING_NOW
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(s) = set.as_mut() {
            s.remove(&self.0);
        }
    }
}

/// The whole output that the agent keeps of a run: the first [`HEAD_BYTES`] and the last bytes,
/// at most [`FULL_BYTES`] in all.
const FULL_BYTES: usize = 1024 * 1024;
const HEAD_BYTES: usize = 64 * 1024;
const TAIL_BYTES: usize = FULL_BYTES - HEAD_BYTES;

/// What a program wrote, as raw bytes: its start, its end, and how many bytes between them were
/// dropped.
#[derive(Default)]
struct Capture {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: u64,
}

impl Capture {
    fn push(&mut self, mut bytes: &[u8]) {
        if self.head.len() < HEAD_BYTES {
            let n = (HEAD_BYTES - self.head.len()).min(bytes.len());
            self.head.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
        }
        self.tail.extend(bytes);
        if self.tail.len() > TAIL_BYTES {
            let cut = self.tail.len() - TAIL_BYTES;
            self.tail.drain(..cut);
            self.dropped += cut as u64;
        }
    }

    /// The whole text that the agent keeps, the end that the result shows, and whether that end
    /// left anything out. The start and the end are read as text each on its own, with the same
    /// rules ([`output_text`]).
    fn texts(&self, local: impl Fn(&[u8]) -> Option<String>) -> (String, String, bool) {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.dropped == 0 {
            let all = [self.head.as_slice(), tail.as_slice()].concat();
            let text = output_text(&all, false, &local);
            let (shown, cut) = output_tail(&text);
            return (text, shown, cut);
        }
        // The start ends on a character boundary: the bytes of a character cut in two go.
        let head = match std::str::from_utf8(&self.head) {
            Err(e) if e.error_len().is_none() => &self.head[..e.valid_up_to()],
            _ => self.head.as_slice(),
        };
        let head = output_text(head, false, &local);
        let end = output_text(&tail, true, &local);
        let (shown, _) = output_tail(&end);
        let whole = format!("{head}\n… {} bytes cut …\n{end}", self.dropped);
        (whole, shown, true)
    }
}

/// The whole outputs of the last runs: one per action, at most [`KEEP_FOR`] after its end and
/// [`KEPT_TOTAL`] bytes together (the oldest goes first). In memory only.
struct Kept {
    name: ActionName,
    run_id: u64,
    text: String,
    ended: Instant,
}

const KEEP_FOR: Duration = Duration::from_secs(30 * 60);
const KEPT_TOTAL: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct KeptOutputs(Vec<Kept>);

impl KeptOutputs {
    fn expire(&mut self, now: Instant) {
        self.0
            .retain(|k| now.saturating_duration_since(k.ended) < KEEP_FOR);
    }

    /// A new run of this action started: its old output goes.
    fn forget(&mut self, name: ActionName) {
        self.0.retain(|k| k.name != name);
    }

    fn keep(&mut self, name: ActionName, run_id: u64, text: String, now: Instant) {
        self.forget(name);
        self.expire(now);
        self.0.push(Kept {
            name,
            run_id,
            text,
            ended: now,
        });
        while self.0.iter().map(|k| k.text.len()).sum::<usize>() > KEPT_TOTAL {
            self.0.remove(0);
        }
    }

    fn get(&mut self, name: ActionName, run_id: u64, now: Instant) -> Option<String> {
        self.expire(now);
        self.0
            .iter()
            .find(|k| k.name == name && k.run_id == run_id)
            .map(|k| k.text.clone())
    }
}

static KEPT: Mutex<Option<KeptOutputs>> = Mutex::new(None);

fn kept<T>(f: impl FnOnce(&mut KeptOutputs) -> T) -> T {
    let mut kept = KEPT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(kept.get_or_insert_with(KeptOutputs::default))
}

/// `action_output`: the whole output of this action's run `run_id`, if the agent still keeps it.
pub fn kept_output(name: ActionName, run_id: u64) -> Option<String> {
    kept(|k| k.get(name, run_id, Instant::now()))
}

/// Run one checked action with its arguments as written. Blocking.
pub fn run(action: &Action) -> Ran {
    run_with(action, action.args.clone())
}

/// Run one checked action with these arguments and wait for it, at most its time. Blocking.
pub fn run_with(action: &Action, args: Vec<String>) -> Ran {
    let Some(_slot) = Slot::take(action.name) else {
        return Ran::refused(RUNNING);
    };
    let mut command = Command::new(&action.program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // No console window flashes up on the desktop of the person at a Windows device.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // A process group of its own, so that at its time the program and what it started stop
    // together.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let run_id = crate::now_ms();
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return Ran::refused(format!("the program did not start: {e}")),
    };
    // This run started: the output of the one before goes.
    kept(|k| k.forget(action.name));
    let tree = Tree::of(&child);
    let capture = Arc::new(Mutex::new(Capture::default()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let mut readers = 0;
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ];
    for mut pipe in pipes.into_iter().flatten() {
        let (capture, done) = (capture.clone(), done_tx.clone());
        readers += 1;
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                capture
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(&buf[..n]);
            }
            let _ = done.send(());
        });
    }
    drop(done_tx);
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if started.elapsed() >= action.timeout => {
                timed_out = true;
                tree.end(&mut child);
                break child.wait();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => break Err(e),
        }
    };
    let drain_until = Instant::now() + DRAIN;
    for _ in 0..readers {
        let left = drain_until.saturating_duration_since(Instant::now());
        if done_rx.recv_timeout(left).is_err() {
            break;
        }
    }
    let (whole, output, cut) = capture
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .texts(local_text);
    kept(|k| k.keep(action.name, run_id, whole, Instant::now()));
    let with = |head: String| {
        if output.is_empty() {
            head
        } else {
            format!("{head}\n{output}")
        }
    };
    let state = match status {
        Err(e) => OpState::Failed {
            reason: format!("the program's end is not known: {e}"),
        },
        Ok(_) if timed_out => OpState::Failed {
            reason: with(format!("timeout {}", action.timeout.as_secs())),
        },
        Ok(status) => match status.code() {
            Some(0) => OpState::Completed {
                output: Some(with("exit 0".into())),
            },
            Some(code) => OpState::Failed {
                reason: with(format!("exit {code}")),
            },
            None => OpState::Failed {
                reason: with(signal_head(&status)),
            },
        },
    };
    Ran {
        state,
        run_id: Some(run_id),
        cut: Some(cut),
    }
}

/// A running action's program and the processes it started: on Unix its process group, on
/// Windows a job object.
struct Tree {
    /// The process group, listed in [`GROUPS`] while the program runs.
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(windows)]
    job: Option<devicemesh_winsession::ProcessTree>,
}

/// After the polite stop of a program (Unix `SIGTERM`, which `sudo` passes on to its command),
/// how long before the group is killed: at the program's time, and when the agent stops.
#[cfg(unix)]
const TERM_GRACE: Duration = Duration::from_secs(2);

/// The process groups of the ready actions that run now, for [`stop_running`].
#[cfg(unix)]
static GROUPS: Mutex<Vec<i32>> = Mutex::new(Vec::new());

#[cfg(unix)]
fn groups() -> std::sync::MutexGuard<'static, Vec<i32>> {
    GROUPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Send `signal` to each process group; ones that are gone are skipped.
#[cfg(unix)]
fn signal_groups(list: &[i32], signal: nix::sys::signal::Signal) -> bool {
    let mut any = false;
    for g in list {
        any |= nix::sys::signal::killpg(nix::unistd::Pid::from_raw(*g), signal).is_ok();
    }
    any
}

impl Tree {
    fn of(child: &std::process::Child) -> Self {
        #[cfg(windows)]
        {
            Self {
                job: devicemesh_winsession::ProcessTree::of(child).ok(),
            }
        }
        #[cfg(unix)]
        {
            // The program is reaped only after the tree drops, so its ID names its group till then.
            let group = i32::try_from(child.id()).ok();
            if let Some(g) = group {
                groups().push(g);
            }
            Self { group }
        }
    }

    /// Stop the program and what it started, then the program itself if that missed it.
    fn end(&self, child: &mut std::process::Child) {
        #[cfg(unix)]
        if let Some(g) = self.group
            && signal_groups(&[g], nix::sys::signal::Signal::SIGTERM)
        {
            std::thread::sleep(TERM_GRACE);
            signal_groups(&[g], nix::sys::signal::Signal::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            let _ = job.end();
        }
        let _ = child.kill();
    }
}

#[cfg(unix)]
impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(g) = self.group {
            groups().retain(|x| *x != g);
        }
    }
}

/// The agent stops: stop the ready actions that still run, with what they started, as the
/// service manager did before each action had a process group of its own (launchd kills only
/// the agent's group). On Windows a running action keeps running, as before. Returns how many
/// there were.
pub fn stop_running() -> usize {
    #[cfg(unix)]
    {
        let list = groups().clone();
        if signal_groups(&list, nix::sys::signal::Signal::SIGTERM) {
            std::thread::sleep(TERM_GRACE);
            signal_groups(&list, nix::sys::signal::Signal::SIGKILL);
        }
        list.len()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

#[cfg(unix)]
fn signal_head(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    status
        .signal()
        .map_or_else(|| "exit unknown".into(), |s| format!("signal {s}"))
}

#[cfg(not(unix))]
fn signal_head(_: &std::process::ExitStatus) -> String {
    "exit unknown".into()
}

/// The output's bytes as text: UTF-8 when they are, else what `local` makes of them (Windows:
/// the OEM code page), else UTF-8 with U+FFFD for the bad bytes. `cut`: the start was dropped
/// ([`Tail`]), so the bytes may begin inside a UTF-8 character; those few bytes are skipped.
fn output_text(bytes: &[u8], cut: bool, local: impl Fn(&[u8]) -> Option<String>) -> String {
    let skip = if cut {
        bytes
            .iter()
            .take(3)
            .take_while(|b| **b & 0xC0 == 0x80)
            .count()
    } else {
        0
    };
    match std::str::from_utf8(&bytes[skip..]) {
        Ok(text) => return text.to_owned(),
        // Only the end is short of a character, as when the program was stopped mid-write.
        Err(e) if e.error_len().is_none() => {
            return String::from_utf8_lossy(&bytes[skip..]).into_owned();
        }
        Err(_) => {}
    }
    local(bytes).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

/// cmd.exe and Windows PowerShell 5.1 write to a pipe in the console code page, which for the
/// new console of an action is the system's OEM code page (437, 857, 866 …), not UTF-8.
#[cfg(windows)]
fn local_text(bytes: &[u8]) -> Option<String> {
    devicemesh_winsession::oem_text(bytes)
}

#[cfg(not(windows))]
fn local_text(_: &[u8]) -> Option<String> {
    None
}

/// The last [`MAX_ACTION_OUTPUT`] characters of the output, without NULs and without blank lines
/// at its ends, and whether characters were left out. A cut start begins with `…`.
pub fn output_tail(text: &str) -> (String, bool) {
    let text = text.replace('\0', "");
    let text = text.trim_matches(|c: char| c == '\n' || c == '\r');
    let count = text.chars().count();
    if count <= MAX_ACTION_OUTPUT {
        return (text.to_owned(), false);
    }
    let skip = count - (MAX_ACTION_OUTPUT - 1);
    let start = text.char_indices().nth(skip).map_or(text.len(), |(i, _)| i);
    (format!("…{}", &text[start..]), true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;

    fn table(text: &str) -> toml::Table {
        let file: toml::Table = toml::from_str(text).unwrap();
        match file.get("actions") {
            Some(toml::Value::Table(t)) => t.clone(),
            _ => toml::Table::new(),
        }
    }

    /// A full path on this system, in a TOML literal string (`'…'`) so Windows backslashes stay.
    const ABS: &str = if cfg!(windows) {
        r"C:\Windows\System32\whoami.exe"
    } else {
        "/bin/true"
    };

    fn with_abs(text: &str) -> String {
        text.replace("{ABS}", ABS)
    }

    #[test]
    fn valid_entries_are_actions_and_bad_ones_are_named() {
        let Parsed { actions, bad, .. } = parse(&table(&with_abs(
            r#"
            [actions.restart-web]
            program = '{ABS}'
            args = ["restart", "nginx"]
            timeout_secs = 120

            [actions.clear-cache]
            program = '{ABS}'

            [actions.Upper]
            program = '{ABS}'

            [actions.relative]
            program = "systemctl"

            [actions.too-long]
            program = '{ABS}'
            timeout_secs = 601

            [actions.zero]
            program = '{ABS}'
            timeout_secs = 0

            [actions.extra]
            program = '{ABS}'
            shell = true

            [actions.no-program]
            args = ["x"]
            "#,
        )));
        let names: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["clear-cache", "restart-web"]);
        let web = &actions[1];
        assert_eq!(web.args, ["restart", "nginx"]);
        assert_eq!(web.timeout, Duration::from_secs(120));
        assert_eq!(actions[0].timeout, Duration::from_secs(60), "the default");
        assert_eq!(bad.len(), 6, "{bad:?}");
        let said = bad.join("\n");
        for word in [
            "Upper: the name",
            "relative: program must be a full path",
            "too-long: timeout_secs must be 1 to 600",
            "zero: timeout_secs",
            "extra: unknown field",
            "no-program: missing field",
        ] {
            assert!(said.contains(word), "{word} in {said}");
        }
    }

    #[test]
    fn at_most_twenty_actions_are_listed() {
        let mut text = String::new();
        for i in 0..25 {
            text += &format!("[actions.a{i:02}]\nprogram = '{ABS}'\n");
        }
        let Parsed { actions, bad, .. } = parse(&table(&text));
        assert_eq!(actions.len(), MAX_ACTIONS);
        assert_eq!(bad.len(), 5);
    }

    #[test]
    fn the_output_keeps_its_last_characters() {
        assert_eq!(output_tail("\nhello\n"), ("hello".into(), false));
        let long = "é".repeat(MAX_ACTION_OUTPUT + 10) + "END";
        let (out, cut) = output_tail(&long);
        assert!(cut);
        assert_eq!(out.chars().count(), MAX_ACTION_OUTPUT);
        assert!(out.starts_with('…') && out.ends_with("END"));
        assert_eq!(output_tail("a\0b").0, "ab");
        let mut t = Capture::default();
        t.push(&vec![b'x'; FULL_BYTES]);
        t.push(b"tail");
        assert_eq!(t.head.len() + t.tail.len(), FULL_BYTES);
        assert_eq!(t.dropped, 4);
        assert!(t.tail.iter().rev().take(4).eq(b"liat".iter()));
    }

    /// A stand-in for the OEM code page 866 of a Russian Windows: only "Привет".
    fn fake_866(bytes: &[u8]) -> Option<String> {
        (bytes == [0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2]).then(|| "Привет".to_owned())
    }

    #[test]
    fn utf8_comes_first_then_the_local_code_page_then_replacement() {
        let none = |_: &[u8]| None;
        // UTF-8 stays, whatever the local code page.
        assert_eq!(
            output_text("Salam, dünya ə".as_bytes(), false, fake_866),
            "Salam, dünya ə"
        );
        assert_eq!(output_text("Привет".as_bytes(), false, fake_866), "Привет");
        // Not UTF-8: the local code page.
        let cp866 = [0x8F, 0xE0, 0xA8, 0xA2, 0xA5, 0xE2];
        assert_eq!(output_text(&cp866, false, fake_866), "Привет");
        // No local code page (Linux, macOS) or it failed: U+FFFD, as before.
        assert!(output_text(&cp866, false, none).contains('\u{fffd}'));
        // A start cut inside a UTF-8 character is still UTF-8 (the tail of "ə", then "x").
        assert_eq!(output_text(&[0x99, b'x'], true, fake_866), "x");
        assert_eq!(output_text(&[0x99, b'x'], false, none), "\u{fffd}x");
        // An end cut inside a character (stopped mid-write) is still UTF-8.
        assert_eq!(
            output_text(&[b'o', b'k', 0xC9], false, fake_866),
            "ok\u{fffd}"
        );
        // A cut capture says so.
        let mut t = Capture::default();
        t.push(b"abc");
        assert_eq!(t.dropped, 0);
        t.push(&vec![b'x'; FULL_BYTES]);
        assert_eq!(t.dropped, 3);
    }

    /// cmd.exe writes `echo` to the pipe in the OEM code page; the result is text again.
    #[cfg(windows)]
    #[test]
    fn cmd_output_in_the_oem_code_page_is_read() {
        let action = Action::plain(
            ActionName::new("cmd-echo").unwrap(),
            r"C:\Windows\System32\cmd.exe".into(),
            vec!["/d".into(), "/c".into(), "echo café".into()],
            Duration::from_secs(30),
        );
        let OpState::Completed { output: Some(out) } = run(&action).state else {
            panic!("cmd did not finish");
        };
        assert!(!out.contains('\u{fffd}'), "{out:?}");
        // "é" is in the OEM code pages of Western and Turkish Windows, such as the CI runner's.
        if matches!(
            devicemesh_winsession::oem_code_page(),
            437 | 850 | 857 | 858
        ) {
            assert_eq!(
                out,
                "exit 0\ncafé",
                "{}",
                devicemesh_winsession::oem_code_page()
            );
        }
    }

    /// This test program itself, run as an action: `--exact NAME` runs one test of it, and the
    /// extra filter `mode-…` (which names no test) says what that child does.
    fn me(test: &str, timeout: Duration, mode: &str) -> Action {
        Action::plain(
            ActionName::new(&format!("t-{}", mode.replace('_', "-"))).unwrap(),
            std::env::current_exe().unwrap(),
            vec![
                "--exact".into(),
                test.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
                "--ignored".into(),
                format!("mode-{mode}"),
            ],
            timeout,
        )
    }

    /// The child side of the tests below. Ignored, so it runs only when a test starts it.
    #[test]
    #[ignore = "run as a child by the action tests"]
    fn child() {
        let mode = std::env::args()
            .find_map(|a| a.strip_prefix("mode-").map(str::to_owned))
            .unwrap_or_default();
        match mode.as_str() {
            "ok" => println!("ACTION-OUTPUT-OK"),
            "fail" => {
                eprintln!("ACTION-ERROR-SAID");
                std::process::exit(3);
            }
            "sleep" => std::thread::sleep(Duration::from_secs(60)),
            // A program that starts another one and waits: both must stop at the time.
            "tree" => {
                let mut late = me("action::tests::child", Duration::from_secs(1), "late");
                late.args.extend(std::env::args().next_back());
                let mut child = Command::new(&late.program)
                    .args(&late.args)
                    .spawn()
                    .unwrap();
                std::thread::sleep(Duration::from_secs(60));
                let _ = child.wait();
            }
            // Started by "tree": leaves a mark unless it is stopped first.
            "late" => {
                std::thread::sleep(Duration::from_secs(4));
                if let Some(mark) = std::env::args()
                    .next_back()
                    .filter(|a| a.contains("dm-mark"))
                {
                    std::fs::write(mark, b"still ran").unwrap();
                }
            }
            // Prints the arguments that follow its mode, one per line.
            "echo" => {
                for a in std::env::args().skip_while(|a| a != "mode-echo").skip(1) {
                    println!("ARG:{a}");
                }
                std::process::exit(0);
            }
            "loud" => {
                let line = "y".repeat(99);
                for _ in 0..2000 {
                    println!("{line}");
                }
                println!("THE-LAST-LINE");
                // Before the test runner's own lines.
                std::process::exit(0);
            }
            _ => {}
        }
    }

    fn run_child(mode: &str, timeout: Duration) -> OpState {
        let _one = serial();
        run(&me("action::tests::child", timeout, mode)).state
    }

    /// One test at a time runs programs: [`stop_running`] stops every action of this process.
    pub(crate) fn serial() -> std::sync::MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(unix)]
    #[test]
    fn a_running_action_stops_when_the_agent_stops() {
        let _one = serial();
        let started = Instant::now();
        let sleeper = std::thread::spawn(|| {
            run(&me("action::tests::child", Duration::from_secs(60), "tree")).state
        });
        while groups().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(20), "never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(stop_running(), 1);
        let OpState::Failed { reason } = sleeper.join().unwrap() else {
            panic!("not failed");
        };
        assert!(reason.starts_with("signal 15"), "{reason}");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(groups().is_empty());
        assert_eq!(stop_running(), 0);
    }

    #[test]
    fn a_program_runs_and_its_output_and_exit_code_come_back() {
        let OpState::Completed { output: Some(out) } = run_child("ok", Duration::from_secs(60))
        else {
            panic!("not completed");
        };
        assert!(out.starts_with("exit 0\n"), "{out}");
        assert!(out.contains("ACTION-OUTPUT-OK"), "{out}");

        let OpState::Failed { reason } = run_child("fail", Duration::from_secs(60)) else {
            panic!("not failed");
        };
        assert!(reason.starts_with("exit 3\n"), "{reason}");
        assert!(reason.contains("ACTION-ERROR-SAID"), "stderr too: {reason}");
    }

    #[test]
    fn a_program_past_its_time_is_stopped() {
        let started = Instant::now();
        let OpState::Failed { reason } = run_child("sleep", Duration::from_secs(1)) else {
            panic!("not failed");
        };
        assert!(reason.starts_with("timeout 1"), "{reason}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "killed, not waited for"
        );
    }

    #[test]
    fn what_a_program_started_stops_with_it_at_its_time() {
        let mark = std::env::temp_dir().join(format!("dm-mark-{}", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        let mut tree = me("action::tests::child", Duration::from_secs(1), "tree");
        // The child hands the mark's path, its last argument, to its own child.
        tree.args.push(mark.display().to_string());
        let started = Instant::now();
        let state = {
            let _one = serial();
            run(&tree).state
        };
        let OpState::Failed { reason } = state else {
            panic!("not failed");
        };
        assert!(reason.starts_with("timeout 1"), "{reason}");
        // The grandchild would write the mark 4 s after it started.
        std::thread::sleep(Duration::from_secs(7).saturating_sub(started.elapsed()));
        assert!(
            !mark.exists(),
            "a program that the action started still ran"
        );
    }

    #[test]
    fn long_output_is_cut_to_its_end() {
        let OpState::Completed { output: Some(out) } = run_child("loud", Duration::from_secs(60))
        else {
            panic!("not completed");
        };
        let body = out.strip_prefix("exit 0\n").unwrap();
        assert_eq!(body.chars().count(), MAX_ACTION_OUTPUT);
        assert!(
            body.starts_with('…') && body.ends_with("THE-LAST-LINE"),
            "{body}"
        );
    }

    #[test]
    fn a_missing_program_and_a_second_run_are_refused() {
        let _one = serial();
        let gone = Action::plain(
            ActionName::new("gone").unwrap(),
            std::env::temp_dir().join("devicemesh-no-such-program"),
            Vec::new(),
            Duration::from_secs(5),
        );
        let OpState::Failed { reason } = run(&gone).state else {
            panic!("not failed");
        };
        assert!(reason.starts_with("the program did not start"), "{reason}");

        let busy = me("action::tests::child", Duration::from_secs(1), "busy");
        let held = Slot::take(busy.name).unwrap();
        assert_eq!(
            run(&busy).state,
            OpState::Failed {
                reason: RUNNING.into()
            }
        );
        drop(held);
        assert!(matches!(run(&busy).state, OpState::Completed { .. }));
    }

    #[test]
    fn the_name_is_looked_up_in_the_file_as_it_is_now() {
        let _one = serial();
        let dir = std::env::temp_dir().join(format!("dm-action-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(&dir);
        let exe = std::env::current_exe().unwrap();
        let exe = exe.to_str().unwrap().replace('\\', "\\\\");
        std::fs::write(
            paths.config(),
            format!(
                "alias = \"x\"\n[actions.say-ok]\nprogram = \"{exe}\"\nargs = [\"--exact\", \
                 \"action::tests::child\", \"--nocapture\", \"--ignored\", \"mode-ok\"]\n"
            ),
        )
        .unwrap();
        let OpState::Completed { output: Some(json) } = list(&paths) else {
            panic!("no listing");
        };
        let listing: ActionListing = serde_json::from_str(&json).unwrap();
        assert_eq!(listing.names, [ActionName::new("say-ok").unwrap()]);
        assert!(matches!(
            run_named(&paths, ActionName::new("say-ok").unwrap(), &[]).state,
            OpState::Completed { .. }
        ));
        assert_eq!(
            run_named(&paths, ActionName::new("rm-everything").unwrap(), &[]).state,
            OpState::Failed {
                reason: UNKNOWN.into()
            }
        );
        // Without a table: an empty list.
        std::fs::write(paths.config(), "alias = \"x\"\n").unwrap();
        assert_eq!(
            list(&paths),
            OpState::Completed {
                output: Some(r#"{"names":[]}"#.into())
            }
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn one(text: &str) -> Result<Action, String> {
        let parsed = parse(&table(&with_abs(text)));
        match (parsed.actions.into_iter().next(), parsed.bad.first()) {
            (Some(a), None) => Ok(a),
            (None, Some(why)) => Err(why.clone()),
            other => panic!("{other:?}"),
        }
    }

    fn bad(text: &str, reason: &str) {
        let why = one(text).unwrap_err();
        assert!(why.contains(reason), "{reason:?} in {why:?}");
    }

    fn vals(pairs: &[(&str, &str)]) -> Vec<ActionValue> {
        pairs
            .iter()
            .map(|(k, v)| ActionValue::new(*k, *v))
            .collect()
    }

    /// The three examples of the README pass the rules, as written there.
    const EXAMPLES: &str = r#"
        [actions.restart-service]
        program = '{ABS}'
        args = ["--no-ask-password", "restart", "{unit}"]
        description = "Restart one of the web services"
        [actions.restart-service.params.unit]
        kind = "choice"
        values = ["nginx.service", "php-fpm.service"]
        label = "Service"

        [actions.tail-log]
        program = '{ABS}'
        args = ["-n", "{lines}", "/var/log/app.log"]
        confirm = false
        [actions.tail-log.params.lines]
        kind = "int"
        min = 1
        max = 2000
        default = 100

        [actions.ping]
        program = '{ABS}'
        args = ["-c", "4", "{host}"]
        confirm = false
        [actions.ping.params.host]
        kind = "text"
        pattern = "[a-z0-9.-]{1,200}"
        max_len = 200
        hint = "example.com"
    "#;

    #[test]
    fn the_readme_examples_are_valid_and_listed_with_their_params() {
        let parsed = parse(&table(&with_abs(EXAMPLES)));
        assert!(parsed.bad.is_empty(), "{:?}", parsed.bad);
        let listing = parsed.listing();
        let names: Vec<&str> = listing.names.iter().map(ActionName::as_str).collect();
        assert_eq!(names, ["ping", "restart-service", "tail-log"]);
        let json = serde_json::to_value(&listing.actions).unwrap();
        assert_eq!(
            json[1],
            serde_json::json!({"name": "restart-service",
                "description": "Restart one of the web services", "confirm": true,
                "params": [{"key": "unit", "label": "Service", "kind": "choice",
                    "values": ["nginx.service", "php-fpm.service"]}]})
        );
        assert_eq!(
            json[2]["params"][0],
            serde_json::json!({"key":"lines","label":"lines","kind":"int","min":1,"max":2000,"default":100})
        );
        assert_eq!(
            json[0]["params"][0],
            serde_json::json!({"key":"host","label":"host","kind":"text","max_len":200,"hint":"example.com"})
        );
        assert_eq!(json[0]["confirm"], false);
        // The pattern stays on the device.
        assert!(!serde_json::to_string(&listing).unwrap().contains("a-z0-9"));
        // A tap on tail-log runs `tail -n 100` at once; ping needs its host.
        let tail = &parsed.actions[2];
        assert_eq!(
            tail.args_for(&[]).unwrap(),
            ["-n", "100", "/var/log/app.log"]
        );
        assert!(!tail.info().needs_values() && !tail.confirm);
        let ping = &parsed.actions[0];
        assert!(ping.info().needs_values());
        assert_eq!(
            ping.args_for(&vals(&[("host", "example.com")])).unwrap(),
            ["-c", "4", "example.com"]
        );
    }

    #[test]
    fn description_and_confirm_are_checked() {
        let a = one("[actions.a]\nprogram = '{ABS}'\ndescription = \"  Clears the cache  \"\nconfirm = false\n").unwrap();
        assert_eq!(a.description.as_deref(), Some("Clears the cache"));
        assert!(!a.confirm && !a.info().confirm);
        let a = one("[actions.a]\nprogram = '{ABS}'\n").unwrap();
        assert!(a.confirm && a.description.is_none());
        bad(
            "[actions.a]\nprogram = '{ABS}'\ndescription = \"   \"\n",
            "description: must be 1 to 200 characters",
        );
        bad(
            &format!(
                "[actions.a]\nprogram = '{{ABS}}'\ndescription = \"{}\"\n",
                "d".repeat(201)
            ),
            "description: must be 1 to 200",
        );
        one(&format!(
            "[actions.a]\nprogram = '{{ABS}}'\ndescription = \"{}\"\n",
            "ə".repeat(200)
        ))
        .unwrap();
        bad(
            "[actions.a]\nprogram = '{ABS}'\ndescription = \"a\\nb\"\n",
            "description: may not hold control characters",
        );
        bad(
            "[actions.a]\nprogram = '{ABS}'\nconfirm = \"no\"\n",
            "invalid type",
        );
        bad(
            "[actions.\"-x\"]\nprogram = '{ABS}'\n",
            "the name may not start with -",
        );
        bad(
            "[actions.\"--history\"]\nprogram = '{ABS}'\n",
            "the name may not start with -",
        );
    }

    const P: &str = "[actions.a]\nprogram = '{ABS}'\nargs = [\"{x}\"]\n[actions.a.params.x]\n";

    #[test]
    fn every_bad_parameter_is_named() {
        for (param, reason) in [
            (
                "kind = \"float\"",
                "params.x: kind must be choice, int or text",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\nfoo = 1",
                "params.x: unknown field",
            ),
            (
                "kind = \"choice\"",
                "params.x: values is required for kind choice",
            ),
            (
                "kind = \"choice\"\nvalues = []",
                "values must hold 1 to 20 choices",
            ),
            (
                "kind = \"choice\"\nvalues = [\"\"]",
                "each of values must be 1 to 100 bytes",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\", \"a\"]",
                "the same choice twice",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\\tb\"]",
                "without control characters",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\"]\ndefault = \"b\"",
                "default must be one of values",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\"]\ndefault = 1",
                "default must be a string",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\"]\nmin = 1",
                "params.x: min is not for kind choice",
            ),
            (
                "kind = \"choice\"\nvalues = [\"a\"]\npattern = \"a\"",
                "pattern is not for kind choice",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\nhint = \"h\"",
                "hint is not for kind int",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\nvalues = [\"1\"]",
                "values is not for kind int",
            ),
            (
                "kind = \"int\"\nmin = 1",
                "min and max are required for kind int",
            ),
            (
                "kind = \"int\"\nmin = 3\nmax = 2",
                "min must not be more than max",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\ndefault = 3",
                "default must be a whole number",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\ndefault = \"1\"",
                "default must be a whole number",
            ),
            (
                "kind = \"int\"\nmin = 1.5\nmax = 2",
                "params.x: invalid type",
            ),
            ("kind = \"text\"", "pattern is required for kind text"),
            (
                "kind = \"text\"\npattern = \"a)|(b\"",
                "params.x: pattern: not valid",
            ),
            (
                "kind = \"text\"\npattern = \"x)|(?:.*\"",
                "params.x: pattern: not valid",
            ),
            ("kind = \"text\"\npattern = \"[\"", "pattern: not valid"),
            (
                "kind = \"text\"\npattern = '\\w{1000}'",
                "pattern: not valid or too complex",
            ),
            (
                "kind = \"text\"\npattern = \"a\"\nmax_len = 0",
                "max_len must be 1 to 200",
            ),
            (
                "kind = \"text\"\npattern = \"a\"\nmax_len = 201",
                "max_len must be 1 to 200",
            ),
            (
                "kind = \"text\"\npattern = \"a\"\nmin = 1",
                "min is not for kind text",
            ),
            (
                "kind = \"text\"\npattern = \"a\"\nvalues = [\"a\"]",
                "values is not for kind text",
            ),
            (
                "kind = \"text\"\npattern = \"a+\"\nhint = \"\"",
                "hint must be 1 to 80 characters",
            ),
            (
                "kind = \"text\"\npattern = \".+\"\ndefault = \"-rf\"",
                "default does not pass",
            ),
            (
                "kind = \"text\"\npattern = \"a+\"\ndefault = \"b\"",
                "default does not pass",
            ),
            (
                "kind = \"text\"\npattern = \"a+\"\nmax_len = 2\ndefault = \"aaa\"",
                "default does not pass",
            ),
            (
                "kind = \"text\"\npattern = \".+\"\ndefault = \"\"",
                "default does not pass",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\nlabel = \"\"",
                "label must be 1 to 40 bytes",
            ),
            (
                &format!(
                    "kind = \"int\"\nmin = 1\nmax = 2\nlabel = \"{}\"",
                    "l".repeat(41)
                ),
                "label must be 1 to 40",
            ),
            (
                "kind = \"int\"\nmin = 1\nmax = 2\nlabel = \"a\\u0007\"",
                "label must be",
            ),
        ] {
            bad(&format!("{P}{param}\n"), reason);
        }
        let hint = format!(
            "kind = \"text\"\npattern = \"a+\"\nhint = \"{}\"\n",
            "h".repeat(81)
        );
        bad(&format!("{P}{hint}"), "hint must be 1 to 80");
        let many: String = (0..21).map(|i| format!("\"c{i}\", ")).collect();
        bad(
            &format!("{P}kind = \"choice\"\nvalues = [{many}]\n"),
            "values must hold 1 to 20 choices",
        );
        bad(
            &format!("{P}kind = \"choice\"\nvalues = [\"{}\"]\n", "v".repeat(101)),
            "each of values must be 1 to 100 bytes",
        );
        // Good ones of each kind, with a label of exactly 40 bytes.
        let a = one(&format!(
            "{P}kind = \"text\"\npattern = \"[a-z]+\"\nmax_len = 200\nhint = \"{}\"\nlabel = \"{}\"\ndefault = \"abc\"\n",
            "h".repeat(80),
            "l".repeat(40)
        ))
        .unwrap();
        assert_eq!(a.params[0].info.label.len(), 40);
        let a = one(&format!("{P}kind = \"int\"\nmin = -5\nmax = -5\n")).unwrap();
        assert_eq!(a.args_for(&vals(&[("x", "-5")])).unwrap(), ["-5"]);
    }

    #[test]
    fn params_are_at_most_five_with_good_keys_and_each_is_used() {
        let mut six =
            String::from("[actions.a]\nprogram = '{ABS}'\nargs = [\"{a}{b}{c}{d}{e}{f}\"]\n");
        for k in ["a", "b", "c", "d", "e", "f"] {
            six += &format!("[actions.a.params.{k}]\nkind = \"int\"\nmin = 0\nmax = 1\n");
        }
        bad(&six, "more than 5 params");
        bad(
            "[actions.a]\nprogram = '{ABS}'\nargs = [\"{Bad}\"]\n[actions.a.params.Bad]\nkind = \"int\"\nmin = 0\nmax = 1\n",
            "params: the key Bad must be 1 to 32 characters",
        );
        bad(
            &format!(
                "{P}kind = \"int\"\nmin = 0\nmax = 1\n[actions.a.params.y]\nkind = \"int\"\nmin = 0\nmax = 1\n"
            ),
            "params.y: no argument uses {y}",
        );
        bad(
            "[actions.a]\nprogram = '{ABS}'\nparams.x = 3\n",
            "params.x: invalid type",
        );
        // In key order, whatever the order in the file.
        let a = one(
            "[actions.a]\nprogram = '{ABS}'\nargs = [\"{zz}\", \"{aa}\"]\n[actions.a.params.zz]\nkind = \"int\"\nmin = 0\nmax = 9\n[actions.a.params.aa]\nkind = \"int\"\nmin = 0\nmax = 9\n",
        )
        .unwrap();
        let keys: Vec<&str> = a.params.iter().map(|p| p.info.key.as_str()).collect();
        assert_eq!(keys, ["aa", "zz"]);
        assert_eq!(
            a.args_for(&vals(&[("zz", "1"), ("aa", "2")])).unwrap(),
            ["1", "2"]
        );
    }

    #[test]
    fn placeholders_take_text_around_several_and_escapes() {
        let entry = |args: &str| {
            format!(
                "[actions.a]\nprogram = '{{ABS}}'\nargs = {args}\n\
                 [actions.a.params.x]\nkind = \"choice\"\nvalues = [\"v1\", \"{{y}}\"]\n\
                 [actions.a.params.y]\nkind = \"int\"\nmin = 0\nmax = 99\ndefault = 7\n"
            )
        };
        let a = one(&entry(
            r#"["--unit={x}.service", "{x}-{y}-{x}", "{{x}}", "a}}b{{", "plain"]"#,
        ))
        .unwrap();
        assert_eq!(
            a.args_for(&vals(&[("x", "v1")])).unwrap(),
            ["--unit=v1.service", "v1-7-v1", "{x}", "a}b{", "plain"]
        );
        // An inserted value is never read again for placeholders.
        assert_eq!(
            a.args_for(&vals(&[("x", "{y}"), ("y", "3")])).unwrap(),
            ["--unit={y}.service", "{y}-3-{y}", "{x}", "a}b{", "plain"]
        );
        for (args, reason) in [
            (r#"["{x}", "{y}", "{"]"#, "a { without its }"),
            (r#"["{x}", "{y}", "a}"]"#, "a single { or }"),
            (r#"["{x}", "{y}", "{}"]"#, "a single { or }"),
            (r#"["{x}", "{y}", "{ x}"]"#, "a single { or }"),
            (
                r#"["{x}", "{y}", "{z}"]"#,
                "the argument's {z} names no parameter",
            ),
            (r#"["{x}{y}{{z}"]"#, "a single { or }"),
        ] {
            bad(&entry(args), reason);
        }
    }

    /// An entry without `params` keeps its arguments as written, braces too, as in 1.10.
    #[test]
    fn braces_without_params_stay_as_written() {
        let a = one("[actions.a]\nprogram = '{ABS}'\nargs = [\"{print $1}\", \"{\", \"}}\"]\n")
            .unwrap();
        assert_eq!(a.args, ["{print $1}", "{", "}}"]);
        assert_eq!(a.args_for(&[]).unwrap(), ["{print $1}", "{", "}}"]);
        // Values for an entry without params are refused.
        assert_eq!(
            a.args_for(&vals(&[("x", "1")])).unwrap_err(),
            "unknown value name x"
        );
    }

    #[test]
    fn values_never_go_to_a_shell_or_an_interpreter() {
        for name in INTERPRETERS {
            for program in [
                format!("/usr/bin/{name}"),
                format!(r"C:\Tools\{}.EXE", name.to_uppercase()),
            ] {
                assert!(is_interpreter(&program), "{program}");
            }
        }
        for program in [
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "/usr/bin/python3.12",
            "/usr/local/bin/Bash",
            "/bin/sh",
        ] {
            assert!(is_interpreter(program), "{program}");
        }
        for program in [
            "/usr/bin/systemctl",
            "/usr/bin/tail",
            "/bin/ping",
            r"C:\x\shutdown.exe",
            "/usr/bin/shx",
        ] {
            assert!(!is_interpreter(program), "{program}");
        }
        // With params the entry is bad; without, as before.
        #[cfg(unix)]
        {
            let shell = "[actions.a]\nprogram = \"/bin/sh\"\nargs = [\"-c\", \"echo {x}\"]\n[actions.a.params.x]\nkind = \"choice\"\nvalues = [\"a\"]\n";
            bad(shell, SHELL);
            one("[actions.a]\nprogram = \"/bin/sh\"\nargs = [\"-c\", \"echo {x}\"]\n").unwrap();
        }
        #[cfg(windows)]
        bad(
            "[actions.a]\nprogram = 'C:\\Windows\\System32\\cmd.exe'\nargs = [\"/c\", \"{x}\"]\n[actions.a.params.x]\nkind = \"choice\"\nvalues = [\"a\"]\n",
            SHELL,
        );
    }

    /// A link to a shell is a shell.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_shell_is_refused_with_values() {
        let dir = std::env::temp_dir().join(format!("dm-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("run-it");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/bin/sh", &link).unwrap();
        let text = format!(
            "[actions.a]\nprogram = '{}'\nargs = [\"{{x}}\"]\n[actions.a.params.x]\nkind = \"choice\"\nvalues = [\"a\"]\n",
            link.display()
        );
        assert_eq!(parse(&table(&text)).bad, [format!("a: {SHELL}")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn values_action() -> Action {
        one(
            "[actions.a]\nprogram = '{ABS}'\nargs = [\"{c}\", \"{n}\", \"{t}\"]\n\
             [actions.a.params.c]\nkind = \"choice\"\nvalues = [\"red\", \"green blue\"]\n\
             [actions.a.params.n]\nkind = \"int\"\nmin = -10\nmax = 2000\n\
             [actions.a.params.t]\nkind = \"text\"\npattern = \"[a-z]+|x[0-9]\"\nmax_len = 8\n",
        )
        .unwrap()
    }

    #[test]
    fn values_are_checked_against_the_entry() {
        let a = values_action();
        let run = |c: &str, n: &str, t: &str| a.args_for(&vals(&[("c", c), ("n", n), ("t", t)]));
        assert_eq!(run("red", "5", "abc").unwrap(), ["red", "5", "abc"]);
        assert_eq!(
            run("green blue", "007", "x1").unwrap(),
            ["green blue", "7", "x1"]
        );
        assert_eq!(run("red", "-10", "abc").unwrap()[1], "-10");
        assert_eq!(run("red", "-0", "abc").unwrap()[1], "0");
        assert_eq!(
            run("Red", "5", "abc").unwrap_err(),
            "value for c: not one of the choices"
        );
        assert_eq!(
            run("red ", "5", "abc").unwrap_err(),
            "value for c: not one of the choices"
        );
        let range = "value for n: must be a whole number from -10 to 2000";
        for n in [
            "+5",
            " 5",
            "5 ",
            "",
            "-",
            "--5",
            "5.0",
            "2001",
            "-11",
            "1e3",
            "99999999999999999999",
            "0x10",
            "٥",
        ] {
            assert_eq!(run("red", n, "abc").unwrap_err(), range, "{n:?}");
        }
        let rule = "value for t: does not match the rule for this value";
        // The whole value must match: `[a-z]+|x[0-9]` is not allowed to match only a part.
        for t in ["abc1", "1abc", "x12", "ab c", "a\nb", "a\0", "-x", ""] {
            assert_eq!(run("red", "5", t).unwrap_err(), rule, "{t:?}");
        }
        assert_eq!(
            run("red", "5", "abcdefghi").unwrap_err(),
            "value for t: too long"
        );
        // The pattern is never in a reason.
        assert!(!run("red", "5", "A").unwrap_err().contains("a-z"));
    }

    #[test]
    fn unknown_repeated_and_missing_values_are_refused() {
        let a = values_action();
        assert_eq!(
            a.args_for(&vals(&[("c", "red"), ("n", "1"), ("t", "a"), ("zz", "1")]))
                .unwrap_err(),
            "unknown value name zz"
        );
        assert_eq!(
            a.args_for(&vals(&[("c", "red"), ("c", "red"), ("n", "1")]))
                .unwrap_err(),
            "value c given twice"
        );
        assert_eq!(
            a.args_for(&vals(&[("c", "red"), ("n", "1")])).unwrap_err(),
            "missing value for t"
        );
        // A bot before 1.11 sends the name only.
        assert_eq!(
            a.args_for(&[]).unwrap_err(),
            devicemesh_protocol::NEEDS_VALUES
        );
    }

    #[test]
    fn defaults_fill_what_is_not_sent_and_an_old_bot_runs_with_them() {
        let a = one(
            "[actions.a]\nprogram = '{ABS}'\nargs = [\"{c}\", \"{n}\", \"{t}\"]\n\
             [actions.a.params.c]\nkind = \"choice\"\nvalues = [\"red\", \"green\"]\ndefault = \"green\"\n\
             [actions.a.params.n]\nkind = \"int\"\nmin = 1\nmax = 9\ndefault = 3\n\
             [actions.a.params.t]\nkind = \"text\"\npattern = \"[a-z]+\"\ndefault = \"abc\"\n",
        )
        .unwrap();
        assert!(!a.info().needs_values());
        assert_eq!(a.args_for(&[]).unwrap(), ["green", "3", "abc"]);
        assert_eq!(
            a.args_for(&vals(&[("n", "9")])).unwrap(),
            ["green", "9", "abc"]
        );
    }

    /// Reasons, in the listing, are at most 20 of at most 160 characters without control characters.
    #[test]
    fn bad_reasons_are_capped() {
        let mut text = String::new();
        for i in 0..30 {
            text += &format!(
                "[actions.\"B{i}\\u0007{}\"]\nprogram = \"x\"\n",
                "y".repeat(300)
            );
        }
        let parsed = parse(&table(&text));
        assert_eq!(parsed.bad.len(), MAX_BAD);
        for r in &parsed.bad {
            assert!(r.chars().count() <= MAX_BAD_REASON + 1, "{r}");
            assert!(!r.chars().any(char::is_control), "{r:?}");
        }
    }

    /// The listing stays within its budget: an entry past it is left out, named as too large,
    /// and refused by `run_named` too. Even a listing full of quotes and backslashes fits in a
    /// signed result.
    #[test]
    fn the_listing_stays_within_its_budget() {
        let mut text = String::new();
        let value = "\\\"".repeat(49);
        let choices: String = (0..MAX_CHOICES)
            .map(|i| format!("'{i:02}{value}', "))
            .collect();
        for i in 0..MAX_ACTIONS {
            text += &format!(
                "[actions.big-{i:02}]\nprogram = '{{ABS}}'\nargs = [\"{{v}}\"]\n\
                 description = '{}'\n\
                 [actions.big-{i:02}.params.v]\nkind = \"choice\"\nvalues = [{choices}]\nlabel = '{}'\n",
                "\"\\".repeat(100),
                "\"\\".repeat(20)
            );
        }
        let parsed = parse(&table(&with_abs(&text)));
        assert!(!parsed.too_large.is_empty());
        assert!(!parsed.actions.is_empty());
        let listing = parsed.listing();
        assert!(escaped_len(&listing) <= MAX_LISTING_ESCAPED);
        let dropped = parsed.too_large[0];
        assert!(!listing.names.contains(&dropped));
        assert!(
            listing.bad.contains(&format!("{dropped}: {TOO_LARGE}")),
            "{:?}",
            listing.bad
        );
        // In a signed result envelope it fits.
        let key = devicemesh_protocol::generate_signing_key().unwrap();
        let result = devicemesh_protocol::OpResult {
            command_id: devicemesh_protocol::CommandId::new(),
            device_id: devicemesh_protocol::DeviceId::new(),
            op: devicemesh_protocol::Op::ActionList,
            seq: u64::MAX,
            state: OpState::Completed {
                output: Some(serde_json::to_string(&listing).unwrap()),
            },
            at: u64::MAX,
            run_id: None,
            output_cut: None,
        };
        let env =
            devicemesh_protocol::Envelope::seal(devicemesh_protocol::Kind::Result, &result, &key)
                .unwrap();
        assert!(env.to_bytes().len() < devicemesh_protocol::MAX_ENVELOPE_BYTES);
        // `run_named` agrees with the listing.
        let dir = std::env::temp_dir().join(format!("dm-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(&dir);
        std::fs::write(paths.config(), with_abs(&text)).unwrap();
        assert_eq!(
            run_named(&paths, dropped, &vals(&[("v", "00")])).state,
            OpState::Failed {
                reason: TOO_LARGE.into()
            }
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_long_output_keeps_its_start_and_end() {
        let mut c = Capture::default();
        c.push(&vec![b'a'; HEAD_BYTES - 1]);
        // "ə" (2 bytes) across the start's end: the start ends before it.
        c.push("ə".as_bytes());
        c.push(&vec![b'm'; 2 * FULL_BYTES]);
        c.push(b"\nTHE-END");
        let (whole, shown, cut) = c.texts(|_| None);
        assert!(cut);
        assert_eq!(c.dropped, (2 * FULL_BYTES + 1 + 8 - TAIL_BYTES) as u64);
        let marker = format!("\n… {} bytes cut …\n", c.dropped);
        let (head, tail) = whole.split_once(&marker).unwrap();
        assert_eq!(head, "a".repeat(HEAD_BYTES - 1));
        assert!(tail.ends_with("\nTHE-END"));
        assert_eq!(tail.len(), TAIL_BYTES);
        assert!(shown.starts_with('…') && shown.ends_with("THE-END"));
        assert_eq!(shown.chars().count(), MAX_ACTION_OUTPUT);
        // A short output is kept whole and not cut.
        let mut c = Capture::default();
        c.push(b"one\ntwo\n");
        assert_eq!(
            c.texts(|_| None),
            ("one\ntwo\n".into(), "one\ntwo".into(), false)
        );
        // Longer than the shown end but kept whole.
        let mut c = Capture::default();
        c.push(&vec![b'z'; 5000]);
        let (whole, _, cut) = c.texts(|_| None);
        assert!(cut && whole.len() == 5000);
    }

    #[test]
    fn a_kept_output_is_found_by_its_run_until_it_goes() {
        let name = ActionName::new("k").unwrap();
        let other = ActionName::new("other").unwrap();
        let t0 = Instant::now();
        let mut k = KeptOutputs::default();
        k.keep(name, 1000, "first".into(), t0);
        k.keep(other, 7, "o".into(), t0);
        assert_eq!(k.get(name, 1000, t0).as_deref(), Some("first"));
        assert_eq!(k.get(name, 999, t0), None, "another run");
        // The next run replaces it.
        k.keep(name, 2000, "second".into(), t0);
        assert_eq!(k.get(name, 1000, t0), None);
        assert_eq!(k.get(name, 2000, t0).as_deref(), Some("second"));
        // 30 minutes after the end it is gone.
        let late = t0 + KEEP_FOR;
        assert_eq!(
            k.get(name, 2000, late - Duration::from_secs(1)).as_deref(),
            Some("second")
        );
        assert_eq!(k.get(name, 2000, late), None);
        assert_eq!(k.get(other, 7, late), None);
        // At most 4 MiB together: the oldest goes first.
        let mut k = KeptOutputs::default();
        for i in 0..5u8 {
            let n = ActionName::new(&format!("n{i}")).unwrap();
            k.keep(n, u64::from(i), "x".repeat(FULL_BYTES), t0);
        }
        assert_eq!(k.get(ActionName::new("n0").unwrap(), 0, t0), None);
        assert!(k.get(ActionName::new("n1").unwrap(), 1, t0).is_some());
        assert!(k.get(ActionName::new("n4").unwrap(), 4, t0).is_some());
    }

    pub(crate) fn echo_config(dir: &std::path::Path) -> Paths {
        std::fs::create_dir_all(dir).unwrap();
        let paths = Paths::new(dir);
        let exe = std::env::current_exe().unwrap();
        std::fs::write(
            paths.config(),
            format!(
                "alias = \"x\"\n[actions.echo-it]\nprogram = '{}'\nargs = [\"--exact\", \
                 \"action::tests::child\", \"--nocapture\", \"--ignored\", \"mode-echo\", \
                 \"word={{word}}\", \"n={{n}}\"]\n\
                 [actions.echo-it.params.word]\nkind = \"text\"\npattern = '[a-z ;|$]+'\n\
                 [actions.echo-it.params.n]\nkind = \"int\"\nmin = 1\nmax = 9\ndefault = 4\n",
                exe.display()
            ),
        )
        .unwrap();
        paths
    }

    /// A real program gets the values as whole arguments, with no shell between.
    #[test]
    fn a_run_with_values_passes_them_as_arguments() {
        let _one = serial();
        let dir = std::env::temp_dir().join(format!("dm-values-{}", std::process::id()));
        let paths = echo_config(&dir);
        let name = ActionName::new("echo-it").unwrap();
        let ran = run_named(&paths, name, &vals(&[("word", "a b; rm $x | y")]));
        let OpState::Completed { output: Some(out) } = &ran.state else {
            panic!("{ran:?}");
        };
        assert!(out.contains("ARG:word=a b; rm $x | y\n"), "{out}");
        assert!(out.contains("ARG:n=4"), "the default: {out}");
        assert_eq!(ran.cut, Some(false));
        let run_id = ran.run_id.unwrap();
        assert!(kept_output(name, run_id).unwrap().contains("ARG:word=a b"));
        // A refused run keeps the last output.
        let refused = run_named(&paths, name, &vals(&[("word", "A")]));
        assert_eq!(refused.run_id, None);
        assert_eq!(
            refused.state,
            OpState::Failed {
                reason: "value for word: does not match the rule for this value".into()
            }
        );
        assert!(kept_output(name, run_id).is_some());
        assert_eq!(kept_output(name, run_id + 1), None);
        assert_eq!(
            run_named(&paths, name, &[]).state,
            OpState::Failed {
                reason: devicemesh_protocol::NEEDS_VALUES.into()
            }
        );
        // The next run that starts replaces it.
        let again = run_named(&paths, name, &vals(&[("word", "b"), ("n", "09")]));
        assert!(
            matches!(&again.state, OpState::Completed { output: Some(o) } if o.contains("ARG:n=9"))
        );
        assert_eq!(kept_output(name, run_id), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_cut_output_says_so_and_is_kept_whole() {
        let _one = serial();
        let a = me("action::tests::child", Duration::from_secs(60), "loud");
        let ran = run(&a);
        assert_eq!(ran.cut, Some(true));
        let whole = kept_output(a.name, ran.run_id.unwrap()).unwrap();
        assert!(whole.contains(&format!("{}\n", "y".repeat(99))));
        assert!(whole.contains("THE-LAST-LINE"));
        assert!(whole.len() > 2000 * 100);
    }

    /// The TOML examples of the README's ready actions are valid, each entry that this OS can
    /// run (a full path here).
    #[test]
    fn the_readme_examples_pass_the_rules() {
        // A Windows checkout may have CRLF line ends.
        let readme = include_str!("../../../README.md").replace("\r\n", "\n");
        let section = readme
            .split("### Ready actions")
            .nth(1)
            .and_then(|s| s.split("\n### ").next())
            .unwrap();
        let mut checked = 0;
        for block in section.split("```toml\n").skip(1) {
            let text = block.split("```").next().unwrap();
            let parsed = parse(&table(text));
            let file: toml::Table = toml::from_str(text).unwrap();
            let entries = file["actions"].as_table().unwrap();
            for (name, entry) in entries {
                let program = PathBuf::from(entry["program"].as_str().unwrap());
                if program.is_absolute() {
                    assert!(
                        parsed.actions.iter().any(|a| a.name.as_str() == name),
                        "{name}: {:?}",
                        parsed.bad
                    );
                    checked += 1;
                }
            }
        }
        // Windows runs the three Windows entries; Linux and macOS the others.
        assert!(checked >= if cfg!(windows) { 3 } else { 5 }, "{checked}");
    }
}
