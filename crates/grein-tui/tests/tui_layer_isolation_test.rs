use std::fs;
use std::path::{Path, PathBuf};

const MAX_SRC_FILE_LINES: usize = 950;

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    out.sort();
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    Punct(char),
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    line: usize,
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn try_raw_string_end(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut i = start;
    if bytes.get(i) == Some(&b'b') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'r') {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut newlines = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            newlines += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some((i + 1 + hashes, newlines));
            }
        }
        i += 1;
    }
    Some((bytes.len(), newlines))
}

fn try_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let next = *bytes.get(start + 1)?;
    if next == b'\n' || next == b'\r' {
        return None;
    }
    if next == b'\\' {
        let mut i = start + 2;
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            i += 1;
        }
        None
    } else if bytes.get(start + 2) == Some(&b'\'') {
        Some(start + 3)
    } else {
        let rest = std::str::from_utf8(&bytes[start + 1..]).ok()?;
        let ch = rest.chars().next()?;
        let after = start + 1 + ch.len_utf8();
        (bytes.get(after) == Some(&b'\'')).then_some(after + 1)
    }
}

fn tokenize_rust_code(source: &str) -> Vec<Token> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if (b == b'r' || b == b'b') && try_raw_string_end(bytes, i).is_some() {
            let (end, newlines) = try_raw_string_end(bytes, i).expect("checked");
            line += newlines;
            i = end;
            continue;
        }
        if b == b'"' || (b == b'b' && bytes.get(i + 1) == Some(&b'"')) {
            i += if b == b'b' { 2 } else { 1 };
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        line += 1;
                    }
                    i = (i + 2).min(bytes.len());
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'b' && bytes.get(i + 1) == Some(&b'\'') {
            if let Some(end) = try_char_literal_end(bytes, i + 1) {
                i = end;
                continue;
            }
        }
        if b == b'\'' {
            if let Some(end) = try_char_literal_end(bytes, i) {
                i = end;
                continue;
            }
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let ident = std::str::from_utf8(&bytes[start..i])
                .expect("utf8 ident")
                .to_string();
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line,
            });
            continue;
        }
        if b.is_ascii_digit() {
            i += 1;
            while i < bytes.len() && (is_ident_continue(bytes[i]) || bytes[i] == b'.') {
                i += 1;
            }
            continue;
        }
        tokens.push(Token {
            kind: TokenKind::Punct(b as char),
            line,
        });
        i += 1;
    }

    tokens
}

fn match_cfg_test_attr(tokens: &[Token], idx: usize) -> Option<usize> {
    let is_punct = |pos: usize, ch: char| {
        matches!(tokens.get(pos), Some(Token { kind: TokenKind::Punct(c), .. }) if *c == ch)
    };
    let is_ident = |pos: usize, s: &str| {
        matches!(tokens.get(pos), Some(Token { kind: TokenKind::Ident(id), .. }) if id == s)
    };
    if is_punct(idx, '#')
        && is_punct(idx + 1, '[')
        && is_ident(idx + 2, "cfg")
        && is_punct(idx + 3, '(')
        && is_ident(idx + 4, "test")
        && is_punct(idx + 5, ')')
        && is_punct(idx + 6, ']')
    {
        Some(idx + 7)
    } else {
        None
    }
}

fn skip_balanced_bracket_group(tokens: &[Token], mut idx: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct(c) if c == open => depth += 1,
            TokenKind::Punct(c) if c == close => {
                depth -= 1;
                if depth == 0 {
                    return idx + 1;
                }
            }
            _ => {}
        }
        idx += 1;
    }
    idx
}

fn skip_attribute(tokens: &[Token], idx: usize) -> Option<usize> {
    if matches!(tokens.get(idx), Some(Token { kind: TokenKind::Punct('#'), .. }))
        && matches!(tokens.get(idx + 1), Some(Token { kind: TokenKind::Punct('['), .. }))
    {
        Some(skip_balanced_bracket_group(tokens, idx + 1, '[', ']'))
    } else {
        None
    }
}

fn is_item_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "mod"
            | "fn"
            | "struct"
            | "enum"
            | "union"
            | "trait"
            | "impl"
            | "macro_rules"
            | "use"
            | "type"
            | "static"
            | "const"
            | "extern"
    )
}

