//! LocalAgreement-2 over successive hypotheses of the same utterance.
//!
//! Each tick re-decodes the whole utterance window, so a hypothesis is the full text so far.
//! A word is confirmed once two consecutive hypotheses agree on it (the longest common prefix).
//! Confirmed words are never revised. Everything after the agreed prefix stays tentative.
//! This file has no Tauri dependency, so its tests run with `rustc --test` alone.

#[derive(Debug, PartialEq)]
pub struct Step {
    /// Longest common prefix between the previous hypothesis and this one (normalized words).
    pub lcp_len: usize,
    /// Words newly confirmed by this tick, in order.
    pub new_confirmed: Vec<String>,
    /// Words after the confirmed prefix, still tentative.
    pub tentative: Vec<String>,
    /// Total confirmed words in this utterance after this tick.
    pub committed_count: usize,
}

#[derive(Default)]
pub struct Agreement {
    prev: Vec<String>,
    confirmed: Vec<String>,
}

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
        .take_while(|(x, y)| norm(x) == norm(y))
        .count()
}

impl Agreement {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn confirmed_text(&self) -> String {
        self.confirmed.join(" ")
    }

    /// Feeds the latest full-window hypothesis. `final_flush` confirms everything left.
    pub fn update(&mut self, hypothesis: &str, final_flush: bool) -> Step {
        let cur: Vec<String> = hypothesis.split_whitespace().map(str::to_string).collect();
        let lcp = lcp_len(&self.prev, &cur);
        let end = if final_flush { cur.len() } else { lcp };

        // Words before `start` are already confirmed. Only the agreed range after them is new.
        let start = self.confirmed.len();
        let new_confirmed: Vec<String> = if end > start {
            cur[start..end].to_vec()
        } else {
            Vec::new()
        };
        self.confirmed.extend(new_confirmed.iter().cloned());

        let from = self.confirmed.len().min(cur.len());
        let tentative = cur[from..].to_vec();
        self.prev = cur;

        Step {
            lcp_len: lcp,
            new_confirmed,
            tentative,
            committed_count: self.confirmed.len(),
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
        assert!(s1.new_confirmed.is_empty());
        assert_eq!(s1.tentative, vec!["hello", "world"]);

        let s2 = a.update("hello world how", false);
        assert_eq!(s2.lcp_len, 2);
        assert_eq!(s2.new_confirmed, vec!["hello", "world"]);
        assert_eq!(s2.tentative, vec!["how"]);

        // Punctuation and case differences still count as agreement.
        let s3 = a.update("Hello, world! how are", false);
        assert_eq!(s3.lcp_len, 3);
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
        assert!(s.new_confirmed.is_empty());
        assert_eq!(s.tentative, vec!["three", "four"]);
        assert_eq!(a.confirmed_text(), "one two");
    }
}
