//! Whether something was really said: a quote must be found word by word in the segment it is taken from.

use crate::roman;

/// Words in lower case with single spaces, without punctuation. Vowel signs belong to their words.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for c in roman::normal(text).chars() {
        if c.is_alphanumeric() || roman::has_devanagari(c.encode_utf8(&mut [0; 4])) {
            out.extend(c.to_lowercase());
        } else if !matches!(c, '\u{200c}' | '\u{200d}') && !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_owned()
}

/// Whether the words of the quote are in the text, one after the other and nothing between them. A quote too short
/// to show anything counts only if it is all that was said.
pub fn is_in(quote: &str, text: &str) -> bool {
    const WORDS: usize = 2;
    const LETTERS: usize = 8;
    let (quote, text) = (plain(quote), plain(text));
    if quote.is_empty() {
        return false;
    }
    let long = quote.split(' ').count() >= WORDS && quote.chars().count() >= LETTERS;
    quote == text || long && format!(" {text} ").contains(&format!(" {quote} "))
}

/// Whether two short texts say the same thing in about the same words, in any spelling: twice the shared words over
/// all words is at least `share`.
pub fn alike(a: &str, b: &str, share: f64) -> bool {
    let words = |text: &str| {
        let mut all: Vec<String> = plain(text)
            .split(' ')
            .map(roman::key)
            .filter(|w| !w.is_empty())
            .collect();
        all.sort();
        all.dedup();
        all
    };
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return a == b;
    }
    let both = a.iter().filter(|w| b.contains(w)).count();
    2.0 * both as f64 / (a.len() + b.len()) as f64 >= share
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_words_that_were_said_in_this_order_are_a_quote() {
        let said = "Haan, मैं Friday तक report भेज दूँगी, don't worry.";
        for good in [
            "मैं friday तक report",
            "Report भेज दूँगी",
            "भेज दूँगी, don't worry",
            said,
        ] {
            assert!(is_in(good, said), "{good}");
        }
        for bad in [
            "",
            "...",
            "report",
            "मैं report",
            "I will send the report",
            "riday तक report",
            "मैं Friday ... भेज दूँगी",
            "भेज दूँगी don't worry about it",
        ] {
            assert!(!is_in(bad, said), "{bad}");
        }
        assert!(is_in("OK.", "ok"));
        assert!(!is_in("ok ok", "ok ok then"));
        // The same letter in its two encodings.
        assert!(is_in("ज़रूर कर दूंगा", "हाँ \u{91c}\u{93c}रूर कर दूंगा"));
    }

    #[test]
    fn the_same_item_in_other_words() {
        assert!(alike(
            "Send the budget to Asha",
            "send budget to Asha.",
            0.6
        ));
        assert!(alike("report भेजना है", "Report bhejna hai", 0.6));
        assert!(!alike("Send the budget to Asha", "Book the venue", 0.6));
    }
}
