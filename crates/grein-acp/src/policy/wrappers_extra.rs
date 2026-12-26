use super::wrappers::{
    short_bundle_takes_next_arg, skip_flag_args, word_basename, FlagSkipWrapper, WrapperUnwrap,
    WrapperUnwrapper,
};

pub(super) struct SuUnwrapper;

impl WrapperUnwrapper for SuUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "su" {
            return None;
        }
        let mut cur = idx + 1;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                break;
            }
            if tok == "-c" || tok == "--command" {
                return Some(match words.get(cur + 1) {
                    Some(payload) => WrapperUnwrap::Reparse(payload.clone()),
                    None => WrapperUnwrap::FailClosed,
                });
            }
            if let Some(payload) = tok.strip_prefix("--command=") {
                return Some(WrapperUnwrap::Reparse(payload.to_string()));
            }
            if matches!(
                tok,
                "-s" | "--shell"
                    | "-g"
                    | "--group"
                    | "-G"
                    | "--supp-group"
                    | "-w"
                    | "--whitelist-environment"
            ) {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') && tok != "-" && !tok.starts_with("--") {
                if let Some(c_pos) = tok[1..].find('c') {
                    let after = &tok[1 + c_pos + 1..];
                    return Some(if !after.is_empty() {
                        WrapperUnwrap::Reparse(after.to_string())
                    } else {
                        match words.get(cur + 1) {
                            Some(payload) => WrapperUnwrap::Reparse(payload.clone()),
                            None => WrapperUnwrap::FailClosed,
                        }
                    });
                }
                if short_bundle_takes_next_arg(tok, &['s', 'g', 'G', 'w']) {
                    cur += 2;
                    continue;
                }
            }
            cur += 1;
        }
        None
    }
}

pub(super) struct WatchUnwrapper;

impl WrapperUnwrapper for WatchUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "watch" {
            return None;
        }
        let next = skip_flag_args(
            words,
            idx,
            &["-n", "--interval", "-d", "--differences"],
            &['n'],
        );
        (next < words.len()).then(|| WrapperUnwrap::Reparse(words[next..].join(" ")))
    }
}

pub(super) struct TasksetUnwrapper;

impl WrapperUnwrapper for TasksetUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "taskset" {
            return None;
        }
        let mut cur = idx + 1;
        let mut has_cpu_list = false;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-p" | "--pid") {
                return None;
            }
            if matches!(tok, "-c" | "--cpu-list") {
                has_cpu_list = true;
                cur += 2;
                continue;
            }
            if tok.starts_with("--cpu-list=") {
                has_cpu_list = true;
                cur += 1;
                continue;
            }
            if tok.starts_with('-') && !tok.starts_with("--") {
                if let Some(c_pos) = tok[1..].find('c') {
                    has_cpu_list = true;
                    cur += if tok[1 + c_pos + 1..].is_empty() {
                        2
                    } else {
                        1
                    };
                } else {
                    cur += 1;
                }
                continue;
            }
            if tok.starts_with('-') {
                cur += 1;
                continue;
            }
            break;
        }
        if !has_cpu_list {
            cur = cur.saturating_add(1);
        }
        Some(WrapperUnwrap::Advance(cur))
    }
}

pub(super) struct ChrtUnwrapper;

impl WrapperUnwrapper for ChrtUnwrapper {
    fn unwrap(&self, words: &[String], idx: usize) -> Option<WrapperUnwrap> {
        if word_basename(words[idx].as_str()) != "chrt" {
            return None;
        }
        let mut cur = idx + 1;
        while cur < words.len() {
            let tok = words[cur].as_str();
            if tok == "--" {
                cur += 1;
                break;
            }
            if matches!(tok, "-p" | "--pid") {
                return None;
            }
            if matches!(
                tok,
                "-T" | "--sched-runtime" | "-P" | "--sched-period" | "-D" | "--sched-deadline"
            ) {
                cur += 2;
                continue;
            }
            if tok.starts_with('-') {
                cur += if short_bundle_takes_next_arg(tok, &['T', 'P', 'D']) {
                    2
                } else {
                    1
                };
                continue;
            }
            break;
        }
        Some(WrapperUnwrap::Advance(cur.saturating_add(1)))
    }
}

pub(super) static DOAS_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["doas"],
    value_flags: &["-u", "-C"],
    short_value_flags: &['u', 'C'],
    skip_positional_count: 0,
};
pub(super) static PKEXEC_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["pkexec"],
    value_flags: &["--user"],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static XARGS_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["xargs"],
    value_flags: &[
        "-a",
        "--arg-file",
        "-d",
        "--delimiter",
        "-E",
        "-e",
        "--eof",
        "-I",
        "-i",
        "--replace",
        "-L",
        "-l",
        "--max-lines",
        "-n",
        "--max-args",
        "-P",
        "--max-procs",
        "-s",
        "--max-chars",
        "--process-slot-var",
    ],
    short_value_flags: &['a', 'd', 'E', 'e', 'I', 'L', 'n', 'P', 's'],
    skip_positional_count: 0,
};
pub(super) static SETSID_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["setsid"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static IONICE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["ionice"],
    value_flags: &[
        "-c",
        "--class",
        "-n",
        "--classdata",
        "-p",
        "--pid",
        "-P",
        "--pgid",
        "-u",
        "--uid",
    ],
    short_value_flags: &['c', 'n', 'p', 'P', 'u'],
    skip_positional_count: 0,
};
pub(super) static STRACE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["strace"],
    value_flags: &[
        "-e",
        "-o",
        "--output",
        "-p",
        "--attach",
        "-P",
        "--trace-path",
        "-s",
        "--string-limit",
        "-S",
        "--sort-by",
        "-u",
        "--user",
        "-E",
        "--env",
        "-a",
        "--columns",
        "-b",
        "--detach-on",
        "-I",
        "--interruptible",
        "-O",
        "--syscall-times",
        "-X",
        "--const-printing-style",
    ],
    short_value_flags: &[
        'e', 'o', 'p', 'P', 's', 'S', 'u', 'E', 'a', 'b', 'I', 'O', 'X',
    ],
    skip_positional_count: 0,
};
pub(super) static LTRACE_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["ltrace"],
    value_flags: &[
        "-e",
        "-l",
        "--library",
        "-o",
        "--output",
        "-p",
        "-s",
        "-S",
        "-u",
        "-x",
        "-a",
        "-F",
        "--config",
    ],
    short_value_flags: &['e', 'l', 'o', 'p', 's', 'u', 'x', 'a', 'F'],
    skip_positional_count: 0,
};
pub(super) static BUILTIN_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["builtin"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
pub(super) static BUSYBOX_UNWRAPPER: FlagSkipWrapper = FlagSkipWrapper {
    names: &["busybox"],
    value_flags: &[],
    short_value_flags: &[],
    skip_positional_count: 0,
};
