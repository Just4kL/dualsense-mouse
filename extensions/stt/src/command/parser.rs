//! Pure, deterministic parser for the Jarvis voice operator.
//!
//! No OS calls and no side effects: recognition text is normalized, the wake
//! word is stripped, filler/profanity particles are removed and the command
//! body is matched against strict anchored Russian/English grammars. Unknown
//! text never becomes a shell command; it is either dictation (without a wake
//! word in `auto` mode) or an explicit unknown-command result.

use crate::config::Config;

#[derive(Clone, Debug, PartialEq)]
pub enum Parsed {
    VolumeUp,
    VolumeDown,
    VolumeUpBy(u8),
    VolumeDownBy(u8),
    VolumeSet(u8),
    Mute,
    Unmute,
    MinimizeWindow,
    MinimizeAll,
    CloseWindow,
    Copy,
    Paste,
    Cut,
    DeleteSelection,
    Undo,
    Cancel,
    Launch { query: String },
    SearchWeb { query: String, explicit: bool },
    Timer { seconds: u64 },
    AlarmAt { hour: u8, minute: u8 },
    CancelTimersAll,
    CancelAlarmsAll,
    ListAlarms,
    /// Matched a command shape, but an argument is invalid (`"volume_range"`,
    /// `"timer_range"`, `"time_range"`, `"empty_query"`). Never executed.
    Invalid(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingReply {
    Confirm,
    Cancel,
    Choice(usize),
    None,
}

/// Lowercase, `ё → е`, punctuation/separators collapsed to spaces, `:` kept
/// for clock times (`7:30`). Latin and Cyrillic letters and digits are kept.
pub fn normalize(raw: &str) -> String {
    let lower = raw.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut last_space = true;
    for ch in lower.chars() {
        let ch = if ch == 'ё' { 'е' } else { ch };
        if ch.is_alphanumeric() || ch == ':' {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn wake_tokens(cfg: &Config) -> Vec<String> {
    let mut out = vec![
        "jarvis".to_string(),
        "джарвис".to_string(),
        "жарвис".to_string(),
        "джарвиз".to_string(),
        "жарвиз".to_string(),
    ];
    let custom = normalize(&cfg.wake_word);
    if !custom.is_empty() && !out.iter().any(|w| w == &custom) {
        // A custom wake word may be multi-word; compare the joined prefix
        // separately, but single-token custom words join the set.
        if !custom.contains(' ') {
            out.push(custom);
        }
    }
    out
}

/// ASR often appends one or two sounds to the Russian wake word
/// («Джарвист», «Джарвиса», «Жарвиса»): treat a Russian built-in wake token
/// with up to two trailing letters as the wake word. English `jarvis` stays
/// exact; custom wake words are matched exactly (or as a whole multi-word
/// prefix below).
fn is_wake_suffix(tok: &str) -> bool {
    ["джарвис", "жарвис", "джарвиз", "жарвиз"].iter().any(|w| {
        tok.strip_prefix(w).is_some_and(|rest| {
            let n = rest.chars().count();
            (1..=2).contains(&n) && rest.chars().all(|c| c.is_alphabetic())
        })
    })
}

fn wake_matches(tok: &str, wake: &[String]) -> bool {
    wake.iter().any(|w| w == tok) || is_wake_suffix(tok)
}

/// Returns the command body after the wake word (`Jarvis`, `Джарвис`,
/// optional `hey`/`эй`/`ок`/`окей` before it), or `None` when the phrase does
/// not start with the wake word. The returned string may be empty.
pub fn strip_wake(norm: &str, cfg: &Config) -> Option<String> {
    let tokens: Vec<&str> = norm.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let wake = wake_tokens(cfg);
    let mut i = 0usize;
    if matches!(tokens.first().copied(), Some("hey" | "эй" | "ок" | "окей" | "ok" | "okay")) {
        if tokens.len() > 1 && wake_matches(tokens[1], &wake) {
            i = 1;
        }
    }
    if i >= tokens.len() {
        return None;
    }
    if !wake_matches(tokens[i], &wake) {
        // Multi-word custom wake word.
        let custom = normalize(&cfg.wake_word);
        let parts: Vec<&str> = custom.split_whitespace().collect();
        if parts.len() > 1 && tokens.len() >= i + parts.len()
            && tokens[i..i + parts.len()].iter().zip(parts.iter()).all(|(a, b)| a == b)
        {
            return Some(tokens[i + parts.len()..].join(" "));
        }
        return None;
    }
    Some(tokens[i + 1..].join(" "))
}

/// Particles and filler words that never change the command meaning. Includes
/// common profanity filler so adaptive phrases stay usable without teaching
/// the model profanity as command names.
const FILLERS: &[&str] = &[
    "пожалуйста", "пожалуй", "плз", "пж", "please", "pls", "ка", "ну", "давай",
    "давайте", "срочно", "быстро", "быстренько", "сейчас", "now", "quickly", "just",
    "мне", "нам", "будь", "добр", "добра", "эй", "hey", "ок", "окей", "ok", "okay",
    "немного", "чуток", "чуть", "нахуй", "бля", "блядь", "сука", "епта", "епт",
    "блин", "черт", "damn", "fucking", "fuck",
];

pub fn clean_tokens(norm: &str) -> Vec<String> {
    norm.split_whitespace()
        .filter(|t| !FILLERS.contains(t))
        .map(str::to_string)
        .collect()
}

pub fn clean_body(norm: &str) -> String {
    clean_tokens(norm).join(" ")
}

fn matches_any(clean: &str, list: &[&str]) -> bool {
    list.iter().any(|p| *p == clean)
}

fn untransliterate_digits(tok: &str) -> Option<u32> {
    if !tok.is_empty() && tok.chars().all(|c| c.is_ascii_digit()) {
        tok.parse::<u32>().ok()
    } else {
        None
    }
}

fn unit_word(tok: &str) -> Option<u32> {
    Some(match tok {
        "ноль" | "нуль" | "zero" => 0,
        "один" | "одна" | "одно" | "one" => 1,
        "два" | "две" | "two" => 2,
        "три" | "three" => 3,
        "четыре" | "four" => 4,
        "пять" | "five" => 5,
        "шесть" | "six" => 6,
        "семь" | "seven" => 7,
        "восемь" | "eight" => 8,
        "девять" | "nine" => 9,
        "десять" | "ten" => 10,
        "одиннадцать" | "eleven" => 11,
        "двенадцать" | "twelve" => 12,
        "тринадцать" | "thirteen" => 13,
        "четырнадцать" | "fourteen" => 14,
        "пятнадцать" | "fifteen" => 15,
        "шестнадцать" | "sixteen" => 16,
        "семнадцать" | "seventeen" => 17,
        "восемнадцать" | "eighteen" => 18,
        "девятнадцать" | "nineteen" => 19,
        _ => return None,
    })
}

fn ten_word(tok: &str) -> Option<u32> {
    Some(match tok {
        "двадцать" | "twenty" => 20,
        "тридцать" | "thirty" => 30,
        "сорок" | "forty" => 40,
        "пятьдесят" | "fifty" => 50,
        "шестьдесят" | "sixty" => 60,
        "семьдесят" | "seventy" => 70,
        "восемьдесят" | "eighty" => 80,
        "девяносто" | "ninety" => 90,
        _ => return None,
    })
}

fn hundred_word(tok: &str) -> bool {
    matches!(tok, "сто" | "сотня" | "hundred")
}

/// Parses a leading number made of digits or RU/EN number words (0..999).
/// Returns the value and how many tokens were consumed.
pub fn parse_number_at(tokens: &[String], start: usize) -> Option<(u32, usize)> {
    let tok = tokens.get(start)?;
    if let Some(n) = untransliterate_digits(tok) {
        return Some((n, 1));
    }
    let mut i = start;
    let mut consumed = 0usize;
    let mut value = 0u32;
    if tokens.get(i).map(|t| hundred_word(t)).unwrap_or(false) {
        value += 100;
        i += 1;
        consumed += 1;
    }
    if let Some(t) = tokens.get(i) {
        if let Some(v) = ten_word(t) {
            value += v;
            i += 1;
            consumed += 1;
        }
    }
    if let Some(t) = tokens.get(i) {
        if let Some(v) = unit_word(t) {
            // Avoid "сто десять" + unit double-add: only add a unit after a
            // hundred or a ten when the value still has a free units slot.
            if value == 0 || value % 10 == 0 {
                value += v;
                i += 1;
                consumed += 1;
            }
        }
    }
    if consumed == 0 {
        None
    } else {
        let _ = i;
        Some((value, consumed))
    }
}

fn parse_number_tokens(tokens: &[String]) -> Option<u32> {
    let (v, n) = parse_number_at(tokens, 0)?;
    if n == tokens.len() {
        Some(v)
    } else {
        None
    }
}

fn starts_with_tokens(tokens: &[String], prefix: &[&str]) -> bool {
    tokens.len() >= prefix.len()
        && tokens.iter().zip(prefix.iter()).all(|(a, b)| a == b)
}

/// Relative volume: "прибавь/увеличь/подними/добавь звук|громкость на N [процентов]",
/// "убавь/уменьши/опусти/сбавь/снизь звук|громкость на N [процентов]",
/// "turn up/down the volume by N percent", "increase/lower volume by N".
fn try_volume_delta(tokens: &[String]) -> Option<Parsed> {
    let verb = tokens.first()?.as_str();
    let (mut up, mut i) = match verb {
        "прибавь" | "увеличь" | "подними" | "добавь" | "повысь" => (Some(true), 1),
        "убавь" | "уменьши" | "опусти" | "сбавь" | "снизь" | "приглуши" => (Some(false), 1),
        "increase" | "raise" => (Some(true), 1),
        "decrease" | "lower" | "reduce" => (Some(false), 1),
        // "turn up the volume by N" / "turn volume down by N"
        "turn" => match tokens.get(1).map(String::as_str) {
            Some("up") => (Some(true), 2),
            Some("down") => (Some(false), 2),
            Some(_) => (None, 1),
            None => return None,
        },
        _ => return None,
    };
    if tokens.get(i).map(String::as_str) == Some("the") {
        i += 1;
    }
    let obj = tokens.get(i)?.as_str();
    if !matches!(obj, "звук" | "громкость" | "громкости" | "volume" | "sound") {
        return None;
    }
    i += 1;
    // Direction may follow the object ("turn volume up by N" / "volume up").
    match (tokens.get(i).map(String::as_str), up) {
        (Some("up"), None) => {
            up = Some(true);
            i += 1;
        }
        (Some("down"), None) => {
            up = Some(false);
            i += 1;
        }
        (Some("up"), Some(true)) | (Some("down"), Some(false)) => i += 1,
        _ => {}
    }
    let up = up?;
    if !matches!(tokens.get(i).map(String::as_str), Some("на" | "by")) {
        return None;
    }
    i += 1;
    let (value, consumed) = parse_number_at(tokens, i)?;
    let mut k = i + consumed;
    while k < tokens.len() {
        match tokens[k].as_str() {
            "процентов" | "процента" | "процент" | "проц" | "percent" | "percents" | "поинтов" | "поинта" | "points" | "point" => k += 1,
            _ => return None,
        }
    }
    if value == 0 || value > 100 {
        return Some(Parsed::Invalid("volume_range"));
    }
    let n = value as u8;
    Some(if up { Parsed::VolumeUpBy(n) } else { Parsed::VolumeDownBy(n) })
}

/// Volume set: "громкость [на] N [процентов]", "звук на N", "volume [to] N [percent]".
fn try_volume_set(tokens: &[String]) -> Option<Parsed> {
    let mut i = 0usize;
    if matches!(
        tokens.get(i).map(String::as_str),
        Some("поставь" | "установи" | "сделай" | "выстави" | "задай" | "измени" | "set" | "change")
    ) {
        i += 1;
    }
    let head = tokens.get(i)?.as_str();
    if !matches!(head, "громкость" | "звук" | "volume" | "sound") {
        return None;
    }
    // If the next word is a direction/state, this is not a set command.
    let rest = &tokens[i + 1..];
    if rest.is_empty() {
        return None;
    }
    let mut j = 0usize;
    if matches!(rest[j].as_str(), "на" | "до" | "в" | "to" | "at") {
        j += 1;
        if j >= rest.len() {
            return None;
        }
    }
    let (value, consumed) = parse_number_at(rest, j)?;
    let mut k = j + consumed;
    // Optional unit words after the number; anything else means this was not
    // a volume-set phrase.
    while k < rest.len() {
        match rest[k].as_str() {
            "процентов" | "процента" | "процент" | "проц" | "percent" | "percents" | "поинтов" | "поинта" => k += 1,
            _ => return None,
        }
    }
    if k != rest.len() {
        return None;
    }
    if value > 100 {
        return Some(Parsed::Invalid("volume_range"));
    }
    Some(Parsed::VolumeSet(value as u8))
}

fn volume_phrase(clean: &str) -> Option<Parsed> {
    const UP: &[&str] = &[
        "прибавь звук", "прибавь громкость", "прибавь громкости", "увеличь звук",
        "увеличь громкость", "подними звук", "подними громкость", "добавь звук",
        "добавь громкости", "сделай громче", "сделай погромче", "сделай звук громче",
        "сделай звук погромче", "громче", "погромче", "звук плюс",
        "громкость плюс", "звук вверх", "громкость вверх", "вруби громче",
        "вруби погромче", "volume up", "turn volume up", "turn it up",
        "turn up volume", "turn up the volume", "louder", "increase volume",
        "raise volume", "sound up", "make it louder",
    ];
    const DOWN: &[&str] = &[
        "убавь звук", "убавь громкость", "убавь громкости", "уменьши звук",
        "уменьши громкость", "опусти звук", "опусти громкость", "сбавь звук",
        "сбавь громкость", "сделай тише", "сделай потише", "сделай звук тише",
        "сделай звук потише", "тише", "потише", "звук минус", "громкость минус",
        "звук вниз", "громкость вниз", "volume down", "turn volume down",
        "turn it down", "turn down volume", "turn down the volume", "quieter",
        "lower volume", "decrease volume", "sound down", "make it quieter",
    ];
    const MUTE: &[&str] = &[
        "выключи звук", "выключи громкость", "отключи звук", "отключи громкость",
        "выключи звук полностью", "без звука", "замьють", "заглуши звук",
        "выключи звук совсем", "mute", "mute sound", "mute volume", "silence",
        "turn off sound",
    ];
    const UNMUTE: &[&str] = &[
        "включи звук", "включи громкость", "верни звук", "размьють",
        "включи звук обратно", "unmute", "unmute sound", "unmute volume",
        "turn on sound",
    ];
    // A bare "mute"/"тише" is accepted only as a complete phrase.
    if matches_any(clean, MUTE) {
        return Some(Parsed::Mute);
    }
    if matches_any(clean, UNMUTE) {
        return Some(Parsed::Unmute);
    }
    if matches_any(clean, UP) {
        return Some(Parsed::VolumeUp);
    }
    if matches_any(clean, DOWN) {
        return Some(Parsed::VolumeDown);
    }
    None
}

fn is_minute_unit(tok: &str) -> bool {
    matches!(
        tok,
        "минута" | "минуту" | "минуты" | "минут" | "мин" | "minute" | "minutes" | "min" | "mins"
    )
}

fn is_second_unit(tok: &str) -> bool {
    matches!(
        tok,
        "секунда" | "секунду" | "секунды" | "секунд" | "сек" | "second" | "seconds" | "sec" | "secs"
    )
}

fn time_clock_at(tokens: &[String]) -> Option<(u8, u8)> {
    // "7:30" / "07:30" normalized into one token.
    for (idx, tok) in tokens.iter().enumerate() {
        if let Some((a, b)) = tok.split_once(':') {
            if let (Ok(h), Ok(m)) = (a.parse::<u32>(), b.parse::<u32>()) {
                if h <= 23 && m <= 59 && idx <= 6 {
                    return Some((h as u8, m as u8));
                }
                return None;
            }
        }
    }
    // Find the first number token (skipping keywords/prepositions such as
    // "будильник на", "set alarm for", "wake me up at").
    let mut i = 0usize;
    while i < tokens.len() && i < 8 {
        if parse_number_at(tokens, i).is_some() {
            break;
        }
        i += 1;
    }
    if i >= tokens.len() {
        return None;
    }
    let (hour, c1) = parse_number_at(tokens, i)?;
    i += c1;
    if hour > 23 {
        return None;
    }
    // "на 10 минут" / "for 30 seconds" is a duration, not a clock time.
    if tokens.get(i).map(|t| is_minute_unit(t) || is_second_unit(t)).unwrap_or(false) {
        return None;
    }
    let mut hour = hour as u8;
    let mut minutes: Option<u32> = None;
    // AM/PM or Russian time-of-day hints.
    let mut ampm: Option<bool> = None; // true = PM
    for t in &tokens[i..] {
        match t.as_str() {
            "pm" | "вечера" | "дня" => ampm = Some(true),
            // "ночи" is AM: "12 ночи" = 00:00, "1 ночи" = 01:00.
            "am" | "утра" | "ночи" => ampm = Some(false),
            _ => {}
        }
    }
    if matches!(tokens.get(i).map(String::as_str), Some("час" | "часа" | "часов" | "ч" | "hour" | "hours" | "o'clock" | "oclock")) {
        // "7 часов 30 минут" / "7 часов" / "7 o'clock".
        let mut j = i;
        while j < tokens.len()
            && matches!(tokens[j].as_str(), "час" | "часа" | "часов" | "ч" | "hour" | "hours" | "o'clock" | "oclock")
        {
            j += 1;
        }
        if j < tokens.len() {
            if let Some((m, c2)) = parse_number_at(tokens, j) {
                let mut j2 = j + c2;
                if matches!(tokens.get(j2).map(String::as_str), Some("минут" | "минуты" | "минута" | "мин" | "minutes" | "minute" | "mins")) {
                    j2 += 1;
                }
                if m > 59 {
                    return None;
                }
                if j2 <= tokens.len() {
                    minutes = Some(m);
                }
            } else if tokens.get(j).map(|s| matches!(s.as_str(), "ноль" | "ровно")).unwrap_or(false) {
                minutes = Some(0);
            }
        }
    } else if let Some((m, c2)) = parse_number_at(tokens, i) {
        // "семь тридцать" / "7 30" — only when not followed by a duration unit
        // ("10 минут" is a duration, not 10:05).
        let unit_after = tokens.get(i + c2).map(String::as_str);
        let duration_unit = matches!(
            unit_after,
            Some("минут" | "минуты" | "минута" | "мин" | "секунд" | "секунды" | "секунда" | "сек" | "minutes" | "minute" | "seconds" | "second")
        );
        if !duration_unit {
            // For a single number without a colon/hour word, only treat as a
            // clock if something indicates time ("на 7", "в 7", "at 7");
            // otherwise "будильник 10" is still accepted as 10:00 below.
            // A second number > 59 ("на 7 90") is an invalid clock time, not
            // silently 7:00.
            if m > 59 {
                return None;
            }
            minutes = Some(m);
        }
    } else if matches!(tokens.get(i).map(String::as_str), Some("тридцать" | "тридцат" | "пол"))
        && matches!(tokens.get(i + 1).map(String::as_str), Some("минут" | "минуты" | "минута"))
    {
        // "пол первого" is not supported; nothing here.
    }
    if let Some(pm) = ampm {
        if pm && hour < 12 {
            hour += 12;
        } else if !pm && hour == 12 {
            hour = 0;
        }
    }
    let minutes = minutes.unwrap_or(0);
    if hour > 23 || minutes > 59 {
        return None;
    }
    Some((hour, minutes as u8))
}

fn duration_unit(tok: &str) -> Option<u64> {
    Some(match tok {
        "секунда" | "секунду" | "секунды" | "секунд" | "сек" | "second" | "seconds" | "sec" | "secs" => 1,
        "минута" | "минуту" | "минуты" | "минут" | "мин" | "minute" | "minutes" | "min" | "mins" => 60,
        "час" | "часа" | "часов" | "ч" | "hour" | "hours" | "hr" | "hrs" => 3600,
        _ => return None,
    })
}

fn try_duration(tokens: &[String]) -> Option<u64> {
    let mut total = 0u64;
    let mut found = false;
    let mut i = 0usize;
    while i < tokens.len() {
        if matches!(tokens[i].as_str(), "полчаса" | "получаса") {
            total += 1800;
            found = true;
            i += 1;
            continue;
        }
        if tokens[i] == "пол" && matches!(tokens.get(i + 1).map(String::as_str), Some("часа")) {
            total += 1800;
            found = true;
            i += 2;
            continue;
        }
        if let Some(mult) = duration_unit(&tokens[i]) {
            // Bare unit ("через час", "через минуту") means one unit, but only
            // if no number directly precedes it (that case is handled below).
            let prev_is_num = i > 0 && parse_number_tokens(&tokens[i - 1..i]).is_some();
            if !prev_is_num && i > 0 && matches!(tokens[i - 1].as_str(), "через" | "in" | "for" | "на") {
                total += mult;
                found = true;
                i += 1;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some((n, c)) = parse_number_at(tokens, i) {
            let mut j = i + c;
            // Allow "на" between number and unit rarely ("на 10 минут" already
            // removed by scanning), require unit next.
            if j < tokens.len() {
                if let Some(mult) = duration_unit(&tokens[j]) {
                    total += (n as u64) * mult;
                    found = true;
                    j += 1;
                    i = j;
                    continue;
                }
            }
            i += c;
            continue;
        }
        i += 1;
    }
    if found {
        // Drop zero-length "0 seconds": invalid.
        if total == 0 {
            None
        } else {
            Some(total)
        }
    } else {
        None
    }
}

fn has_any(tokens: &[String], words: &[&str]) -> bool {
    tokens.iter().any(|t| words.contains(&t.as_str()))
}

fn try_timer_or_alarm(tokens: &[String], clean: &str) -> Option<Parsed> {
    let alarm_kw = has_any(tokens, &["будильник", "будильника", "напомни", "напоминание", "разбуди", "alarm", "remind", "reminder", "wake"]);
    let timer_kw = has_any(tokens, &["таймер", "таймера", "таймером", "timer"]);
    if !alarm_kw && !timer_kw {
        return None;
    }
    // Explicit cancel/list phrases take precedence.
    if let Some(p) = try_alarm_management(clean) {
        return Some(p);
    }
    let has_in = has_any(tokens, &["через", "in", "after"]);
    // Clock parse for alarm-ish requests without "через"/"in" and not "timer".
    if alarm_kw && !timer_kw && !has_in {
        if let Some((hour, minute)) = time_clock_at(tokens) {
            return Some(Parsed::AlarmAt { hour, minute });
        }
        // Clock-shaped phrases with an hour word ("на 7 часов 90 минут")
        // failed time_clock_at above: report an invalid time instead of
        // silently reinterpreting them as a multi-hour timer.
        if has_any(
            tokens,
            &["час", "часа", "часов", "ч", "hour", "hours", "o'clock", "oclock"],
        ) {
            return Some(Parsed::Invalid("time_range"));
        }
    }
    // Duration: for "будильник через 10 минут", "таймер на 10 минут", etc.
    let has_duration_unit = tokens.iter().any(|t| duration_unit(t).is_some() || matches!(t.as_str(), "полчаса" | "получаса"));
    if timer_kw || has_in || has_duration_unit {
        if let Some(seconds) = try_duration(tokens) {
            if seconds > 24 * 3600 {
                return Some(Parsed::Invalid("timer_range"));
            }
            return Some(Parsed::Timer { seconds });
        }
        // A timer/alarm phrase with a number but a bad/missing unit is an
        // explicit invalid command, never dictation.
        if timer_kw || has_in {
            return Some(Parsed::Invalid("timer_range"));
        }
    }
    if alarm_kw {
        if let Some((hour, minute)) = time_clock_at(tokens) {
            return Some(Parsed::AlarmAt { hour, minute });
        }
        return Some(Parsed::Invalid("time_range"));
    }
    None
}

fn try_alarm_management(clean: &str) -> Option<Parsed> {
    const LIST: &[&str] = &[
        "какие будильники", "список будильников", "покажи будильники", "будильники",
        "мои будильники", "какие таймеры", "список таймеров", "покажи таймеры",
        "таймеры", "list alarms", "list timers", "what alarms", "show alarms",
        "show timers", "alarms", "timers", "какие напоминания", "список напоминаний",
    ];
    if matches_any(clean, LIST) {
        return Some(Parsed::ListAlarms);
    }
    // Alarm management phrases may include the alarm keyword; parse them
    // before the generic timer/clock logic.
    let alarm_words = ["будильник", "будильники", "будильников", "alarm", "alarms", "напоминание", "напоминания"];
    let timer_words = ["таймер", "таймеры", "таймеров", "timer", "timers"];
    let cancel_verbs = ["отмени", "отменить", "удали", "удалить", "сбрось", "сбросить", "cancel", "delete", "remove", "clear"];
    let first = clean.split_whitespace().next().unwrap_or("");
    if cancel_verbs.contains(&first) {
        let has_alarm = alarm_words.iter().any(|w| clean.split_whitespace().any(|t| t == *w));
        let has_timer = timer_words.iter().any(|w| clean.split_whitespace().any(|t| t == *w));
        if has_alarm && !has_timer {
            return Some(Parsed::CancelAlarmsAll);
        }
        if has_timer && !has_alarm {
            return Some(Parsed::CancelTimersAll);
        }
    }
    None
}

fn try_close_minimize(clean: &str) -> Option<Parsed> {
    const MIN_ALL: &[&str] = &[
        "сверни все окна", "свернуть все окна", "сверни все", "сверни всё",
        "сверни все приложения", "покажи рабочий стол", "покажи стол",
        "рабочий стол", "show desktop", "show the desktop", "minimize all",
        "minimize all windows", "hide all windows",
    ];
    const MIN_WIN: &[&str] = &[
        "сверни окно", "сверни активное окно", "сверни это окно", "свернуть окно",
        "минимизируй окно", "минимизировать окно", "сверни", "minimize",
        "minimize window", "minimize the window", "minimize this window",
        "minimise window",
    ];
    const CLOSE: &[&str] = &[
        "закрой окно", "закрой активное окно", "закрой это окно", "закрыть окно",
        "закрой приложение", "закрой программу", "выйти", "выйди", "выход",
        "заверши приложение", "close window", "close the window",
        "close this window", "close app", "close application", "exit",
    ];
    if matches_any(clean, MIN_ALL) {
        return Some(Parsed::MinimizeAll);
    }
    if matches_any(clean, CLOSE) {
        return Some(Parsed::CloseWindow);
    }
    if matches_any(clean, MIN_WIN) {
        return Some(Parsed::MinimizeWindow);
    }
    None
}

fn try_clipboard(clean: &str) -> Option<Parsed> {
    const COPY: &[&str] = &["скопируй", "скопировать", "копируй", "копировать", "copy"];
    const PASTE: &[&str] = &["вставь", "вставить", "вставляй", "paste"];
    const CUT: &[&str] = &["вырежи", "вырезать", "cut"];
    const DELETE: &[&str] = &["удали", "удалить", "удали выделенное", "удалить выделенное", "delete", "delete selection"];
    const UNDO: &[&str] = &["отмени", "отмени последнее", "отмени действие", "отменить действие", "отмени последнее действие", "undo", "undo last", "undo that"];
    const CANCEL: &[&str] = &["отмена", "отменить", "нет", "стоп", "cancel", "nevermind", "never mind", "stop", "no"];
    if matches_any(clean, UNDO) {
        return Some(Parsed::Undo);
    }
    if matches_any(clean, CANCEL) {
        return Some(Parsed::Cancel);
    }
    if matches_any(clean, COPY) {
        return Some(Parsed::Copy);
    }
    if matches_any(clean, PASTE) {
        return Some(Parsed::Paste);
    }
    if matches_any(clean, CUT) {
        return Some(Parsed::Cut);
    }
    if matches_any(clean, DELETE) {
        return Some(Parsed::DeleteSelection);
    }
    None
}

/// Launch verbs, including colloquial/profane Russian forms. Slang only
/// changes the verb: the target still has to resolve to an installed app.
const LAUNCH_VERBS: &[&str] = &[
    "открой", "открыть", "открывай", "запусти", "запустить", "запускай", "включи",
    "включить", "вруби", "врубить", "врубай", "стартуй", "стартани", "подними",
    "ебани", "ебануть", "ебану", "ебашь", "ебаш", "хуячь", "хуяк", "хуйни",
    "въеби", "въебать", "долбани", "долбануть", "шмальни", "жахни", "зафигачь",
    "зафигач", "газуй", "open", "launch", "start", "run", "boot", "fire",
];

fn try_launch(tokens: &[String]) -> Option<Parsed> {
    if tokens.is_empty() {
        return None;
    }
    let first = tokens[0].as_str();
    let mut i = if (first == "fire" && tokens.get(1).map(String::as_str) == Some("up"))
        || (first == "turn" && tokens.get(1).map(String::as_str) == Some("on"))
    {
        2
    } else if LAUNCH_VERBS.contains(&first) {
        1
    } else {
        return None;
    };
    // "включи свет" is launch-shaped only; resolution will reject unknown app.
    // Optional articles/generic object nouns before the actual app name.
    loop {
        let Some(tok) = tokens.get(i).map(String::as_str) else { break };
        if matches!(
            tok,
            "the" | "a" | "an" | "my" | "приложение" | "приложения" | "программу" | "программа" | "игру" | "игра" | "игрушку" | "app" | "application" | "program" | "game"
        ) {
            i += 1;
        } else {
            break;
        }
    }
    // English "open up Telegram": drop a stray "up" only after open/start.
    if i < tokens.len() && tokens[i] == "up" && matches!(tokens.first().map(String::as_str), Some("open" | "start")) {
        i += 1;
    }
    if i >= tokens.len() {
        return None;
    }
    let query = tokens[i..].join(" ");
    if query.is_empty() {
        return None;
    }
    Some(Parsed::Launch { query })
}

fn try_search(tokens: &[String]) -> Option<Parsed> {
    let first = tokens.first()?.as_str();
    let explicit_verbs = ["поищи", "загугли", "погугли", "search", "google"];
    let plain_verbs = ["найди", "ищи", "find", "look"];
    let mut explicit = explicit_verbs.contains(&first);
    if !explicit_verbs.contains(&first) && !plain_verbs.contains(&first) {
        return None;
    }
    let mut i = 1usize;
    if first == "look" {
        if tokens.get(i).map(String::as_str) == Some("up") {
            explicit = true;
            i += 1;
        } else {
            return None;
        }
    }
    // "search for X" / "look for X": the preposition is part of the verb.
    if matches!(tokens.get(i).map(String::as_str), Some("for" | "про" | "по")) {
        i += 1;
    }
    // Strip explicit web-context prefixes and remember that the user meant web search.
    let context: &[&[&str]] = &[
        &["в", "интернете"], &["в", "сети"], &["в", "гугле"], &["в", "яндексе"],
        &["on", "the", "internet"], &["on", "the", "web"], &["in", "the", "internet"],
        &["in", "google"], &["в", "google"], &["в", "yandex"], &["on", "internet"],
        &["online"],
    ];
    let mut changed = true;
    while changed {
        changed = false;
        for pat in context {
            if starts_with_tokens(&tokens[i..], pat) {
                explicit = true;
                i += pat.len();
                changed = true;
                break;
            }
        }
    }
    if i >= tokens.len() {
        return None;
    }
    Some(Parsed::SearchWeb { query: tokens[i..].join(" "), explicit })
}

/// Pending confirmation/choice replies (`Jarvis, да/подтверди/первый/отмена`).
pub fn parse_pending_reply(body_clean: &str) -> PendingReply {
    let s = body_clean.trim();
    const CONFIRM: &[&str] = &[
        "да", "подтверди", "подтверждаю", "подтвердить", "выполняй", "выполни", "запускай",
        "давай", "ага", "угу", "конечно", "yes", "confirm", "confirmed", "do it", "go ahead", "ok", "ок", "окей",
    ];
    const CANCEL: &[&str] = &[
        "нет", "отмена", "отмени", "отменить", "cancel", "no", "стоп", "stop", "не надо", "не нужно", "nevermind", "never mind",
    ];
    if CONFIRM.contains(&s) {
        return PendingReply::Confirm;
    }
    if CANCEL.contains(&s) {
        return PendingReply::Cancel;
    }
    let choices: &[(&[&str], usize)] = &[
        (&["первый", "первая", "первое", "первый вариант", "вариант первый", "один", "one", "first", "1st"], 1),
        (&["второй", "вторая", "второе", "второй вариант", "вариант второй", "два", "two", "second", "2nd"], 2),
        (&["третий", "третья", "третье", "третий вариант", "вариант третий", "три", "three", "third", "3rd"], 3),
        (&["четвертый", "четвертая", "четвертое", "четвертый вариант", "четыре", "four", "fourth", "4th"], 4),
        (&["пятый", "пятая", "пятое", "пятый вариант", "пять", "five", "fifth", "5th"], 5),
        (&["шестой", "шестая", "шестое", "шестой вариант", "шесть", "six", "sixth", "6th"], 6),
        (&["седьмой", "седьмая", "седьмое", "семь", "seven", "seventh", "7th"], 7),
        (&["восьмой", "восьмая", "восьмое", "восемь", "eight", "eighth", "8th"], 8),
        (&["девятый", "девятая", "девятое", "девять", "nine", "ninth", "9th"], 9),
    ];
    for (names, n) in choices {
        if names.contains(&s) {
            return PendingReply::Choice(*n);
        }
    }
    if let Ok(n) = s.parse::<usize>() {
        if (1..=9).contains(&n) {
            return PendingReply::Choice(n);
        }
    }
    PendingReply::None
}

/// Parses a command body (wake word already removed, `clean_body` applied).
/// Returns `None` for anything not matching a built-in command.
pub fn parse_builtin(clean: &str) -> Option<Parsed> {
    if clean.is_empty() {
        return None;
    }
    let tokens = clean_tokens(clean);
    let clean = tokens.join(" ");

    if let Some(p) = try_volume_delta(&tokens) {
        return Some(p);
    }
    if let Some(p) = try_volume_set(&tokens) {
        return Some(p);
    }
    if let Some(p) = volume_phrase(&clean) {
        return Some(p);
    }
    if let Some(p) = try_close_minimize(&clean) {
        return Some(p);
    }
    if let Some(p) = try_clipboard(&clean) {
        return Some(p);
    }
    // Alarm management ("отмени будильник", "какие будильники") must run before
    // generic timer/alarm parsing and before "отмени" undo.
    if let Some(p) = try_alarm_management(&clean) {
        return Some(p);
    }
    if let Some(p) = try_search(&tokens) {
        return Some(p);
    }
    if let Some(p) = try_timer_or_alarm(&tokens, &clean) {
        return Some(p);
    }
    if let Some(p) = try_launch(&tokens) {
        return Some(p);
    }
    None
}

/// True when a phrase without the wake word is a clear command shape that
/// must NOT be silently inserted into a document in `auto` mode. Launch
/// candidates are checked separately by the router (the app must resolve).
pub fn looks_like_non_launch_command(clean: &str) -> bool {
    match parse_builtin(clean) {
        Some(Parsed::Launch { .. }) | Some(Parsed::Invalid(_)) | Some(Parsed::Cancel) | Some(Parsed::Undo) | None => false,
        Some(Parsed::SearchWeb { explicit, .. }) => explicit,
        Some(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn cfg() -> Config {
        Config::default()
    }

    fn parse_prefixed(text: &str) -> Option<Parsed> {
        let norm = normalize(text);
        let body = strip_wake(&norm, &cfg()).expect("wake");
        let clean = clean_body(&body);
        parse_builtin(&clean)
    }

    #[test]
    fn normalize_keeps_colon_and_maps_yo() {
        assert_eq!(normalize("  Джарвис,  Ёлка — 7:30! "), "джарвис елка 7:30");
        assert_eq!(normalize("Прибавь-ка, звук!!!"), "прибавь ка звук");
        assert_eq!(normalize("  ...  "), "");
    }

    #[test]
    fn wake_word_accepts_jarvis_forms_and_optional_hey() {
        let c = cfg();
        assert_eq!(strip_wake("джарвис прибавь звук", &c).as_deref(), Some("прибавь звук"));
        assert_eq!(strip_wake("jarvis volume up", &c).as_deref(), Some("volume up"));
        assert_eq!(strip_wake("hey jarvis open telegram", &c).as_deref(), Some("open telegram"));
        assert_eq!(strip_wake("эй джарвис открой телеграм", &c).as_deref(), Some("открой телеграм"));
        assert_eq!(strip_wake("джарвис", &c).as_deref(), Some(""));
        assert_eq!(strip_wake("прибавь звук", &c), None);
        assert_eq!(strip_wake("jarvisx volume up", &c), None);
        // Custom wake word also works alongside the built-in Jarvis forms.
        let custom = Config { wake_word: "компьютер".into(), ..Config::default() };
        assert_eq!(strip_wake("компьютер прибавь звук", &custom).as_deref(), Some("прибавь звук"));
        assert_eq!(strip_wake("джарвис прибавь звук", &custom).as_deref(), Some("прибавь звук"));
    }

    #[test]
    fn numbers_parse_digits_and_russian_english_words() {
        let t = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        assert_eq!(parse_number_at(&t("30"), 0), Some((30, 1)));
        assert_eq!(parse_number_at(&t("тридцать"), 0), Some((30, 1)));
        assert_eq!(parse_number_at(&t("тридцать пять"), 0), Some((35, 2)));
        assert_eq!(parse_number_at(&t("сто двадцать пять"), 0), Some((125, 3)));
        assert_eq!(parse_number_at(&t("сто пять"), 0), Some((105, 2)));
        assert_eq!(parse_number_at(&t("twenty five"), 0), Some((25, 2)));
        assert_eq!(parse_number_at(&t("seven"), 0), Some((7, 1)));
        assert_eq!(parse_number_at(&t("сто"), 0), Some((100, 1)));
        assert_eq!(parse_number_at(&t("слово"), 0), None);
    }

    #[test]
    fn volume_commands_ru_and_en() {
        assert_eq!(parse_prefixed("Джарвис, прибавь звук"), Some(Parsed::VolumeUp));
        assert_eq!(parse_prefixed("Джарвис, прибавь-ка громкость, пожалуйста"), Some(Parsed::VolumeUp));
        assert_eq!(parse_prefixed("Jarvis, louder"), Some(Parsed::VolumeUp));
        assert_eq!(parse_prefixed("Jarvis, volume up"), Some(Parsed::VolumeUp));
        assert_eq!(parse_prefixed("Джарвис, убавь звук"), Some(Parsed::VolumeDown));
        assert_eq!(parse_prefixed("Джарвис, сделай потише"), Some(Parsed::VolumeDown));
        assert_eq!(parse_prefixed("Jarvis, turn it down"), Some(Parsed::VolumeDown));
        assert_eq!(parse_prefixed("Джарвис, громкость 30 процентов"), Some(Parsed::VolumeSet(30)));
        assert_eq!(parse_prefixed("Джарвис, поставь громкость на тридцать"), Some(Parsed::VolumeSet(30)));
        assert_eq!(parse_prefixed("Джарвис, звук на 55"), Some(Parsed::VolumeSet(55)));
        assert_eq!(parse_prefixed("Jarvis, set volume to 40 percent"), Some(Parsed::VolumeSet(40)));
        assert_eq!(parse_prefixed("Jarvis, volume 75"), Some(Parsed::VolumeSet(75)));
        assert_eq!(parse_prefixed("Джарвис, громкость 300"), Some(Parsed::Invalid("volume_range")));
        // Relative volume (0.2.4): natural «прибавь звук на 20 процентов» must
        // not fall through to dictation; ASR usually writes "20%" -> "20".
        assert_eq!(parse_prefixed("Джарвис, прибавь звук на 20"), Some(Parsed::VolumeUpBy(20)));
        assert_eq!(parse_prefixed("Джарвис, прибавь звук на 20 процентов"), Some(Parsed::VolumeUpBy(20)));
        assert_eq!(parse_prefixed("Джарвис, прибавь громкость на десять процентов"), Some(Parsed::VolumeUpBy(10)));
        assert_eq!(parse_prefixed("Джарвис, увеличь громкость на 15"), Some(Parsed::VolumeUpBy(15)));
        assert_eq!(parse_prefixed("Джарвис, убавь звук на 10 процентов"), Some(Parsed::VolumeDownBy(10)));
        assert_eq!(parse_prefixed("Джарвис, сбавь громкость на 5"), Some(Parsed::VolumeDownBy(5)));
        assert_eq!(parse_prefixed("Jarvis, turn up the volume by 20 percent"), Some(Parsed::VolumeUpBy(20)));
        assert_eq!(parse_prefixed("Jarvis, turn volume down by 10"), Some(Parsed::VolumeDownBy(10)));
        assert_eq!(parse_prefixed("Джарвис, прибавь звук на 200"), Some(Parsed::Invalid("volume_range")));
        assert_eq!(parse_prefixed("Джарвис, прибавь звук на ноль"), Some(Parsed::Invalid("volume_range")));
        assert_eq!(parse_prefixed("Джарвис, выключи звук"), Some(Parsed::Mute));
        assert_eq!(parse_prefixed("Джарвис, включи звук"), Some(Parsed::Unmute));
        assert_eq!(parse_prefixed("Jarvis, mute"), Some(Parsed::Mute));
        assert_eq!(parse_prefixed("Jarvis, unmute sound"), Some(Parsed::Unmute));
        // "включи свет" is not a mute/unmute phrase; it is launch-shaped.
        assert_eq!(parse_prefixed("Джарвис, включи свет"), Some(Parsed::Launch { query: "свет".into() }));
    }

    #[test]
    fn windows_clipboard_and_undo_commands() {
        assert_eq!(parse_prefixed("Джарвис, сверни окно"), Some(Parsed::MinimizeWindow));
        assert_eq!(parse_prefixed("Jarvis, minimize window"), Some(Parsed::MinimizeWindow));
        assert_eq!(parse_prefixed("Джарвис, сверни все окна"), Some(Parsed::MinimizeAll));
        assert_eq!(parse_prefixed("Джарвис, покажи рабочий стол"), Some(Parsed::MinimizeAll));
        assert_eq!(parse_prefixed("Jarvis, show desktop"), Some(Parsed::MinimizeAll));
        assert_eq!(parse_prefixed("Джарвис, закрой окно"), Some(Parsed::CloseWindow));
        assert_eq!(parse_prefixed("Джарвис, выйди"), Some(Parsed::CloseWindow));
        assert_eq!(parse_prefixed("Джарвис, скопируй"), Some(Parsed::Copy));
        assert_eq!(parse_prefixed("Джарвис, вставь"), Some(Parsed::Paste));
        assert_eq!(parse_prefixed("Джарвис, вырежи"), Some(Parsed::Cut));
        assert_eq!(parse_prefixed("Джарвис, удали выделенное"), Some(Parsed::DeleteSelection));
        assert_eq!(parse_prefixed("Джарвис, отмени последнее"), Some(Parsed::Undo));
        assert_eq!(parse_prefixed("Jarvis, undo"), Some(Parsed::Undo));
        assert_eq!(parse_prefixed("Джарвис, отмена"), Some(Parsed::Cancel));
        assert_eq!(parse_prefixed("Jarvis, cancel"), Some(Parsed::Cancel));
    }

    #[test]
    fn launch_commands_slang_and_profanity_forms() {
        assert_eq!(parse_prefixed("Джарвис, открой Telegram"), Some(Parsed::Launch { query: "telegram".into() }));
        assert_eq!(parse_prefixed("Jarvis, open Telegram"), Some(Parsed::Launch { query: "telegram".into() }));
        assert_eq!(parse_prefixed("Jarvis, launch the game \"Tanki\""), Some(Parsed::Launch { query: "tanki".into() }));
        assert_eq!(parse_prefixed("Джарвис, ебани-ка танки"), Some(Parsed::Launch { query: "танки".into() }));
        assert_eq!(parse_prefixed("Джарвис, ебани ка танки"), Some(Parsed::Launch { query: "танки".into() }));
        assert_eq!(parse_prefixed("Джарвис, въеби-ка танки, бля"), Some(Parsed::Launch { query: "танки".into() }));
        assert_eq!(parse_prefixed("Джарвис, вруби нахуй танки"), Some(Parsed::Launch { query: "танки".into() }));
        assert_eq!(parse_prefixed("Джарвис, запусти приложение Косынка"), Some(Parsed::Launch { query: "косынка".into() }));
        assert_eq!(parse_prefixed("Jarvis, fire up telegram"), Some(Parsed::Launch { query: "telegram".into() }));
        assert_eq!(parse_prefixed("Jarvis, запусти"), None);
        // "включи свет" is launch-shaped and needs a real app; the router
        // rejects it with an app-not-found message (never executes a shell).
        assert_eq!(parse_prefixed("Джарвис, включи свет"), Some(Parsed::Launch { query: "свет".into() }));
    }

    #[test]
    fn timer_and_alarm_commands_parse_durations_and_clock_time() {
        assert_eq!(parse_prefixed("Джарвис, таймер на 10 минут"), Some(Parsed::Timer { seconds: 600 }));
        assert_eq!(parse_prefixed("Джарвис, будильник через 10 минут"), Some(Parsed::Timer { seconds: 600 }));
        assert_eq!(parse_prefixed("Джарвис, напомни через полчаса"), Some(Parsed::Timer { seconds: 1800 }));
        assert_eq!(parse_prefixed("Jarvis, set a timer for 5 minutes"), Some(Parsed::Timer { seconds: 300 }));
        assert_eq!(parse_prefixed("Jarvis, remind me in 2 minutes"), Some(Parsed::Timer { seconds: 120 }));
        assert_eq!(parse_prefixed("Jarvis, alarm in 1 hour 30 minutes"), Some(Parsed::Timer { seconds: 5400 }));
        assert_eq!(parse_prefixed("Джарвис, будильник на 7:30"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Джарвис, будильник на 7 часов 30 минут"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Джарвис, будильник на 7 30"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Джарвис, разбуди в семь тридцать"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Jarvis, alarm at 7:30"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Jarvis, wake me up at 7:30 am"), Some(Parsed::AlarmAt { hour: 7, minute: 30 }));
        assert_eq!(parse_prefixed("Jarvis, set alarm for 7 pm"), Some(Parsed::AlarmAt { hour: 19, minute: 0 }));
        assert_eq!(parse_prefixed("Джарвис, будильник на 25:00"), Some(Parsed::Invalid("time_range")));
        // "ночи" is AM: midnight is 00:00, 1 AM is 01:00; invalid minutes fail.
        assert_eq!(parse_prefixed("Джарвис, будильник на 12 ночи"), Some(Parsed::AlarmAt { hour: 0, minute: 0 }));
        assert_eq!(parse_prefixed("Джарвис, будильник в 1 ночи"), Some(Parsed::AlarmAt { hour: 1, minute: 0 }));
        assert_eq!(parse_prefixed("Jarvis, alarm at 12 am"), Some(Parsed::AlarmAt { hour: 0, minute: 0 }));
        assert_eq!(parse_prefixed("Джарвис, будильник на 7 90"), Some(Parsed::Invalid("time_range")));
        assert_eq!(parse_prefixed("Джарвис, будильник на 7 часов 90 минут"), Some(Parsed::Invalid("time_range")));
        assert_eq!(parse_prefixed("Джарвис, отмени будильник"), Some(Parsed::CancelAlarmsAll));
        assert_eq!(parse_prefixed("Джарвис, отмени таймер"), Some(Parsed::CancelTimersAll));
        assert_eq!(parse_prefixed("Jarvis, cancel alarm"), Some(Parsed::CancelAlarmsAll));
        assert_eq!(parse_prefixed("Джарвис, какие будильники"), Some(Parsed::ListAlarms));
        assert_eq!(parse_prefixed("Jarvis, list alarms"), Some(Parsed::ListAlarms));
    }

    #[test]
    fn search_commands_and_explicit_flag() {
        assert_eq!(parse_prefixed("Джарвис, загугли погоду в Москве"), Some(Parsed::SearchWeb { query: "погоду в москве".into(), explicit: true }));
        assert_eq!(parse_prefixed("Джарвис, найди в интернете рецепт борща"), Some(Parsed::SearchWeb { query: "рецепт борща".into(), explicit: true }));
        assert_eq!(parse_prefixed("Джарвис, найди ошибку"), Some(Parsed::SearchWeb { query: "ошибку".into(), explicit: false }));
        assert_eq!(parse_prefixed("Jarvis, search for rust book"), Some(Parsed::SearchWeb { query: "rust book".into(), explicit: true }));
        assert_eq!(parse_prefixed("Jarvis, find cats"), Some(Parsed::SearchWeb { query: "cats".into(), explicit: false }));
        assert_eq!(parse_prefixed("Джарвис, найди"), None);
    }

    #[test]
    fn pending_replies_confirm_cancel_and_choose() {
        assert_eq!(parse_pending_reply("да"), PendingReply::Confirm);
        assert_eq!(parse_pending_reply("подтверди"), PendingReply::Confirm);
        assert_eq!(parse_pending_reply("yes"), PendingReply::Confirm);
        assert_eq!(parse_pending_reply("давай"), PendingReply::Confirm);
        assert_eq!(parse_pending_reply("ок"), PendingReply::Confirm);
        assert_eq!(parse_pending_reply("отмена"), PendingReply::Cancel);
        assert_eq!(parse_pending_reply("cancel"), PendingReply::Cancel);
        assert_eq!(parse_pending_reply("первый"), PendingReply::Choice(1));
        assert_eq!(parse_pending_reply("второй вариант"), PendingReply::Choice(2));
        assert_eq!(parse_pending_reply("2"), PendingReply::Choice(2));
        assert_eq!(parse_pending_reply("second"), PendingReply::Choice(2));
        assert_eq!(parse_pending_reply("что-то другое"), PendingReply::None);
    }

    #[test]
    fn no_wake_guard_detects_strong_commands_and_ignores_normal_speech() {
        assert!(looks_like_non_launch_command("прибавь звук"));
        assert!(looks_like_non_launch_command("громкость 30 процентов"));
        assert!(looks_like_non_launch_command("сверни окно"));
        assert!(looks_like_non_launch_command("загугли погоду"));
        assert!(looks_like_non_launch_command("таймер на 10 минут"));
        assert!(!looks_like_non_launch_command("открой письмо"));
        assert!(!looks_like_non_launch_command("обычная фраза для документа"));
        assert!(!looks_like_non_launch_command("найди ошибку"));
        assert!(!looks_like_non_launch_command("отмени"));
    }
}
