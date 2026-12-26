use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    pub positions: Vec<usize>,
}

pub trait FuzzyMatcher: Send + Sync {
    fn match_text(&self, haystack: &str, query: &str) -> Option<FuzzyMatch>;
}

impl<T: FuzzyMatcher + ?Sized> FuzzyMatcher for Arc<T> {
    fn match_text(&self, haystack: &str, query: &str) -> Option<FuzzyMatch> {
        (**self).match_text(haystack, query)
    }
}

impl<T: FuzzyMatcher + ?Sized> FuzzyMatcher for Box<T> {
    fn match_text(&self, haystack: &str, query: &str) -> Option<FuzzyMatch> {
        (**self).match_text(haystack, query)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct UnicodeDpFuzzyMatcher;

fn is_word_boundary(chars: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = chars[idx - 1];
    !prev.is_alphanumeric() || (prev.is_lowercase() && chars[idx].is_uppercase())
}

impl FuzzyMatcher for UnicodeDpFuzzyMatcher {
    fn match_text(&self, haystack: &str, query: &str) -> Option<FuzzyMatch> {
        let q_orig: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).collect();
        let mut q_chars: Vec<char> = Vec::with_capacity(q_orig.len());
        let mut q_orig_idx: Vec<usize> = Vec::with_capacity(q_orig.len());
        for (idx, ch) in q_orig.iter().enumerate() {
            for lc in ch.to_lowercase() {
                q_chars.push(lc);
                q_orig_idx.push(idx);
            }
        }
        if q_chars.is_empty() {
            return Some(FuzzyMatch {
                score: 0,
                positions: Vec::new(),
            });
        }

        let h_chars: Vec<char> = haystack.chars().collect();
        let mut h_low: Vec<char> = Vec::with_capacity(h_chars.len());
        let mut h_orig_idx: Vec<usize> = Vec::with_capacity(h_chars.len());
        for (idx, ch) in h_chars.iter().enumerate() {
            for lc in ch.to_lowercase() {
                h_low.push(lc);
                h_orig_idx.push(idx);
            }
        }

        if q_chars.len() > h_low.len() {
            return None;
        }

        let mut qi_check = 0usize;
        for &hc in &h_low {
            if hc == q_chars[qi_check] {
                qi_check += 1;
                if qi_check == q_chars.len() {
                    break;
                }
            }
        }
        if qi_check < q_chars.len() {
            return None;
        }

        let q_len = q_chars.len();
        let h_len = h_low.len();
        if q_len > 64 || h_len > 512 {
            let mut positions = Vec::with_capacity(q_len);
            let mut qi = 0usize;
            for (hi, &hc) in h_low.iter().enumerate() {
                if hc == q_chars[qi] {
                    positions.push(h_orig_idx[hi]);
                    qi += 1;
                    if qi == q_len {
                        break;
                    }
                }
            }
            positions.dedup();
            return Some(FuzzyMatch {
                score: 0,
                positions,
            });
        }

        let mut dp: Vec<Vec<Option<i32>>> = vec![vec![None; h_len]; q_len];
        let mut back: Vec<Vec<Option<usize>>> = vec![vec![None; h_len]; q_len];

        for hi in 0..h_len {
            if h_low[hi] == q_chars[0] {
                let orig_hi = h_orig_idx[hi];
                let mut s = 10i32 - (orig_hi as i32).min(10);
                if is_word_boundary(&h_chars, orig_hi) {
                    s += 12;
                }
                if h_chars[orig_hi] == q_orig[q_orig_idx[0]] {
                    s += 1;
                }
                dp[0][hi] = Some(s);
            }
        }

        for qi in 1..q_len {
            let mut best_non_adj: Option<(i32, usize)> = None;
            for hi in 0..h_len {
                if hi >= 2 {
                    if let Some(prev_s) = dp[qi - 1][hi - 2] {
                        let key = prev_s + (hi as i32 - 2);
                        if best_non_adj.is_none_or(|(b, _)| key > b) {
                            best_non_adj = Some((key, hi - 2));
                        }
                    }
                }
                if h_low[hi] != q_chars[qi] {
                    continue;
                }
                let mut best_score: Option<i32> = None;
                let mut best_prev: Option<usize> = None;

                if hi >= 1 {
                    if let Some(adj_s) = dp[qi - 1][hi - 1] {
                        let cand = adj_s + 15;
                        best_score = Some(cand);
                        best_prev = Some(hi - 1);
                    }
                }
                if let Some((key, prev_hi)) = best_non_adj {
                    let cand = key - (hi as i32 - 1);
                    if best_score.is_none_or(|b| cand > b) {
                        best_score = Some(cand);
                        best_prev = Some(prev_hi);
                    }
                }

                if let Some(mut s) = best_score {
                    let orig_hi = h_orig_idx[hi];
                    s += 10;
                    if is_word_boundary(&h_chars, orig_hi) {
                        s += 12;
                    }
                    if q_orig.get(q_orig_idx[qi]) == Some(&h_chars[orig_hi]) {
                        s += 1;
                    }
                    dp[qi][hi] = Some(s);
                    back[qi][hi] = best_prev;
                }
            }
        }

        let (end_hi, best_score) = dp[q_len - 1]
            .iter()
            .enumerate()
            .filter_map(|(hi, opt)| opt.map(|s| (hi, s)))
            .max_by_key(|&(_, s)| s)?;

        let mut positions = vec![0usize; q_len];
        let mut cur_hi = Some(end_hi);
        for qi in (0..q_len).rev() {
            let hi = cur_hi?;
            positions[qi] = h_orig_idx[hi];
            cur_hi = back[qi][hi];
        }
        positions.dedup();

        Some(FuzzyMatch {
            score: best_score,
            positions,
        })
    }
}

pub fn fuzzy_match_positions(haystack: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    UnicodeDpFuzzyMatcher
        .match_text(haystack, query)
        .map(|m| (m.score, m.positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_queries_match_with_zero_score() {
        let matcher: &dyn FuzzyMatcher = &UnicodeDpFuzzyMatcher;
        assert_eq!(
            matcher.match_text("Toggle sidebar", ""),
            Some(FuzzyMatch {
                score: 0,
                positions: Vec::new()
            })
        );
        assert_eq!(
            matcher.match_text("Toggle sidebar", "   \t "),
            Some(FuzzyMatch {
                score: 0,
                positions: Vec::new()
            })
        );
    }

    #[test]
    fn contiguous_and_word_boundary_matches_beat_scattered_matches() {
        let matcher = UnicodeDpFuzzyMatcher;
        let boundary = matcher
            .match_text("Toggle sidebar zoom", "zoom")
            .expect("boundary match");
        assert_eq!(boundary.positions, vec![15, 16, 17, 18]);

        let scattered = matcher
            .match_text("z_o_o_m", "zoom")
            .expect("scattered match");
        assert!(boundary.score > scattered.score);
    }

    #[test]
    fn unicode_and_case_folding_match_cleanly() {
        let matcher = UnicodeDpFuzzyMatcher;
        let m = matcher
            .match_text("Über Menü", "übm")
            .expect("unicode subsequence");
        assert_eq!(m.positions, vec![0, 1, 5]);
        assert!(matcher.match_text("alpha", "alphabet").is_none());
        assert!(matcher.match_text("alpha", "az").is_none());
    }

    #[test]
    fn long_input_fallback_returns_ordered_positions() {
        let long_haystack = format!("{}needle", "x".repeat(600));
        let m = UnicodeDpFuzzyMatcher
            .match_text(&long_haystack, "ndl")
            .expect("fallback match");
        assert_eq!(m.score, 0);
        assert_eq!(m.positions, vec![600, 603, 604]);
    }
}
