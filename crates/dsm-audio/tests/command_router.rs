//! End-to-end checks of the public voice-command router (`dsm_audio::command`):
//! required scenarios, strict JSON validity and search URL encoding.

use dsm_audio::{
    plan_command, plan_command_with, BrowserMode, CommandAction, CommandConfig, CommandIntent,
    PcSearchScope, PrivacyMode, SearchEngine, COMMAND_SCHEMA,
};

// ---------------------------------------------------------------------------
// Minimal strict JSON parser (test-only; no external dependencies)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn new(input: &str) -> Self {
        Self { chars: input.chars().collect(), pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.pos).copied()
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        self.skip_ws();
        if self.chars.get(self.pos) == Some(&expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected {expected:?} at {}", self.pos))
        }
    }

    fn literal(&mut self, lit: &str) -> Result<(), String> {
        self.skip_ws();
        for ch in lit.chars() {
            if self.chars.get(self.pos) != Some(&ch) {
                return Err(format!("expected literal {lit} at {}", self.pos));
            }
            self.pos += 1;
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<Json, String> {
        match self.peek().ok_or("unexpected end of input")? {
            '{' => self.parse_object(),
            '[' => self.parse_array(),
            '"' => self.parse_string().map(Json::Str),
            't' => {
                self.literal("true")?;
                Ok(Json::Bool(true))
            }
            'f' => {
                self.literal("false")?;
                Ok(Json::Bool(false))
            }
            'n' => {
                self.literal("null")?;
                Ok(Json::Null)
            }
            c if c == '-' || c.is_ascii_digit() => self.parse_number(),
            other => Err(format!("unexpected {other:?} at {}", self.pos)),
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            let ch = *self.chars.get(self.pos).ok_or("unterminated string")?;
            self.pos += 1;
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let esc = *self.chars.get(self.pos).ok_or("unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut code = 0_u32;
                            for _ in 0..4 {
                                let hex = *self.chars.get(self.pos).ok_or("short \\u escape")?;
                                self.pos += 1;
                                code = code * 16 + hex.to_digit(16).ok_or("bad \\u hex")?;
                            }
                            out.push(char::from_u32(code).ok_or("bad \\u code point")?);
                        }
                        other => return Err(format!("invalid escape \\{other}")),
                    }
                }
                c if (c as u32) < 0x20 => return Err("raw control character in string".into()),
                _ => out.push(ch),
            }
        }
    }

    fn parse_number(&mut self) -> Result<Json, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.chars.len()
            && (self.chars[self.pos].is_ascii_digit()
                || matches!(self.chars[self.pos], '-' | '+' | '.' | 'e' | 'E'))
        {
            self.pos += 1;
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<f64>().map(Json::Num).map_err(|e| format!("bad number {text:?}: {e}"))
    }

    fn parse_array(&mut self) -> Result<Json, String> {
        self.expect('[')?;
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(',') => self.pos += 1,
                Some(']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                other => return Err(format!("expected ',' or ']', got {other:?} at {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, String> {
        self.expect('{')?;
        let mut entries = Vec::new();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Json::Obj(entries));
        }
        loop {
            let key = self.parse_string()?;
            self.expect(':')?;
            let value = self.parse_value()?;
            entries.push((key, value));
            match self.peek() {
                Some(',') => self.pos += 1,
                Some('}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(entries));
                }
                other => return Err(format!("expected ',' or '}}', got {other:?} at {}", self.pos)),
            }
        }
    }
}

fn parse_json(input: &str) -> Result<Json, String> {
    let mut parser = Parser::new(input);
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.chars.len() {
        return Err(format!("trailing data at {}", parser.pos));
    }
    Ok(value)
}

