//! LocalAgreement-2 over successive hypotheses of the same utterance.
//!
//! Each tick re-decodes the whole utterance window, so a hypothesis is the full text so far.
//! Previously confirmed words stay append-only; new comparisons anchor at the end of `confirmed`
//! and compute the longest common prefix only over the unconfirmed tails.
//! This file has no Tauri dependency, so its tests run with `rustc --test` alone.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorMethod {
    Exact,
    FallbackSearch,
    Failed,
}

impl AnchorMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            AnchorMethod::Exact => "exact",
            AnchorMethod::FallbackSearch => "fallback_search",
            AnchorMethod::Failed => "failed",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Step {
    /// Longest common prefix between the previous unconfirmed tail and this one (normalized words).
    pub lcp_len: usize,
    /// Words newly confirmed by this tick, in order.
    pub new_confirmed: Vec<String>,
    /// Words after the confirmed prefix, still tentative.
    pub tentative: Vec<String>,
    /// Total confirmed words in this utterance after this tick.
    pub committed_count: usize,
    /// Index in `cur` where comparison anchored (end of confirmed prefix).
    pub anchor_offset: usize,
    /// How `anchor_offset` was located for this tick.
    pub anchor_method: AnchorMethod,
}

#[derive(Default)]
pub struct Agreement {
    prev_tail: Vec<String>,
    confirmed: Vec<String>,
}

/// Radius around `confirmed.len()` searched when exact prefix matching fails.
const ANCHOR_SEARCH_RADIUS: usize = 3;

// Compare words ignoring case, punctuation, and apostrophes.
fn norm(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn lcp_len(a: &[String], b: &[String]) -> usize {
    a.iter()
        .zip(b)
        .take_while(|(x, y)| {
            let nx = norm(x);
            !nx.is_empty() && nx == norm(y)
        })
        .count()
}

fn words_match_norm(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| {
                let nx = norm(x);
                !nx.is_empty() && nx == norm(y)
            })
}

// True when two adjacent tokens merge into (or split from) one token via concatenation or common elision.
fn pair_matches_merged(first: &str, second: &str, merged: &str) -> bool {
    let a = norm(first);
    let b = norm(second);
    let m = norm(merged);
    if a.is_empty() || b.is_empty() || m.is_empty() {
        return false;
    }
    if a.len() + b.len() == m.len() && m.starts_with(&a) && m.ends_with(&b) {
        return true;
    }
    match (a.as_str(), b.as_str()) {
        ("i", "am") => m == "im",
        (_, "is") | (_, "has") => m == format!("{a}s"),
        (_, "are") => m == format!("{a}re"),
        (_, "will") => m == format!("{a}ll"),
        (_, "have") => m == format!("{a}ve"),
        (_, "would") | (_, "had") => m == format!("{a}d"),
        ("will", "not") => m == "wont",
        ("can", "not") => m == "cant",
        ("shall", "not") => m == "shant",
        (_, "not") => m == format!("{a}nt"),
        _ => false,
    }
}

