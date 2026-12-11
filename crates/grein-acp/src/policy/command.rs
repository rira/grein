use super::SecurityPolicy;

pub(super) const DEFAULT_SAFE_COMMAND_PREFIXES: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "rg",
    "grep",
    "find",
    "wc",
    "pwd",
    "which",
    "echo",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git branch",
    "git rev-parse",
    "cargo check",
    "cargo test",
    "nix flake check",
];

const INTERPRETER_OR_WRAPPER_BINS: &[&str] = &[
    "sh", "bash", "zsh", "dash", "fish", "python", "python3", "node", "perl", "ruby", "sudo",
    "env", "xargs", "find",
];

fn wildcard_matches_with(pattern: &str, candidate: &str, eq: fn(char, char) -> bool) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = candidate.chars().collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);

    while ti < txt.len() {
        if pi < pat.len() && eq(pat[pi], txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

pub(super) fn wildcard_matches_ci(pattern: &str, candidate: &str) -> bool {
    let pattern = pattern.trim();
    let candidate = candidate.trim();
    if pattern.is_empty() {
        return false;
    }
    if candidate.is_empty() {
        return pattern.chars().all(|c| c == '*');
    }
    wildcard_matches_with(pattern, candidate, |a, b| a.eq_ignore_ascii_case(&b))
}

pub(super) fn extract_base_command(cmd: &str) -> String {
    let normalized = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts = normalized.split_whitespace();
    let Some(first) = parts.next() else {
        return String::new();
    };
    let first_lower = first.to_ascii_lowercase();
    let first_base = first_lower.rsplit('/').next().unwrap_or(&first_lower);
    if INTERPRETER_OR_WRAPPER_BINS.contains(&first_base) || first_base.starts_with("python") {
        return normalized;
    }

    const SUBCOMMAND_TOOLS: &[&str] = &[
        "git",
        "cargo",
        "nix",
        "docker",
        "kubectl",
        "npm",
        "pnpm",
        "yarn",
        "gh",
        "rustup",
        "systemctl",
    ];
    if SUBCOMMAND_TOOLS.contains(&first_lower.as_str()) {
        if let Some(second) = parts.next() {
            if !second.starts_with('-') {
                return format!("{first_lower} {}", second.to_ascii_lowercase());
            }
        }
    }
    first_lower
}

pub(super) fn has_forbidden_shell_operator(cmd: &str) -> bool {
    cmd.contains("&&")
        || cmd.contains("||")
        || cmd.contains([';', '&', '>', '<', '`', '\n', '\r'])
        || cmd.contains("$(")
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
        } else {
            match ch {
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

fn extract_dollar_paren(s: &str, start_after_open: usize) -> Option<(&str, usize)> {
    let mut depth = 1usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for (rel_idx, ch) in s[start_after_open..].char_indices() {
        let abs_idx = start_after_open + rel_idx;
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
            '\\' => escaped = true,
            '\'' => in_single = true,
            '"' => in_double = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[start_after_open..abs_idx], abs_idx + 1));
                }
            }
            _ => {}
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

fn collect_subcommands(input: &str, out: &mut Vec<String>) -> Option<()> {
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
            } else if rest.starts_with("$(") {
                let (inner, next_idx) = extract_dollar_paren(input, idx + 2)?;
                current.push_str(&input[idx..next_idx]);
                collect_subcommands(inner, out)?;
                idx = next_idx;
            } else if ch == '`' {
                let (inner, next_idx) = extract_backtick(input, idx + 1)?;
                current.push_str(&input[idx..next_idx]);
                collect_subcommands(inner, out)?;
                idx = next_idx;
            } else {
                current.push(ch);
                idx += ch_len;
            }
            continue;
        }

        if rest.starts_with("$(") {
            let (inner, next_idx) = extract_dollar_paren(input, idx + 2)?;
            current.push_str(&input[idx..next_idx]);
            collect_subcommands(inner, out)?;
            idx = next_idx;
            continue;
        }
        if ch == '`' {
            let (inner, next_idx) = extract_backtick(input, idx + 1)?;
            current.push_str(&input[idx..next_idx]);
            collect_subcommands(inner, out)?;
            idx = next_idx;
            continue;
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

fn is_env_assignment(token: &str) -> bool {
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

fn skip_env_wrapper(words: &[String], mut idx: usize) -> usize {
    idx += 1;
    while idx < words.len() {
        let tok = words[idx].as_str();
        if tok == "--" {
            return idx + 1;
        }
        if matches!(tok, "-u" | "-C" | "-S" | "--unset" | "--chdir") {
            idx += 2;
            continue;
        }
        if tok.starts_with('-') || is_env_assignment(tok) {
            idx += 1;
            continue;
        }
        break;
    }
    idx
}

fn skip_sudo_wrapper(words: &[String], mut idx: usize) -> usize {
    idx += 1;
    while idx < words.len() {
        let tok = words[idx].as_str();
        if tok == "--" {
            return idx + 1;
        }
        if matches!(
            tok,
            "-u" | "-g" | "-p" | "-C" | "-D" | "-h" | "-r" | "-t" | "-U" | "-T"
        ) {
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

trait WrapperUnwrapper: Send + Sync {
    fn unwrap_next_index(&self, words: &[String], idx: usize) -> Option<usize>;
}

struct EnvAssignmentUnwrapper;

impl WrapperUnwrapper for EnvAssignmentUnwrapper {
    fn unwrap_next_index(&self, words: &[String], idx: usize) -> Option<usize> {
        is_env_assignment(words[idx].as_str()).then_some(idx + 1)
    }
}

struct EnvCommandUnwrapper;

impl WrapperUnwrapper for EnvCommandUnwrapper {
    fn unwrap_next_index(&self, words: &[String], idx: usize) -> Option<usize> {
        let head = words[idx].as_str();
        let base = head.rsplit('/').next().unwrap_or(head);
        (base == "env").then(|| skip_env_wrapper(words, idx))
    }
}

struct SudoCommandUnwrapper;

impl WrapperUnwrapper for SudoCommandUnwrapper {
    fn unwrap_next_index(&self, words: &[String], idx: usize) -> Option<usize> {
        let head = words[idx].as_str();
        let base = head.rsplit('/').next().unwrap_or(head);
        (base == "sudo").then(|| skip_sudo_wrapper(words, idx))
    }
}

static WRAPPER_UNWRAPPERS: &[&dyn WrapperUnwrapper] = &[
    &EnvAssignmentUnwrapper,
    &EnvCommandUnwrapper,
    &SudoCommandUnwrapper,
];

fn subcommand_candidates(seg: &str) -> Option<Vec<String>> {
    let words = shell_words_checked(seg)?;
    let mut candidates = Vec::new();
    let collapsed_raw = seg.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed_raw.is_empty() {
        candidates.push(collapsed_raw);
    }
    if words.is_empty() {
        return Some(candidates);
    }
    candidates.push(words.join(" "));
    push_basename_candidate(&words, &mut candidates);

    let mut idx = 0usize;
    while idx < words.len() {
        let Some(next_idx) = WRAPPER_UNWRAPPERS
            .iter()
            .find_map(|unwrapper| unwrapper.unwrap_next_index(&words, idx))
        else {
            break;
        };
        if next_idx <= idx || next_idx >= words.len() {
            break;
        }
        idx = next_idx;
        let tail = &words[idx..];
        candidates.push(tail.join(" "));
        push_basename_candidate(tail, &mut candidates);
    }

    Some(candidates)
}

pub(super) fn is_command_denied(deny_patterns: &[String], cmd: &str) -> bool {
    if deny_patterns.is_empty() {
        return false;
    }
    let normalized_cmd = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    if deny_patterns
        .iter()
        .any(|pattern| command_matches(pattern, cmd) || command_matches(pattern, &normalized_cmd))
    {
        return true;
    }

    let mut subcommands = Vec::new();
    if collect_subcommands(cmd, &mut subcommands).is_none() {
        return true;
    }

    for seg in subcommands {
        let Some(candidates) = subcommand_candidates(&seg) else {
            return true;
        };
        if candidates.iter().any(|cand| {
            deny_patterns
                .iter()
                .any(|pattern| command_matches(pattern, cand))
        }) {
            return true;
        }
    }
    false
}

pub(super) fn is_command_allowed(policy: &SecurityPolicy, cmd: &str) -> bool {
    if has_forbidden_shell_operator(cmd) {
        return false;
    }
    let Some(segments) = split_top_level_pipes(cmd) else {
        return false;
    };
    segments
        .into_iter()
        .all(|seg| segment_is_allowed(policy, seg))
}

fn segment_is_allowed(policy: &SecurityPolicy, seg: &str) -> bool {
    policy
        .allow_commands()
        .iter()
        .chain(policy.allowed_command_prefixes().iter())
        .any(|pattern| {
            command_matches(pattern, seg) && !is_unsafe_command_for_pattern(pattern, seg)
        })
}

trait CommandSafetyRule: Send + Sync {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool;
}

struct FindSafetyRule;

impl CommandSafetyRule for FindSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        is_unsafe_find_for_pattern(pattern, seg, words)
    }
}

struct RgSafetyRule;

impl CommandSafetyRule for RgSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        command_matches("rg", seg)
            && !pattern.contains("--pre")
            && words.iter().any(|tok| {
                tok == "--pre"
                    || tok == "--pre-glob"
                    || tok.starts_with("--pre=")
                    || tok.starts_with("--pre-glob=")
            })
    }
}

struct GitDiffShowSafetyRule;

impl CommandSafetyRule for GitDiffShowSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        (command_matches("git diff", seg) || command_matches("git show", seg))
            && !pattern.contains("--output")
            && !pattern.contains("--ext-diff")
            && words
                .iter()
                .any(|tok| tok == "--output" || tok == "--ext-diff" || tok.starts_with("--output="))
    }
}

