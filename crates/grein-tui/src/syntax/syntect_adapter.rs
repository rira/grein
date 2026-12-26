use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, OnceLock};

use lru::LruCache;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::ScopeRegionIterator;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use super::{
    attr_style, comment_style, function_style, kw_style, normalize_lang_tag, number_style,
    operator_style, plain_style, push_span, string_style, type_style, CodeSyntaxHighlighter, Lang,
    SyntaxPalette,
};

pub(super) const BLOCK_CACHE_CAPACITY: usize = 128;
const MAX_CACHEABLE_BLOCK_BYTES: usize = 32 * 1024;
const STREAMING_FENCE_CACHE_CAPACITY: usize = 8;
const MAX_STREAMING_CACHE_LINES: usize = 2_000;
const MAX_STREAMING_CACHE_BYTES: usize = 128 * 1024;

static EXTRA_SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
static SYNTAX_SCOPES: OnceLock<SyntaxScopes> = OnceLock::new();
static BLOCK_CACHE: OnceLock<Mutex<LruCache<HighlightCacheKey, Arc<Vec<Line<'static>>>>>> =
    OnceLock::new();
static STREAMING_FENCE_CACHE: OnceLock<Mutex<StreamingFenceCache>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct HighlightCacheKey {
    pub(super) lang_cache_key: String,
    pub(super) code: String,
    pub(super) palette: SyntaxPalette,
}

struct StreamingFenceEntry {
    lang_cache_key: String,
    palette: SyntaxPalette,
    completed_lines: Vec<String>,
    parse_state: ParseState,
    scope_stack: ScopeStack,
    highlighted_completed: Vec<Line<'static>>,
}

pub(super) struct StreamingFenceCache {
    next_id: u64,
    entries: LruCache<u64, StreamingFenceEntry>,
}

#[cfg(test)]
impl StreamingFenceCache {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

struct SyntaxScopes {
    comment: Option<Scope>,
    comment_block: Option<Scope>,
    attribute: Vec<Scope>,
    keyword_control_import: Option<Scope>,
    c_like: Vec<Scope>,
    string: Option<Scope>,
    constant_numeric: Option<Scope>,
    storage_type: Option<Scope>,
    storage_type_arrow: Option<Scope>,
    type_name: Vec<Scope>,
    function: Vec<Scope>,
    punctuation: Option<Scope>,
    lifetime: Vec<Scope>,
    keyword: Vec<Scope>,
    keyword_operator: Option<Scope>,
    variable_other_member: Option<Scope>,
    source_toml: Option<Scope>,
    source_yaml: Option<Scope>,
    source_rust: Option<Scope>,
}

impl SyntaxScopes {
    fn compile() -> Self {
        let s = |name: &str| Scope::new(name).ok();
        let list = |names: &[&str]| names.iter().filter_map(|n| Scope::new(n).ok()).collect();
        Self {
            comment: s("comment"),
            comment_block: s("comment.block"),
            attribute: list(&[
                "meta.attribute",
                "meta.annotation",
                "meta.decorator",
                "entity.name.function.decorator",
                "punctuation.definition.annotation",
                "support.macro",
                "entity.name.macro",
                "meta.mapping.key",
                "entity.name.tag",
                "entity.name.section",
                "meta.tag.table",
                "punctuation.definition.table",
                "support.type.property-name",
                "entity.other.attribute-name",
                "keyword.control.directive",
            ]),
            keyword_control_import: s("keyword.control.import"),
            c_like: list(&["source.c", "source.c++", "source.objc"]),
            string: s("string"),
            constant_numeric: s("constant.numeric"),
            storage_type: s("storage.type"),
            storage_type_arrow: s("storage.type.function.arrow"),
            type_name: list(&[
                "support.type",
                "entity.name.type",
                "entity.name.class",
                "entity.name.struct",
                "entity.name.enum",
                "entity.name.interface",
                "support.class",
            ]),
            function: list(&[
                "entity.name.function",
                "support.function",
                "variable.function",
            ]),
            punctuation: s("punctuation"),
            lifetime: list(&["storage.modifier.lifetime", "entity.name.lifetime"]),
            keyword: list(&["keyword", "storage.modifier", "constant.language"]),
            keyword_operator: s("keyword.operator"),
            variable_other_member: s("variable.other.member"),
            source_toml: s("source.toml"),
            source_yaml: s("source.yaml"),
            source_rust: s("source.rust"),
        }
    }
}

fn syntax_set() -> &'static SyntaxSet {
    EXTRA_SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

fn scopes() -> &'static SyntaxScopes {
    SYNTAX_SCOPES.get_or_init(SyntaxScopes::compile)
}

