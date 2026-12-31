//! Hindi in Latin letters, the way people type it, and a key under which different spellings of a word meet.

use unicode_normalization::UnicodeNormalization;

/// Text in the one form that is stored and searched. The same Hindi letter can be written in two ways.
pub fn normal(text: &str) -> String {
    text.nfc().collect()
}

/// The speech model ends an English sentence with the Hindi full stop now and then. A sentence that has Latin letters
/// and no Devanagari ones gets "." instead.
pub fn latin_stops(text: &str) -> String {
    let (mut latin, mut hindi) = (false, false);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let ends = match c {
            // Not "."; "Mr." and "e.g." end nothing, and a wrong guess would take a Hindi sentence's stop.
            '।' | '?' | '!' | '\n' | '॥' => true,
            _ => false,
        };
        out.push(if c == '।' && latin && !hindi {
            '.'
        } else {
            c
        });
        if ends {
            (latin, hindi) = (false, false);
        } else {
            latin |= c.is_alphabetic() && c < '\u{250}';
            hindi |= is_hindi_letter(c);
        }
    }
    out
}

const INHERENT: &str = "a";

/// One written syllable part: consonants without a vowel between them, then a vowel.
#[derive(Default)]
struct Unit {
    consonants: Vec<&'static str>,
    /// `None`: the vowel was cancelled in writing.
    vowel: Option<&'static str>,
    /// The vowel is the unwritten "a", which speech often drops.
    inherent: bool,
    /// Nasal or breath sound after the vowel.
    tail: &'static str,
}

fn consonant(c: char) -> Option<&'static str> {
    Some(match c {
        'क' => "k",
        'ख' => "kh",
        'ग' => "g",
        'घ' => "gh",
        'ङ' | 'ञ' | 'ण' | 'न' | 'ऩ' => "n",
        'च' => "ch",
        'छ' => "chh",
        'ज' => "j",
        'झ' => "jh",
        'ट' | 'त' => "t",
        'ठ' | 'थ' => "th",
        'ड' | 'द' => "d",
        'ढ' | 'ध' => "dh",
        'प' => "p",
        'फ' => "ph",
        'ब' => "b",
        'भ' => "bh",
        'म' => "m",
        'य' => "y",
        'र' | 'ऱ' => "r",
        'ल' | 'ळ' | 'ऴ' => "l",
        'व' => "v",
        'श' | 'ष' => "sh",
        'स' => "s",
        'ह' => "h",
        _ => return None,
    })
}

