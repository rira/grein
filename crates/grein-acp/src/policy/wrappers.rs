use super::shell::{collect_subcommands_inner, shell_words_checked, MAX_PARSE_DEPTH};

pub(super) fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn push_basename_candidate(words: &[String], out: &mut Vec<String>) {
    let Some(head) = words.first() else {
        return;
    };
    if let Some(base) = head
        .rsplit('/')
        .next()
        .filter(|b| !b.is_empty() && *b != head)
    {
        let mut rebuilt = Vec::with_capacity(words.len());
        rebuilt.push(base.to_string());
        rebuilt.extend(words[1..].iter().cloned());
        out.push(rebuilt.join(" "));
    }
}

pub(super) fn short_bundle_takes_next_arg(tok: &str, short_value_flags: &[char]) -> bool {
    let Some(flags) = tok.strip_prefix('-') else {
        return false;
    };
    if flags.is_empty() || flags.starts_with('-') {
        return false;
    }
    let mut chars = flags.chars();
    while let Some(ch) = chars.next() {
        if short_value_flags.contains(&ch) {
            return chars.as_str().is_empty();
        }
    }
    false
}

pub(super) fn skip_flag_args(
    words: &[String],
    mut idx: usize,
    value_flags: &[&str],
    short_value_flags: &[char],
) -> usize {
    idx += 1;
    while idx < words.len() {
        let tok = words[idx].as_str();
        if tok == "--" {
            return idx + 1;
        }
        if value_flags.contains(&tok) || short_bundle_takes_next_arg(tok, short_value_flags) {
            idx += 2;
            continue;
        }
        if tok.starts_with('-') {
            idx += 1;
            continue;
        }
        break;
    }
    idx
}

pub(super) fn word_basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn join_payload_with_tail(payload: &str, tail: &[String]) -> String {
    if tail.is_empty() {
        payload.to_string()
    } else {
        let quoted_tail: Vec<_> = tail.iter().map(|arg| shell_words::quote(arg)).collect();
        let tail_str = quoted_tail.join(" ");
        if payload.is_empty() {
            tail_str
        } else {
            format!("{payload} {tail_str}")
        }
    }
}

enum ShellWordSpan {
    Eof,
    Word(String, usize),
    Unclosed,
}

fn skip_ws(s: &str, mut pos: usize) -> usize {
    while let Some(ch) = s[pos..].chars().next() {
        if ch.is_whitespace() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn next_shell_word_span(s: &str, pos: usize) -> ShellWordSpan {
    let mut pos = skip_ws(s, pos);
    if pos >= s.len() {
        return ShellWordSpan::Eof;
    }

    let mut word = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    while let Some(ch) = s[pos..].chars().next() {
        let ch_len = ch.len_utf8();
        if escaped {
            if in_double && !matches!(ch, '"' | '\\' | '$' | '`' | '\n') {
                word.push('\\');
            }
            if !(in_double && ch == '\n') {
                word.push(ch);
            }
            escaped = false;
            pos += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                word.push(ch);
            }
            pos += ch_len;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else {
                word.push(ch);
            }
            pos += ch_len;
            continue;
        }
        match ch {
            c if c.is_whitespace() => break,
            '\\' => {
                escaped = true;
                pos += ch_len;
            }
            '\'' => {
                in_single = true;
                pos += ch_len;
            }
            '"' => {
                in_double = true;
                pos += ch_len;
            }
            _ => {
                word.push(ch);
                pos += ch_len;
            }
        }
    }

    if in_single || in_double || escaped {
        return ShellWordSpan::Unclosed;
    }
    ShellWordSpan::Word(word, pos)
}

const MAX_SPLIT_DEPTH: usize = 8;

enum ShortEnvAction<'a> {
    FlagOnly,
    TakeNextArg,
    SplitInline(&'a str),
    SplitNextArg,
}

fn parse_short_env_bundle(tok: &str) -> Option<ShortEnvAction<'_>> {
    let flags = tok.strip_prefix('-')?;
    if flags.is_empty() || flags.starts_with('-') {
        return None;
    }
    let mut chars = flags.chars();
    while let Some(ch) = chars.next() {
        match ch {
            'u' | 'C' | 'a' => {
                return Some(if chars.as_str().is_empty() {
                    ShortEnvAction::TakeNextArg
                } else {
                    ShortEnvAction::FlagOnly
                });
            }
            'S' => {
                let rest = chars.as_str();
                return Some(if rest.is_empty() {
                    ShortEnvAction::SplitNextArg
                } else {
                    ShortEnvAction::SplitInline(rest)
                });
            }
            _ => {}
        }
    }
    Some(ShortEnvAction::FlagOnly)
}