fn get<'a>(json: &'a Json, key: &str) -> Option<&'a Json> {
    match json {
        Json::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn text(json: &Json) -> Option<&str> {
    match json {
        Json::Str(s) => Some(s.as_str()),
        _ => None,
    }
}

fn array(json: &Json) -> &[Json] {
    match json {
        Json::Arr(items) => items,
        other => panic!("expected array, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

#[test]
fn required_command_scenarios_work_through_the_public_api() {
    assert_eq!(COMMAND_SCHEMA, "dsm.command.v1");

    // «Включи ютуб» → default browser, YouTube.
    let youtube = plan_command("Включи ютуб");
    assert_eq!(youtube.schema, COMMAND_SCHEMA);
    assert_eq!(youtube.intent, CommandIntent::OpenSite);
    assert_eq!(youtube.privacy, PrivacyMode::Normal);
    assert_eq!(youtube.engine, None);
    assert_eq!(
        youtube.actions,
        vec![CommandAction::OpenUrl {
            url: "https://www.youtube.com/".to_string(),
            browser: BrowserMode::Default,
        }]
    );
    assert!(youtube.code.contains("intent=open_site"));
    assert!(youtube.code.contains("OPEN_URL browser=default url=\"https://www.youtube.com/\""));

    // Sensitive requests: incognito + DuckDuckGo only, no history, generic reply.
    for utterance in [
        "Включи порно",
        "включи секс",
        "Включи порнушку, как мачеха трахается с пасынком",
        "найди порно",
        "загугли секс",
    ] {
        let plan = plan_command(utterance);
        assert_eq!(plan.intent, CommandIntent::WebSearch, "{utterance}");
        assert_eq!(plan.privacy, PrivacyMode::Private, "{utterance}");
        assert_eq!(plan.engine, Some(SearchEngine::DuckDuckGo), "{utterance}");
        assert_eq!(plan.actions.len(), 1, "{utterance}");
        match &plan.actions[0] {
            CommandAction::WebSearch { query, engine, browser } => {
                assert!(!query.is_empty(), "{utterance}");
                assert_eq!(*engine, SearchEngine::DuckDuckGo, "{utterance}");
                assert_eq!(*browser, BrowserMode::Incognito, "{utterance}");
                let url = engine.search_url(query);
                assert!(url.starts_with("https://duckduckgo.com/?q="), "{utterance}");
                assert!(!url.contains("google."), "{utterance}");
            }
            other => panic!("unexpected action for {utterance}: {other:?}"),
        }
        assert!(plan.code.contains("privacy=private"), "{utterance}");
        assert!(plan.code.contains("WEB_SEARCH engine=duckduckgo browser=incognito"), "{utterance}");
        let reply = plan.reply.to_lowercase();
        for sensitive in ["порн", "секс", "мачех", "пасынк"] {
            assert!(!reply.contains(sensitive), "reply leaks query for {utterance}: {}", plan.reply);
        }
        assert!(reply.contains("приватное"), "{utterance}");
    }

    // Volume and mute.
    assert_eq!(
        plan_command("Убавь звук").actions,
        vec![CommandAction::VolumeStep { delta_percent: -10 }]
    );
    assert_eq!(
        plan_command("Прибавь звук").actions,
        vec![CommandAction::VolumeStep { delta_percent: 10 }]
    );
    assert_eq!(
        plan_command("Прибавь звук на 15").actions,
        vec![CommandAction::VolumeStep { delta_percent: 15 }]
    );
    assert_eq!(
        plan_command("установи громкость 40").actions,
        vec![CommandAction::SetVolume { percent: 40 }]
    );
    assert_eq!(
        plan_command("выключи звук").actions,
        vec![CommandAction::SetMute { muted: true }]
    );
    assert_eq!(
        plan_command("включи звук").actions,
        vec![CommandAction::SetMute { muted: false }]
    );

    // «найди приложение …» → local Windows Search only.
    let app = plan_command("найди приложение калькулятор");
    assert_eq!(app.intent, CommandIntent::PcSearch);
    assert_eq!(app.privacy, PrivacyMode::Normal);
    assert_eq!(app.engine, None);
    assert_eq!(app.actions.len(), 1);
    match &app.actions[0] {
        CommandAction::PcSearch { query, scope, open_windows_search, executable_hint } => {
            assert_eq!(query, "калькулятор");
            assert_eq!(*scope, PcSearchScope::WindowsSearch);
            assert!(*open_windows_search);
            assert!(*executable_hint);
        }
        other => panic!("unexpected action: {other:?}"),
    }
    assert!(app.code.contains("PC_SEARCH scope=windows_search open_window=true executable_hint=true"));
    match &plan_command("найди калькулятор").actions[0] {
        CommandAction::PcSearch { query, executable_hint, .. } => {
            assert_eq!(query, "калькулятор");
            assert!(*executable_hint);
        }
        other => panic!("unexpected action: {other:?}"),
    }

    // «найди {картину Моне}» → web search.
    let web = plan_command("найди картину Моне");
    assert_eq!(web.intent, CommandIntent::WebSearch);
    assert_eq!(web.privacy, PrivacyMode::Normal);
    assert_eq!(web.engine, Some(SearchEngine::DuckDuckGo));
    assert_eq!(web.actions.len(), 1);
    match &web.actions[0] {
        CommandAction::WebSearch { query, engine, browser } => {
            assert_eq!(query, "картину моне");
            assert_eq!(*engine, SearchEngine::DuckDuckGo);
            assert_eq!(*browser, BrowserMode::Default);
            assert!(engine.search_url(query).starts_with("https://duckduckgo.com/?q="));
        }
        other => panic!("unexpected action: {other:?}"),
    }

    // «Найди Rhapsody — A Musical Adventure» → PC executable search + web.
    let hybrid = plan_command("Найди Rhapsody — A Musical Adventure");
    assert_eq!(hybrid.intent, CommandIntent::HybridSearch);
    assert_eq!(hybrid.privacy, PrivacyMode::Normal);
    assert_eq!(hybrid.engine, Some(SearchEngine::DuckDuckGo));
    assert_eq!(hybrid.actions.len(), 2);
    match &hybrid.actions[0] {
        CommandAction::PcSearch { query, open_windows_search, executable_hint, .. } => {
            assert_eq!(query, "rhapsody — a musical adventure");
            assert!(*open_windows_search);
            assert!(*executable_hint);
        }
        other => panic!("unexpected action: {other:?}"),
    }
    match &hybrid.actions[1] {
        CommandAction::WebSearch { query, engine, browser } => {
            assert_eq!(query, "rhapsody — a musical adventure");
            assert_eq!(*engine, SearchEngine::DuckDuckGo);
            assert_eq!(*browser, BrowserMode::Default);
        }
        other => panic!("unexpected action: {other:?}"),
    }
    assert!(hybrid.code.contains("intent=hybrid_search"));
    assert!(hybrid.code.contains("action:PC_SEARCH"));
    assert!(hybrid.code.contains("action:WEB_SEARCH"));
}

#[test]
fn custom_web_engine_applies_only_outside_private_mode() {
    let cfg = CommandConfig {
        web_engine: SearchEngine::Google,
        volume_step_percent: 5,
    };
    let normal = plan_command_with("найди картину Моне", cfg);
    assert_eq!(normal.privacy, PrivacyMode::Normal);
    assert_eq!(normal.engine, Some(SearchEngine::Google));
    match &normal.actions[0] {
        CommandAction::WebSearch { engine, browser, query } => {
            assert_eq!(query, "картину моне");
            assert_eq!(*engine, SearchEngine::Google);
            assert_eq!(*browser, BrowserMode::Default);
            assert!(engine.search_url(query).starts_with("https://www.google.com/search?q="));
        }
        other => panic!("unexpected action: {other:?}"),
    }
    // Explicit private marker strips from query and forces DuckDuckGo incognito.
    let private = plan_command_with("найди приватно картину Моне", cfg);
    assert_eq!(private.privacy, PrivacyMode::Private);
    assert_eq!(private.engine, Some(SearchEngine::DuckDuckGo));
    match &private.actions[0] {
        CommandAction::WebSearch { engine, browser, query } => {
            assert_eq!(query, "картину моне");
            assert_eq!(*engine, SearchEngine::DuckDuckGo);
            assert_eq!(*browser, BrowserMode::Incognito);
        }
        other => panic!("unexpected action: {other:?}"),
    }
    // Custom volume step.
    assert_eq!(
        plan_command_with("громче", cfg).actions,
        vec![CommandAction::VolumeStep { delta_percent: 5 }]
    );
}

#[test]
fn json_serialization_is_strict_json_for_tricky_utterances() {
    for utterance in [
        "Включи ютуб",
        "Включи порнушку, как мачеха трахается с пасынком",
        "Найди Rhapsody — A Musical Adventure",
        "найди \"a\\b\"",
        "найди строка\nновая\tтаб",
        "найди a\u{0001}b",
        "открой сайт https://example.com/путь?x=1&y=2",
        "загугли 100% \"кавычки\" и \\слэш\\",
        "найди эмодзи 😀 и 日本語",
        "абракадабра",
        "   ",
    ] {
        let plan = plan_command(utterance);
        let raw = plan.to_json();
        let parsed = parse_json(&raw)
            .unwrap_or_else(|e| panic!("invalid JSON for {utterance:?}: {e}\n{raw}"));
        assert_eq!(text(get(&parsed, "schema").unwrap()), Some(COMMAND_SCHEMA));
        assert_eq!(text(get(&parsed, "utterance").unwrap()), Some(utterance));
        assert_eq!(text(get(&parsed, "normalized").unwrap()), Some(plan.normalized.as_str()));
        assert_eq!(text(get(&parsed, "intent").unwrap()), Some(plan.intent.code()));
        assert_eq!(text(get(&parsed, "privacy").unwrap()), Some(plan.privacy.code()));
        assert_eq!(text(get(&parsed, "code").unwrap()), Some(plan.code.as_str()));
        assert_eq!(text(get(&parsed, "reply").unwrap()), Some(plan.reply.as_str()));
        match plan.engine {
            Some(engine) => assert_eq!(text(get(&parsed, "engine").unwrap()), Some(engine.code())),
            None => assert_eq!(get(&parsed, "engine"), Some(&Json::Null)),
        }
        let actions = array(get(&parsed, "actions").unwrap());
        assert_eq!(actions.len(), plan.actions.len());
        for (action, original) in actions.iter().zip(&plan.actions) {
            assert_eq!(text(get(action, "type").unwrap()), Some(action_type(original)));
        }
    }
}

fn action_type(action: &CommandAction) -> &'static str {
    match action {
        CommandAction::OpenUrl { .. } => "open_url",
        CommandAction::WebSearch { .. } => "web_search",
        CommandAction::PcSearch { .. } => "pc_search",
        CommandAction::VolumeStep { .. } => "volume_step",
        CommandAction::SetVolume { .. } => "set_volume",
        CommandAction::SetMute { .. } => "set_mute",
        CommandAction::Clarify { .. } => "clarify",
    }
}

#[test]
fn search_urls_are_percent_encoded() {
    assert_eq!(
        SearchEngine::DuckDuckGo.search_url("погода в москве"),
        "https://duckduckgo.com/?q=%D0%BF%D0%BE%D0%B3%D0%BE%D0%B4%D0%B0%20%D0%B2%20%D0%BC%D0%BE%D1%81%D0%BA%D0%B2%D0%B5"
    );
    assert_eq!(
        SearchEngine::Google.search_url("a b&c=d"),
        "https://www.google.com/search?q=a%20b%26c%3Dd"
    );
    assert_eq!(SearchEngine::DuckDuckGo.label(), "DuckDuckGo");
    assert_eq!(SearchEngine::Google.label(), "Google");
}