/// The letter with a dot below, given the letter without it.
fn dotted(plain: &'static str, c: char) -> &'static str {
    match c {
        'क' => "q",
        'ज' => "z",
        'फ' => "f",
        _ => plain,
    }
}

/// Independent vowels and vowel signs, in the middle and at the end of a word.
fn vowel(c: char) -> Option<(&'static str, &'static str)> {
    Some(match c {
        'अ' => ("a", "a"),
        'आ' | 'ा' => ("aa", "a"),
        'इ' | 'ि' => ("i", "i"),
        'ई' | 'ी' => ("ee", "i"),
        'उ' | 'ु' => ("u", "u"),
        'ऊ' | 'ू' => ("oo", "u"),
        'ऋ' | 'ृ' => ("ri", "ri"),
        'ए' | 'े' | 'ऍ' | 'ॅ' | 'ऎ' | 'ॆ' => ("e", "e"),
        'ऐ' | 'ै' => ("ai", "ai"),
        'ओ' | 'ो' | 'ऑ' | 'ॉ' | 'ऒ' | 'ॊ' => ("o", "o"),
        'औ' | 'ौ' => ("au", "au"),
        _ => return None,
    })
}

fn is_hindi_letter(c: char) -> bool {
    matches!(c, '\u{900}'..='\u{963}' | '\u{971}'..='\u{97f}')
}

/// Whether a text has any Devanagari letter.
pub fn has_devanagari(text: &str) -> bool {
    text.chars().any(is_hindi_letter)
}

fn word(letters: &[char]) -> String {
    // Words whose usual spelling does not follow from the letters.
    let whole: String = letters.iter().collect();
    match whole.as_str() {
        "में" => return "mein".into(),
        "यह" => return "yeh".into(),
        "वह" => return "woh".into(),
        "वो" => return "wo".into(),
        _ => {}
    }
    let mut units: Vec<Unit> = Vec::new();
    // Whether the last unit still waits for its vowel.
    let mut open = false;
    let mut previous = ' ';
    for (i, &c) in letters.iter().enumerate() {
        let last = letters[i + 1..].iter().all(|c| matches!(c, 'ः'));
        if let Some(k) = consonant(c) {
            if open && previous == '\u{94d}' {
                units.last_mut().expect("open").consonants.push(k);
            } else {
                units.push(Unit {
                    consonants: vec![k],
                    vowel: Some(INHERENT),
                    inherent: true,
                    tail: "",
                });
            }
            open = true;
        } else if let Some((middle, end)) = vowel(c) {
            let v = if last { end } else { middle };
            // नहीं is written "nahin", not "naheen".
            let nasal = matches!(letters[i + 1..], ['ं' | 'ँ']);
            let v = if nasal && v == "ee" { "i" } else { v };
            let sign = !('अ'..='औ').contains(&c);
            match units.last_mut() {
                Some(u) if sign && open => {
                    u.vowel = Some(v);
                    u.inherent = false;
                }
                _ => units.push(Unit {
                    vowel: Some(v),
                    ..Unit::default()
                }),
            }
            open = false;
        } else if let Some(u) = units.last_mut() {
            match c {
                '\u{93c}' => {
                    if let Some(k) = u.consonants.last_mut() {
                        *k = dotted(k, previous);
                    }
                }
                '\u{94d}' => {
                    u.vowel = None;
                    u.inherent = false;
                    // A following consonant joins this one and brings the vowel back.
                    open = true;
                }
                'ं' => {
                    let lips = letters
                        .get(i + 1)
                        .is_some_and(|c| matches!(c, 'प' | 'फ' | 'ब' | 'भ' | 'म'));
                    u.tail = if lips { "m" } else { "n" };
                    open = false;
                }
                'ँ' => {
                    u.tail = "n";
                    open = false;
                }
                'ः' => u.tail = "h",
                _ => {}
            }
        }
        // A joined consonant takes over the unwritten vowel.
        if previous == '\u{94d}'
            && consonant(c).is_some()
            && let Some(u) = units.last_mut()
        {
            u.vowel = Some(INHERENT);
            u.inherent = true;
        }
        previous = c;
    }
    drop_unspoken(&mut units);
    let mut out = String::new();
    for u in &units {
        match u.consonants[..] {
            ["j", "n"] => out.push_str("gy"),
            ["k", "sh"] => out.push_str("ksh"),
            _ => u.consonants.iter().for_each(|k| out.push_str(k)),
        }
        out.push_str(u.vowel.unwrap_or(""));
        out.push_str(u.tail);
    }
    out
}

/// Remove each unwritten "a" that is not spoken: at the end of a word, and between two syllables with a vowel.
fn drop_unspoken(units: &mut [Unit]) {
    let count = units.len();
    let droppable = |u: &Unit| u.inherent && u.tail.is_empty();
    if count > 1 && droppable(&units[count - 1]) {
        let k = &units[count - 1].consonants;
        // "mitra" and "yogya" keep it, because the ending cannot be spoken without.
        let hard = k.len() > 1 && matches!(k.last(), Some(&("r" | "y" | "v" | "l" | "n" | "m")));
        if !hard {
            units[count - 1].vowel = None;
        }
    }
    for i in (1..count.saturating_sub(1)).rev() {
        if droppable(&units[i])
            && units[i].consonants.len() == 1
            && units[i - 1].vowel.is_some()
            && units[i - 1].tail.is_empty()
            && units[i + 1].vowel.is_some()
            && units[i + 1].consonants.len() == 1
        {
            units[i].vowel = None;
        }
    }
}

/// The text with its Devanagari in Latin letters. Everything else stays as it is.
pub fn roman(text: &str) -> String {
    let mut out = String::new();
    // Letters with a dot below as letter and dot, which is what `word` expects.
    let chars: Vec<char> = text.nfd().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_hindi_letter(c) {
            let end = chars[i..]
                .iter()
                .position(|&c| !is_hindi_letter(c) && !matches!(c, '\u{200c}' | '\u{200d}'))
                .map_or(chars.len(), |n| i + n);
            let letters: Vec<char> = chars[i..end]
                .iter()
                .copied()
                .filter(|&c| is_hindi_letter(c))
                .collect();
            out.push_str(&word(&letters));
            i = end;
            continue;
        }
        match c {
            '।' | '॥' => out.push('.'),
            '०'..='९' => out.push(char::from(b'0' + (c as u32 - '०' as u32) as u8)),
            _ => out.push(c),
        }
        i += 1;
    }
    out.nfc().collect()
}