fn find_anchor(confirmed: &[String], prev_tail: &[String], cur: &[String]) -> (usize, AnchorMethod) {
    let n = confirmed.len();
    if n == 0 {
        return (0, AnchorMethod::Exact);
    }

    // Primary: exact position and normalized wording across the already-confirmed prefix.
    if cur.len() >= n && confirmed.iter().zip(&cur[..n]).all(|(a, b)| norm(a) == norm(b)) {
        return (n, AnchorMethod::Exact);
    }

    // Fallback: search around `n` for the tail of `confirmed`, closest distance first.
    let min_end = n.saturating_sub(ANCHOR_SEARCH_RADIUS).max(1);
    let max_end = (n + ANCHOR_SEARCH_RADIUS).min(cur.len());
    let mut candidates: Vec<usize> = (min_end..=max_end).collect();
    candidates.sort_by_key(|&end| (end.abs_diff(n), usize::from(end < n)));

    if n >= 2 {
        let conf_pair = &confirmed[n - 2..n];
        for &end in &candidates {
            if end >= 2 && words_match_norm(conf_pair, &cur[end - 2..end]) {
                return (end, AnchorMethod::FallbackSearch);
            }
            if pair_matches_merged(&conf_pair[0], &conf_pair[1], &cur[end - 1]) {
                return (end, AnchorMethod::FallbackSearch);
            }
        }
    }

    let last_conf = &confirmed[n - 1..n];
    for &end in &candidates {
        if end >= 2 && pair_matches_merged(&cur[end - 2], &cur[end - 1], &last_conf[0]) {
            return (end, AnchorMethod::FallbackSearch);
        }
        if words_match_norm(last_conf, &cur[end - 1..end]) {
            return (end, AnchorMethod::FallbackSearch);
        }
    }

    // Secondary fallback: if the final confirmed word itself was dropped or substituted,
    // anchor on the preceding confirmed words (`confirmed[n-3..n-1]` for `n >= 3`, or `confirmed[0..1]` for `n == 2`)
    // within ±ANCHOR_SEARCH_RADIUS of `n - 1`.
    if n >= 2 {
        let target = n - 1;
        let prefix_len = if n >= 3 { 2 } else { 1 };
        let min_p = target.saturating_sub(ANCHOR_SEARCH_RADIUS).max(prefix_len);
        let max_p = (target + ANCHOR_SEARCH_RADIUS).min(cur.len());
        let mut pen_candidates: Vec<usize> = (min_p..=max_p).collect();
        pen_candidates.sort_by_key(|&end| (end.abs_diff(target), usize::from(end < target)));
        let pen_slice = &confirmed[n - 1 - prefix_len..n - 1];
        for &end in &pen_candidates {
            if words_match_norm(pen_slice, &cur[end - prefix_len..end]) {
                // If `cur[end]` already begins the previous tentative tail, `confirmed[n-1]` was
                // dropped; otherwise `cur[end]` is a 1-for-1 revision of `confirmed[n-1]`.
                let dropped = prev_tail
                    .first()
                    .and_then(|w| cur.get(end).map(|cw| norm(w) == norm(cw)))
                    .unwrap_or(false);
                let anchor = if dropped {
                    end
                } else {
                    (end + 1).min(cur.len())
                };
                return (anchor, AnchorMethod::FallbackSearch);
            }
        }
    }

    // When only one word has been confirmed (`n == 1`) and it was revised, recover via a
    // multi-word tentative tail match (`prev_tail.len() >= 2`) anchored around `n = 1`.
    if n == 1 && prev_tail.len() >= 2 {
        let tail_prefix = &prev_tail[..2];
        for &end in &candidates {
            if end + 2 <= cur.len() && words_match_norm(tail_prefix, &cur[end..end + 2]) {
                return (end, AnchorMethod::FallbackSearch);
            }
        }
    }

    (n.min(cur.len()), AnchorMethod::Failed)
}

impl Agreement {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn confirmed_text(&self) -> String {
        self.confirmed.join(" ")
    }

    /// Moves the comparison to a new window that starts after the confirmed words.
    /// The carried tentative words become the previous tail, so the next hypothesis can
    /// confirm them at once instead of spending a tick to learn them again.
    pub fn rebase(&mut self, tentative: Vec<String>) {
        self.confirmed.clear();
        self.prev_tail = tentative;
    }

