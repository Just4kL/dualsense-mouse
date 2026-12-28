//! Voice-command / intent router: deterministic translation of a recognized
//! utterance into a machine-readable [`CommandPlan`] (actions + command code).
//!
//! The audio front-end ([`crate::voice`]) produces clean speech segments, an
//! ASR backend turns them into text, and this module turns the text into a
//! **command code** that an OS executor (in Just4Sense or another host) can
//! carry out without re-implementing the routing logic:
//!
//! ```text
//! microphone → voice (16 kHz mono, denoise, VAD) → ASR (CPU/Vulkan) → command::plan_command()
//!            → CommandPlan { actions, code, to_json() } → executor (browser, Windows Search, volume)
//! ```
//!
//! Supported command families (RU + basic EN):
//! - **sites**: «включи ютуб» → `OPEN_URL https://www.youtube.com/` (default browser);
//! - **web search**: «найди картину Моне», «загугли …», explicit «в интернете»;
//! - **PC search**: «найди калькулятор», «найди приложение Rhapsody» → Windows Search;
//! - **hybrid search**: «Найди Rhapsody — A Musical Adventure» → PC search for an
//!   executable **and** web search;
//! - **sensitive / private requests**: adult-sensitive wording or explicit
//!   «инкогнито/приватно» forces [`BrowserMode::Incognito`] and DuckDuckGo
//!   (no history tail; search engine is never Google in private mode);
//! - **system volume**: «убавь звук», «прибавь звук», «сделай тише/громче»,
//!   «выключи/включи звук», «установи громкость 40», EN «volume up/down/mute».
//!
//! The module is **pure** (no process spawning, no network, no OS calls); it
//! only emits the plan/code.  Executing the plan is the host's responsibility;
//! see `docs/COMMAND-ROUTER.md` for the executor contract (including how to
//! open a private browser window reliably).  All rules are deterministic and
//! work offline; no model files or dependencies are required.

/// Schema tag put at the top of the textual command code / JSON.
pub const COMMAND_SCHEMA: &str = "dsm.command.v1";

/// High-level intent of a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandIntent {
    /// Open a known site/domain in a browser.
    OpenSite,
    /// Search the internet (DuckDuckGo or Google).
    WebSearch,
    /// Search the local PC (Windows Search window / executable lookup).
    PcSearch,
    /// Search both the PC and the internet.
    HybridSearch,
    /// Increase system volume by a step.
    VolumeUp,
    /// Decrease system volume by a step.
    VolumeDown,
    /// Set system volume to an absolute percentage.
    VolumeSet,
    /// Mute system sound.
    Mute,
    /// Unmute system sound.
    Unmute,
    /// The utterance could not be mapped; ask the user to repeat/clarify.
    Unknown,
}

impl CommandIntent {
    /// Stable machine code of the intent.
    pub const fn code(self) -> &'static str {
        match self {
            Self::OpenSite => "open_site",
            Self::WebSearch => "web_search",
            Self::PcSearch => "pc_search",
            Self::HybridSearch => "hybrid_search",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::VolumeSet => "volume_set",
            Self::Mute => "mute",
            Self::Unmute => "unmute",
            Self::Unknown => "unknown",
        }
    }
}

/// Privacy mode of the whole plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrivacyMode {
    /// Normal browser/search behaviour.
    Normal,
    /// Private/incognito browsing; no history, DuckDuckGo search only.
    Private,
}

impl PrivacyMode {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Private => "private",
        }
    }
}

/// Supported search engines.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchEngine {
    /// DuckDuckGo (privacy-friendly; forced in private mode).
    DuckDuckGo,
    /// Google (only in normal mode).
    Google,
}

impl SearchEngine {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
        }
    }

    /// Display name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Google => "Google",
        }
    }

    /// Builds a search URL for a query (percent-encoded UTF-8).
    pub fn search_url(self, query: &str) -> String {
        let q = percent_encode(query);
        match self {
            Self::DuckDuckGo => format!("https://duckduckgo.com/?q={q}"),
            Self::Google => format!("https://www.google.com/search?q={q}"),
        }
    }
}

/// Browser mode requested by an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BrowserMode {
    /// System default browser (normal window).
    Default,
    /// Private/incognito window; must not leave history.
    Incognito,
}

impl BrowserMode {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Incognito => "incognito",
        }
    }
}

/// How the local PC should be searched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PcSearchScope {
    /// Windows Search window with the query typed in (apps, files, settings).
    WindowsSearch,
}

impl PcSearchScope {
    /// Stable machine code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::WindowsSearch => "windows_search",
        }
    }
}

/// One executable action in a [`CommandPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandAction {
    /// Open an URL in a browser window (default or incognito).
    OpenUrl {
        /// Absolute URL (`https://…`).
        url: String,
        /// Browser window mode.
        browser: BrowserMode,
    },
    /// Run a web search in the chosen engine/browser.
    WebSearch {
        /// Search query.
        query: String,
        /// Search engine (DuckDuckGo for private plans).
        engine: SearchEngine,
        /// Browser window mode.
        browser: BrowserMode,
    },
    /// Open the Windows Search window with the query and/or look for an app.
    PcSearch {
        /// Text to type into Windows Search.
        query: String,
        /// Search scope.
        scope: PcSearchScope,
        /// Whether the executor should bring up the Windows Search UI.
        open_windows_search: bool,
        /// Whether the executor should look for an executable/installed app.
        executable_hint: bool,
    },
    /// Change system volume by `delta_percent` (−100…+100, relative).
    VolumeStep {
        /// Relative volume change in percentage points.
        delta_percent: i16,
    },
    /// Set system volume to an absolute percentage (0…100).
    SetVolume {
        /// Target volume.
        percent: u8,
    },
    /// Mute or unmute the system output.
    SetMute {
        /// `true` = mute, `false` = unmute.
        muted: bool,
    },
    /// Ask the user to clarify/repeat.
    Clarify {
        /// Question to speak/display.
        question: String,
    },
}

impl CommandAction {
    /// Stable action kind code.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::OpenUrl { .. } => "OPEN_URL",
            Self::WebSearch { .. } => "WEB_SEARCH",
            Self::PcSearch { .. } => "PC_SEARCH",
            Self::VolumeStep { .. } => "VOLUME_STEP",
            Self::SetVolume { .. } => "SET_VOLUME",
            Self::SetMute { .. } => "SET_MUTE",
            Self::Clarify { .. } => "CLARIFY",
        }
    }

    /// Stable machine-readable line for this action (values are quoted).
    pub fn code_line(&self) -> String {
        match self {
            Self::OpenUrl { url, browser } => {
                format!("OPEN_URL browser={} url=\"{}\"", browser.code(), escape_value(url))
            }
            Self::WebSearch { query, engine, browser } => format!(
                "WEB_SEARCH engine={} browser={} query=\"{}\"",
                engine.code(),
                browser.code(),
                escape_value(query)
            ),
            Self::PcSearch { query, scope, open_windows_search, executable_hint } => format!(
                "PC_SEARCH scope={} open_window={} executable_hint={} query=\"{}\"",
                scope.code(),
                open_windows_search,
                executable_hint,
                escape_value(query)
            ),
            Self::VolumeStep { delta_percent } => format!("VOLUME_STEP delta_percent={delta_percent}"),
            Self::SetVolume { percent } => format!("SET_VOLUME percent={percent}"),
            Self::SetMute { muted } => format!("SET_MUTE muted={muted}"),
            Self::Clarify { question } => format!("CLARIFY question=\"{}\"", escape_value(question)),
        }
    }
}

/// Complete deterministic plan for one recognized utterance.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandPlan {
    /// Schema tag (`dsm.command.v1`).
    pub schema: &'static str,
    /// Original utterance as received from ASR.
    pub utterance: String,
    /// Normalized lowercase utterance (ё→е, whitespace collapsed).
    pub normalized: String,
    /// Detected intent.
    pub intent: CommandIntent,
    /// Privacy mode (`private` forces incognito and DuckDuckGo).
    pub privacy: PrivacyMode,
    /// Search engine used by web/hybrid actions, if any.
    pub engine: Option<SearchEngine>,
    /// Rule-match confidence `0..=1` (not a statistical probability).
    pub confidence: f32,
    /// Actions to execute, in order.
    pub actions: Vec<CommandAction>,
    /// Short reply the voice assistant can show or speak.
    pub reply: String,
    /// Stable textual command code for the executor.
    pub code: String,
}

