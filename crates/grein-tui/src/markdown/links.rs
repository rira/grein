pub fn is_allowed_link_url(raw: &str) -> bool {
    sanitize_link_url(raw).is_some()
}

pub fn sanitize_link_url(raw: &str) -> Option<&str> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    has_valid_scheme_and_target(trimmed).then_some(trimmed)
}

fn starts_with_ascii_ignore_case(haystack: &str, prefix: &str) -> bool {
    haystack
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn is_valid_http_rest(rest: &str) -> bool {
    if rest.is_empty() || rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    !rest[..authority_end].is_empty()
}

fn is_valid_file_url(rest: &str) -> bool {
    if rest.is_empty() {
        return false;
    }
    let without_fragment = rest.split('#').next().unwrap_or(rest);
    let path_part = if without_fragment.starts_with('/') {
        without_fragment
    } else if let Some((host, _)) = without_fragment.split_once('/') {
        if !host.eq_ignore_ascii_case("localhost") {
            return false;
        }
        &without_fragment[host.len()..]
    } else {
        return false;
    };
    path_part.starts_with('/')
        && path_part.len() > 1
        && !path_part.starts_with("//")
        && !path_part.starts_with("/\\")
}

fn has_valid_scheme_and_target(url: &str) -> bool {
    if starts_with_ascii_ignore_case(url, "https://") {
        is_valid_http_rest(&url["https://".len()..])
    } else if starts_with_ascii_ignore_case(url, "http://") {
        is_valid_http_rest(&url["http://".len()..])
    } else if starts_with_ascii_ignore_case(url, "mailto:") {
        let rest = &url["mailto:".len()..];
        !rest.is_empty() && !rest.chars().any(char::is_whitespace)
    } else if starts_with_ascii_ignore_case(url, "file://") {
        is_valid_file_url(&url["file://".len()..])
    } else {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BareUrlSpan {
    pub start: usize,
    pub end: usize,
}

fn match_http_scheme_len(slice: &str) -> Option<usize> {
    if slice.len() > 8
        && slice
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        Some(8)
    } else if slice.len() > 7
        && slice
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
    {
        Some(7)
    } else {
        None
    }
}

fn is_cjk_or_unicode_prose_delim(ch: char) -> bool {
    matches!(
        ch,
        '。' | '、'
            | '，'
            | '．'
            | '！'
            | '？'
            | '：'
            | '；'
            | '）'
            | '」'
            | '』'
            | '】'
            | '》'
            | '”'
            | '’'
            | '（'
            | '「'
            | '『'
            | '【'
            | '《'
            | '“'
            | '‘'
    )
}

fn is_trailing_prose_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"')
        || is_cjk_or_unicode_prose_delim(ch)
}

pub(crate) fn scan_bare_urls(text: &str) -> Vec<BareUrlSpan> {
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < text.len() {
        let rest = &text[i..];
        let first = rest.chars().next().unwrap();
        if matches!(first, 'h' | 'H') {
            if let Some(scheme_len) = match_http_scheme_len(rest) {
                let boundary_ok = i == 0
                    || text[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|prev| !prev.is_ascii_alphanumeric() && prev != '_');

                if boundary_ok {
                    let mut k = i + scheme_len;
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut brace_depth = 0usize;

                    while k < text.len() {
                        let ch = text[k..].chars().next().unwrap();
                        if ch.is_whitespace()
                            || ch.is_control()
                            || matches!(ch, '<' | '>' | '"' | '`' | '→' | '←' | '↔')
                            || is_cjk_or_unicode_prose_delim(ch)
                        {
                            break;
                        }
                        match ch {
                            '(' => paren_depth += 1,
                            ')' => {
                                if paren_depth == 0 {
                                    break;
                                }
                                paren_depth -= 1;
                            }
                            '[' => bracket_depth += 1,
                            ']' => {
                                if bracket_depth == 0 {
                                    break;
                                }
                                bracket_depth -= 1;
                            }
                            '{' => brace_depth += 1,
                            '}' => {
                                if brace_depth == 0 {
                                    break;
                                }
                                brace_depth -= 1;
                            }
                            _ => {}
                        }
                        k += ch.len_utf8();
                    }

                    let mut end = k;
                    while end > i + scheme_len {
                        let last = text[i..end].chars().next_back().unwrap();
                        if is_trailing_prose_punct(last) {
                            end -= last.len_utf8();
                        } else {
                            break;
                        }
                    }

                    let candidate = &text[i..end];
                    let after_scheme = &candidate[scheme_len..];
                    if !after_scheme.is_empty()
                        && !after_scheme.starts_with(['/', '?', '#'])
                        && after_scheme.chars().any(|c| c.is_ascii_alphanumeric())
                        && is_allowed_link_url(candidate)
                    {
                        out.push(BareUrlSpan { start: i, end });
                        i = end;
                        continue;
                    }
                }
            }
        }
        i += first.len_utf8();
    }

    out
}