fn preprocess_env_split_payload(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut in_single = false;
    let mut in_double = false;
    let mut at_word_start = true;
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\\' {
                return None;
            }
            if ch == '\'' {
                in_single = false;
            }
            out.push(ch);
            at_word_start = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                let next = chars.next()?;
                match next {
                    '"' | '\\' | '$' | '#' => {
                        out.push('\\');
                        out.push(next);
                    }
                    '_' => out.push(' '),
                    't' => out.push('\t'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    'f' => out.push('\x0c'),
                    'v' => out.push('\x0b'),
                    _ => return None,
                }
                at_word_start = false;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            out.push(ch);
            at_word_start = false;
            continue;
        }
        if ch == '#' && at_word_start {
            break;
        }
        match ch {
            '\\' => {
                let next = chars.next()?;
                match next {
                    'c' => return Some(out),
                    '_' => {
                        out.push(' ');
                        at_word_start = true;
                    }
                    '\\' | '"' | '\'' | '$' | '#' => {
                        out.push('\\');
                        out.push(next);
                        at_word_start = false;
                    }
                    't' => {
                        out.push('\t');
                        at_word_start = true;
                    }
                    'n' => {
                        out.push('\n');
                        at_word_start = true;
                    }
                    'r' => {
                        out.push('\r');
                        at_word_start = true;
                    }
                    'f' => {
                        out.push('\x0c');
                        at_word_start = true;
                    }
                    'v' => {
                        out.push('\x0b');
                        at_word_start = true;
                    }
                    _ => return None,
                }
            }
            '\'' => {
                in_single = true;
                out.push(ch);
                at_word_start = false;
            }
            '"' => {
                in_double = true;
                out.push(ch);
                at_word_start = false;
            }
            c if c.is_whitespace() => {
                out.push(c);
                at_word_start = true;
            }
            _ => {
                out.push(ch);
                at_word_start = false;
            }
        }
    }
    if in_single || in_double {
        return None;
    }
    Some(out)
}

fn join_split_segments(first: &str, second: &str) -> String {
    let a = first.trim_end();
    let b = second.trim_start();
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        (false, false) => format!("{a} {b}"),
    }
}

fn strip_env_tail(tail: &[String], depth: usize) -> Option<String> {
    if tail.is_empty() {
        Some(String::new())
    } else {
        strip_env_split_options(&join_payload_with_tail("", tail), &[], depth, false)
    }
}

fn consume_next_env_arg(input: &str, pos: &mut usize, tail: &mut &[String]) -> bool {
    if let ShellWordSpan::Word(_, after_val) = next_shell_word_span(input, *pos) {
        *pos = after_val;
        return true;
    }
    if let Some((_, rest_tail)) = tail.split_first() {
        *tail = rest_tail;
        return true;
    }
    false
}

fn strip_nested_split_next_arg(
    input: &str,
    after_flag_pos: usize,
    tail: &[String],
    depth: usize,
) -> Option<String> {
    match next_shell_word_span(input, after_flag_pos) {
        ShellWordSpan::Word(payload, after_val) => {
            let clean_inner = preprocess_env_split_payload(&payload)?;
            let combined = join_split_segments(&clean_inner, &input[after_val..]);
            strip_env_split_options(&combined, tail, depth + 1, true)
        }
        ShellWordSpan::Eof => match tail.split_first() {
            Some((payload, rest_tail)) => {
                let clean_inner = preprocess_env_split_payload(payload)?;
                strip_env_split_options(&clean_inner, rest_tail, depth + 1, true)
            }
            None => Some(String::new()),
        },
        ShellWordSpan::Unclosed => None,
    }
}