/// The key of one word, or nothing if it has no letters or digits.
fn key_of_word(word: &str) -> String {
    let mut w: String = word
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    for (from, to) in [
        ("chh", "ch"),
        ("ph", "f"),
        ("aa", "a"),
        ("ee", "i"),
        ("ii", "i"),
        ("oo", "u"),
        ("uu", "u"),
        ("ai", "e"),
        ("ei", "e"),
        ("au", "o"),
        ("ou", "o"),
        ("w", "v"),
        ("z", "j"),
        ("q", "k"),
        ("ck", "k"),
    ] {
        w = w.replace(from, to);
    }
    let mut out = String::new();
    for c in w.chars() {
        if !out.ends_with(c) || c.is_ascii_digit() {
            out.push(c);
        }
    }
    for (long, short) in [("eh", "e"), ("oh", "o")] {
        if out.len() == 3 && out.ends_with(long) {
            out = out.replace(long, short);
        }
    }
    // The nasal sound at the end of a word is often left out: "nahi" and "nahin".
    if out.len() >= 4
        && out.ends_with('n')
        && out[..out.len() - 1].ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        out.pop();
    }
    out
}

/// The keys of all words, in order. "मीटिंग", "meeting" and "miting" have the same one.
pub fn key(text: &str) -> String {
    roman(text)
        .split_whitespace()
        .map(key_of_word)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_latin_sentence_loses_the_hindi_full_stop() {
        for (text, expected) in [
            ("We ship on Friday।", "We ship on Friday."),
            ("Fine। कल मिलेंगे। See you।", "Fine. कल मिलेंगे। See you."),
            ("Version 2.0 is out। Good.", "Version 2.0 is out. Good."),
            ("haan theek hai।", "haan theek hai."),
            ("कल का deployment है।", "कल का deployment है।"),
            (
                "हमने version 2.0 release किया।",
                "हमने version 2.0 release किया।",
            ),
            ("१२। ॥", "१२। ॥"),
            ("हम कल मिलेंगे Mr. Sharma।", "हम कल मिलेंगे Mr. Sharma।"),
            ("ये हो गया, e.g. login page।", "ये हो गया, e.g. login page।"),
        ] {
            assert_eq!(latin_stops(text), expected, "{text}");
        }
    }

    #[test]
    fn hindi_is_written_as_people_type_it() {
        for (hindi, latin) in [
            ("नमस्ते", "namaste"),
            ("केवल", "keval"),
            ("लड़का", "ladka"),
            ("करना", "karna"),
            ("समझना", "samajhna"),
            ("महीना", "maheena"),
            ("नमकीन", "namkeen"),
            ("मित्र", "mitra"),
            ("शब्द", "shabd"),
            ("राम", "raam"),
            ("न", "na"),
            ("नहीं", "nahin"),
            ("हाँ", "haan"),
            ("मैं", "main"),
            ("में", "mein"),
            ("हूँ", "hoon"),
            ("क्या", "kya"),
            ("ज़रूर", "zaroor"),
            ("फ़ोन", "fon"),
            ("ज्ञान", "gyaan"),
            ("क्षमा", "kshama"),
            ("मुंबई", "mumbai"),
            ("कंपनी", "kampani"),
            ("आइए", "aaie"),
            ("अमेरिका", "amerika"),
        ] {
            assert_eq!(roman(hindi), latin, "{hindi}");
        }
        assert_eq!(
            roman("कल का deployment १२ बजे है।"),
            "kal ka deployment 12 baje hai."
        );
        assert_eq!(
            roman("plain English, untouched."),
            "plain English, untouched."
        );
        // Both ways to write a dotted letter give the same.
        assert_eq!(roman("\u{95b}रूर"), roman("ज\u{93c}रूर"));
    }

    #[test]
    fn odd_input_does_not_panic() {
        for text in ["्", "ा", "़", "ंं", "क्", "्क", "ँ", "क़़", "अ्", "ॐ", "", "\u{200d}"]
        {
            let _ = (roman(text), key(text));
        }
    }

    #[test]
    fn spellings_of_a_word_share_a_key() {
        for group in [
            &["नहीं", "nahi", "nahin", "nahee", "Nahi!"][..],
            &["मीटिंग", "meeting", "miting"],
            &["ज़रूर", "जरूर", "zaroor", "jarur"],
            &["वह", "woh", "wo", "वो"],
            &["हिन्दी", "हिंदी", "hindi", "Hindee"],
            &["ठीक", "theek", "thik"],
            &["फ़ोन", "फोन", "fon"],
        ] {
            for w in group {
                assert_eq!(key(w), key(group[0]), "{w}");
            }
        }
        assert_ne!(key("kal"), key("kaam"));
        assert_ne!(key("100"), key("1000"));
        assert_eq!(key("- … !"), "");
    }
}
