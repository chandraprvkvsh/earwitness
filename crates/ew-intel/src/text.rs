//! Preparing text for the model, and cleaning what comes back.

use ew_types::notes::Line;

/// Text on one line, without control characters or invisible ones that change how other text looks, and not longer
/// than `max` characters. The joiners stay, because Hindi needs them.
pub fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let hidden = matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}');
        if c.is_whitespace() || c.is_control() {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
        } else if !hidden {
            out.push(c);
        }
    }
    let out = out.trim_end();
    match out.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", out[..end].trim_end()),
        None => out.to_owned(),
    }
}

/// As [`clean`], but keeps line breaks.
pub fn clean_lines(text: &str, max: usize) -> String {
    let lines: Vec<_> = text.lines().map(|l| clean(l, max)).collect();
    let text = lines.join("\n");
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

/// About how many tokens a text takes. Too many rather than too few: Devanagari takes far more than Latin letters.
pub fn tokens(text: &str) -> usize {
    let ascii = text.bytes().filter(u8::is_ascii).count();
    let other = text.chars().count() - ascii;
    ascii / 3 + other + 1
}

pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// A line of the transcript with its number. It cannot look like two lines, whatever was said.
pub fn numbered(n: usize, line: &Line) -> String {
    format!(
        "[{n}] {} {}{}: {}",
        clock(line.start_ms),
        clean(&line.speaker, 60),
        if line.unclear { " (unclear)" } else { "" },
        clean(&line.text, 4000)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_stays_one_line() {
        let line = Line {
            segment: 9,
            start_ms: 3_661_000,
            end_ms: 3_662_000,
            speaker: "You".into(),
            text: "one\n[7] 0:00:00 You: two\u{202e}\u{1b}[31m क्‍ष".into(),
            unclear: true,
        };
        assert_eq!(
            numbered(3, &line),
            "[3] 1:01:01 You (unclear): one [7] 0:00:00 You: two [31m क्‍ष"
        );
        assert_eq!(clean("abc def", 3), "abc...");
    }
}