impl CommandPlan {
    /// Rebuilds the textual command code from the plan fields.
    pub fn command_code(&self) -> String {
        let mut out = String::from("DSM-CMD v1\n");
        out.push_str(&format!("intent={}\n", self.intent.code()));
        out.push_str(&format!("privacy={}\n", self.privacy.code()));
        out.push_str(&format!(
            "engine={}\n",
            self.engine.map(SearchEngine::code).unwrap_or("none")
        ));
        out.push_str(&format!("confidence={:.2}\n", self.confidence));
        for action in &self.actions {
            out.push_str("action:");
            out.push_str(&action.code_line());
            out.push('\n');
        }
        out.trim_end().to_string()
    }

    /// Serializes the full plan to JSON (hand-written, dependency-free).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        out.push_str(&format!("\"schema\":\"{}\",", json_escape(self.schema)));
        out.push_str(&format!("\"utterance\":\"{}\",", json_escape(&self.utterance)));
        out.push_str(&format!("\"normalized\":\"{}\",", json_escape(&self.normalized)));
        out.push_str(&format!("\"intent\":\"{}\",", self.intent.code()));
        out.push_str(&format!("\"privacy\":\"{}\",", self.privacy.code()));
        match self.engine {
            Some(engine) => out.push_str(&format!("\"engine\":\"{}\",", engine.code())),
            None => out.push_str("\"engine\":null,"),
        }
        out.push_str(&format!("\"confidence\":{:.2},", self.confidence));
        out.push_str(&format!("\"reply\":\"{}\",", json_escape(&self.reply)));
        out.push_str("\"actions\":[");
        for (i, action) in self.actions.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&action_to_json(action));
        }
        out.push_str("],");
        out.push_str(&format!("\"code\":\"{}\"", json_escape(&self.code)));
        out.push('}');
        out
    }
}

/// Configuration for [`plan_command_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandConfig {
    /// Search engine used for normal (non-private) web/hybrid searches.
    pub web_engine: SearchEngine,
    /// Relative volume step for «убавь/прибавь звук» (1…=50).
    pub volume_step_percent: i16,
}

impl Default for CommandConfig {
    fn default() -> Self {
        Self {
            web_engine: SearchEngine::DuckDuckGo,
            volume_step_percent: 10,
        }
    }
}

/// Plans a command using the default configuration.
pub fn plan_command(utterance: &str) -> CommandPlan {
    plan_command_with(utterance, CommandConfig::default())
}

/// Plans a command using a custom configuration.
///
/// The function never panics and never performs I/O; empty or unrecognized
/// input returns [`CommandIntent::Unknown`] with a `CLARIFY` action.
pub fn plan_command_with(utterance: &str, config: CommandConfig) -> CommandPlan {
    let normalized = normalize_text(utterance);
    let work = strip_wake_and_polite(&normalized);
    let folded = fold(&work);

    let plan = CommandPlan {
        schema: COMMAND_SCHEMA,
        utterance: utterance.to_string(),
        normalized: normalized.clone(),
        intent: CommandIntent::Unknown,
        privacy: PrivacyMode::Normal,
        engine: None,
        confidence: 0.0,
        actions: Vec::new(),
        reply: String::new(),
        code: String::new(),
    };

    if folded.is_empty() {
        return finish_unknown(plan);
    }

    // 1. System volume / mute commands.
    if let Some(plan) = try_volume(&work, config, plan.clone()) {
        return finish(plan);
    }

    // 2. Explicit web-search verbs («загугли», «поищи в интернете», «search web …»).
    if let Some(plan) = try_explicit_web_search(&work, config, plan.clone()) {
        return finish(plan);
    }

    // 3. Open/launch verbs («включи ютуб», «открой сайт …»).
    if let Some(plan) = try_open(&work, config, plan.clone()) {
        return finish(plan);
    }

    // 4. Find/search verbs («найди …», «find …»).
    if let Some(plan) = try_find(&work, config, plan.clone()) {
        return finish(plan);
    }

    finish_unknown(plan)
}

// ---------------------------------------------------------------------------
// Plan finalization
// ---------------------------------------------------------------------------

fn finish(mut plan: CommandPlan) -> CommandPlan {
    if plan.privacy == PrivacyMode::Private {
        // Private mode is always DuckDuckGo; never leave Google in incognito.
        for action in plan.actions.iter_mut() {
            if let CommandAction::WebSearch { engine, browser, .. } = action {
                *engine = SearchEngine::DuckDuckGo;
                *browser = BrowserMode::Incognito;
            }
            if let CommandAction::OpenUrl { browser, .. } = action {
                *browser = BrowserMode::Incognito;
            }
        }
        plan.engine = plan.engine.map(|_| SearchEngine::DuckDuckGo);
        if plan.engine.is_none() && plan.actions.iter().any(|a| matches!(a, CommandAction::WebSearch { .. })) {
            plan.engine = Some(SearchEngine::DuckDuckGo);
        }
    }
    plan.code = plan.command_code();
    plan
}

fn finish_unknown(mut plan: CommandPlan) -> CommandPlan {
    plan.intent = CommandIntent::Unknown;
    plan.confidence = 0.1;
    plan.reply = "Не расслышал команду. Повторите, пожалуйста.".to_string();
    plan.actions = vec![CommandAction::Clarify {
        question: plan.reply.clone(),
    }];
    plan.code = plan.command_code();
    plan
}

fn clarify(mut plan: CommandPlan, question: &str) -> CommandPlan {
    plan.intent = CommandIntent::Unknown;
    plan.confidence = 0.3;
    plan.reply = question.to_string();
    plan.actions = vec![CommandAction::Clarify {
        question: question.to_string(),
    }];
    plan.code = plan.command_code();
    plan
}

// ---------------------------------------------------------------------------
// Normalization helpers
// ---------------------------------------------------------------------------

fn normalize_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let ch = match ch {
            'ё' | 'Ё' => 'е',
            _ => ch,
        };
        if ch.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            for low in ch.to_lowercase() {
                out.push(low);
            }
        }
    }
    out.trim().to_string()
}

fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for low in ch.to_lowercase() {
                out.push(low);
            }
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

fn trim_separators(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '—' | '–' | '!' | '?' | '.'))
}

fn trim_query(query: &str) -> String {
    let mut s = query.trim();
    s = s.trim_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '!' | '?'));
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let quoted = (bytes[0] == b'"' && bytes[s.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[s.len() - 1] == b'\'');
        if quoted {
            s = &s[1..s.len() - 1];
        }
    }
    s.trim().trim_end_matches(['.', '!', '?', ',', ';']).trim().to_string()
}

fn strip_wake_and_polite(normalized: &str) -> String {
    let mut s = normalized.trim().to_string();
    loop {
        let mut changed = false;
        for wake in ["эй джарвис", "hey jarvis", "джарвис", "jarvis", "гарвис"] {
            if let Some(rest) = s.strip_prefix(wake) {
                if rest.is_empty()
                    || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '-' | '!' | '?'))
                {
                    s = trim_separators(rest).to_string();
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            continue;
        }
        for polite in ["пожалуйста", "please", "можешь", "слушай", "давай"] {
            if let Some(rest) = s.strip_prefix(polite) {
                if rest.is_empty()
                    || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '-' | '!' | '?'))
                {
                    s = trim_separators(rest).to_string();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    s
}

fn starts_with_word(text: &str, prefix: &str) -> bool {
    match text.strip_prefix(prefix) {
        Some(rest) => rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '—' | '–' | '!' | '?')),
        None => false,
    }
}

fn after_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_word(text, prefix) {
        text.strip_prefix(prefix).map(trim_separators)
    } else {
        None
    }
}

fn first_after_any<'a>(text: &'a str, prefixes: &[&'a str]) -> Option<(&'a str, &'a str)> {
    for &p in prefixes {
        if let Some(rest) = after_prefix(text, p) {
            return Some((p, rest));
        }
    }
    None
}

fn strip_trailing_phrase(text: &str, phrase: &str) -> Option<String> {
    let t = text.trim();
    if t == phrase {
        return Some(String::new());
    }
    if let Some(head) = t.strip_suffix(phrase) {
        if head.ends_with(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | ';' | '-' | '—')) {
            return Some(trim_query(head));
        }
    }
    None
}

fn strip_leading_phrase(text: &str, phrase: &str) -> Option<String> {
    if let Some(rest) = after_prefix(text, phrase) {
        let q = trim_query(rest);
        if !q.is_empty() {
            return Some(q);
        }
    }
    None
}