fn skip_cfg_test_item(tokens: &[Token], mut idx: usize) -> usize {
    while let Some(next) = skip_attribute(tokens, idx) {
        idx = next;
    }
    let mut probe = idx;
    while probe < tokens.len() {
        match &tokens[probe].kind {
            TokenKind::Ident(id)
                if matches!(id.as_str(), "pub" | "async" | "unsafe" | "default") =>
            {
                probe += 1;
                if id == "pub"
                    && matches!(tokens.get(probe), Some(Token { kind: TokenKind::Punct('('), .. }))
                {
                    probe = skip_balanced_bracket_group(tokens, probe, '(', ')');
                }
            }
            _ => break,
        }
    }
    let is_module_item = matches!(
        tokens.get(probe),
        Some(Token { kind: TokenKind::Ident(id), .. }) if is_item_keyword(id)
    );
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut saw_brace = false;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct('(') => paren_depth += 1,
            TokenKind::Punct(')') => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::Punct('[') => bracket_depth += 1,
            TokenKind::Punct(']') => bracket_depth = bracket_depth.saturating_sub(1),
            TokenKind::Punct('{') => {
                brace_depth += 1;
                saw_brace = true;
            }
            TokenKind::Punct('}') => {
                if brace_depth == 0 && !saw_brace {
                    return idx;
                }
                brace_depth = brace_depth.saturating_sub(1);
                idx += 1;
                if saw_brace && brace_depth == 0 {
                    return idx;
                }
                continue;
            }
            TokenKind::Punct(';')
                if is_module_item && brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 =>
            {
                return idx + 1;
            }
            TokenKind::Punct(';') | TokenKind::Punct(',')
                if !is_module_item
                    && brace_depth == 0
                    && paren_depth == 0
                    && bracket_depth == 0 =>
            {
                return idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    idx
}

fn production_tokens(source: &str) -> Vec<Token> {
    let tokens = tokenize_rust_code(source);
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    while i < tokens.len() {
        if let Some(after_attr) = match_cfg_test_attr(&tokens, i) {
            i = skip_cfg_test_item(&tokens, after_attr);
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

fn is_dedicated_test_file(path: &Path) -> bool {
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    file_name == "tests.rs"
        || file_name.starts_with("tests_")
        || file_name.ends_with("_tests.rs")
        || path
            .components()
            .any(|c| c.as_os_str().to_str() == Some("tests"))
}

fn has_path_sequence(tokens: &[Token], pattern: &[&str]) -> Vec<usize> {
    let mut lines = Vec::new();
    let needed = pattern.len() * 3 - 2;
    if tokens.len() < needed {
        return lines;
    }
    for i in 0..=(tokens.len() - needed) {
        let mut matched = true;
        for (p_idx, seg) in pattern.iter().enumerate() {
            let tok_idx = i + p_idx * 3;
            if !matches!(&tokens[tok_idx].kind, TokenKind::Ident(id) if id == seg) {
                matched = false;
                break;
            }
            if p_idx + 1 < pattern.len() {
                if !matches!(tokens[tok_idx + 1].kind, TokenKind::Punct(':'))
                    || !matches!(tokens[tok_idx + 2].kind, TokenKind::Punct(':'))
                {
                    matched = false;
                    break;
                }
            }
        }
        if matched {
            lines.push(tokens[i].line);
        }
    }
    lines
}

#[test]
fn app_production_code_has_no_upward_runner_or_concrete_autocomplete_provider_refs() {
    let app_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app");
    let mut files = Vec::new();
    collect_rs_files(&app_dir, &mut files);
    assert!(!files.is_empty(), "expected files under src/app");

    let mut violations = Vec::new();
    for path in files {
        if is_dedicated_test_file(&path) {
            continue;
        }
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = production_tokens(&src);
        for line in has_path_sequence(&tokens, &["crate", "runner"]) {
            violations.push(format!("{}:{line}: forbidden `crate::runner` reference", path.display()));
        }
        for line in has_path_sequence(&tokens, &["autocomplete", "provider"]) {
            violations.push(format!(
                "{}:{line}: forbidden `autocomplete::provider` reference",
                path.display()
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "TUI layer isolation violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn grein_tui_src_files_stay_under_950_lines() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(!files.is_empty(), "expected files under src/");

    let mut violations = Vec::new();
    for path in files {
        let src = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let count = src.lines().count();
        if count >= MAX_SRC_FILE_LINES {
            violations.push(format!(
                "{}: {count} lines (must be strictly < {MAX_SRC_FILE_LINES})",
                path.display()
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "grein-tui file size ceiling (< {MAX_SRC_FILE_LINES} lines) violated:\n{}",
        violations.join("\n")
    );
}