pub(super) fn block_cache() -> &'static Mutex<LruCache<HighlightCacheKey, Arc<Vec<Line<'static>>>>> {
    BLOCK_CACHE.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(BLOCK_CACHE_CAPACITY).unwrap_or(NonZeroUsize::MIN),
        ))
    })
}

pub(super) fn streaming_fence_cache() -> &'static Mutex<StreamingFenceCache> {
    STREAMING_FENCE_CACHE.get_or_init(|| {
        Mutex::new(StreamingFenceCache {
            next_id: 1,
            entries: LruCache::new(
                NonZeroUsize::new(STREAMING_FENCE_CACHE_CAPACITY).unwrap_or(NonZeroUsize::MIN),
            ),
        })
    })
}

fn split_completed_and_partial(code: &str) -> (Vec<&str>, Option<&str>) {
    if code.is_empty() {
        return (Vec::new(), None);
    }
    let mut completed = Vec::new();
    let mut rest = code;
    while let Some(nl_idx) = rest.find('\n') {
        let raw_line = &rest[..nl_idx];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        completed.push(line);
        rest = &rest[nl_idx + 1..];
    }
    let partial = (!rest.is_empty()).then_some(rest);
    (completed, partial)
}

fn is_matching_prefix(cached: &[String], current: &[&str]) -> bool {
    cached.len() <= current.len()
        && cached
            .iter()
            .zip(current.iter())
            .all(|(a, b)| a.as_str() == *b)
}

fn alias_candidates(norm: &str) -> (&str, Option<&str>) {
    match norm {
        "rs" | "rust" => ("rs", None),
        "tsx" => ("tsx", None),
        "ts" | "typescript" => ("ts", None),
        "jsx" => ("jsx", None),
        "js" | "javascript" => ("js", None),
        "py" | "python" => ("py", None),
        "sh" | "bash" | "zsh" | "shell" | "shellscript" | "ksh" => ("sh", None),
        "fish" => ("fish", Some("sh")),
        "json" | "jsonc" | "json5" | "jsonl" => ("json", None),
        "toml" => ("toml", None),
        "yaml" | "yml" => ("yaml", None),
        "nix" => ("nix", None),
        "sql" => ("sql", None),
        "go" => ("go", None),
        "c" => ("c", None),
        "cpp" | "cc" | "cxx" | "c++" | "h" | "hpp" => ("cpp", None),
        "diff" | "patch" => ("diff", None),
        "dockerfile" | "docker" => ("Dockerfile", None),
        "makefile" | "make" | "mk" | "gnumake" => ("Makefile", None),
        "tf" | "hcl" | "terraform" => ("tf", Some("hcl")),
        "csharp" | "cs" | "c#" => ("cs", None),
        "fsharp" | "fs" | "f#" => ("fs", None),
        "kotlin" | "kt" | "kts" => ("kt", None),
        "ruby" | "rb" => ("rb", None),
        "elixir" | "ex" | "exs" => ("ex", None),
        "powershell" | "ps1" | "pwsh" => ("ps1", Some("sh")),
        "graphql" | "gql" => ("graphql", None),
        "proto" | "protobuf" => ("proto", None),
        "svelte" => ("svelte", Some("html")),
        "vue" => ("vue", Some("html")),
        "objective-c" | "objc" => ("m", None),
        "haskell" | "hs" => ("hs", None),
        "ocaml" | "ml" => ("ml", None),
        "clojure" | "clj" => ("clj", None),
        "erlang" | "erl" => ("erl", None),
        "perl" | "pl" => ("pl", None),
        "latex" | "tex" => ("tex", None),
        "ini" | "cfg" | "conf" => ("ini", None),
        "gradle" => ("groovy", None),
        "cmake" => ("CMakeLists.txt", Some("cmake")),
        other => (other, None),
    }
}

fn lookup_syntax_candidate<'a>(ss: &'a SyntaxSet, candidate: &str) -> Option<&'a SyntaxReference> {
    ss.find_syntax_by_token(candidate)
        .or_else(|| ss.find_syntax_by_extension(candidate))
        .or_else(|| ss.find_syntax_by_name(candidate))
        .or_else(|| {
            ss.syntaxes()
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(candidate))
        })
}

pub(super) struct SyntectCodeHighlighter;

