const ALLOWED_SCHEMES: [&str; 4] = ["http://", "https://", "mailto:", "file://"];

pub fn is_allowed_link_url(raw: &str) -> bool {
    sanitize_link_url(raw).is_some()
}

pub fn sanitize_link_url(raw: &str) -> Option<&str> {
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    has_allowed_scheme(trimmed).then_some(trimmed)
}

fn has_allowed_scheme(url: &str) -> bool {
    ALLOWED_SCHEMES.iter().any(|scheme| {
        url.len() > scheme.len()
            && url
                .get(..scheme.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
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

fn is_trailing_prose_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"')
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
                        .is_some_and(|prev| !prev.is_alphanumeric() && prev != '_');

                if boundary_ok {
                    let mut k = i + scheme_len;
                    let mut paren_depth = 0usize;
                    let mut bracket_depth = 0usize;
                    let mut brace_depth = 0usize;

                    while k < text.len() {
                        let ch = text[k..].chars().next().unwrap();
                        if ch.is_whitespace()
                            || ch.is_ascii_control()
                            || matches!(ch, '<' | '>' | '"' | '`' | '→' | '←' | '↔')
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
                        && !after_scheme.starts_with('/')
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