struct GitBranchSafetyRule;

impl CommandSafetyRule for GitBranchSafetyRule {
    fn is_unsafe(&self, pattern: &str, seg: &str, words: &[String]) -> bool {
        command_matches("git branch", seg) && is_unsafe_git_branch(pattern, words)
    }
}

static COMMAND_SAFETY_RULES: &[&dyn CommandSafetyRule] = &[
    &FindSafetyRule,
    &RgSafetyRule,
    &GitDiffShowSafetyRule,
    &GitBranchSafetyRule,
];

fn is_unsafe_command_for_pattern(pattern: &str, seg: &str) -> bool {
    let Some(words) = shell_words_checked(seg) else {
        return true;
    };
    COMMAND_SAFETY_RULES
        .iter()
        .any(|rule| rule.is_unsafe(pattern, seg, &words))
}

fn is_unsafe_find_for_pattern(pattern: &str, seg: &str, words: &[String]) -> bool {
    if !command_matches("find", seg) {
        return false;
    }
    words.iter().any(|tok| {
        let is_dangerous = matches!(
            tok.as_str(),
            "-exec"
                | "-execdir"
                | "-ok"
                | "-okdir"
                | "-delete"
                | "-fprint"
                | "-fprint0"
                | "-fprintf"
                | "-fls"
        );
        is_dangerous && !pattern.contains(tok.as_str())
    })
}

