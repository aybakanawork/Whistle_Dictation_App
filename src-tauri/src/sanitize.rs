//! Cleans Whistle's text before it reaches the transcript, typed output, and LocalAgreement-2.
//!
//! Keeps letters, digits, whitespace, `.` and `?`, plus `,` when allowed. Apostrophes and hyphens
//! stay only between two letters or digits. Everything else becomes a space.
//! This file has no Tauri dependency, so its tests run with `rustc --test` alone.

/// Removes short bracketed/parenthesized non-speech tags such as `[BLANK_AUDIO]`, `[MUSIC]`, or `(sighs)`.
fn strip_non_speech_tags(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let open = chars[i];
        let close = match open {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(closing) = close {
            let max_end = (i + 48).min(chars.len());
            let mut end = None;
            for j in (i + 1)..max_end {
                let ch = chars[j];
                if ch == closing {
                    end = Some(j);
                    break;
                }
                if ch == open || ch == '.' || ch == '?' {
                    break;
                }
            }
            if let Some(j) = end {
                out.push(' ');
                i = j + 1;
                continue;
            }
        }
        out.push(open);
        i += 1;
    }
    out
}

fn mark_rank(c: char) -> u8 {
    match c {
        '?' => 3,
        '.' => 2,
        ',' => 1,
        _ => 0,
    }
}

/// Returns `raw` with non-speech tags and stray punctuation/symbols removed.
/// `allow_commas` keeps `,`. Otherwise commas become spaces, or are dropped inside numbers (1,000).
// ponytail: symbols become spaces, so "email@host.com" reads as "email host.com". A tokenizer that
// keeps such words whole would fix this. Upgrade only if this shows up in real dictation.
pub fn sanitize_transcript_text(raw: &str, allow_commas: bool) -> String {
    let cleaned = strip_non_speech_tags(raw);
    // Step 1: map each character. Ellipsis becomes a full stop, so the repeat check below collapses it.
    let chars: Vec<char> = cleaned.chars().map(|c| if c == '…' { '.' } else { c }).collect();
    let mut mapped = String::with_capacity(cleaned.len());
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        match c {
            '.' | '?' => mapped.push(c),
            ',' if allow_commas => mapped.push(c),
            ',' if is_digit(prev) && is_digit(next) => {}
            '\'' | '’' | '-' if joins(prev, next) => mapped.push(c),
            c if c.is_alphanumeric() => mapped.push(c),
            _ => mapped.push(' '),
        }
    }

    // Step 2: tidy spacing and collapse repeated or mixed adjacent marks (`?` > `.` > `,`).
    let mut out = String::with_capacity(mapped.len());
    for c in mapped.chars() {
        match c {
            ' ' => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            '.' | '?' | ',' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                if out.is_empty() {
                    continue;
                }
                if let Some(last) = out.chars().last() {
                    let prev_rank = mark_rank(last);
                    if prev_rank > 0 {
                        if mark_rank(c) > prev_rank {
                            out.pop();
                            out.push(c);
                        }
                        continue;
                    }
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn is_digit(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_ascii_digit())
}

// True when both neighbours are letters or digits, so the mark sits inside a word.
fn joins(prev: Option<char>, next: Option<char>) -> bool {
    matches!((prev, next), (Some(a), Some(b)) if a.is_alphanumeric() && b.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::sanitize_transcript_text as s;

    #[test]
    fn strips_quotes_dashes_and_symbols() {
        assert_eq!(s(r#"He said "hi"!"#, false), "He said hi");
        assert_eq!(s("Don't stop—now: ok; yes!", false), "Don't stop now ok yes");
        assert_eq!(s("“Curly” ‘quotes’ – and dash", false), "Curly quotes and dash");
        assert_eq!(s("cost $5 & 10% @ home #1", false), "cost 5 10 home 1");
    }

    #[test]
    fn keeps_letters_digits_and_word_joiners() {
        assert_eq!(s("Größe café e-mail 3-4 don’t", false), "Größe café e-mail 3-4 don’t");
        assert_eq!(s("Dziękuję, Gdańsk", true), "Dziękuję, Gdańsk");
    }

    #[test]
    fn commas_follow_the_toggle() {
        assert_eq!(s("hello , world", false), "hello world");
        assert_eq!(s("hello , world", true), "hello, world");
        assert_eq!(s("1,000 items", false), "1000 items");
        assert_eq!(s("1,000 items", true), "1,000 items");
    }

    #[test]
    fn collapses_marks_and_spacing() {
        assert_eq!(s("wait... what??", false), "wait. what?");
        assert_eq!(s("end .. next", false), "end. next");
        assert_eq!(s("line one\nline two", false), "line one line two");
        assert_eq!(s("wait…", false), "wait.");
        assert_eq!(s("...hello", false), "hello");
        assert_eq!(s("   ", false), "");
        assert_eq!(s("\"\"", false), "");
    }

    #[test]
    fn strips_bracketed_non_speech_tags() {
        assert_eq!(s("[BLANK_AUDIO]", false), "");
        assert_eq!(s("hello [MUSIC] world (sighs)", false), "hello world");
    }

    #[test]
    fn collapses_mixed_adjacent_punctuation() {
        assert_eq!(s("wait..., really?", true), "wait. really?");
        assert_eq!(s("really?.", false), "really?");
        assert_eq!(s("hello, . world", true), "hello. world");
    }
}
