use super::shell::{try_collect_command_substitution, SubParse};

pub(super) struct PendingHeredoc {
    pub(super) delimiter: String,
    pub(super) strip_tabs: bool,
    pub(super) quoted: bool,
}

pub(super) enum RedirParse {
    NotRedir,
    Consumed(usize),
    Invalid,
}

fn redirection_operator(rest: &str) -> Option<&'static str> {
    ["<<<", "<<-", "<<", ">>", "<>", ">&", "<&", ">|", ">", "<"]
        .into_iter()
        .find(|op| rest.starts_with(op))
}

pub(super) fn consume_redirection(
    input: &str,
    start: usize,
    at_word_start: bool,
    out: &mut Vec<String>,
    depth: usize,
    pending_heredocs: &mut Vec<PendingHeredoc>,
) -> RedirParse {
    let rest = &input[start..];
    let mut pos = start;

    if at_word_start && rest.starts_with("&>") {
        pos += 1;
    } else if at_word_start {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let after_digits = &rest[digits..];
        if !after_digits.starts_with('>') && !after_digits.starts_with('<') {
            return RedirParse::NotRedir;
        }
        pos += digits;
    } else if !rest.starts_with('>') && !rest.starts_with('<') {
        return RedirParse::NotRedir;
    }

    let Some(op) = redirection_operator(&input[pos..]) else {
        return RedirParse::NotRedir;
    };
    let is_heredoc = matches!(op, "<<" | "<<-");
    let strip_tabs = op == "<<-";
    pos += op.len();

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
    let mut delimiter = String::new();
    let mut quoted = false;

    while let Some(ch) = input[pos..].chars().next() {
        let ch_len = ch.len_utf8();
        if escaped {
            escaped = false;
            consumed_target = true;
            if is_heredoc {
                delimiter.push(ch);
            }
            pos += ch_len;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else if is_heredoc {
                delimiter.push(ch);
            }
            consumed_target = true;
            pos += ch_len;
            continue;
        }
        if is_heredoc {
            if input[pos..].starts_with("$(")
                || ch == '`'
                || (!in_double && input[pos..].starts_with("$'"))
            {
                return RedirParse::Invalid;
            }
        } else {
            match try_collect_command_substitution(input, pos, out, depth, in_double) {
                SubParse::Consumed(next_idx) => {
                    consumed_target = true;
                    pos = next_idx;
                    continue;
                }
                SubParse::Invalid => return RedirParse::Invalid,
                SubParse::None => {}
            }
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
                quoted = true;
            } else if ch == '"' {
                in_double = false;
            } else if is_heredoc {
                delimiter.push(ch);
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
                quoted = true;
                consumed_target = true;
                pos += ch_len;
            }
            '\'' => {
                in_single = true;
                quoted = true;
                consumed_target = true;
                pos += ch_len;
            }
            '"' => {
                in_double = true;
                quoted = true;
                consumed_target = true;
                pos += ch_len;
            }
            c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>') => {
                break;
            }
            _ => {
                consumed_target = true;
                if is_heredoc {
                    delimiter.push(ch);
                }
                pos += ch_len;
            }
        }
    }

    if in_single || in_double || escaped || !consumed_target {
        return RedirParse::Invalid;
    }
    if is_heredoc {
        pending_heredocs.push(PendingHeredoc {
            delimiter,
            strip_tabs,
            quoted,
        });
    }
    RedirParse::Consumed(pos)
}

fn scan_heredoc_body(body: &str, out: &mut Vec<String>, depth: usize) -> Option<()> {
    let mut pos = 0usize;
    while pos < body.len() {
        let ch = body[pos..].chars().next()?;
        let ch_len = ch.len_utf8();
        if ch == '\\' {
            pos += ch_len;
            if let Some(next_ch) = body[pos..].chars().next() {
                pos += next_ch.len_utf8();
            }
            continue;
        }
        match try_collect_command_substitution(body, pos, out, depth, false) {
            SubParse::Consumed(next_idx) => pos = next_idx,
            SubParse::Invalid => return None,
            SubParse::None => pos += ch_len,
        }
    }
    Some(())
}

pub(super) fn consume_pending_heredocs(
    input: &str,
    start_idx: usize,
    pending_heredocs: &mut Vec<PendingHeredoc>,
    out: &mut Vec<String>,
    depth: usize,
) -> Option<usize> {
    let mut pos = start_idx;
    for hd in pending_heredocs.drain(..) {
        let body_start = pos;
        let mut terminated = false;
        while pos <= input.len() {
            let remaining = &input[pos..];
            let (line_end, next_pos) = match remaining.find('\n') {
                Some(rel) => (pos + rel, pos + rel + 1),
                None => (input.len(), input.len()),
            };
            let raw_line = &input[pos..line_end];
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            let cmp = if hd.strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if cmp == hd.delimiter && (next_pos > pos || !raw_line.is_empty()) {
                if !hd.quoted {
                    scan_heredoc_body(&input[body_start..pos], out, depth)?;
                }
                pos = next_pos;
                terminated = true;
                break;
            }
            if next_pos == input.len() {
                break;
            }
            pos = next_pos;
        }
        if !terminated {
            return None;
        }
    }
    Some(pos)
}
