pub(super) const MAX_PARSE_DEPTH: usize = 16;

pub(super) fn has_forbidden_shell_operator(cmd: &str) -> bool {
    cmd.contains("&&")
        || cmd.contains("||")
        || cmd.contains([';', '&', '>', '<', '`', '\n', '\r'])
        || cmd.contains("$(")
}

fn unescape_backtick(inner: &str, in_double: bool) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(next) if matches!(next, '$' | '`' | '\\') || (in_double && next == '"') => {
                    out.push(next);
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn contains_ansi_c_quoting(input: &str) -> bool {
    contains_ansi_c_quoting_inner(input, 0)
}

fn contains_ansi_c_quoting_inner(input: &str, depth: usize) -> bool {
    if depth > MAX_PARSE_DEPTH {
        return true;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut idx = 0usize;

    while idx < input.len() {
        let rest = &input[idx..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        let ch_len = ch.len_utf8();
        if escaped {
            escaped = false;
            idx += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            idx += ch_len;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            } else if rest.starts_with("$(") {
                match extract_dollar_paren(input, idx + 2, depth + 1) {
                    Some((inner, next_idx)) => {
                        if contains_ansi_c_quoting_inner(inner, depth + 1) {
                            return true;
                        }
                        idx = next_idx;
                        continue;
                    }
                    None => return true,
                }
            } else if ch == '`' {
                match extract_backtick(input, idx + 1) {
                    Some((inner, next_idx)) => {
                        let unescaped = unescape_backtick(inner, true);
                        if contains_ansi_c_quoting_inner(&unescaped, depth + 1) {
                            return true;
                        }
                        idx = next_idx;
                        continue;
                    }
                    None => return true,
                }
            }
            idx += ch_len;
            continue;
        }
        if rest.starts_with("$'") {
            return true;
        }
        if ch == '`' {
            match extract_backtick(input, idx + 1) {
                Some((inner, next_idx)) => {
                    let unescaped = unescape_backtick(inner, false);
                    if contains_ansi_c_quoting_inner(&unescaped, depth + 1) {
                        return true;
                    }
                    idx = next_idx;
                    continue;
                }
                None => return true,
            }
        }
        match ch {
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            _ => {}
        }
        idx += ch_len;
    }
    false
}

pub(super) fn shell_words_checked(input: &str) -> Option<Vec<String>> {
    if contains_ansi_c_quoting(input) {
        return None;
    }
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

fn extract_dollar_paren(
    s: &str,
    start_after_open: usize,
    nest_depth: usize,
) -> Option<(&str, usize)> {
    if nest_depth > MAX_PARSE_DEPTH {
        return None;
    }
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
    let mut idx = start_after_open;

    while idx < s.len() {
        let rest = &s[idx..];
        let ch = rest.chars().next()?;
        let ch_len = ch.len_utf8();
        if in_comment {
            if ch == '\n' {
                in_comment = false;
                cmd_pos = true;
            }
            idx += ch_len;
            continue;
        }
        if escaped {
            escaped = false;
            idx += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            idx += ch_len;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
                idx += ch_len;
            } else if ch == '"' {
                in_double = false;
                idx += ch_len;
            } else if rest.starts_with("$(") {
                let (_, next_idx) = extract_dollar_paren(s, idx + 2, nest_depth + 1)?;
                idx = next_idx;
            } else if ch == '`' {
                let (_, next_idx) = extract_backtick(s, idx + 1)?;
                idx = next_idx;
            } else {
                idx += ch_len;
            }
            continue;
        }
        if rest.starts_with("$'") {
            return None;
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
                if ch == ';' && (rest.starts_with(";;") || rest.starts_with(";&")) {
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
                                idx += ch_len;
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
                            return Some((&s[start_after_open..idx], idx + 1));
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
        idx += ch_len;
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
    in_double: bool,
) -> SubParse {
    let rest = &input[idx..];
    if rest.starts_with("$(") {
        let Some((inner, next_idx)) = extract_dollar_paren(input, idx + 2, depth + 1) else {
            return SubParse::Invalid;
        };
        if collect_subcommands_inner(inner, out, depth + 1).is_none() {
            return SubParse::Invalid;
        }
        return SubParse::Consumed(next_idx);
    }
    if rest.starts_with('`') {
        let Some((inner, next_idx)) = extract_backtick(input, idx + 1) else {
            return SubParse::Invalid;
        };
        let unescaped = unescape_backtick(inner, in_double);
        if collect_subcommands_inner(&unescaped, out, depth + 1).is_none() {
            return SubParse::Invalid;
        }
        return SubParse::Consumed(next_idx);
    }
    SubParse::None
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
        match try_collect_command_substitution(input, pos, out, depth, in_double) {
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
        if input[pos..].starts_with("$'") {
            return RedirParse::Invalid;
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

pub(super) fn collect_subcommands_inner(
    input: &str,
    out: &mut Vec<String>,
    depth: usize,
) -> Option<()> {
    if depth > MAX_PARSE_DEPTH {
        return None;
    }
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut in_comment = false;
    let mut current = String::new();
    let mut idx = 0usize;

    while idx < input.len() {
        let rest = &input[idx..];
        let ch = rest.chars().next()?;
        let ch_len = ch.len_utf8();

        if in_comment {
            if ch == '\n' {
                in_comment = false;
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
                current.clear();
            }
            idx += ch_len;
            continue;
        }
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
                match try_collect_command_substitution(input, idx, out, depth, true) {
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

        match try_collect_command_substitution(input, idx, out, depth, false) {
            SubParse::Consumed(next_idx) => {
                current.push_str(&input[idx..next_idx]);
                idx = next_idx;
                continue;
            }
            SubParse::Invalid => return None,
            SubParse::None => {}
        }

        if rest.starts_with("$'") {
            return None;
        }

        match ch {
            '#' if current.chars().last().is_none_or(char::is_whitespace) => {
                in_comment = true;
                idx += ch_len;
            }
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