fn strip_env_split_options(
    input: &str,
    mut tail: &[String],
    depth: usize,
    allow_hash_comments: bool,
) -> Option<String> {
    if depth > MAX_SPLIT_DEPTH {
        return None;
    }
    let mut pos = 0usize;
    loop {
        let word_start = skip_ws(input, pos);
        if allow_hash_comments && input[word_start..].starts_with('#') {
            return strip_env_tail(tail, depth);
        }
        let ShellWordSpan::Word(tok, next_pos) = next_shell_word_span(input, word_start) else {
            break;
        };
        if tok == "--" {
            return Some(join_payload_with_tail(input[next_pos..].trim_start(), tail));
        }
        if tok == "--split-string" {
            return strip_nested_split_next_arg(input, next_pos, tail, depth);
        }
        if let Some(payload) = tok.strip_prefix("--split-string=") {
            let clean_inner = preprocess_env_split_payload(payload)?;
            let combined = join_split_segments(&clean_inner, &input[next_pos..]);
            return strip_env_split_options(&combined, tail, depth + 1, true);
        }
        if matches!(tok.as_str(), "--unset" | "--chdir" | "--argv0") {
            pos = next_pos;
            if consume_next_env_arg(input, &mut pos, &mut tail) {
                continue;
            }
            break;
        }
        if tok.starts_with("--") {
            pos = next_pos;
            continue;
        }
        if let Some(action) = parse_short_env_bundle(&tok) {
            match action {
                ShortEnvAction::FlagOnly => {
                    pos = next_pos;
                    continue;
                }
                ShortEnvAction::TakeNextArg => {
                    pos = next_pos;
                    if consume_next_env_arg(input, &mut pos, &mut tail) {
                        continue;
                    }
                    break;
                }
                ShortEnvAction::SplitInline(payload) => {
                    let clean_inner = preprocess_env_split_payload(payload)?;
                    let combined = join_split_segments(&clean_inner, &input[next_pos..]);
                    return strip_env_split_options(&combined, tail, depth + 1, true);
                }
                ShortEnvAction::SplitNextArg => {
                    return strip_nested_split_next_arg(input, next_pos, tail, depth);
                }
            }
        }
        if tok.starts_with('-') || is_env_assignment(&tok) {
            pos = next_pos;
            continue;
        }
        return Some(join_payload_with_tail(input[pos..].trim_start(), tail));
    }
    let rest = input[pos..].trim_start();
    if rest.is_empty() && !tail.is_empty() {
        strip_env_tail(tail, depth)
    } else {
        Some(join_payload_with_tail(rest, tail))
    }
}

fn env_split_reparse(payload: &str, tail: &[String]) -> WrapperUnwrap {
    let Some(clean) = preprocess_env_split_payload(payload) else {
        return WrapperUnwrap::FailClosed;
    };
    match strip_env_split_options(&clean, tail, 0, true) {
        Some(stripped) => WrapperUnwrap::Reparse(stripped),
        None => WrapperUnwrap::FailClosed,
    }
}

pub(super) enum WrapperUnwrap {
    Advance(usize),
    Reparse(String),
    ReparseMany(Vec<String>),
    FailClosed,
}

pub(super) trait WrapperUnwrapper: Send + Sync {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap>;
}

struct EnvAssignmentUnwrapper;

impl WrapperUnwrapper for EnvAssignmentUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        is_env_assignment(words[idx].as_str()).then_some(WrapperUnwrap::Advance(idx + 1))
    }
}

struct NegationUnwrapper;

impl WrapperUnwrapper for NegationUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        (words[idx] == "!").then_some(WrapperUnwrap::Advance(idx + 1))
    }
}

struct EnvCommandUnwrapper;