fn is_readonly_git_branch_flag(tok: &str) -> bool {
    if matches!(
        tok,
        "--list" | "--show-current" | "-a" | "--all" | "-r" | "--remotes" | "-v" | "-vv" | "--verbose"
    ) {
        return true;
    }
    if let Some(short) = tok.strip_prefix('-') {
        return !short.is_empty()
            && !short.starts_with('-')
            && short.chars().all(|c| matches!(c, 'a' | 'r' | 'v'));
    }
    false
}

fn is_unsafe_git_branch(pattern: &str, words: &[String]) -> bool {
    if pattern.trim() != "git branch" {
        return false;
    }
    let rest = words.get(2..).unwrap_or(&[]);
    let has_list = rest.iter().any(|t| t == "--list");
    for tok in rest {
        if tok.starts_with('-') {
            if !is_readonly_git_branch_flag(tok) {
                return true;
            }
        } else if !has_list {
            return true;
        }
    }
    false
}

fn shell_words_checked(input: &str) -> Option<Vec<String>> {
    shell_words::split(input).ok()
}

/// Matches a command against a pattern. Supports `*` wildcards (internal or trailing);
/// patterns without a trailing `*` match either the full command or up to a whitespace boundary.
pub(super) fn command_matches(pattern: &str, cmd: &str) -> bool {
    let pattern = pattern.trim();
    let cmd = cmd.trim();
    if pattern.is_empty() {
        return false;
    }
    if !pattern.contains('*') {
        return match cmd.strip_prefix(pattern) {
            Some(rest) => rest.is_empty() || rest.starts_with(char::is_whitespace),
            None => false,
        };
    }
    if pattern.ends_with('*') {
        return wildcard_matches_with(pattern, cmd, |a, b| a == b);
    }
    if wildcard_matches_with(pattern, cmd, |a, b| a == b) {
        return true;
    }
    for (idx, ch) in cmd.char_indices() {
        if ch.is_whitespace() && wildcard_matches_with(pattern, &cmd[..idx], |a, b| a == b) {
            return true;
        }
    }
    false
}
