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
    if let Some(base) = head.rsplit('/').next().filter(|b| !b.is_empty() && *b != head) {
        let mut rebuilt = Vec::with_capacity(words.len());
        rebuilt.push(base.to_string());
        rebuilt.extend(words[1..].iter().cloned());
        out.push(rebuilt.join(" "));
    }
}

fn skip_flag_args(words: &[String], mut idx: usize, value_flags: &[&str]) -> usize {
    idx += 1;
    while idx < words.len() {
        let tok = words[idx].as_str();
        if tok == "--" {
            return idx + 1;
        }
        if value_flags.contains(&tok) {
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

fn word_basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn join_payload_with_tail(payload: &str, tail: &[String]) -> String {
    if tail.is_empty() {
        payload.to_string()
    } else {
        let quoted_tail: Vec<_> = tail.iter().map(|arg| shell_words::quote(arg)).collect();
        format!("{payload} {}", quoted_tail.join(" "))
    }
}

enum ShellWordSpan {
    Eof,
    Word(String, usize),
    Unclosed,
}

fn next_shell_word_span(s: &str, mut pos: usize) -> ShellWordSpan {
    while let Some(ch) = s[pos..].chars().next() {
        if ch.is_whitespace() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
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

fn short_env_flag_takes_next_arg(tok: &str) -> bool {
    let Some(flags) = tok.strip_prefix('-') else {
        return false;
    };
    if flags.is_empty() || flags.starts_with('-') {
        return false;
    }
    let mut chars = flags.chars();
    while let Some(ch) = chars.next() {
        if matches!(ch, 'u' | 'C' | 'a') {
            return chars.as_str().is_empty();
        }
    }
    false
}

fn strip_env_split_options(input: &str) -> String {
    let mut pos = 0usize;
    while let ShellWordSpan::Word(tok, next_pos) = next_shell_word_span(input, pos) {
        if tok == "--" {
            pos = next_pos;
            break;
        }
        if matches!(
            tok.as_str(),
            "-u" | "-C" | "-a" | "--unset" | "--chdir" | "--argv0"
        ) || short_env_flag_takes_next_arg(&tok)
        {
            pos = next_pos;
            if let ShellWordSpan::Word(_, after_val) = next_shell_word_span(input, pos) {
                pos = after_val;
                continue;
            }
            break;
        }
        if tok.starts_with('-') || is_env_assignment(&tok) {
            pos = next_pos;
            continue;
        }
        break;
    }
    input[pos..].trim_start().to_string()
}

fn env_split_reparse(payload: &str, tail: &[String]) -> WrapperUnwrap {
    let joined = join_payload_with_tail(payload, tail);
    WrapperUnwrap::Reparse(strip_env_split_options(&joined))
}

enum WrapperUnwrap {
    Advance(usize),
    Reparse(String),
}

trait WrapperUnwrapper: Send + Sync {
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
            if matches!(tok, "-S" | "--split-string") {
                return Some(match words.get(cur + 1) {
                    Some(payload) => env_split_reparse(payload, &words[cur + 2..]),
                    None => WrapperUnwrap::Advance(cur + 1),
                });
            }
            if let Some(payload) = tok.strip_prefix("--split-string=") {
                return Some(env_split_reparse(payload, &words[cur + 1..]));
            }
            if tok.starts_with('-') && !tok.starts_with("--") {
                if let Some((_, after_s)) = tok.split_once('S') {
                    return Some(if after_s.is_empty() {
                        match words.get(cur + 1) {
                            Some(payload) => env_split_reparse(payload, &words[cur + 2..]),
                            None => WrapperUnwrap::Advance(cur + 1),
                        }
                    } else {
                        env_split_reparse(after_s, &words[cur + 1..])
                    });
                }
            }
            if matches!(
                tok,
                "-u" | "-C" | "-a" | "--unset" | "--chdir" | "--argv0"
            ) || short_env_flag_takes_next_arg(tok)
            {
                cur += 2;
                continue;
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

struct FlagSkipWrapper {
    names: &'static [&'static str],
    value_flags: &'static [&'static str],
    skip_positional_count: usize,
}

impl WrapperUnwrapper for FlagSkipWrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        let base = word_basename(words[idx].as_str());
        if !self.names.contains(&base) {
            return None;
        }
        let next = skip_flag_args(words, idx, self.value_flags) + self.skip_positional_count;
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

struct ShellDashCUnwrapper;

impl WrapperUnwrapper for ShellDashCUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        let base = word_basename(words[idx].as_str());
        if !matches!(base, "sh" | "bash" | "zsh" | "dash") {
            return None;
        }
        let mut cur = idx + 1;
        let mut saw_dash_c = false;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(
                tok,
                "-o" | "+o" | "-O" | "+O" | "--rcfile" | "--init-file"
            ) {
                cur += 2;
                continue;
            }
            if tok == "-c" || (tok.starts_with('-') && !tok.starts_with("--") && tok.contains('c'))
            {
                saw_dash_c = true;
                cur += 1;
                continue;
            }
            if tok.starts_with('-') || tok.starts_with('+') {
                cur += 1;
                continue;
            }
            break;
        }
        if saw_dash_c {
            words
                .get(cur)
                .map(|script| WrapperUnwrap::Reparse(script.clone()))
        } else {
            None
        }
    }
}

static SUDO_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["sudo"],
    value_flags: &["-u", "-g", "-p", "-C", "-D", "-h", "-r", "-t", "-U", "-T"],
    skip_positional_count: 0,
};
static COMMAND_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["command"],
    value_flags: &[],
    skip_positional_count: 0,
};
static EXEC_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["exec"],
    value_flags: &["-a"],
    skip_positional_count: 0,
};
static NOHUP_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["nohup"],
    value_flags: &[],
    skip_positional_count: 0,
};
static NICE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["nice"],
    value_flags: &["-n", "--adjustment"],
    skip_positional_count: 0,
};
static TIME_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["time"],
    value_flags: &["-f", "--format", "-o", "--output"],
    skip_positional_count: 0,
};
static TIMEOUT_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["timeout"],
    value_flags: &["-k", "--kill-after", "-s", "--signal"],
    skip_positional_count: 1,
};
static STDBUF_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["stdbuf"],
    value_flags: &["-i", "--input", "-o", "--output", "-e", "--error"],
    skip_positional_count: 0,
};

static WRAPPER_UNWRAPPERS: &[&dyn WrapperUnwrapper] = &[
    &EnvAssignmentUnwrapper,
    &NegationUnwrapper,
    &EnvCommandUnwrapper,
    &SUDO_UNWRAPPER,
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
        }
    }

    Some(())
}

pub(super) fn subcommand_candidates(seg: &str) -> Option<Vec<String>> {
    let mut candidates = Vec::new();
    collect_candidates_for_segment(seg, 0, &mut candidates)?;
    Some(candidates)
}