impl SyntectCodeHighlighter {
    fn resolve_syntax<'a>(ss: &'a SyntaxSet, lang_tag: &str) -> Option<&'a SyntaxReference> {
        let norm = normalize_lang_tag(lang_tag);
        if norm.is_empty()
            || matches!(
                norm.as_str(),
                "markdown" | "md" | "text" | "txt" | "plain" | "console" | "shellsession"
            )
        {
            return None;
        }
        let (primary, fallback) = alias_candidates(&norm);
        lookup_syntax_candidate(ss, primary)
            .or_else(|| fallback.and_then(|fb| lookup_syntax_candidate(ss, fb)))
    }

    fn resolve_lang_syntax(ss: &SyntaxSet, lang: Lang) -> Option<&SyntaxReference> {
        let token = match lang {
            Lang::Rust => "rs",
            Lang::JsTs => "tsx",
            Lang::Python => "py",
            Lang::Shell => "sh",
            Lang::Json => "json",
            Lang::Toml => "toml",
            Lang::Yaml => "yaml",
            Lang::Nix => "nix",
            Lang::Sql => "sql",
            Lang::Go => "go",
            Lang::CFamily => "cpp",
            Lang::Diff => "diff",
            Lang::Plain => return None,
        };
        ss.find_syntax_by_token(token)
    }

    fn render_block_uncached(
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        let lang = Lang::from_fence_tag(lang_tag);
        if lang == Lang::Diff {
            return code
                .lines()
                .map(|l| highlight_diff_line(l, palette))
                .collect();
        }
        let ss = syntax_set();
        let syntax =
            Self::resolve_syntax(ss, lang_tag).or_else(|| Self::resolve_lang_syntax(ss, lang));

        let Some(syntax) = syntax else {
            return code
                .lines()
                .map(|l| Line::from(Span::styled(l.to_string(), plain_style())))
                .collect();
        };

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();
        code.lines()
            .map(|line| {
                Self::highlight_with_state(
                    ss,
                    &mut parse_state,
                    &mut scope_stack,
                    line,
                    palette,
                )
            })
            .collect()
    }

    fn render_streaming_block(
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        let lang = Lang::from_fence_tag(lang_tag);
        if lang == Lang::Diff {
            return code
                .lines()
                .map(|l| highlight_diff_line(l, palette))
                .collect();
        }
        let ss = syntax_set();
        let syntax =
            Self::resolve_syntax(ss, lang_tag).or_else(|| Self::resolve_lang_syntax(ss, lang));
        let Some(syntax) = syntax else {
            return code
                .lines()
                .map(|l| Line::from(Span::styled(l.to_string(), plain_style())))
                .collect();
        };

        let (completed, partial) = split_completed_and_partial(code);
        if completed.is_empty() {
            let Some(partial_line) = partial else {
                return Vec::new();
            };
            let mut parse_state = ParseState::new(syntax);
            let mut scope_stack = ScopeStack::new();
            return vec![Self::highlight_with_state(
                ss,
                &mut parse_state,
                &mut scope_stack,
                partial_line,
                palette,
            )];
        }
        if completed.len() > MAX_STREAMING_CACHE_LINES || code.len() > MAX_STREAMING_CACHE_BYTES {
            return Self::render_block_uncached(lang_tag, code, palette);
        }

        let norm = normalize_lang_tag(lang_tag);
        let hit = {
            let mut cache = streaming_fence_cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let best = cache
                .entries
                .iter()
                .filter(|(_, entry)| {
                    entry.lang_cache_key == norm
                        && entry.palette == *palette
                        && is_matching_prefix(&entry.completed_lines, &completed)
                })
                .fold(None::<(u64, usize)>, |acc, (&id, entry)| {
                    let len = entry.completed_lines.len();
                    match acc {
                        Some((_, best_len)) if best_len >= len => acc,
                        _ => Some((id, len)),
                    }
                });
            if let Some((best_id, prefix_len)) = best {
                if let Some(entry) = cache.entries.get_mut(&best_id) {
                    for &line in &completed[prefix_len..] {
                        let rendered = Self::highlight_with_state(
                            ss,
                            &mut entry.parse_state,
                            &mut entry.scope_stack,
                            line,
                            palette,
                        );
                        entry.completed_lines.push(line.to_string());
                        entry.highlighted_completed.push(rendered);
                    }
                    let mut out = Vec::with_capacity(
                        entry.highlighted_completed.len() + usize::from(partial.is_some()),
                    );
                    out.extend(entry.highlighted_completed.iter().cloned());
                    let tail = partial.map(|_| {
                        (entry.parse_state.clone(), entry.scope_stack.clone())
                    });
                    Some((out, tail))
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some((mut out, tail)) = hit {
            if let (Some(partial_line), Some((mut ps, mut st))) = (partial, tail) {
                out.push(Self::highlight_with_state(
                    ss,
                    &mut ps,
                    &mut st,
                    partial_line,
                    palette,
                ));
            }
            return out;
        }

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();
        let mut highlighted_completed = Vec::with_capacity(completed.len());
        let mut completed_lines = Vec::with_capacity(completed.len());
        for &line in &completed {
            highlighted_completed.push(Self::highlight_with_state(
                ss,
                &mut parse_state,
                &mut scope_stack,
                line,
                palette,
            ));
            completed_lines.push(line.to_string());
        }

        let mut out =
            Vec::with_capacity(highlighted_completed.len() + usize::from(partial.is_some()));
        out.extend(highlighted_completed.iter().cloned());
        if let Some(partial_line) = partial {
            let mut ps = parse_state.clone();
            let mut st = scope_stack.clone();
            out.push(Self::highlight_with_state(
                ss,
                &mut ps,
                &mut st,
                partial_line,
                palette,
            ));
        }

        let mut cache = streaming_fence_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let id = cache.next_id;
        cache.next_id = cache.next_id.wrapping_add(1).max(1);
        cache.entries.put(
            id,
            StreamingFenceEntry {
                lang_cache_key: norm,
                palette: *palette,
                completed_lines,
                parse_state,
                scope_stack,
                highlighted_completed,
            },
        );
        out
    }

    fn highlight_with_state(
        ss: &SyntaxSet,
        parse_state: &mut ParseState,
        scope_stack: &mut ScopeStack,
        line: &str,
        palette: &SyntaxPalette,
    ) -> Line<'static> {
        if line.is_empty() {
            if let Ok(ops) = parse_state.parse_line("\n", ss) {
                for (_, op) in ScopeRegionIterator::new(&ops, "\n") {
                    let _ = scope_stack.apply(op);
                }
            }
            let style = map_scope_to_style(scope_stack, "", palette);
            return Line::from(Span::styled(String::new(), style));
        }

        let mut with_nl = String::with_capacity(line.len() + 1);
        with_nl.push_str(line);
        with_nl.push('\n');

        let ops = match parse_state.parse_line(&with_nl, ss) {
            Ok(ops) => ops,
            Err(_) => return Line::from(Span::styled(line.to_string(), plain_style())),
        };

        let mut spans = Vec::new();
        let mut emitted = 0usize;
        for (slice, op) in ScopeRegionIterator::new(&ops, &with_nl) {
            let _ = scope_stack.apply(op);
            if slice.is_empty() || emitted >= line.len() {
                continue;
            }
            let take = slice.len().min(line.len() - emitted);
            let text = &line[emitted..emitted + take];
            emitted += take;
            let style = map_scope_to_style(scope_stack, text, palette);
            push_mapped_slice(&mut spans, scope_stack, text, style, palette);
        }

        if emitted < line.len() {
            let text = &line[emitted..];
            let style = map_scope_to_style(scope_stack, text, palette);
            push_mapped_slice(&mut spans, scope_stack, text, style, palette);
        }

        if spans.is_empty() {
            Line::from(Span::styled(String::new(), plain_style()))
        } else {
            Line::from(spans)
        }
    }
}

impl CodeSyntaxHighlighter for SyntectCodeHighlighter {
    fn supports_language(&self, lang_tag: &str) -> bool {
        Self::resolve_syntax(syntax_set(), lang_tag).is_some()
    }

    fn highlight_line_with_comment_color(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        comment_color: ratatui::style::Color,
    ) -> Line<'static> {
        let palette = SyntaxPalette::default().with_comment_color(comment_color);
        self.highlight_line_with_palette(lang, line, in_block_comment, &palette)
    }

    fn highlight_block(
        &self,
        lang_tag: &str,
        code: &str,
        comment_color: ratatui::style::Color,
    ) -> Vec<Line<'static>> {
        let palette = SyntaxPalette::default().with_comment_color(comment_color);
        self.highlight_block_with_palette(lang_tag, code, &palette)
    }

    fn highlight_line_with_palette(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        palette: &SyntaxPalette,
    ) -> Line<'static> {
        if lang == Lang::Diff {
            return highlight_diff_line(line, palette);
        }
        let ss = syntax_set();
        let Some(syntax) = Self::resolve_lang_syntax(ss, lang) else {
            return Line::from(Span::styled(line.to_string(), plain_style()));
        };

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();
        let comment_block = scopes().comment_block;

        if *in_block_comment && supports_block_comments(lang) {
            if line.is_empty() {
                return Line::from(Span::styled(String::new(), comment_style(palette.comment)));
            }
            if let Some(end_rel) = line.find("*/") {
                let end = end_rel + 2;
                let mut spans = Vec::new();
                push_span(&mut spans, &line[..end], comment_style(palette.comment));
                *in_block_comment = false;
                let rest = &line[end..];
                if !rest.is_empty() {
                    let rest_line = Self::highlight_with_state(
                        ss,
                        &mut parse_state,
                        &mut scope_stack,
                        rest,
                        palette,
                    );
                    for sp in rest_line.spans {
                        push_span(&mut spans, sp.content.as_ref(), sp.style);
                    }
                    *in_block_comment = has_scope(&scope_stack, comment_block);
                }
                return Line::from(spans);
            }
            return Line::from(Span::styled(line.to_string(), comment_style(palette.comment)));
        }

        let rendered =
            Self::highlight_with_state(ss, &mut parse_state, &mut scope_stack, line, palette);
        if supports_block_comments(lang) {
            *in_block_comment = has_scope(&scope_stack, comment_block);
        }
        rendered
    }

    fn highlight_block_with_palette(
        &self,
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        let norm = normalize_lang_tag(lang_tag);
        if code.len() <= MAX_CACHEABLE_BLOCK_BYTES {
            let key = HighlightCacheKey {
                lang_cache_key: norm.clone(),
                code: code.to_string(),
                palette: *palette,
            };
            let cached = {
                let mut cache = block_cache().lock().unwrap_or_else(|e| e.into_inner());
                cache.get(&key).map(Arc::clone)
            };
            if let Some(lines) = cached {
                return (*lines).clone();
            }
            let rendered = Arc::new(Self::render_block_uncached(lang_tag, code, palette));
            let mut cache = block_cache().lock().unwrap_or_else(|e| e.into_inner());
            cache.put(key, Arc::clone(&rendered));
            return (*rendered).clone();
        }
        Self::render_block_uncached(lang_tag, code, palette)
    }

    fn highlight_streaming_block_with_palette(
        &self,
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        Self::render_streaming_block(lang_tag, code, palette)
    }
}