impl WrapperUnwrapper for EnvCommandUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "env" {
            return None;
        }
        let mut cur = idx + 1;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                return Some(WrapperUnwrap::Advance(cur + 1));
            }
            if tok == "--split-string" {
                return Some(match words.get(cur + 1) {
                    Some(payload) => env_split_reparse(payload, &words[cur + 2..]),
                    None => WrapperUnwrap::Advance(cur + 1),
                });
            }
            if let Some(payload) = tok.strip_prefix("--split-string=") {
                return Some(env_split_reparse(payload, &words[cur + 1..]));
            }
            if matches!(tok, "--unset" | "--chdir" | "--argv0") {
                cur += 2;
                continue;
            }
            if tok.starts_with("--") {
                cur += 1;
                continue;
            }
            if let Some(action) = parse_short_env_bundle(tok) {
                match action {
                    ShortEnvAction::FlagOnly => {
                        cur += 1;
                        continue;
                    }
                    ShortEnvAction::TakeNextArg => {
                        cur += 2;
                        continue;
                    }
                    ShortEnvAction::SplitInline(payload) => {
                        return Some(env_split_reparse(payload, &words[cur + 1..]));
                    }
                    ShortEnvAction::SplitNextArg => {
                        return Some(match words.get(cur + 1) {
                            Some(payload) => env_split_reparse(payload, &words[cur + 2..]),
                            None => WrapperUnwrap::Advance(cur + 1),
                        });
                    }
                }
            }
            if tok.starts_with('-') || is_env_assignment(tok) {
                cur += 1;
                continue;
            }
            break;
        }
        Some(WrapperUnwrap::Advance(cur))
    }
}

pub(super) struct FlagSkipWrapper {
    pub(super) names: &'static [&'static str],
    pub(super) value_flags: &'static [&'static str],
    pub(super) short_value_flags: &'static [char],
    pub(super) skip_positional_count: usize,
}

impl WrapperUnwrapper for FlagSkipWrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        let base = word_basename(words[idx].as_str());
        if !self.names.contains(&base) {
            return None;
        }
        let next = skip_flag_args(words, idx, self.value_flags, self.short_value_flags)
            + self.skip_positional_count;
        Some(WrapperUnwrap::Advance(next))
    }
}

struct EvalUnwrapper;

impl WrapperUnwrapper for EvalUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "eval" {
            return None;
        }
        let mut cur = idx + 1;
        if words.get(cur).map(String::as_str) == Some("--") {
            cur += 1;
        }
        (cur < words.len()).then(|| WrapperUnwrap::Reparse(words[cur..].join(" ")))
    }
}

fn is_single_dash_bash_long_flag(tok: &str) -> bool {
    tok.starts_with("-rcfile=")
        || tok.starts_with("-init-file=")
        || matches!(
            tok,
            "-norc"
                | "-noprofile"
                | "-posix"
                | "-login"
                | "-restricted"
                | "-noediting"
                | "-debugger"
                | "-dump-strings"
                | "-dump-po-strings"
                | "-verbose"
                | "-version"
                | "-help"
                | "-pretty-print"
        )
}

struct ShellDashCUnwrapper;

