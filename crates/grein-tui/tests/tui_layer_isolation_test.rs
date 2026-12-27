use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SRC_FILE_LINES: usize = 950;

const FORBIDDEN_PATH_PAIRS: &[(&str, &str)] = &[
    ("crate", "runner"),
    ("autocomplete", "provider"),
    ("terminal", "providers"),
    ("link_opener", "providers"),
    ("keymap", "provider"),
];

const FORBIDDEN_IDENTS: &[&str] = &["ChainedClipboardDriver", "DefaultPagerRunner"];

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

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
    Str(String),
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

fn try_raw_string_end(bytes: &[u8], start: usize) -> Option<(usize, usize, String)> {
    let mut i = start;
    let is_byte = bytes.get(i) == Some(&b'b');
    if is_byte {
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
    let content_start = i;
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
                let content = if is_byte {
                    String::new()
                } else {
                    String::from_utf8_lossy(&bytes[content_start..i]).into_owned()
                };
                return Some((i + 1 + hashes, newlines, content));
            }
        }
        i += 1;
    }
    Some((bytes.len(), newlines, String::new()))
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
        if b == b'r' || b == b'b' {
            if let Some((end, newlines, content)) = try_raw_string_end(bytes, i) {
                if b == b'r' {
                    tokens.push(Token {
                        kind: TokenKind::Str(content),
                        line,
                    });
                }
                line += newlines;
                i = end;
                continue;
            }
        }
        if b == b'"' || (b == b'b' && bytes.get(i + 1) == Some(&b'"')) {
            let start_line = line;
            let is_byte = b == b'b';
            i += if is_byte { 2 } else { 1 };
            let mut raw = Vec::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    if bytes.get(i + 1) == Some(&b'\n') {
                        line += 1;
                    }
                    if !is_byte {
                        if let Some(&esc) = bytes.get(i + 1) {
                            match esc {
                                b'n' => raw.push(b'\n'),
                                b'r' => raw.push(b'\r'),
                                b't' => raw.push(b'\t'),
                                b'\\' => raw.push(b'\\'),
                                b'"' => raw.push(b'"'),
                                b'\n' => {}
                                other => raw.push(other),
                            }
                        }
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
                if !is_byte {
                    raw.push(bytes[i]);
                }
                i += 1;
            }
            if !is_byte {
                tokens.push(Token {
                    kind: TokenKind::Str(String::from_utf8_lossy(&raw).into_owned()),
                    line: start_line,
                });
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

fn is_cfg_test_predicate(mut pred: &[Token]) -> bool {
    while matches!(
        pred.last(),
        Some(Token {
            kind: TokenKind::Punct(','),
            ..
        })
    ) {
        pred = &pred[..pred.len() - 1];
    }
    if pred.len() == 1 {
        return matches!(&pred[0].kind, TokenKind::Ident(id) if id == "test");
    }
    let Some(Token {
        kind: TokenKind::Ident(head),
        ..
    }) = pred.first()
    else {
        return false;
    };
    if head != "all"
        || !matches!(
            pred.get(1),
            Some(Token {
                kind: TokenKind::Punct('('),
                ..
            })
        )
    {
        return false;
    }
    if skip_balanced_bracket_group(pred, 1, '(', ')') != pred.len() {
        return false;
    }
    let inner = &pred[2..pred.len() - 1];
    let mut start = 0usize;
    let mut depth = 0usize;
    for (i, tok) in inner.iter().enumerate() {
        match tok.kind {
            TokenKind::Punct('(') | TokenKind::Punct('[') | TokenKind::Punct('{') => depth += 1,
            TokenKind::Punct(')') | TokenKind::Punct(']') | TokenKind::Punct('}') => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Punct(',') if depth == 0 => {
                if is_cfg_test_predicate(&inner[start..i]) {
                    return true;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    start < inner.len() && is_cfg_test_predicate(&inner[start..])
}

fn match_cfg_test_attr(tokens: &[Token], idx: usize) -> Option<(usize, bool)> {
    let is_punct = |pos: usize, ch: char| matches!(tokens.get(pos), Some(Token { kind: TokenKind::Punct(c), .. }) if *c == ch);
    let is_ident = |pos: usize, s: &str| matches!(tokens.get(pos), Some(Token { kind: TokenKind::Ident(id), .. }) if id == s);
    if !is_punct(idx, '#') {
        return None;
    }
    let (bracket_pos, is_inner) = if is_punct(idx + 1, '!') && is_punct(idx + 2, '[') {
        (idx + 2, true)
    } else if is_punct(idx + 1, '[') {
        (idx + 1, false)
    } else {
        return None;
    };
    let attr_end = skip_balanced_bracket_group(tokens, bracket_pos, '[', ']');
    if attr_end <= bracket_pos + 1 {
        return None;
    }
    if !is_ident(bracket_pos + 1, "cfg") || !is_punct(bracket_pos + 2, '(') {
        return None;
    }
    let cfg_end = skip_balanced_bracket_group(tokens, bracket_pos + 2, '(', ')');
    if cfg_end != attr_end - 1 {
        return None;
    }
    let pred = &tokens[bracket_pos + 3..cfg_end - 1];
    is_cfg_test_predicate(pred).then_some((attr_end, is_inner))
}

fn skip_enclosing_block(tokens: &[Token], mut idx: usize) -> usize {
    let mut brace_depth = 0usize;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::Punct('{') => brace_depth += 1,
            TokenKind::Punct('}') => {
                if brace_depth == 0 {
                    return idx;
                }
                brace_depth -= 1;
            }
            _ => {}
        }
        idx += 1;
    }
    idx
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
    if matches!(
        tokens.get(idx),
        Some(Token {
            kind: TokenKind::Punct('#'),
            ..
        })
    ) && matches!(
        tokens.get(idx + 1),
        Some(Token {
            kind: TokenKind::Punct('['),
            ..
        })
    ) {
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
                    && matches!(
                        tokens.get(probe),
                        Some(Token {
                            kind: TokenKind::Punct('('),
                            ..
                        })
                    )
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

fn production_tokens(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0usize;
    while i < tokens.len() {
        if let Some((after_attr, is_inner)) = match_cfg_test_attr(tokens, i) {
            i = if is_inner {
                skip_enclosing_block(tokens, after_attr)
            } else {
                skip_cfg_test_item(tokens, after_attr)
            };
            continue;
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

fn extract_path_attr(inner: &[Token]) -> Option<String> {
    if inner.len() == 3
        && matches!(&inner[0].kind, TokenKind::Ident(id) if id == "path")
        && matches!(inner[1].kind, TokenKind::Punct('='))
    {
        if let TokenKind::Str(val) = &inner[2].kind {
            return Some(val.clone());
        }
    }
    None
}

struct ModDecl {
    name: String,
    path_attr: Option<String>,
    is_cfg_test: bool,
}

fn scan_mod_decls(tokens: &[Token]) -> (bool, Vec<ModDecl>) {
    let mut file_inner_cfg_test = false;
    let mut cfg_test_stack = vec![false];
    let mut pending_cfg_test = false;
    let mut pending_path: Option<String> = None;
    let mut brace_pending_cfg_test: Option<bool> = None;
    let mut decls = Vec::new();
    let mut i = 0usize;

    while i < tokens.len() {
        if let Some((after_attr, is_inner)) = match_cfg_test_attr(tokens, i) {
            if is_inner {
                if cfg_test_stack.len() == 1 {
                    file_inner_cfg_test = true;
                }
                if let Some(top) = cfg_test_stack.last_mut() {
                    *top = true;
                }
            } else {
                pending_cfg_test = true;
            }
            i = after_attr;
            continue;
        }
        if matches!(tokens[i].kind, TokenKind::Punct('#'))
            && matches!(
                tokens.get(i + 1),
                Some(Token {
                    kind: TokenKind::Punct('['),
                    ..
                })
            )
        {
            let attr_end = skip_balanced_bracket_group(tokens, i + 1, '[', ']');
            if let Some(path_val) = extract_path_attr(&tokens[i + 2..attr_end.saturating_sub(1)]) {
                pending_path = Some(path_val);
            }
            i = attr_end;
            continue;
        }
        if matches!(tokens[i].kind, TokenKind::Punct('{')) {
            let parent_gated = *cfg_test_stack.last().unwrap_or(&false);
            let pushed = brace_pending_cfg_test.take().unwrap_or(false) || parent_gated;
            cfg_test_stack.push(pushed);
            pending_cfg_test = false;
            pending_path = None;
            i += 1;
            continue;
        }
        if matches!(tokens[i].kind, TokenKind::Punct('}')) {
            if cfg_test_stack.len() > 1 {
                cfg_test_stack.pop();
            }
            pending_cfg_test = false;
            pending_path = None;
            brace_pending_cfg_test = None;
            i += 1;
            continue;
        }
        if matches!(&tokens[i].kind, TokenKind::Ident(id) if id == "pub") {
            let mut probe = i + 1;
            if matches!(
                tokens.get(probe),
                Some(Token {
                    kind: TokenKind::Punct('('),
                    ..
                })
            ) {
                probe = skip_balanced_bracket_group(tokens, probe, '(', ')');
            }
            i = probe;
            continue;
        }
        if matches!(&tokens[i].kind, TokenKind::Ident(id) if id == "mod") {
            if let Some(Token {
                kind: TokenKind::Ident(mod_name),
                ..
            }) = tokens.get(i + 1)
            {
                let is_gated = pending_cfg_test || *cfg_test_stack.last().unwrap_or(&false);
                if matches!(
                    tokens.get(i + 2),
                    Some(Token {
                        kind: TokenKind::Punct(';'),
                        ..
                    })
                ) {
                    decls.push(ModDecl {
                        name: mod_name.clone(),
                        path_attr: pending_path.take(),
                        is_cfg_test: is_gated,
                    });
                    pending_cfg_test = false;
                    i += 3;
                    continue;
                }
                if matches!(
                    tokens.get(i + 2),
                    Some(Token {
                        kind: TokenKind::Punct('{'),
                        ..
                    })
                ) {
                    brace_pending_cfg_test = Some(is_gated);
                    pending_cfg_test = false;
                    pending_path = None;
                    i += 2;
                    continue;
                }
            }
        }
        if matches!(&tokens[i].kind, TokenKind::Ident(id) if is_item_keyword(id))
            || matches!(tokens[i].kind, TokenKind::Punct(';'))
        {
            pending_cfg_test = false;
            pending_path = None;
            brace_pending_cfg_test = None;
        }
        i += 1;
    }

    (file_inner_cfg_test, decls)
}

fn resolve_mod_file(
    declaring_file: &Path,
    decl: &ModDecl,
    file_set: &HashSet<PathBuf>,
) -> Option<PathBuf> {
    let dir = declaring_file.parent()?;
    if let Some(rel) = &decl.path_attr {
        let candidate = normalize_path(&dir.join(rel));
        return file_set.contains(&candidate).then_some(candidate);
    }
    let base_dir = if declaring_file.file_name().and_then(|n| n.to_str()) == Some("mod.rs") {
        dir.to_path_buf()
    } else {
        dir.join(declaring_file.file_stem()?)
    };
    let direct = normalize_path(&base_dir.join(format!("{}.rs", decl.name)));
    if file_set.contains(&direct) {
        return Some(direct);
    }
    let nested = normalize_path(&base_dir.join(&decl.name).join("mod.rs"));
    file_set.contains(&nested).then_some(nested)
}

fn fallback_module_path(app_dir: &Path, file: &Path) -> Vec<String> {
    let mut segs = vec!["crate".to_string(), "app".to_string()];
    if let Ok(rel) = file.strip_prefix(app_dir) {
        let comps: Vec<_> = rel.components().collect();
        for (idx, comp) in comps.iter().enumerate() {
            let s = comp.as_os_str().to_string_lossy();
            if idx + 1 == comps.len() {
                if s != "mod.rs" {
                    if let Some(stem) = s.strip_suffix(".rs") {
                        segs.push(stem.to_string());
                    }
                }
            } else {
                segs.push(s.into_owned());
            }
        }
    }
    segs
}

fn resolve_module_path(
    app_dir: &Path,
    file: &Path,
    parents: &HashMap<PathBuf, (PathBuf, String)>,
    visited: &mut HashSet<PathBuf>,
) -> Vec<String> {
    if !visited.insert(file.to_path_buf()) {
        return fallback_module_path(app_dir, file);
    }
    if let Some((parent, mod_name)) = parents.get(file) {
        let mut path = resolve_module_path(app_dir, parent, parents, visited);
        path.push(mod_name.clone());
        return path;
    }
    fallback_module_path(app_dir, file)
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

fn expand_use_item(
    tokens: &[Token],
    idx: &mut usize,
    prefix: &[String],
    out: &mut Vec<(Vec<String>, usize)>,
) {
    let Some(start_tok) = tokens.get(*idx) else {
        return;
    };
    let line = start_tok.line;
    let mut segs = prefix.to_vec();

    if matches!(
        tokens.get(*idx),
        Some(Token {
            kind: TokenKind::Punct(':'),
            ..
        })
    ) && matches!(
        tokens.get(*idx + 1),
        Some(Token {
            kind: TokenKind::Punct(':'),
            ..
        })
    ) {
        *idx += 2;
    }

    loop {
        match tokens.get(*idx).map(|t| &t.kind) {
            Some(TokenKind::Ident(id)) => {
                *idx += 1;
                let has_colon_colon = matches!(
                    tokens.get(*idx),
                    Some(Token {
                        kind: TokenKind::Punct(':'),
                        ..
                    })
                ) && matches!(
                    tokens.get(*idx + 1),
                    Some(Token {
                        kind: TokenKind::Punct(':'),
                        ..
                    })
                );
                if id != "self" || (has_colon_colon && segs.is_empty()) {
                    segs.push(id.clone());
                }
                if has_colon_colon {
                    *idx += 2;
                    continue;
                }
                if matches!(
                    tokens.get(*idx),
                    Some(Token {
                        kind: TokenKind::Ident(kw),
                        ..
                    }) if kw == "as"
                ) {
                    *idx += 2;
                }
                if !segs.is_empty() {
                    out.push((segs, line));
                }
                return;
            }
            Some(TokenKind::Punct('*')) => {
                *idx += 1;
                if !segs.is_empty() {
                    out.push((segs, line));
                }
                return;
            }
            Some(TokenKind::Punct('{')) => {
                *idx += 1;
                while *idx < tokens.len() {
                    if matches!(tokens[*idx].kind, TokenKind::Punct('}')) {
                        *idx += 1;
                        return;
                    }
                    if matches!(tokens[*idx].kind, TokenKind::Punct(',')) {
                        *idx += 1;
                        continue;
                    }
                    expand_use_item(tokens, idx, &segs, out);
                }
                return;
            }
            _ => return,
        }
    }
}

fn collect_paths(tokens: &[Token]) -> Vec<(Vec<String>, usize)> {
    let mut paths = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let preceded_by_sep = i > 0
            && matches!(
                tokens[i - 1].kind,
                TokenKind::Punct('.') | TokenKind::Punct(':')
            );
        if !preceded_by_sep && matches!(&tokens[i].kind, TokenKind::Ident(id) if id == "use") {
            let mut cursor = i + 1;
            expand_use_item(tokens, &mut cursor, &[], &mut paths);
            if cursor > i + 1 {
                i = cursor;
                continue;
            }
        }
        if !preceded_by_sep {
            if let TokenKind::Ident(first) = &tokens[i].kind {
                let line = tokens[i].line;
                let mut segs = vec![first.clone()];
                let mut j = i + 1;
                while matches!(
                    tokens.get(j),
                    Some(Token {
                        kind: TokenKind::Punct(':'),
                        ..
                    })
                ) && matches!(
                    tokens.get(j + 1),
                    Some(Token {
                        kind: TokenKind::Punct(':'),
                        ..
                    })
                ) {
                    if let Some(Token {
                        kind: TokenKind::Ident(next),
                        ..
                    }) = tokens.get(j + 2)
                    {
                        segs.push(next.clone());
                        j += 3;
                    } else {
                        break;
                    }
                }
                if segs.len() >= 2 {
                    paths.push((segs, line));
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    paths
}

fn normalize_path_segments(module_path: &[String], segs: &[String]) -> Vec<String> {
    if segs.is_empty() {
        return Vec::new();
    }
    match segs[0].as_str() {
        "super" => {
            let mut base = module_path.to_vec();
            let mut idx = 0usize;
            while idx < segs.len() && segs[idx] == "super" {
                if base.len() > 1 {
                    base.pop();
                }
                idx += 1;
            }
            base.extend(segs[idx..].iter().cloned());
            base
        }
        "self" => {
            let mut base = module_path.to_vec();
            base.extend(segs[1..].iter().cloned());
            base
        }
        _ => segs.to_vec(),
    }
}

#[test]
fn app_production_code_has_no_upward_runner_or_concrete_provider_refs() {
    let app_dir = normalize_path(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app"));
    let mut files = Vec::new();
    collect_rs_files(&app_dir, &mut files);
    let files: Vec<PathBuf> = files.into_iter().map(|p| normalize_path(&p)).collect();
    assert!(!files.is_empty(), "expected files under src/app");

    let file_set: HashSet<PathBuf> = files.iter().cloned().collect();
    let mut tokenized: HashMap<PathBuf, Vec<Token>> = HashMap::new();
    let mut parents: HashMap<PathBuf, (PathBuf, String)> = HashMap::new();
    let mut gated_edges: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut inner_cfg_test: HashSet<PathBuf> = HashSet::new();
    let mut ungated_edges: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut cfg_test_gated: HashSet<PathBuf> = HashSet::new();

    for path in &files {
        let src =
            fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let tokens = tokenize_rust_code(&src);
        let (has_inner_cfg_test, decls) = scan_mod_decls(&tokens);
        if has_inner_cfg_test {
            inner_cfg_test.insert(path.clone());
            cfg_test_gated.insert(path.clone());
        }
        for decl in decls {
            if let Some(target) = resolve_mod_file(path, &decl, &file_set) {
                parents
                    .entry(target.clone())
                    .or_insert_with(|| (path.clone(), decl.name.clone()));
                if decl.is_cfg_test {
                    cfg_test_gated.insert(target.clone());
                } else {
                    ungated_edges.push((path.clone(), target.clone()));
                    gated_edges.entry(path.clone()).or_default().push(target);
                }
            }
        }
        tokenized.insert(path.clone(), tokens);
    }

    let mut queue: Vec<PathBuf> = cfg_test_gated.iter().cloned().collect();
    while let Some(gated) = queue.pop() {
        if let Some(children) = gated_edges.get(&gated) {
            for child in children {
                if cfg_test_gated.insert(child.clone()) {
                    queue.push(child.clone());
                }
            }
        }
    }

    let ungated_decls: HashSet<PathBuf> = ungated_edges
        .into_iter()
        .filter(|(parent, target)| {
            !cfg_test_gated.contains(parent) && !inner_cfg_test.contains(target)
        })
        .map(|(_, target)| target)
        .collect();

    let mut violations = Vec::new();
    for path in &files {
        if is_dedicated_test_file(path) {
            if !cfg_test_gated.contains(path) || ungated_decls.contains(path) {
                violations.push(format!(
                    "{}: dedicated test file is not exclusively gated by `#[cfg(test)]`",
                    path.display()
                ));
            }
            continue;
        }
        let tokens = production_tokens(&tokenized[path]);
        let module_path = resolve_module_path(&app_dir, path, &parents, &mut HashSet::new());
        let mut seen: BTreeSet<(usize, String)> = BTreeSet::new();

        for (segs, line) in collect_paths(&tokens) {
            let norm = normalize_path_segments(&module_path, &segs);
            for win in norm.windows(2) {
                for &(a, b) in FORBIDDEN_PATH_PAIRS {
                    if win[0] == a && win[1] == b {
                        let msg = format!("forbidden `{a}::{b}` reference");
                        if seen.insert((line, msg.clone())) {
                            violations.push(format!("{}:{line}: {msg}", path.display()));
                        }
                    }
                }
            }
        }

        for tok in &tokens {
            if let TokenKind::Ident(id) = &tok.kind {
                if FORBIDDEN_IDENTS.contains(&id.as_str()) {
                    let msg = format!("forbidden `{id}` reference");
                    if seen.insert((tok.line, msg.clone())) {
                        violations.push(format!("{}:{}: {msg}", path.display(), tok.line));
                    }
                }
            }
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
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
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