fn supports_block_comments(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Rust | Lang::JsTs | Lang::Json | Lang::Nix | Lang::Sql | Lang::Go | Lang::CFamily
    )
}

fn highlight_diff_line(line: &str, palette: &SyntaxPalette) -> Line<'static> {
    let style = if line.starts_with("+++")
        || line.starts_with("---")
        || line.starts_with("diff --git")
        || line.starts_with("index ")
    {
        Style::default()
            .fg(palette.diff_meta)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with("@@") {
        Style::default()
            .fg(palette.diff_hunk)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with('+') {
        Style::default().fg(palette.diff_add)
    } else if line.starts_with('-') {
        Style::default().fg(palette.diff_remove)
    } else {
        plain_style()
    };
    Line::from(Span::styled(line.to_string(), style))
}

fn has_scope(stack: &ScopeStack, target: Option<Scope>) -> bool {
    target.is_some_and(|t| stack.as_slice().iter().any(|s| t.is_prefix_of(*s)))
}

fn has_any_scope(stack: &ScopeStack, targets: &[Scope]) -> bool {
    stack
        .as_slice()
        .iter()
        .any(|s| targets.iter().any(|t| t.is_prefix_of(*s)))
}

fn map_scope_to_style(stack: &ScopeStack, text: &str, palette: &SyntaxPalette) -> Style {
    let sc = scopes();
    if has_scope(stack, sc.comment) {
        return comment_style(palette.comment);
    }

    if has_any_scope(stack, &sc.attribute)
        || (has_scope(stack, sc.keyword_control_import)
            && (text.trim_start().starts_with('#') || has_any_scope(stack, &sc.c_like)))
    {
        return attr_style(palette.attribute);
    }

    if has_scope(stack, sc.string) {
        return string_style(palette.string);
    }

    if has_scope(stack, sc.constant_numeric) {
        return number_style(palette.number);
    }

    if has_scope(stack, sc.storage_type_arrow) {
        return operator_style(palette.operator);
    }

    if has_scope(stack, sc.storage_type) {
        let word = text.trim();
        if matches!(
            word,
            "fn" | "let"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "mod"
                | "type"
                | "const"
                | "static"
                | "union"
                | "def"
                | "class"
                | "function"
                | "func"
                | "var"
                | "interface"
                | "package"
                | "import"
                | "export"
                | "val"
                | "fun"
                | "object"
                | "record"
                | "sealed"
                | "protocol"
                | "actor"
                | "namespace"
                | "using"
                | "module"
                | "end"
                | "do"
                | "proc"
                | "sub"
                | "local"
                | "mut"
        ) {
            return kw_style(palette.keyword);
        }
        return type_style(palette.type_name);
    }

    if has_any_scope(stack, &sc.type_name) {
        return type_style(palette.type_name);
    }

    if has_any_scope(stack, &sc.function) && !has_scope(stack, sc.punctuation) {
        return function_style(palette.function);
    }

    if has_any_scope(stack, &sc.lifetime) {
        return plain_style();
    }

    if has_any_scope(stack, &sc.keyword) {
        if has_scope(stack, sc.keyword_operator) {
            if matches!(
                text.trim(),
                "and"
                    | "or"
                    | "not"
                    | "in"
                    | "is"
                    | "as"
                    | "typeof"
                    | "instanceof"
                    | "new"
                    | "delete"
                    | "void"
                    | "await"
                    | "yield"
                    | "sizeof"
            ) {
                return kw_style(palette.keyword);
            }
            return operator_style(palette.operator);
        }
        return kw_style(palette.keyword);
    }

    if has_scope(stack, sc.variable_other_member)
        && (has_scope(stack, sc.source_toml) || has_scope(stack, sc.source_yaml))
    {
        return attr_style(palette.attribute);
    }

    plain_style()
}

fn push_mapped_slice(
    spans: &mut Vec<Span<'static>>,
    stack: &ScopeStack,
    text: &str,
    style: Style,
    palette: &SyntaxPalette,
) {
    let sc = scopes();
    if style == plain_style()
        && text.contains('\'')
        && has_scope(stack, sc.source_rust)
        && !has_any_scope(stack, &sc.lifetime)
    {
        let mut i = 0usize;
        let mut plain_start = 0usize;
        while i < text.len() {
            let Some(ch) = text[i..].chars().next() else {
                break;
            };
            if ch == '\'' {
                if let Some(end) = rust_char_literal_end(text, i) {
                    push_span(spans, &text[plain_start..i], style);
                    push_span(spans, &text[i..end], string_style(palette.string));
                    i = end;
                    plain_start = i;
                    continue;
                }
            }
            i += ch.len_utf8();
        }
        push_span(spans, &text[plain_start..], style);
        return;
    }
    push_span(spans, text, style);
}

fn rust_char_literal_end(text: &str, start: usize) -> Option<usize> {
    let after_open = start + 1;
    let first = text.get(after_open..)?.chars().next()?;
    if first == '\n' || first == '\r' || first == '\'' {
        return None;
    }
    if first == '\\' {
        let esc_start = after_open + 1;
        let esc = text.get(esc_start..)?.chars().next()?;
        if matches!(esc, '\'' | '"' | '\\' | 'n' | 'r' | 't' | '0') {
            let close_idx = esc_start + esc.len_utf8();
            return text
                .get(close_idx..)?
                .starts_with('\'')
                .then_some(close_idx + 1);
        }
        if esc == 'x' {
            let close_idx = esc_start + 3;
            let hex = text.get(esc_start + 1..close_idx)?;
            return (hex.bytes().all(|b| b.is_ascii_hexdigit())
                && text.get(close_idx..)?.starts_with('\''))
            .then_some(close_idx + 1);
        }
        if esc == 'u' && text.get(esc_start + 1..)?.starts_with('{') {
            let rest = text.get(esc_start + 2..)?;
            let end_brace = rest.find('}')?;
            if (1..=6).contains(&end_brace)
                && rest[..end_brace]
                    .bytes()
                    .all(|b| b == b'_' || b.is_ascii_hexdigit())
            {
                let close_idx = esc_start + 2 + end_brace + 1;
                return text
                    .get(close_idx..)?
                    .starts_with('\'')
                    .then_some(close_idx + 1);
            }
        }
        None
    } else {
        let close_idx = after_open + first.len_utf8();
        text.get(close_idx..)?.starts_with('\'').then_some(close_idx + 1)
    }
}