impl WrapperUnwrapper for ShellDashCUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        let base = word_basename(words[idx].as_str());
        if !matches!(
            base,
            "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "ash"
        ) {
            return None;
        }
        let is_fish = base == "fish";
        let mut cur = idx + 1;
        let mut saw_dash_c = false;
        let mut init_commands: Vec<String> = Vec::new();
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" || tok == "-" {
                cur += 1;
                break;
            }
            if tok == "+" {
                cur += 1;
                continue;
            }
            if is_fish && matches!(tok, "-c" | "-C" | "--init-command" | "--command") {
                if let Some(payload) = words.get(cur + 1) {
                    init_commands.push(payload.clone());
                } else {
                    return Some(WrapperUnwrap::FailClosed);
                }
                cur += 2;
                continue;
            }
            if is_fish {
                if let Some(payload) = tok
                    .strip_prefix("--init-command=")
                    .or_else(|| tok.strip_prefix("--command="))
                {
                    init_commands.push(payload.to_string());
                    cur += 1;
                    continue;
                }
                if matches!(
                    tok,
                    "-p" | "--profile"
                        | "--profile-startup"
                        | "-d"
                        | "--debug"
                        | "--debug-output"
                        | "-f"
                        | "--features"
                ) {
                    cur += 2;
                    continue;
                }
                if tok.starts_with("--profile=")
                    || tok.starts_with("--profile-startup=")
                    || tok.starts_with("--debug=")
                    || tok.starts_with("--debug-output=")
                    || tok.starts_with("--features=")
                {
                    cur += 1;
                    continue;
                }
                if tok == "-P" {
                    let consume_next = words
                        .get(cur + 1)
                        .is_some_and(|next| !next.starts_with('-'));
                    cur += if consume_next { 2 } else { 1 };
                    continue;
                }
            }
            if matches!(tok, "--rcfile" | "--init-file" | "-rcfile" | "-init-file") {
                cur += 2;
                continue;
            }
            if tok.starts_with("--") || is_single_dash_bash_long_flag(tok) {
                cur += 1;
                continue;
            }
            if let Some((is_dash, flags)) = tok
                .strip_prefix('-')
                .map(|s| (true, s))
                .or_else(|| tok.strip_prefix('+').map(|s| (false, s)))
            {
                let mut chars = flags.chars();
                let mut consumed_next = false;
                while let Some(ch) = chars.next() {
                    if is_fish && is_dash && matches!(ch, 'c' | 'C') {
                        let rest = chars.as_str();
                        if rest.is_empty() {
                            if let Some(payload) = words.get(cur + 1) {
                                init_commands.push(payload.clone());
                                consumed_next = true;
                            } else {
                                return Some(WrapperUnwrap::FailClosed);
                            }
                        } else {
                            init_commands.push(rest.to_string());
                        }
                        break;
                    } else if is_dash && ch == 'c' {
                        saw_dash_c = true;
                    } else if (is_fish && is_dash && matches!(ch, 'p' | 'd' | 'f'))
                        || matches!(ch, 'o' | 'O')
                    {
                        if chars.as_str().is_empty() {
                            consumed_next = true;
                        }
                        break;
                    }
                }
                cur += if consumed_next { 2 } else { 1 };
                continue;
            }
            break;
        }
        if saw_dash_c {
            if let Some(script) = words.get(cur) {
                init_commands.push(script.clone());
            }
        }
        match init_commands.len() {
            0 => None,
            1 => init_commands.pop().map(WrapperUnwrap::Reparse),
            _ => Some(WrapperUnwrap::ReparseMany(init_commands)),
        }
    }
}

struct SudoUnwrapper;

impl WrapperUnwrapper for SudoUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "sudo" {
            return None;
        }
        const VALUE_FLAGS: &[&str] = &[
            "-u",
            "-g",
            "-p",
            "-C",
            "-D",
            "-h",
            "-r",
            "-t",
            "-U",
            "-T",
            "-R",
            "--user",
            "--group",
            "--chdir",
            "--chroot",
            "--prompt",
            "--host",
            "--role",
            "--type",
            "--other-user",
            "--command-timeout",
            "--close-from",
        ];
        const SHORT_VALUE_FLAGS: &[char] = &['u', 'g', 'p', 'C', 'D', 'h', 'r', 't', 'U', 'T', 'R'];
        let mut cur = idx + 1;
        let mut shell_mode = false;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-i" | "-s" | "--login" | "--shell") {
                shell_mode = true;
                cur += 1;
                continue;
            }
            if VALUE_FLAGS.contains(&tok) {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') && tok != "-" && !tok.starts_with("--") {
                let mut chars = tok[1..].chars();
                let mut consumed_next = false;
                while let Some(ch) = chars.next() {
                    if matches!(ch, 'i' | 's') {
                        shell_mode = true;
                    } else if SHORT_VALUE_FLAGS.contains(&ch) {
                        consumed_next = chars.as_str().is_empty();
                        break;
                    }
                }
                cur += if consumed_next { 2 } else { 1 };
                continue;
            }
            if tok.starts_with("--") {
                cur += 1;
                continue;
            }
            break;
        }
        if shell_mode && cur < words.len() {
            let quoted = words[cur..]
                .iter()
                .map(|arg| shell_words::quote(arg))
                .collect::<Vec<_>>()
                .join(" ");
            if words.len() - cur == 1 {
                let raw = words[cur].clone();
                if raw != quoted {
                    return Some(WrapperUnwrap::ReparseMany(vec![raw, quoted]));
                }
                return Some(WrapperUnwrap::Reparse(raw));
            }
            return Some(WrapperUnwrap::Reparse(quoted));
        }
        Some(WrapperUnwrap::Advance(cur))
    }
}
static COMMAND_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["command"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
static EXEC_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["exec"],
    value_flags: &["-a"],
    short_value_flags: &['a'],
    skip_positional_count: 0,
};
static NOHUP_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["nohup"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
static NICE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["nice"],
    value_flags: &["-n", "--adjustment"],
    short_value_flags: &['n'],
    skip_positional_count: 0,
};
static TIME_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["time"],
    value_flags: &["-f", "--format", "-o", "--output"],
    short_value_flags: &['f', 'o'],
    skip_positional_count: 0,
};
static TIMEOUT_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["timeout"],
    value_flags: &["-k", "--kill-after", "-s", "--signal"],
    short_value_flags: &['k', 's'],
    skip_positional_count: 1,
};
static STDBUF_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["stdbuf"],
    value_flags: &["-i", "--input", "-o", "--output", "-e", "--error"],
    short_value_flags: &['i', 'o', 'e'],
    skip_positional_count: 0,
};