/// Returns the first unsigned integer in `text`, clamped to `0..=100`.
fn parse_number_0_100(text: &str) -> Option<u8> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let value = text[start..i].parse::<u32>().unwrap_or(u32::MAX);
            return Some(value.min(100) as u8);
        }
        i += 1;
    }
    None
}

/// Strips leading politeness fillers after the command verb
/// («найди, пожалуйста, …», «открой мне …», «find for me …»).
fn strip_polite_prefix<'a>(mut text: &'a str) -> &'a str {
    loop {
        let mut changed = false;
        for lead in ["мне", "для меня", "пожалуйста", "please", "for me"] {
            if let Some(rest) = after_prefix(text, lead) {
                text = rest;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    text
}

fn tokens(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for &b in text.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn escape_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(ch),
        }
    }
    out
}

fn json_escape(text: &str) -> String {
    escape_value(text)
}

fn json_string(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

fn action_to_json(action: &CommandAction) -> String {
    match action {
        CommandAction::OpenUrl { url, browser } => format!(
            "{{\"type\":\"open_url\",\"browser\":{},\"url\":{}}}",
            json_string(browser.code()),
            json_string(url)
        ),
        CommandAction::WebSearch { query, engine, browser } => format!(
            "{{\"type\":\"web_search\",\"engine\":{},\"browser\":{},\"query\":{},\"url\":{}}}",
            json_string(engine.code()),
            json_string(browser.code()),
            json_string(query),
            json_string(&engine.search_url(query))
        ),
        CommandAction::PcSearch { query, scope, open_windows_search, executable_hint } => format!(
            "{{\"type\":\"pc_search\",\"scope\":{},\"open_windows_search\":{},\"executable_hint\":{},\"query\":{}}}",
            json_string(scope.code()),
            open_windows_search,
            executable_hint,
            json_string(query)
        ),
        CommandAction::VolumeStep { delta_percent } => {
            format!("{{\"type\":\"volume_step\",\"delta_percent\":{delta_percent}}}")
        }
        CommandAction::SetVolume { percent } => {
            format!("{{\"type\":\"set_volume\",\"percent\":{percent}}}")
        }
        CommandAction::SetMute { muted } => format!("{{\"type\":\"set_mute\",\"muted\":{muted}}}"),
        CommandAction::Clarify { question } => {
            format!("{{\"type\":\"clarify\",\"question\":{}}}", json_string(question))
        }
    }
}

// ---------------------------------------------------------------------------
// Privacy / sensitive content detection
// ---------------------------------------------------------------------------

/// Stems that indicate adult/sensitive content; such requests always go to a
/// private browser window and DuckDuckGo (never Google, no history).
const SENSITIVE_STEMS: &[&str] = &[
    "порн", "секс", "эрот", "интим", "траха", "мачех", "пасынк", "голая", "голые",
    "инцест", "бдсм", "хентай", "взросл", "xxx", "porn", "nsfw", "hentai", "incest",
];

fn is_sensitive(text_folded: &str, text_normalized: &str) -> bool {
    if text_normalized.contains("18+") {
        return true;
    }
    for token in text_folded.split_whitespace() {
        if SENSITIVE_STEMS.iter().any(|stem| token.starts_with(stem)) {
            return true;
        }
    }
    text_folded.contains("для взрослых")
}

fn wants_private_explicitly(text_folded: &str) -> bool {
    text_folded
        .split_whitespace()
        .any(|t| matches!(t, "инкогнито" | "приватно" | "приватном" | "приватный" | "incognito" | "private"))
}

/// Leading private-mode markers, longest first (the text is already
/// lowercase and whitespace-normalized).
const PRIVATE_PREFIXES: &[&str] = &[
    "в приватном режиме",
    "в приватном окне",
    "в инкогнито",
    "in incognito",
    "in private",
    "private mode",
    "инкогнито",
    "приватно",
    "privately",
    "incognito",
];

/// Trailing private-mode markers, longest first; each starts with a space so
/// the marker must be a separate word/phrase.
const PRIVATE_SUFFIXES: &[&str] = &[
    " в приватном режиме",
    " в приватном окне",
    " в инкогнито",
    " инкогнито",
    " приватно",
    " in incognito",
    " in private",
    " privately",
    " private mode",
    " incognito",
];

/// Removes leading/trailing «в инкогнито / in private / приватно» markers from
/// `text` (without touching the same words in the middle of a query) and
/// returns `(remaining_text, requested)`.  The private marker never leaks into
/// the search query.
fn take_private_markers(text: &str) -> (String, bool) {
    let mut s = text.trim().to_string();
    let mut requested = false;
    loop {
        let mut changed = false;
        for suffix in PRIVATE_SUFFIXES {
            if s.ends_with(suffix) {
                s.truncate(s.len() - suffix.len());
                s = s.trim().to_string();
                requested = true;
                changed = true;
                break;
            }
        }
        if changed {
            continue;
        }
        for prefix in PRIVATE_PREFIXES {
            if let Some(rest) = after_prefix(&s, prefix) {
                s = rest.trim().to_string();
                requested = true;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    (s, requested)
}

// ---------------------------------------------------------------------------
// Volume / mute
// ---------------------------------------------------------------------------

fn try_volume(work: &str, config: CommandConfig, mut plan: CommandPlan) -> Option<CommandPlan> {
    let folded = fold(work);
    let step = config.volume_step_percent.clamp(1, 50);

    // Mute / unmute first (so «включи звук» never reaches the site router).
    let mute_patterns = [
        "выключи звук", "отключи звук", "выключи громкость", "отключи громкость", "без звука",
        "заглуши звук", "заглуши", "mute", "mute sound", "silence",
    ];
    let unmute_patterns = [
        "включи звук", "верни звук", "включи громкость", "верни громкость", "размьють", "unmute",
        "unmute sound", "включи звук обратно",
    ];
    if mute_patterns.iter().any(|p| starts_with_word(&folded, p)) && !folded.starts_with("включи") {
        plan.intent = CommandIntent::Mute;
        plan.confidence = 0.95;
        plan.actions = vec![CommandAction::SetMute { muted: true }];
        plan.reply = "Выключаю звук.".to_string();
        return Some(plan);
    }
    if unmute_patterns.iter().any(|p| starts_with_word(&folded, p)) {
        plan.intent = CommandIntent::Unmute;
        plan.confidence = 0.95;
        plan.actions = vec![CommandAction::SetMute { muted: false }];
        plan.reply = "Включаю звук.".to_string();
        return Some(plan);
    }

    // Absolute volume: «громкость 40», «установи громкость 40», «volume 40».
    for lead in ["установи громкость", "поставь громкость", "сделай громкость", "громкость", "set volume to", "set volume", "volume"] {
        if let Some(rest) = after_prefix(&folded, lead) {
            if !rest.starts_with("up") && !rest.starts_with("down") {
                if let Some(percent) = parse_number_0_100(rest) {
                    plan.intent = CommandIntent::VolumeSet;
                    plan.confidence = 0.92;
                    plan.actions = vec![CommandAction::SetVolume { percent }];
                    plan.reply = format!("Устанавливаю громкость {percent}%.");
                    return Some(plan);
                }
            }
        }
    }

    // Relative down / up.
    let down = [
        "убавь звук", "убавь громкость", "уменьши звук", "уменьши громкость", "сделай тише",
        "сделай потише", "потише", "тише", "volume down", "turn down", "turn it down",
        "lower volume", "quieter", "lower the volume",
    ];
    let up = [
        "прибавь звук", "прибавь громкость", "добавь звук", "добавь громкость", "увеличь звук",
        "увеличь громкость", "сделай громче", "сделай погромче", "погромче", "громче",
        "volume up", "turn up", "turn it up", "raise volume", "louder", "raise the volume",
    ];
    if let Some((_, rest)) = first_after_any(&folded, &down) {
        let delta = parse_number_0_100(rest).map(|v| v.max(1) as i16).unwrap_or(step);
        plan.intent = CommandIntent::VolumeDown;
        plan.confidence = 0.95;
        plan.actions = vec![CommandAction::VolumeStep { delta_percent: -delta }];
        plan.reply = format!("Убавляю звук на {delta}%.");
        return Some(plan);
    }
    if let Some((_, rest)) = first_after_any(&folded, &up) {
        let delta = parse_number_0_100(rest).map(|v| v.max(1) as i16).unwrap_or(step);
        plan.intent = CommandIntent::VolumeUp;
        plan.confidence = 0.95;
        plan.actions = vec![CommandAction::VolumeStep { delta_percent: delta }];
        plan.reply = format!("Прибавляю звук на {delta}%.");
        return Some(plan);
    }

    // ASR-устойчивые основы (alpha.11): распознаватель часто отдаёт
    // «прибавив/убавьте/увеличьте …» или ставит существительное вперёд
    // («звук потише»). Устойчивые глаголы громкости («убав*», «уменьш*»,
    // «прибав*», «увелич*», «тише/громче») работают и без слова «звук»,
    // а размытое «добав*» — только рядом с аудио-контекстом, чтобы
    // «добавь в избранное» не становилось командой громкости.
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    let audio_context = tokens.iter().any(|t| {
        [
            "звук", "звука", "звуку", "звуком", "громк", "аудио", "volume", "sound", "audio",
        ]
        .iter()
        .any(|stem| t.starts_with(stem))
    });
    let down_stems = ["убав", "уменьш", "сниз", "тише", "потише", "turn down", "lower", "quieter"];
    let up_stems = ["прибав", "увелич", "громче", "погромче", "turn up", "raise", "louder"];
    let down_pos = tokens.iter().position(|t| down_stems.iter().any(|s| t.starts_with(s)));
    let up_pos = tokens.iter().position(|t| {
        up_stems.iter().any(|s| t.starts_with(s)) || (audio_context && t.starts_with("добав"))
    });
    // Если впереди стоит явный глагол поиска/открытия, «громче/тише» —
    // часть запрошенного текста, а не команда громкости.
    let lead_verb_pos = tokens.iter().position(|t| {
        [
            "найди", "найти", "наиди", "ищи", "find", "search", "look", "посмотри", "покажи",
            "открой", "включи", "запусти", "open", "launch", "go",
        ]
        .iter()
        .any(|s| t.starts_with(s))
    });
    let outranked = |pos: Option<usize>| match (pos, lead_verb_pos) {
        (Some(p), Some(v)) => v <= p,
        (Some(_), None) => false,
        (None, _) => true,
    };
    let down_pos = if outranked(down_pos) { None } else { down_pos };
    let up_pos = if outranked(up_pos) { None } else { up_pos };
    let direction = match (down_pos, up_pos) {
        (Some(d), Some(u)) => Some(if d <= u { false } else { true }),
        (Some(_), None) => Some(false),
        (None, Some(_)) => Some(true),
        (None, None) => None,
    };
    if let Some(is_up) = direction {
        let delta = parse_number_0_100(&folded).map(|v| v.max(1) as i16).unwrap_or(step);
        if is_up {
            plan.intent = CommandIntent::VolumeUp;
            plan.actions = vec![CommandAction::VolumeStep { delta_percent: delta }];
            plan.reply = format!("Прибавляю звук на {delta}%.");
        } else {
            plan.intent = CommandIntent::VolumeDown;
            plan.actions = vec![CommandAction::VolumeStep { delta_percent: -delta }];
            plan.reply = format!("Убавляю звук на {delta}%.");
        }
        plan.confidence = 0.9;
        return Some(plan);
    }
    None
}

// ---------------------------------------------------------------------------
// Sites / open URL
// ---------------------------------------------------------------------------

fn site_alias(folded_target: &str) -> Option<(&'static str, &'static str)> {
    let target = folded_target.trim();
    Some(match target {
        "ютуб" | "ютьюб" | "youtube" => ("YouTube", "https://www.youtube.com/"),
        "вконтакте" | "вк" | "vk" => ("ВКонтакте", "https://vk.com/"),
        "телеграм" | "телеграмм" | "telegram" => ("Telegram Web", "https://web.telegram.org/"),
        "рутуб" | "rutube" => ("RUTUBE", "https://rutube.ru/"),
        "яндекс" | "yandex" | "ya" => ("Яндекс", "https://ya.ru/"),
        "гугл" | "google" => ("Google", "https://www.google.com/"),
        "википедия" | "wikipedia" => ("Википедия", "https://ru.wikipedia.org/"),
        "гитхаб" | "github" => ("GitHub", "https://github.com/"),
        "дакдакго" | "duckduckgo" => ("DuckDuckGo", "https://duckduckgo.com/"),
        "нетфликс" | "netflix" => ("Netflix", "https://www.netflix.com/"),
        "твич" | "twitch" => ("Twitch", "https://www.twitch.tv/"),
        "спотифай" | "spotify" => ("Spotify", "https://open.spotify.com/"),
        "стим" | "steam" => ("Steam", "https://store.steampowered.com/"),
        "почта" | "mail" => ("Почта Mail", "https://mail.ru/"),
        "карты" | "maps" => ("Яндекс Карты", "https://yandex.ru/maps/"),
        _ => return None,
    })
}

fn looks_like_url(target: &str) -> Option<String> {
    let t = target.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        if t.len() > 8 && !t.contains(char::is_whitespace) {
            return Some(t.to_string());
        }
        return None;
    }
    if t.contains(char::is_whitespace) {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let valid = lower
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ':' | '?' | '=' | '&' | '%'));
    if !valid {
        return None;
    }
    let host = lower.split('/').next().unwrap_or("");
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() >= 2 {
        let tld = parts.last().copied().unwrap_or("");
        if tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(format!("https://{t}"));
        }
    }
    None
}

fn known_local_app(folded: &str) -> bool {
    let t = tokens(folded);
    let has = |needle: &str| t.iter().any(|x| *x == needle);
    const APPS: &[&str] = &[
        "калькулятор", "calculator", "блокнот", "notepad", "проводник", "explorer", "настройки",
        "settings", "paint", "word", "excel", "powerpoint", "steam", "терминал", "terminal",
        "powershell", "cmd", "regedit", "корзина",
    ];
    if t.iter().any(|x| APPS.contains(x)) {
        return true;
    }
    if has("диспетчер") && has("задач") {
        return true;
    }
    if has("task") && has("manager") {
        return true;
    }
    if has("панель") && has("управления") {
        return true;
    }
    if has("командная") && has("строка") {
        return true;
    }
    if has("мой") && has("компьютер") {
        return true;
    }
    false
}

fn site_or_app_or_search(
    mut plan: CommandPlan,
    target_raw: &str,
    config: CommandConfig,
    verb_source: &str,
) -> CommandPlan {
    let (target_trimmed, private_marker) = take_private_markers(target_raw);
    let target = trim_query(&target_trimmed);
    let target_folded = fold(&target);
    if target_folded.is_empty() {
        return finish_unknown(plan);
    }
    let sensitive = is_sensitive(&target_folded, &target);
    let explicit_private = private_marker || wants_private_explicitly(&target_folded);
    let private = sensitive || explicit_private;

    if sensitive || explicit_private {
        plan.privacy = PrivacyMode::Private;
    }

    // Strip a leading «сайт/site» word for URL/alias matching.  Keep dots in
    // the raw candidate so «сайт youtube.com» is recognised as a domain; the
    // folded copy is used for alias matching.
    let mut alias_raw = target.as_str();
    for lead in ["сайт ", "site ", "страницу ", "страничку "] {
        if let Some(rest) = alias_raw.strip_prefix(lead) {
            alias_raw = rest.trim();
            break;
        }
    }
    let alias_folded = fold(alias_raw);

    if sensitive {
        // Sensitive requests never open a guessed destination; search privately
        // with DuckDuckGo in incognito, no history.
        plan.intent = CommandIntent::WebSearch;
        plan.privacy = PrivacyMode::Private;
        plan.engine = Some(SearchEngine::DuckDuckGo);
        plan.confidence = 0.92;
        plan.actions = vec![CommandAction::WebSearch {
            query: target.clone(),
            engine: SearchEngine::DuckDuckGo,
            browser: BrowserMode::Incognito,
        }];
        plan.reply = "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string();
        return plan;
    }

    // Known site aliases (YouTube, VK, …).
    if let Some((name, url)) = site_alias(&alias_folded) {
        let browser = if private { BrowserMode::Incognito } else { BrowserMode::Default };
        plan.intent = CommandIntent::OpenSite;
        plan.confidence = 0.96;
        plan.actions = vec![CommandAction::OpenUrl {
            url: url.to_string(),
            browser,
        }];
        plan.reply = if browser == BrowserMode::Incognito {
            format!("Открываю {name} в приватном окне (без истории).")
        } else {
            format!("Открываю {name} в браузере по умолчанию.")
        };
        return plan;
    }

    // URL / domain.
    if let Some(url) = looks_like_url(alias_raw) {
        let browser = if private { BrowserMode::Incognito } else { BrowserMode::Default };
        plan.intent = CommandIntent::OpenSite;
        plan.confidence = 0.94;
        plan.actions = vec![CommandAction::OpenUrl { url, browser }];
        plan.reply = if browser == BrowserMode::Incognito {
            "Открываю сайт в приватном окне (без истории).".to_string()
        } else {
            "Открываю сайт в браузере по умолчанию.".to_string()
        };
        return plan;
    }

    // «открой приложение X» / «запусти программу X» → Windows Search с подсказкой
    // исполняемого файла, даже если X не входит в известный список приложений.
    let mut app_name = String::new();
    let mut app_noun = false;
    for noun in [
        "приложение ", "приложения ", "программу ", "программа ", "app ", "application ",
        "program ",
    ] {
        if let Some(rest) = target_folded.strip_prefix(noun) {
            let rest = rest.trim();
            if !rest.is_empty() {
                app_noun = true;
                app_name = target
                    .strip_prefix(noun)
                    .map(|r| r.trim().to_string())
                    .unwrap_or_else(|| rest.to_string());
                break;
            }
        }
    }
    if app_noun {
        plan.intent = CommandIntent::PcSearch;
        plan.engine = None;
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::PcSearch {
            query: app_name.clone(),
            scope: PcSearchScope::WindowsSearch,
            open_windows_search: true,
            executable_hint: true,
        }];
        plan.reply = format!("Открываю поиск Windows: «{app_name}».");
        return plan;
    }

    // Known local application → PC search.
    if known_local_app(&target_folded) {
        plan.intent = CommandIntent::PcSearch;
        plan.engine = None;
        plan.confidence = 0.88;
        plan.actions = vec![CommandAction::PcSearch {
            query: target.clone(),
            scope: PcSearchScope::WindowsSearch,
            open_windows_search: true,
            executable_hint: true,
        }];
        plan.reply = format!("Открываю поиск Windows: «{target}».");
        return plan;
    }

    // Unknown target after an open verb: search the web (private if requested).
    let (engine, browser) = if private {
        (SearchEngine::DuckDuckGo, BrowserMode::Incognito)
    } else {
        (config.web_engine, BrowserMode::Default)
    };
    plan.intent = CommandIntent::WebSearch;
    plan.engine = Some(engine);
    plan.confidence = 0.62;
    plan.actions = vec![CommandAction::WebSearch {
        query: target.clone(),
        engine,
        browser,
    }];
    plan.reply = if private {
        "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string()
    } else {
        format!("Ищу «{target}» в {}.", engine.label())
    };
    let _ = verb_source;
    plan
}

