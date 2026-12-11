const MAX_PARSE_DEPTH: usize = 16;

pub(super) fn has_forbidden_shell_operator(cmd: &str) -> bool {
    cmd.contains("&&")
        || cmd.contains("||")
        || cmd.contains([';', '&', '>', '<', '`', '\n', '\r'])
        || cmd.contains("$(")
}

pub(super) fn shell_words_checked(input: &str) -> Option<Vec<String>> {
    shell_words::split(input).ok()
}

#[derive(Default)]
struct PipeQuoteState {
    in_double: bool,
    in_single: bool,
    escaped: bool,
}

impl PipeQuoteState {
    fn step_is_unquoted(&mut self, ch: char) -> bool {
        if self.in_double {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == '"' {
                self.in_double = false;
            }
            false
        } else if self.in_single {
            if ch == '\'' {
                self.in_single = false;
            }
            false
        } else if self.escaped {
            self.escaped = false;
            false
        } else {
            match ch {
                '\\' => {
                    self.escaped = true;
                    false
                }
                '"' => {
                    self.in_double = true;
                    false
                }
                '\'' => {
                    self.in_single = true;
                    false
                }
                _ => true,
            }
        }
    }
}

pub(super) fn split_top_level_pipes(cmd: &str) -> Option<Vec<&str>> {
    let mut state = PipeQuoteState::default();
    let mut segments = Vec::new();
    let mut start = 0;

    for (idx, ch) in cmd.char_indices() {
        if state.step_is_unquoted(ch) && ch == '|' {
            let seg = cmd[start..idx].trim();
            if seg.is_empty() {
                return None;
            }
            segments.push(seg);
            start = idx + 1;
        }
    }

    if state.in_single || state.in_double || state.escaped {
        return None;
    }

    let tail = cmd[start..].trim();
    if tail.is_empty() {
        return None;
    }
    segments.push(tail);
    Some(segments)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseStage {
    ExpectWord { base_depth: usize },
    ExpectIn { base_depth: usize },
    Pattern { base_depth: usize, has_open_paren: bool },
    Body { base_depth: usize },
}

fn flush_case_word(
    word: &mut String,
    word_has_quotes: &mut bool,
    word_at_cmd_pos: bool,
    depth: usize,
    cmd_pos: &mut bool,
    case_stack: &mut Vec<CaseStage>,
) {
    if word.is_empty() && !*word_has_quotes {
        return;
    }
    let unquoted = !*word_has_quotes;
    match case_stack.last_mut() {
        Some(stage @ CaseStage::ExpectWord { .. }) => {
            if let CaseStage::ExpectWord { base_depth } = *stage {
                if base_depth == depth {
                    *stage = CaseStage::ExpectIn { base_depth };
                }
            }
        }
        Some(CaseStage::ExpectIn { base_depth }) if *base_depth == depth => {
            let bd = *base_depth;
            if unquoted && word == "in" {
                if let Some(top) = case_stack.last_mut() {
                    *top = CaseStage::Pattern {
                        base_depth: bd,
                        has_open_paren: false,
                    };
                }
            } else {
                case_stack.pop();
            }
        }
        Some(CaseStage::Pattern { base_depth, .. } | CaseStage::Body { base_depth })
            if *base_depth == depth && unquoted && word_at_cmd_pos && word == "esac" =>
        {
            case_stack.pop();
        }
        _ => {
            if unquoted && word_at_cmd_pos && word == "case" {
                case_stack.push(CaseStage::ExpectWord { base_depth: depth });
            }
        }
    }
    *cmd_pos = unquoted
        && matches!(
            word.as_str(),
            "then" | "do" | "else" | "elif" | "!" | "{"
        );
    word.clear();
    *word_has_quotes = false;
}

fn extract_dollar_paren(s: &str, start_after_open: usize) -> Option<(&str, usize)> {
    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut in_comment = false;
    let mut cmd_pos = true;
    let mut word = String::new();
    let mut word_has_quotes = false;
    let mut word_at_cmd_pos = false;
    let mut case_stack: Vec<CaseStage> = Vec::new();

    for (rel_idx, ch) in s[start_after_open..].char_indices() {
        let abs_idx = start_after_open + rel_idx;
        if in_comment {
            if ch == '\n' {
                in_comment = false;
                cmd_pos = true;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\\' => {
                if word.is_empty() && !word_has_quotes {
                    word_at_cmd_pos = cmd_pos;
                }
                word_has_quotes = true;
                escaped = true;
            }
            '\'' => {
                if word.is_empty() && !word_has_quotes {
                    word_at_cmd_pos = cmd_pos;
                }
                word_has_quotes = true;
                in_single = true;
            }
            '"' => {
                if word.is_empty() && !word_has_quotes {
                    word_at_cmd_pos = cmd_pos;
                }
                word_has_quotes = true;
                in_double = true;
            }
            '#' if word.is_empty() && !word_has_quotes => {
                in_comment = true;
            }
            c if c.is_whitespace() => {
                flush_case_word(
                    &mut word,
                    &mut word_has_quotes,
                    word_at_cmd_pos,
                    depth,
                    &mut cmd_pos,
                    &mut case_stack,
                );
                if c == '\n' || c == '\r' {
                    cmd_pos = true;
                }
            }
            ';' | '&' | '|' => {
                flush_case_word(
                    &mut word,
                    &mut word_has_quotes,
                    word_at_cmd_pos,
                    depth,
                    &mut cmd_pos,
                    &mut case_stack,
                );
                if ch == ';'
                    && (s[abs_idx..].starts_with(";;") || s[abs_idx..].starts_with(";&"))
                {
                    if let Some(stage @ CaseStage::Body { .. }) = case_stack.last_mut() {
                        if let CaseStage::Body { base_depth } = *stage {
                            if base_depth == depth {
                                *stage = CaseStage::Pattern {
                                    base_depth,
                                    has_open_paren: false,
                                };
                            }
                        }
                    }
                }
                cmd_pos = true;
            }
            '{' | '}' => {
                flush_case_word(
                    &mut word,
                    &mut word_has_quotes,
                    word_at_cmd_pos,
                    depth,
                    &mut cmd_pos,
                    &mut case_stack,
                );
                cmd_pos = ch == '{';
            }
            '(' => {
                let leading_pattern_paren = word.is_empty()
                    && !word_has_quotes
                    && matches!(
                        case_stack.last(),
                        Some(CaseStage::Pattern { base_depth, has_open_paren: false })
                            if *base_depth == depth
                    );
                flush_case_word(
                    &mut word,
                    &mut word_has_quotes,
                    word_at_cmd_pos,
                    depth,
                    &mut cmd_pos,
                    &mut case_stack,
                );
                if leading_pattern_paren {
                    if let Some(CaseStage::Pattern { has_open_paren, .. }) = case_stack.last_mut()
                    {
                        *has_open_paren = true;
                    }
                } else {
                    depth += 1;
                    cmd_pos = true;
                }
            }
            ')' => {
                flush_case_word(
                    &mut word,
                    &mut word_has_quotes,
                    word_at_cmd_pos,
                    depth,
                    &mut cmd_pos,
                    &mut case_stack,
                );
                match case_stack.last_mut() {
                    Some(stage @ CaseStage::Pattern { .. }) => {
                        if let CaseStage::Pattern { base_depth, .. } = *stage {
                            if base_depth == depth {
                                *stage = CaseStage::Body { base_depth };
                                cmd_pos = true;
                                continue;
                            }
                        }
                        depth -= 1;
                        if depth == 0 {
                            return None;
                        }
                        cmd_pos = false;
                    }
                    Some(CaseStage::Body { base_depth }) if *base_depth == depth => {
                        return None;
                    }
                    _ => {
                        depth -= 1;
                        if depth == 0 {
                            if !case_stack.is_empty() {
                                return None;
                            }
                            return Some((&s[start_after_open..abs_idx], abs_idx + 1));
                        }
                        cmd_pos = false;
                    }
                }
            }
            _ => {
                if word.is_empty() && !word_has_quotes {
                    word_at_cmd_pos = cmd_pos;
                }
                word.push(ch);
            }
        }
    }
    None
}

fn extract_backtick(s: &str, start_after_tick: usize) -> Option<(&str, usize)> {
    let mut escaped = false;
    for (rel_idx, ch) in s[start_after_tick..].char_indices() {
        let abs_idx = start_after_tick + rel_idx;
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '`' {
            return Some((&s[start_after_tick..abs_idx], abs_idx + 1));
        }
    }
    None
}

enum SubParse {
    None,
    Consumed(usize),
    Invalid,
}

fn try_collect_command_substitution(
    input: &str,
    idx: usize,
    out: &mut Vec<String>,
    depth: usize,
) -> SubParse {
    let rest = &input[idx..];
    let extracted = if rest.starts_with("$(") {
        extract_dollar_paren(input, idx + 2)
    } else if rest.starts_with('`') {
        extract_backtick(input, idx + 1)
    } else {
        return SubParse::None;
    };
    let Some((inner, next_idx)) = extracted else {
        return SubParse::Invalid;
    };
    if collect_subcommands_inner(inner, out, depth + 1).is_none() {
        return SubParse::Invalid;
    }
    SubParse::Consumed(next_idx)
}

enum RedirParse {
    NotRedir,
    Consumed(usize),
    Invalid,
}

fn redirection_operator_len(rest: &str) -> Option<usize> {
    ["<<<", "<<-", "<<", ">>", "<>", ">&", "<&", ">|", ">", "<"]
        .into_iter()
        .find(|op| rest.starts_with(op))
        .map(str::len)
}

fn consume_leading_redirection(
    input: &str,
    start: usize,
    out: &mut Vec<String>,
    depth: usize,
) -> RedirParse {
    let rest = &input[start..];
    let mut pos = start;

    if rest.starts_with("&>") {
        pos += 1;
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let after_digits = &rest[digits..];
        if !after_digits.starts_with('>') && !after_digits.starts_with('<') {
            return RedirParse::NotRedir;
        }
        pos += digits;
    }

    let Some(op_len) = redirection_operator_len(&input[pos..]) else {
        return RedirParse::NotRedir;
    };
    pos += op_len;

    while let Some(ch) = input[pos..].chars().next() {
        if ch == ' ' || ch == '\t' {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut consumed_target = false;

    while let Some(ch) = input[pos..].chars().next() {
        let ch_len = ch.len_utf8();
        if escaped {
            escaped = false;
            consumed_target = true;
            pos += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            consumed_target = true;
            pos += ch_len;
            continue;
        }
        match try_collect_command_substitution(input, pos, out, depth) {
            SubParse::Consumed(next_idx) => {
                consumed_target = true;
                pos = next_idx;
                continue;
            }
            SubParse::Invalid => return RedirParse::Invalid,
            SubParse::None => {}
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            consumed_target = true;
            pos += ch_len;
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                consumed_target = true;
                pos += ch_len;
            }
            '\'' => {
                in_single = true;
                consumed_target = true;
                pos += ch_len;
            }
            '"' => {
                in_double = true;
                consumed_target = true;
                pos += ch_len;
            }
            c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>') => {
                break;
            }
            _ => {
                consumed_target = true;
                pos += ch_len;
            }
        }
    }

    if in_single || in_double || escaped || !consumed_target {
        return RedirParse::Invalid;
    }
    RedirParse::Consumed(pos)
}

pub(super) fn collect_subcommands(input: &str, out: &mut Vec<String>) -> Option<()> {
    collect_subcommands_inner(input, out, 0)
}

fn collect_subcommands_inner(input: &str, out: &mut Vec<String>, depth: usize) -> Option<()> {
    if depth > MAX_PARSE_DEPTH {
        return None;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut current = String::new();
    let mut idx = 0usize;

    while idx < input.len() {
        let rest = &input[idx..];
        let ch = rest.chars().next()?;
        let ch_len = ch.len_utf8();

        if escaped {
            current.push(ch);
            escaped = false;
            idx += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            current.push(ch);
            idx += ch_len;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
                current.push(ch);
                idx += ch_len;
            } else if ch == '"' {
                in_double = false;
                current.push(ch);
                idx += ch_len;
            } else {
                match try_collect_command_substitution(input, idx, out, depth) {
                    SubParse::Consumed(next_idx) => {
                        current.push_str(&input[idx..next_idx]);
                        idx = next_idx;
                    }
                    SubParse::Invalid => return None,
                    SubParse::None => {
                        current.push(ch);
                        idx += ch_len;
                    }
                }
            }
            continue;
        }

        if current.trim().is_empty() {
            let next_char = rest[ch_len..].chars().next();
            if (ch == '!'
                && next_char.is_some_and(|n| n.is_whitespace() || matches!(n, '(' | '{' | '!')))
                || (ch == '{' && next_char.is_some_and(|n| n.is_whitespace() || n == '{'))
                || (ch == '}'
                    && next_char.is_none_or(|n| {
                        n.is_whitespace() || matches!(n, ';' | '&' | '|' | ')' | '}' | '<' | '>')
                    }))
            {
                current.clear();
                idx += ch_len;
                continue;
            }
            match consume_leading_redirection(input, idx, out, depth) {
                RedirParse::Consumed(next_idx) => {
                    current.clear();
                    idx = next_idx;
                    continue;
                }
                RedirParse::Invalid => return None,
                RedirParse::NotRedir => {}
            }
        }

        match try_collect_command_substitution(input, idx, out, depth) {
            SubParse::Consumed(next_idx) => {
                current.push_str(&input[idx..next_idx]);
                idx = next_idx;
                continue;
            }
            SubParse::Invalid => return None,
            SubParse::None => {}
        }

        match ch {
            '\\' => {
                escaped = true;
                current.push(ch);
                idx += ch_len;
            }
            '\'' => {
                in_single = true;
                current.push(ch);
                idx += ch_len;
            }
            '"' => {
                in_double = true;
                current.push(ch);
                idx += ch_len;
            }
            '&' | '|' => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                current.clear();
                idx += if rest.starts_with("&&") || rest.starts_with("||") {
                    2
                } else {
                    1
                };
            }
            ';' | '\n' | '\r' | '(' | ')' => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                current.clear();
                idx += ch_len;
            }
            _ => {
                current.push(ch);
                idx += ch_len;
            }
        }
    }

    if in_single || in_double || escaped {
        return None;
    }
    let tail = current.trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    Some(())
}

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
                    Some(payload) => {
                        WrapperUnwrap::Reparse(join_payload_with_tail(payload, &words[cur + 2..]))
                    }
                    None => WrapperUnwrap::Advance(cur + 1),
                });
            }
            if let Some(payload) = tok.strip_prefix("--split-string=") {
                return Some(WrapperUnwrap::Reparse(join_payload_with_tail(
                    payload,
                    &words[cur + 1..],
                )));
            }
            if tok.starts_with('-') && !tok.starts_with("--") {
                if let Some((_, after_s)) = tok.split_once('S') {
                    return Some(if after_s.is_empty() {
                        match words.get(cur + 1) {
                            Some(payload) => WrapperUnwrap::Reparse(join_payload_with_tail(
                                payload,
                                &words[cur + 2..],
                            )),
                            None => WrapperUnwrap::Advance(cur + 1),
                        }
                    } else {
                        WrapperUnwrap::Reparse(join_payload_with_tail(after_s, &words[cur + 1..]))
                    });
                }
            }
            if matches!(tok, "-u" | "-C" | "--unset" | "--chdir") {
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
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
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
                let payload_idx =
                    if words.get(cur + 1).map(String::as_str) == Some("--") && cur + 2 < words.len()
                    {
                        cur + 2
                    } else {
                        cur + 1
                    };
                return words
                    .get(payload_idx)
                    .map(|script| WrapperUnwrap::Reparse(script.clone()));
            }
            if tok.starts_with('-') || tok.starts_with('+') {
                cur += 1;
                continue;
            }
            break;
        }
        None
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
