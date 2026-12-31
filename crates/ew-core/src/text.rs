//! Text that people or models wrote.

/// Without control characters, and without those that turn the direction of writing around, so that text cannot pose
/// as other text or drive a terminal.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

/// For notifications, which may understand some HTML.
pub fn escaped(text: &str) -> String {
    clean(text)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Text that the user typed, on one line. `None` if nothing is left of it.
pub fn typed(text: &str) -> Option<String> {
    Some(clean(text).trim().to_owned()).filter(|t| !t.is_empty())
}