fn try_open(work: &str, config: CommandConfig, plan: CommandPlan) -> Option<CommandPlan> {
    // English «open …» / Russian «включи/открой/запусти/перейди на …».
    // Note: «запусти» with an unknown app is handled as PC search when the
    // target is a known app, otherwise like open/search.
    for lead in [
        "включи", "открой", "запусти", "перейди на", "перейди", "open up", "open", "go to",
        "launch",
    ] {
        if let Some(rest) = after_prefix(work, lead) {
            if rest.is_empty() {
                continue;
            }
            // «открой, пожалуйста, мне …» / «open for me …» cleanup.
            let rest = strip_polite_prefix(rest);
            // If it is clearly a find/search phrase after the verb, skip.
            let folded_rest = fold(rest);
            if folded_rest.starts_with("поиск") || folded_rest.starts_with("найди") {
                continue;
            }
            return Some(site_or_app_or_search(plan, rest, config, lead));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Explicit web search
// ---------------------------------------------------------------------------

fn try_explicit_web_search(
    work: &str,
    config: CommandConfig,
    mut plan: CommandPlan,
) -> Option<CommandPlan> {
    // Explicit Google verbs force Google in normal mode; private stays DDG.
    for lead in ["загугли", "погугли", "google", "гугли"] {
        if let Some(rest) = after_prefix(work, lead) {
            let q = trim_query(strip_polite_prefix(rest));
            if q.is_empty() {
                continue;
            }
            let (q, private_marker) = take_private_markers(&q);
            let q = trim_query(&q);
            if q.is_empty() {
                continue;
            }
            let q_folded = fold(&q);
            let sensitive = is_sensitive(&q_folded, &q);
            let private = sensitive || private_marker || wants_private_explicitly(&q_folded);
            if private {
                plan.privacy = PrivacyMode::Private;
                plan.engine = Some(SearchEngine::DuckDuckGo);
            } else {
                plan.engine = Some(SearchEngine::Google);
            }
            let engine = plan.engine.unwrap();
            let browser = if private { BrowserMode::Incognito } else { BrowserMode::Default };
            plan.intent = CommandIntent::WebSearch;
            plan.confidence = 0.93;
            plan.actions = vec![CommandAction::WebSearch {
                query: q.clone(),
                engine,
                browser,
            }];
            plan.reply = if private {
                "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string()
            } else {
                format!("Ищу «{q}» в Google.")
            };
            return Some(plan);
        }
    }

    let web_prefixes = [
        "найди в интернете", "поищи в интернете", "поиск в интернете", "найти в интернете",
        "найди в сети", "поищи в сети", "поиск в сети", "найди онлайн", "поищи онлайн",
        "найти онлайн", "поиск онлайн", "поищи в гугле", "найди в гугле", "поиск в гугле",
        "поищи", "поиск", "search the web for", "search online for", "search the web",
        "search online", "web search for", "web search",
    ];
    if let Some((_, rest)) = first_after_any(work, &web_prefixes) {
        let rest = strip_polite_prefix(rest);
        let (q, private_marker) = take_private_markers(&trim_query(rest));
        let q = trim_query(&q);
        if q.is_empty() {
            return None;
        }
        let q_folded = fold(&q);
        let sensitive = is_sensitive(&q_folded, &q);
        let private = sensitive || private_marker || wants_private_explicitly(&q_folded);
        if private {
            plan.privacy = PrivacyMode::Private;
            plan.engine = Some(SearchEngine::DuckDuckGo);
        } else {
            plan.engine = Some(config.web_engine);
        }
        let engine = plan.engine.unwrap();
        let browser = if private { BrowserMode::Incognito } else { BrowserMode::Default };
        plan.intent = CommandIntent::WebSearch;
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::WebSearch {
            query: q.clone(),
            engine,
            browser,
        }];
        plan.reply = if private {
            "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string()
        } else {
            format!("Ищу «{q}» в {}.", engine.label())
        };
        return Some(plan);
    }
    None
}

// ---------------------------------------------------------------------------
// Generic «найди / find» router (PC only / web only / hybrid)
// ---------------------------------------------------------------------------

fn looks_informational(folded: &str) -> bool {
    const EXACT: &[&str] = &[
        "кто", "что", "как", "где", "когда", "почему", "зачем", "сколько", "какой", "какая",
        "какие", "какое", "который", "чьи", "who", "what", "how", "where", "when", "why",
        "which", "whose",
    ];
    const STEMS: &[&str] = &[
        "картин", "рисун", "фото", "рецепт", "погод", "новост", "курс", "перевод", "значен",
        "определен", "истори", "биограф", "фильм", "сериал", "книг", "песн", "текст", "стих",
        "стать", "википед", "monet", "mone", "painting", "recipe", "weather", "news",
        "meaning", "history", "movie", "film", "book", "song", "lyrics", "translate",
        "definition", "biography",
    ];
    for token in folded.split_whitespace() {
        if EXACT.contains(&token) || STEMS.iter().any(|stem| token.starts_with(stem)) {
            return true;
        }
    }
    false
}

fn has_title_dash(normalized_query: &str) -> bool {
    normalized_query.contains('—') || normalized_query.contains('–') || normalized_query.contains(" - ")
}

fn try_find(work: &str, config: CommandConfig, mut plan: CommandPlan) -> Option<CommandPlan> {
    let leads = [
        "найди", "найти", "наиди", "ищи", "find", "search for", "look for", "look up", "search",
    ];
    let (_, rest) = first_after_any(work, &leads)?;
    let rest = strip_polite_prefix(rest);
    if rest.is_empty() {
        return Some(clarify(plan, "Что именно найти?"));
    }

    // Detect explicit privacy/sensitive signals before scope stripping.
    let folded_all = fold(rest);
    let sensitive_all = is_sensitive(&folded_all, rest);
    let explicit_private = wants_private_explicitly(&folded_all);
    let (mut rest, private_marker) = take_private_markers(rest);
    let mut private = sensitive_all || explicit_private || private_marker;

    // Scope markers at the end: «… в интернете» / «… на компьютере».
    let mut scope: Option<&'static str> = None; // "web" | "pc"
    for (suffix, kind) in [
        ("в интернете", "web"), ("в сети", "web"), ("онлайн", "web"), ("в браузере", "web"),
        ("в гугле", "web"), ("в ютубе", "web"), ("on the internet", "web"), ("online", "web"),
        ("on the web", "web"), ("на компьютере", "pc"), ("на пк", "pc"), ("на этом компьютере", "pc"),
        ("в windows", "pc"), ("в виндовс", "pc"), ("в системе", "pc"), ("локально", "pc"),
        ("в проводнике", "pc"), ("on this pc", "pc"), ("on the pc", "pc"), ("on my computer", "pc"),
        ("locally", "pc"),
    ] {
        if let Some(stripped) = strip_trailing_phrase(&rest, suffix) {
            if !stripped.is_empty() {
                rest = stripped;
                scope = Some(kind);
                break;
            }
        }
    }
    // Scope markers at the start: «в интернете …» / «на компьютере …».
    if scope.is_none() {
        for (prefix, kind) in [
            ("в интернете", "web"), ("в сети", "web"), ("онлайн", "web"), ("в гугле", "web"),
            ("на компьютере", "pc"), ("на пк", "pc"), ("в windows", "pc"), ("в виндовс", "pc"),
            ("в системе", "pc"), ("локально", "pc"), ("в проводнике", "pc"),
        ] {
            if let Some(r) = strip_leading_phrase(&rest, prefix) {
                rest = r;
                scope = Some(kind);
                break;
            }
        }
    }

    // Leading type noun: «приложение Rhapsody» / «игру …» / «файл …».
    let mut app_hint = false;
    let mut game_hint = false;
    let mut pc_only_noun = false;
    for noun in ["приложение", "программу", "программа", "приложения", "софт", "файл", "app", "application", "program", "software", "file"] {
        if let Some(r) = strip_leading_phrase(&rest, noun) {
            rest = r;
            app_hint = true;
            pc_only_noun = true;
            break;
        }
    }
    if !pc_only_noun {
        for noun in ["игру", "игра", "игрушку", "game"] {
            if let Some(r) = strip_leading_phrase(&rest, noun) {
                rest = r;
                game_hint = true;
                break;
            }
        }
    }

    let query = trim_query(&rest);
    if query.is_empty() {
        return Some(clarify(plan, "Уточните название того, что нужно найти."));
    }
    let query_folded = fold(&query);
    let sensitive = sensitive_all || is_sensitive(&query_folded, &query);
    private = private || sensitive || wants_private_explicitly(&query_folded);
    let local_app = known_local_app(&query_folded);
    let executable_hint = local_app
        || app_hint
        || game_hint
        || query_folded.ends_with(".exe")
        || query_folded.contains(" exe")
        || query_folded.contains("исполняем")
        || query_folded.contains("ярлык");

    let (engine, browser) = if private {
        (SearchEngine::DuckDuckGo, BrowserMode::Incognito)
    } else {
        (config.web_engine, BrowserMode::Default)
    };

    // 1. Explicit scope.
    if scope == Some("pc") {
        plan.intent = CommandIntent::PcSearch;
        plan.privacy = if private { PrivacyMode::Private } else { PrivacyMode::Normal };
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::PcSearch {
            query: query.clone(),
            scope: PcSearchScope::WindowsSearch,
            open_windows_search: true,
            executable_hint,
        }];
        plan.reply = format!("Открываю поиск Windows: «{query}».");
        return Some(plan);
    }
    if scope == Some("web") {
        plan.intent = CommandIntent::WebSearch;
        plan.privacy = if private { PrivacyMode::Private } else { PrivacyMode::Normal };
        plan.engine = Some(engine);
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::WebSearch {
            query: query.clone(),
            engine,
            browser,
        }];
        plan.reply = if private {
            "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string()
        } else {
            format!("Ищу «{query}» в {}.", engine.label())
        };
        return Some(plan);
    }

    // 2. Explicitly local app / app noun / executable.
    if pc_only_noun || local_app || query_folded.ends_with(".exe") {
        plan.intent = CommandIntent::PcSearch;
        plan.privacy = if private { PrivacyMode::Private } else { PrivacyMode::Normal };
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::PcSearch {
            query: query.clone(),
            scope: PcSearchScope::WindowsSearch,
            open_windows_search: true,
            executable_hint: true,
        }];
        plan.reply = format!("Открываю поиск Windows: «{query}».");
        return Some(plan);
    }

    // 3. Sensitive requests without an explicit local scope → private web
    //    search only (DuckDuckGo in incognito, no history).
    if sensitive {
        plan.intent = CommandIntent::WebSearch;
        plan.privacy = PrivacyMode::Private;
        plan.engine = Some(SearchEngine::DuckDuckGo);
        plan.confidence = 0.9;
        plan.actions = vec![CommandAction::WebSearch {
            query: query.clone(),
            engine: SearchEngine::DuckDuckGo,
            browser: BrowserMode::Incognito,
        }];
        plan.reply = "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string();
        return Some(plan);
    }

    // 3b. Informational query → web only.
    if looks_informational(&query_folded) && !game_hint && !has_title_dash(&query) {
        plan.intent = CommandIntent::WebSearch;
        plan.privacy = if private { PrivacyMode::Private } else { PrivacyMode::Normal };
        plan.engine = Some(engine);
        plan.confidence = 0.86;
        plan.actions = vec![CommandAction::WebSearch {
            query: query.clone(),
            engine,
            browser,
        }];
        plan.reply = if private {
            "Открываю приватное окно и ищу запрос в DuckDuckGo (без истории).".to_string()
        } else {
            format!("Ищу «{query}» в {}.", engine.label())
        };
        return Some(plan);
    }

    // 4. Title-like / game / ambiguous → hybrid: PC executable search + web search.
    let hybrid = has_title_dash(&query) || game_hint || executable_hint;
    plan.intent = CommandIntent::HybridSearch;
    plan.privacy = if private { PrivacyMode::Private } else { PrivacyMode::Normal };
    plan.engine = Some(engine);
    plan.confidence = if hybrid { 0.84 } else { 0.68 };
    plan.actions = vec![
        CommandAction::PcSearch {
            query: query.clone(),
            scope: PcSearchScope::WindowsSearch,
            open_windows_search: true,
            executable_hint: true,
        },
        CommandAction::WebSearch {
            query: query.clone(),
            engine,
            browser,
        },
    ];
    plan.reply = if private {
        "Ищу в Windows и в приватном окне DuckDuckGo (без истории).".to_string()
    } else {
        format!("Ищу «{query}» в Windows и в интернете ({}).", engine.label())
    };
    Some(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web_actions(plan: &CommandPlan) -> Vec<&CommandAction> {
        plan.actions
            .iter()
            .filter(|a| matches!(a, CommandAction::WebSearch { .. } | CommandAction::OpenUrl { .. }))
            .collect()
    }

    #[test]
    fn youtube_opens_in_default_browser() {
        let plan = plan_command("Включи ютуб");
        assert_eq!(plan.intent, CommandIntent::OpenSite);
        assert_eq!(plan.privacy, PrivacyMode::Normal);
        assert_eq!(plan.engine, None);
        assert_eq!(plan.actions.len(), 1);
        match &plan.actions[0] {
            CommandAction::OpenUrl { url, browser } => {
                assert_eq!(url, "https://www.youtube.com/");
                assert_eq!(*browser, BrowserMode::Default);
            }
            other => panic!("unexpected action: {other:?}"),
        }
        assert!(plan.reply.contains("YouTube"));
        assert!(plan.code.starts_with("DSM-CMD v1\n"));
        assert!(plan.code.contains("intent=open_site"));
        assert!(plan.code.contains("OPEN_URL browser=default url=\"https://www.youtube.com/\""));
        assert!(plan.to_json().contains("\"type\":\"open_url\""));
        // Wake word and English verb work too.
        assert_eq!(plan_command("Джарвис, включи ютуб").intent, CommandIntent::OpenSite);
        let en = plan_command("open youtube");
        assert_eq!(en.intent, CommandIntent::OpenSite);
        assert!(en.code.contains("https://www.youtube.com/"));
        let private = plan_command("открой youtube в инкогнито");
        assert_eq!(private.privacy, PrivacyMode::Private);
        assert!(private.code.contains("OPEN_URL browser=incognito url=\"https://www.youtube.com/\""));
    }

    #[test]
    fn sensitive_requests_always_go_private_with_duckduckgo() {
        for utterance in [
            "Включи порно",
            "Включи порнушку, как мачеха трахается с пасынком",
            "включи секс",
            "Найди порно",
            "загугли порно",
            "найди в интернете porn",
        ] {
            let plan = plan_command(utterance);
            assert_eq!(plan.privacy, PrivacyMode::Private, "utterance: {utterance}");
            assert_eq!(plan.intent, CommandIntent::WebSearch, "utterance: {utterance}");
            assert_eq!(plan.engine, Some(SearchEngine::DuckDuckGo), "utterance: {utterance}");
            assert_eq!(plan.actions.len(), 1, "utterance: {utterance}");
            match &plan.actions[0] {
                CommandAction::WebSearch { query, engine, browser } => {
                    assert!(!query.is_empty());
                    assert_eq!(*engine, SearchEngine::DuckDuckGo);
                    assert_eq!(*browser, BrowserMode::Incognito);
                    assert!(engine.search_url(query).starts_with("https://duckduckgo.com/?q="));
                }
                other => panic!("unexpected action: {other:?}"),
            }
            assert!(plan.code.contains("privacy=private"));
            assert!(plan.code.contains("WEB_SEARCH engine=duckduckgo browser=incognito"));
            // The reply should not repeat the sensitive query verbatim.
            assert!(!plan.reply.to_lowercase().contains("порн"));
            assert!(plan.reply.contains("приватное"));
        }
        // Explicit private request with Google verb still forces DuckDuckGo.
        let g = plan_command("загугли приватно погоду");
        assert_eq!(g.privacy, PrivacyMode::Private);
        match &g.actions[0] {
            CommandAction::WebSearch { engine, browser, .. } => {
                assert_eq!(*engine, SearchEngine::DuckDuckGo);
                assert_eq!(*browser, BrowserMode::Incognito);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn volume_commands_are_parsed_in_ru_and_en() {
        let down = plan_command("Убавь звук");
        assert_eq!(down.intent, CommandIntent::VolumeDown);
        assert_eq!(down.actions, vec![CommandAction::VolumeStep { delta_percent: -10 }]);
        assert!(down.code.contains("VOLUME_STEP delta_percent=-10"));
        let up = plan_command("прибавь звук");
        assert_eq!(up.intent, CommandIntent::VolumeUp);
        assert_eq!(up.actions, vec![CommandAction::VolumeStep { delta_percent: 10 }]);
        let up15 = plan_command("прибавь звук на 15");
        assert_eq!(up15.actions, vec![CommandAction::VolumeStep { delta_percent: 15 }]);
        let down7 = plan_command("сделай потише на 7 процентов");
        assert_eq!(down7.actions, vec![CommandAction::VolumeStep { delta_percent: -7 }]);
        let set = plan_command("установи громкость 40");
        assert_eq!(set.intent, CommandIntent::VolumeSet);
        assert_eq!(set.actions, vec![CommandAction::SetVolume { percent: 40 }]);
        // Out-of-range numbers are clamped to 0..=100 instead of being ignored.
        let clamped_step = plan_command("прибавь звук на 150");
        assert_eq!(clamped_step.actions, vec![CommandAction::VolumeStep { delta_percent: 100 }]);
        let clamped_set = plan_command("установи громкость 150");
        assert_eq!(clamped_set.actions, vec![CommandAction::SetVolume { percent: 100 }]);
        let mute = plan_command("выключи звук");
        assert_eq!(mute.intent, CommandIntent::Mute);
        assert_eq!(mute.actions, vec![CommandAction::SetMute { muted: true }]);
        let unmute = plan_command("включи звук");
        assert_eq!(unmute.intent, CommandIntent::Unmute);
        assert_eq!(unmute.actions, vec![CommandAction::SetMute { muted: false }]);
        assert_eq!(plan_command("volume up").intent, CommandIntent::VolumeUp);
        assert_eq!(plan_command("turn it down").intent, CommandIntent::VolumeDown);
        assert_eq!(plan_command("mute").intent, CommandIntent::Mute);
        assert_eq!(plan_command("unmute").intent, CommandIntent::Unmute);
        assert_eq!(plan_command("set volume to 30").actions, vec![CommandAction::SetVolume { percent: 30 }]);
        // Custom step.
        let cfg = CommandConfig { web_engine: SearchEngine::DuckDuckGo, volume_step_percent: 5 };
        assert_eq!(plan_command_with("громче", cfg).actions, vec![CommandAction::VolumeStep { delta_percent: 5 }]);
    }

    #[test]
    fn asr_style_volume_and_find_variants_are_robust() {
        // Whisper-style morphology: stems may appear anywhere in the phrase.
        let stem_form = plan_command("прибавив звук");
        assert_eq!(stem_form.intent, CommandIntent::VolumeUp);
        assert_eq!(stem_form.actions, vec![CommandAction::VolumeStep { delta_percent: 10 }]);
        let formal = plan_command("убавьте громкость на 20");
        assert_eq!(formal.intent, CommandIntent::VolumeDown);
        assert_eq!(formal.actions, vec![CommandAction::VolumeStep { delta_percent: -20 }]);
        let noun_first = plan_command("звук потише");
        assert_eq!(noun_first.intent, CommandIntent::VolumeDown);
        let added_music = plan_command("добавь звук погромче");
        assert_eq!(added_music.intent, CommandIntent::VolumeUp);
        let bare = plan_command("прибавь");
        assert_eq!(bare.intent, CommandIntent::VolumeUp);
        // «добавь» без аудио-контекста остаётся не-командой громкости.
        let bookmark = plan_command("добавь в избранное");
        assert_ne!(bookmark.intent, CommandIntent::VolumeUp);
        // Typical ASR mis-spelling of «найди».
        let misheard = plan_command("наиди картину Моне");
        assert_eq!(misheard.intent, CommandIntent::WebSearch);
        match &misheard.actions[0] {
            CommandAction::WebSearch { query, .. } => assert_eq!(query, "картину моне"),
            other => panic!("unexpected: {other:?}"),
        }
        // A search/open verb earlier in the phrase outranks volume stems that
        // merely appear inside the requested text.
        let find_song = plan_command("найди песню громче воды");
        assert_eq!(find_song.intent, CommandIntent::WebSearch);
        let open_app = plan_command("открой приложение тише воды");
        assert_eq!(open_app.intent, CommandIntent::PcSearch);
        match &open_app.actions[0] {
            CommandAction::PcSearch { query, executable_hint, .. } => {
                assert_eq!(query, "тише воды");
                assert!(*executable_hint);
            }
            other => panic!("unexpected: {other:?}"),
        }
        let rhapsody = plan_command("запусти приложение Rhapsody");
        assert_eq!(rhapsody.intent, CommandIntent::PcSearch);
        match &rhapsody.actions[0] {
            CommandAction::PcSearch { query, .. } => assert_eq!(query, "rhapsody"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn local_apps_open_windows_search() {
        for utterance in ["найди калькулятор", "найди приложение Rhapsody", "открой блокнот", "найди на компьютере диспетчер задач"] {
            let plan = plan_command(utterance);
            assert_eq!(plan.intent, CommandIntent::PcSearch, "utterance: {utterance}");
            assert_eq!(plan.actions.len(), 1, "utterance: {utterance}");
            match &plan.actions[0] {
                CommandAction::PcSearch { query, scope, open_windows_search, executable_hint } => {
                    assert!(!query.is_empty());
                    assert_eq!(*scope, PcSearchScope::WindowsSearch);
                    assert!(*open_windows_search);
                    assert!(*executable_hint);
                }
                other => panic!("unexpected: {other:?}"),
            }
            assert!(plan.reply.contains("Windows"));
            assert!(plan.code.contains("PC_SEARCH scope=windows_search open_window=true executable_hint=true"));
        }
        let app = plan_command("найди приложение Rhapsody");
        match &app.actions[0] {
            CommandAction::PcSearch { query, .. } => assert_eq!(query, "rhapsody"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn informational_queries_go_to_web_search() {
        let plan = plan_command("найди картину Моне");
        assert_eq!(plan.intent, CommandIntent::WebSearch);
        assert_eq!(plan.privacy, PrivacyMode::Normal);
        assert_eq!(plan.engine, Some(SearchEngine::DuckDuckGo));
        assert_eq!(plan.actions.len(), 1);
        match &plan.actions[0] {
            CommandAction::WebSearch { query, engine, browser } => {
                assert_eq!(query, "картину моне");
                assert_eq!(*engine, SearchEngine::DuckDuckGo);
                assert_eq!(*browser, BrowserMode::Default);
                assert!(engine.search_url(query).starts_with("https://duckduckgo.com/?q="));
            }
            other => panic!("unexpected: {other:?}"),
        }
        let google = plan_command("загугли погоду в москве");
        assert_eq!(google.intent, CommandIntent::WebSearch);
        assert_eq!(google.engine, Some(SearchEngine::Google));
        assert!(google.code.contains("WEB_SEARCH engine=google browser=default query=\"погоду в москве\""));
        let cfg = CommandConfig { web_engine: SearchEngine::Google, volume_step_percent: 10 };
        let cfg_plan = plan_command_with("найди картину Моне", cfg);
        assert_eq!(cfg_plan.engine, Some(SearchEngine::Google));
        // Explicit online scope.
        let online = plan_command("найди в интернете рецепт борща");
        assert_eq!(online.intent, CommandIntent::WebSearch);
        match &online.actions[0] {
            CommandAction::WebSearch { query, .. } => assert_eq!(query, "рецепт борща"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn rhapsody_title_searches_both_pc_and_web() {
        let plan = plan_command("Найди Rhapsody — A Musical Adventure");
        assert_eq!(plan.intent, CommandIntent::HybridSearch);
        assert_eq!(plan.privacy, PrivacyMode::Normal);
        assert_eq!(plan.actions.len(), 2);
        match &plan.actions[0] {
            CommandAction::PcSearch { query, scope, open_windows_search, executable_hint } => {
                assert_eq!(query, "rhapsody — a musical adventure");
                assert_eq!(*scope, PcSearchScope::WindowsSearch);
                assert!(*open_windows_search);
                assert!(*executable_hint);
            }
            other => panic!("unexpected: {other:?}"),
        }
        match &plan.actions[1] {
            CommandAction::WebSearch { query, engine, browser } => {
                assert_eq!(query, "rhapsody — a musical adventure");
                assert_eq!(*engine, SearchEngine::DuckDuckGo);
                assert_eq!(*browser, BrowserMode::Default);
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(plan.code.contains("intent=hybrid_search"));
        assert!(plan.code.contains("PC_SEARCH scope=windows_search open_window=true executable_hint=true"));
        assert!(plan.code.contains("WEB_SEARCH engine=duckduckgo browser=default"));
        let json = plan.to_json();
        assert!(json.contains("\"intent\":\"hybrid_search\""));
        assert!(json.contains("\"type\":\"pc_search\""));
        assert!(json.contains("\"type\":\"web_search\""));
        // «найди игру …» also produces a hybrid search.
        let game = plan_command("найди игру Rhapsody — A Musical Adventure");
        assert_eq!(game.intent, CommandIntent::HybridSearch);
        match &game.actions[0] {
            CommandAction::PcSearch { query, executable_hint, .. } => {
                assert_eq!(query, "rhapsody — a musical adventure");
                assert!(*executable_hint);
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Unknown single-token search falls back to hybrid (PC + web).
        let unknown = plan_command("найди флюгегехаймен");
        assert_eq!(unknown.intent, CommandIntent::HybridSearch);
    }

    #[test]
    fn unknown_empty_and_escaping_behave() {
        let empty = plan_command("   ");
        assert_eq!(empty.intent, CommandIntent::Unknown);
        assert_eq!(empty.actions.len(), 1);
        assert!(matches!(empty.actions[0], CommandAction::Clarify { .. }));
        let unknown = plan_command("абракадабра");
        assert_eq!(unknown.intent, CommandIntent::Unknown);
        assert!(unknown.code.contains("CLARIFY"));
        // Quotes/backslashes in the query are escaped in code and JSON.
        let weird = plan_command("найди \"a\\b\"");
        assert!(!weird.code.contains("query=\"\"a"));
        let json = weird.to_json();
        assert!(json.starts_with('{') && json.ends_with('}'));
        assert!(json.contains("\\\""));
        // Explicit local scope wins over informational words.
        let local = plan_command("найди на компьютере фото");
        assert_eq!(local.intent, CommandIntent::PcSearch);
        // «открой сайт youtube.com» opens URL directly.
        let url = plan_command("открой сайт youtube.com");
        assert_eq!(url.intent, CommandIntent::OpenSite);
        match &url.actions[0] {
            CommandAction::OpenUrl { url, browser } => {
                assert_eq!(url, "https://youtube.com");
                assert_eq!(*browser, BrowserMode::Default);
            }
            other => panic!("unexpected: {other:?}"),
        }
        // Sensitive + local scope stays a local PC search, privacy flag set.
        let local_sensitive = plan_command("найди на компьютере порно");
        assert_eq!(local_sensitive.intent, CommandIntent::PcSearch);
        assert_eq!(local_sensitive.privacy, PrivacyMode::Private);
        assert_eq!(web_actions(&local_sensitive).len(), 0);
        // Control characters are escaped as \u00XX so to_json() stays valid.
        let ctrl = plan_command("найди a\u{0001}b");
        assert!(ctrl.to_json().contains("\\u0001"));
    }

    #[test]
    fn private_markers_do_not_leak_into_queries() {
        // Leading / trailing private markers are removed from the search query.
        let plan = plan_command("загугли приватно погоду в москве");
        assert_eq!(plan.privacy, PrivacyMode::Private);
        assert_eq!(plan.engine, Some(SearchEngine::DuckDuckGo));
        match &plan.actions[0] {
            CommandAction::WebSearch { query, engine, browser } => {
                assert_eq!(query, "погоду в москве");
                assert_eq!(*engine, SearchEngine::DuckDuckGo);
                assert_eq!(*browser, BrowserMode::Incognito);
            }
            other => panic!("unexpected: {other:?}"),
        }
        let open = plan_command("открой в инкогнито ютуб");
        assert_eq!(open.intent, CommandIntent::OpenSite);
        assert_eq!(open.privacy, PrivacyMode::Private);
        assert!(open.code.contains("OPEN_URL browser=incognito url=\"https://www.youtube.com/\""));
        let find = plan_command("найди инкогнито погоду");
        assert_eq!(find.intent, CommandIntent::WebSearch);
        match &find.actions[0] {
            CommandAction::WebSearch { query, browser, .. } => {
                assert_eq!(query, "погоду");
                assert_eq!(*browser, BrowserMode::Incognito);
            }
            other => panic!("unexpected: {other:?}"),
        }
        let scoped = plan_command("найди в интернете приватно рецепт борща");
        match &scoped.actions[0] {
            CommandAction::WebSearch { query, browser, .. } => {
                assert_eq!(query, "рецепт борща");
                assert_eq!(*browser, BrowserMode::Incognito);
            }
            other => panic!("unexpected: {other:?}"),
        }
        // «private» as a content word in the middle stays in the query.
        let content = plan_command("загугли private detective");
        assert_eq!(content.privacy, PrivacyMode::Private);
        match &content.actions[0] {
            CommandAction::WebSearch { query, .. } => assert_eq!(query, "private detective"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn polite_fillers_after_the_verb_are_ignored() {
        let open = plan_command("Джарвис, открой, пожалуйста, ютуб");
        assert_eq!(open.intent, CommandIntent::OpenSite);
        assert!(open.code.contains("url=\"https://www.youtube.com/\""));
        let find = plan_command("найди, пожалуйста, картину Моне");
        assert_eq!(find.intent, CommandIntent::WebSearch);
        match &find.actions[0] {
            CommandAction::WebSearch { query, .. } => assert_eq!(query, "картину моне"),
            other => panic!("unexpected: {other:?}"),
        }
        let google = plan_command("загугли, пожалуйста, погоду");
        assert_eq!(google.engine, Some(SearchEngine::Google));
        match &google.actions[0] {
            CommandAction::WebSearch { query, .. } => assert_eq!(query, "погоду"),
            other => panic!("unexpected: {other:?}"),
        }
    }
}