    /// Feeds the latest full-window hypothesis. `final_flush` confirms everything left.
    pub fn update(&mut self, hypothesis: &str, final_flush: bool) -> Step {
        let cur: Vec<String> = hypothesis.split_whitespace().map(str::to_string).collect();
        let (cur_offset, anchor_method) = find_anchor(&self.confirmed, &self.prev_tail, &cur);

        // Policy 2a on Failed anchor: never revise `confirmed`, hold normal ticks tentative with
        // `lcp_len = 0`, and still flush any trailing slice after `cur_offset` on `final_flush`.
        let tail = &cur[cur_offset..];
        let tail_lcp = if anchor_method == AnchorMethod::Failed {
            0
        } else {
            lcp_len(&self.prev_tail, tail)
        };
        let commit_len = if final_flush { tail.len() } else { tail_lcp };

        let new_confirmed = tail[..commit_len].to_vec();
        self.confirmed.extend(new_confirmed.iter().cloned());

        let tentative = tail[commit_len..].to_vec();
        self.prev_tail = tentative.clone();

        Step {
            lcp_len: tail_lcp,
            new_confirmed,
            tentative,
            committed_count: self.confirmed.len(),
            anchor_offset: cur_offset,
            anchor_method,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_only_the_agreed_prefix() {
        let mut a = Agreement::new();

        let s1 = a.update("hello world", false);
        assert_eq!(s1.lcp_len, 0);
        assert_eq!(s1.anchor_offset, 0);
        assert_eq!(s1.anchor_method, AnchorMethod::Exact);
        assert!(s1.new_confirmed.is_empty());
        assert_eq!(s1.tentative, vec!["hello", "world"]);

        let s2 = a.update("hello world how", false);
        assert_eq!(s2.lcp_len, 2);
        assert_eq!(s2.anchor_offset, 0);
        assert_eq!(s2.anchor_method, AnchorMethod::Exact);
        assert_eq!(s2.new_confirmed, vec!["hello", "world"]);
        assert_eq!(s2.tentative, vec!["how"]);

        // Punctuation and case differences still count as agreement.
        let s3 = a.update("Hello, world! how are", false);
        assert_eq!(s3.lcp_len, 1);
        assert_eq!(s3.anchor_offset, 2);
        assert_eq!(s3.anchor_method, AnchorMethod::Exact);
        assert_eq!(s3.new_confirmed, vec!["how"]);
        assert_eq!(s3.tentative, vec!["are"]);

        let s4 = a.update("hello world how are you", true);
        assert_eq!(s4.new_confirmed, vec!["are", "you"]);
        assert!(s4.tentative.is_empty());
        assert_eq!(s4.committed_count, 5);
        assert_eq!(a.confirmed_text(), "hello world how are you");
    }

    #[test]
    fn disagreeing_words_stay_tentative() {
        let mut a = Agreement::new();
        a.update("the cat sat", false);
        let s = a.update("the bat sat on", false);
        assert_eq!(s.lcp_len, 1);
        assert_eq!(s.new_confirmed, vec!["the"]);
        assert_eq!(s.tentative, vec!["bat", "sat", "on"]);
    }

    #[test]
    fn confirmed_words_are_never_revised() {
        let mut a = Agreement::new();
        a.update("one two", false);
        a.update("one two three", false);
        assert_eq!(a.confirmed_text(), "one two");

        // The runner now disagrees with the confirmed words. They must not change.
        let s = a.update("won too three four", false);
        assert_eq!(s.lcp_len, 0);
        assert_eq!(s.anchor_method, AnchorMethod::Failed);
        assert!(s.new_confirmed.is_empty());
        assert_eq!(s.tentative, vec!["three", "four"]);
        assert_eq!(a.confirmed_text(), "one two");
    }

    #[test]
    fn early_word_revision_does_not_freeze_tail_confirmation() {
        let mut a = Agreement::new();
        a.update("one two", false);
        a.update("one two three four", false);
        assert_eq!(a.confirmed_text(), "one two");

        let s = a.update("won two three four five", false);
        assert_eq!(s.anchor_offset, 2);
        assert_eq!(s.anchor_method, AnchorMethod::FallbackSearch);
        assert_eq!(s.lcp_len, 2);
        assert_eq!(s.new_confirmed, vec!["three", "four"]);
        assert_eq!(s.tentative, vec!["five"]);
        assert_eq!(a.confirmed_text(), "one two three four");
    }

    #[test]
    fn token_merge_and_split_in_committed_prefix_still_confirms_tail() {
        let mut a = Agreement::new();
        a.update("I am", false);
        a.update("I am going home now", false);
        assert_eq!(a.confirmed_text(), "I am");

        let s = a.update("I'm going home now today", false);
        assert_eq!(s.anchor_offset, 1);
        assert_eq!(s.anchor_method, AnchorMethod::FallbackSearch);
        assert_eq!(s.lcp_len, 3);
        assert_eq!(s.new_confirmed, vec!["going", "home", "now"]);
        assert_eq!(s.tentative, vec!["today"]);
        assert_eq!(a.confirmed_text(), "I am going home now");

        // Also check the reverse split direction (single confirmed token splits into two).
        let mut b = Agreement::new();
        b.update("I'm", false);
        b.update("I'm going home now", false);
        assert_eq!(b.confirmed_text(), "I'm");

        let sb = b.update("I am going home now today", false);
        assert_eq!(sb.anchor_offset, 2);
        assert_eq!(sb.anchor_method, AnchorMethod::FallbackSearch);
        assert_eq!(sb.new_confirmed, vec!["going", "home", "now"]);
        assert_eq!(sb.tentative, vec!["today"]);
        assert_eq!(b.confirmed_text(), "I'm going home now");
    }

    #[test]
    fn failed_fallback_search_holds_tentative_and_preserves_confirmed() {
        let mut a = Agreement::new();
        a.update("alpha beta gamma delta", false);
        a.update("alpha beta gamma delta epsilon zeta", false);
        assert_eq!(a.confirmed_text(), "alpha beta gamma delta");

        // All confirmed tail words vanished from the hypothesis: hold tentative without corrupting confirmed.
        let s_fail = a.update("totally unrelated wording here epsilon zeta", false);
        assert_eq!(s_fail.anchor_method, AnchorMethod::Failed);
        assert_eq!(s_fail.lcp_len, 0);
        assert!(s_fail.new_confirmed.is_empty());
        assert_eq!(s_fail.tentative, vec!["epsilon", "zeta"]);
        assert_eq!(a.confirmed_text(), "alpha beta gamma delta");

        // Once the next hypothesis aligns again, tail confirmation resumes cleanly.
        let s_recover = a.update("alpha beta gamma delta epsilon zeta today", false);
        assert_eq!(s_recover.anchor_method, AnchorMethod::Exact);
        assert_eq!(s_recover.new_confirmed, vec!["epsilon", "zeta"]);
        assert_eq!(s_recover.tentative, vec!["today"]);
        assert_eq!(a.confirmed_text(), "alpha beta gamma delta epsilon zeta");
    }

    #[test]
    fn boundary_confirmed_word_drop_still_recovers_and_confirms_tail() {
        let mut a = Agreement::new();
        a.update("so you said the", false);
        a.update("so you said the simply it's", false);
        assert_eq!(a.confirmed_text(), "so you said the");

        // Final confirmed word "the" is dropped in the next hypothesis while "simply" stays tentative.
        let s3 = a.update("so you said simply it is while", false);
        assert_eq!(s3.anchor_method, AnchorMethod::FallbackSearch);
        assert_eq!(s3.anchor_offset, 3);
        assert_eq!(s3.new_confirmed, vec!["simply"]);
        assert_eq!(s3.tentative, vec!["it", "is", "while"]);

        let s4 = a.update("so you said simply it is while you talk", false);
        assert_eq!(s4.anchor_method, AnchorMethod::FallbackSearch);
        assert_eq!(s4.new_confirmed, vec!["it", "is", "while"]);
        assert_eq!(s4.tentative, vec!["you", "talk"]);
    }

    #[test]
    fn early_one_word_revision_recovers_via_prev_tail() {
        let mut a = Agreement::new();
        a.update("won", false);
        a.update("won two three", false);
        assert_eq!(a.confirmed_text(), "won");

        // The single confirmed word is revised ("won" -> "one"), while the tentative tail aligns.
        let s3 = a.update("one two three four", false);
        assert_eq!(s3.lcp_len, 2);
        assert_eq!(s3.new_confirmed, vec!["two", "three"]);
        assert_eq!(s3.tentative, vec!["four"]);
    }

    #[test]
    fn rebase_confirms_carried_tentative_words_on_the_next_hypothesis() {
        let mut a = Agreement::new();
        a.update("one two", false);
        let s = a.update("one two three four", false);
        assert_eq!(s.new_confirmed, vec!["one", "two"]);
        assert_eq!(s.tentative, vec!["three", "four"]);

        a.rebase(s.tentative.clone());
        assert_eq!(a.confirmed_text(), "");

        let next = a.update("three four five", false);
        assert_eq!(next.new_confirmed, vec!["three", "four"]);
        assert_eq!(next.tentative, vec!["five"]);
    }

    #[test]
    fn lcp_len_ignores_empty_normalized_tokens() {
        let a = vec!["...".to_string(), "alpha".to_string()];
        let b = vec!["!!!".to_string(), "beta".to_string()];
        assert_eq!(lcp_len(&a, &b), 0);
    }
}