static WRAPPER_UNWRAPPERS: &[&dyn WrapperUnwrapper] = &[
    &EnvAssignmentUnwrapper,
    &NegationUnwrapper,
    &super::wrappers_extra::ShellKeywordUnwrapper,
    &EnvCommandUnwrapper,
    &SudoUnwrapper,
    &super::wrappers_extra::DOAS_UNWRAPPER,
    &super::wrappers_extra::PKEXEC_UNWRAPPER,
    &super::wrappers_extra::SuUnwrapper,
    &super::wrappers_extra::XARGS_UNWRAPPER,
    &super::wrappers_extra::SETSID_UNWRAPPER,
    &super::wrappers_extra::IONICE_UNWRAPPER,
    &super::wrappers_extra::ChrtUnwrapper,
    &super::wrappers_extra::TasksetUnwrapper,
    &super::wrappers_extra::STRACE_UNWRAPPER,
    &super::wrappers_extra::LTRACE_UNWRAPPER,
    &super::wrappers_extra::WatchUnwrapper,
    &super::wrappers_extra::BUILTIN_UNWRAPPER,
    &super::wrappers_extra::BUSYBOX_UNWRAPPER,
    &COMMAND_UNWRAPPER,
    &EXEC_UNWRAPPER,
    &NOHUP_UNWRAPPER,
    &NICE_UNWRAPPER,
    &TIME_UNWRAPPER,
    &TIMEOUT_UNWRAPPER,
    &STDBUF_UNWRAPPER,
    &EvalUnwrapper,
    &ShellDashCUnwrapper,
];

fn collect_candidates_for_segment(
    seg: &str,
    depth: usize,
    candidates: &mut Vec<String>,
) -> Option<()> {
    if depth > MAX_PARSE_DEPTH {
        return None;
    }
    let words = shell_words_checked(seg)?;
    let collapsed_raw = seg.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed_raw.is_empty() {
        candidates.push(collapsed_raw);
    }
    if words.is_empty() {
        return Some(());
    }
    candidates.push(words.join(" "));
    push_basename_candidate(&words, candidates);

    let mut idx = 0usize;
    while idx < words.len() {
        let Some(action) = WRAPPER_UNWRAPPERS
            .iter()
            .find_map(|unwrapper| unwrapper.unwrap(&words, idx))
        else {
            break;
        };
        match action {
            WrapperUnwrap::Advance(next_idx) => {
                if next_idx <= idx || next_idx >= words.len() {
                    break;
                }
                idx = next_idx;
                let tail = &words[idx..];
                candidates.push(tail.join(" "));
                push_basename_candidate(tail, candidates);
            }
            WrapperUnwrap::Reparse(payload) => {
                let mut nested = Vec::new();
                collect_subcommands_inner(&payload, &mut nested, depth + 1)?;
                for sub in nested {
                    collect_candidates_for_segment(&sub, depth + 1, candidates)?;
                }
                break;
            }
            WrapperUnwrap::ReparseMany(payloads) => {
                for payload in payloads {
                    let mut nested = Vec::new();
                    collect_subcommands_inner(&payload, &mut nested, depth + 1)?;
                    for sub in nested {
                        collect_candidates_for_segment(&sub, depth + 1, candidates)?;
                    }
                }
                break;
            }
            WrapperUnwrap::FailClosed => return None,
        }
    }

    Some(())
}

pub(super) fn subcommand_candidates(seg: &str) -> Option<Vec<String>> {
    let mut candidates = Vec::new();
    collect_candidates_for_segment(seg, 0, &mut candidates)?;
    Some(candidates)
}
