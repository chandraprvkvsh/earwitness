//! Makes an error text safe to keep in the activity log: no keys or tokens, no quoted text that could be something
//! that was said, no home directory, and not too long.

const HIDDEN: &str = "[hidden]";
const LONGEST: usize = 600;
/// A run of letters and digits this long is more likely a key than a word.
const SECRET_RUN: usize = 24;

/// How keys of well-known services begin.
const KEY_STARTS: [&str; 10] = [
    "gsk_",
    "sk-",
    "sk_",
    "ghp_",
    "github_pat_",
    "hf_",
    "xoxb-",
    "AKIA",
    "AIza",
    "eyJ",
];

pub fn redact(text: &str) -> String {
    clean(text, std::env::var("HOME").ok().as_deref())
}

fn clean(text: &str, home: Option<&str>) -> String {
    let text = match home.filter(|h| h.len() > 1) {
        Some(home) => text.replace(home, "~"),
        None => text.to_owned(),
    };
    let text = without_quotes(&text);
    let mut out = String::new();
    // The word after "Bearer" or "key:" is the secret.
    let mut next_is_secret = false;
    // As in "api_key = value", with spaces around the sign.
    let mut named = false;
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        let space = &piece[word.len()..];
        if word.is_empty() {
            out.push_str(space);
            continue;
        }
        let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
        let lower = bare.to_ascii_lowercase();
        let sign = named && (word == "=" || word == ":");
        let labels =
            sign || lower == "bearer" || (word.ends_with([':', '=']) && names_secret(&lower));
        if named && word.len() > 1 && word.starts_with(['=', ':']) {
            out.push_str(&word[..1]);
            out.push_str(HIDDEN);
        } else if next_is_secret && !labels {
            out.push_str(HIDDEN);
        } else if let Some(at) = word.find(['=', ':'])
            && at + 1 < word.len()
            && names_secret(&word[..at].to_ascii_lowercase())
        {
            out.push_str(&word[..=at]);
            out.push_str(HIDDEN);
        } else if KEY_STARTS
            .iter()
            .any(|start| bare.starts_with(start) && bare.len() >= start.len() + 8)
            || bare
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(looks_random)
        {
            out.push_str(HIDDEN);
        } else {
            out.push_str(&without_url_secrets(word));
        }
        next_is_secret = labels;
        named = names_secret(&lower);
        out.push_str(space);
    }
    let out: String = out
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    match out.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}...", &out[..end]),
        None => out.trim().to_owned(),
    }
}

fn names_secret(name: &str) -> bool {
    ["key", "token", "secret", "password", "authorization"]
        .iter()
        .any(|s| name.contains(s))
}

fn looks_random(run: &str) -> bool {
    run.len() >= SECRET_RUN
        && run.bytes().any(|b| b.is_ascii_digit())
        && run.bytes().any(|b| b.is_ascii_alphabetic())
}

/// Advice of ours, which must stay readable.
const COMMANDS: [&str; 3] = ["record recover", "record stop", "models pull"];

/// Errors of parsers quote what they could not read, which can be words of a meeting. Hides what stands between
/// quotes of any kind if it is more than one word, also if the closing quote is missing.
fn without_quotes(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    let mut before = None;
    loop {
        // An apostrophe inside or at the end of a word opens nothing.
        let opens = |(i, c): (usize, char)| {
            c == '"'
                || (matches!(c, '\'' | '`')
                    && rest[..i]
                        .chars()
                        .next_back()
                        .or(before)
                        .is_none_or(|p| p.is_whitespace() || "([{:=,".contains(p)))
        };
        let Some((at, quote)) = rest.char_indices().find(|&p| opens(p)) else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..=at]);
        let inside = &rest[at + 1..];
        let closes = |&(i, c): &(usize, char)| {
            c == quote
                && (quote != '\'' || !inside[i + 1..].starts_with(|n: char| n.is_alphanumeric()))
        };
        let end = inside.char_indices().find(closes).map(|(i, _)| i);
        let quoted = &inside[..end.unwrap_or(inside.len())];
        if quoted.trim().contains(char::is_whitespace) && !COMMANDS.contains(&quoted) {
            out.push_str(HIDDEN);
        } else {
            out.push_str(quoted);
        }
        let Some(end) = end else { return out };
        out.push(quote);
        before = Some(quote);
        rest = &inside[end + 1..];
    }
}

/// A password or a query in a web address.
fn without_url_secrets(word: &str) -> String {
    let Some((scheme, rest)) = word.split_once("://") else {
        return word.to_owned();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_and_quoted_words_are_hidden() {
        for (from, secret) in [
            ("Authorization: Bearer abc123def", "abc123def"),
            ("bad key sk-proj-Ab12Cd34Ef56", "Ab12Cd34"),
            ("LOCAL_LLM_API_KEY=hunter2", "hunter2"),
            ("token: hunter2 refused", "hunter2"),
            ("got a8F3kLm29QzX7pRt4VbN6yHd refused", "a8F3kLm29"),
            ("GET http://me:hunter2@host/v1?x=1 failed", "hunter2"), // scan:allow
            (
                "invalid type: string \"we will cut the budget\", expected u64",
                "budget",
            ),
            ("unfinished \"we will cut the budget", "budget"),
            ("api_key = hunter2 refused", "hunter2"),
            ("api_key =hunter2 refused", "hunter2"),
            ("password : hunter2", "hunter2"),
            ("bad key gsk_Ab12Cd34Ef56", "Ab12Cd34"),
            ("got 'we will cut the budget' here", "budget"),
            ("got `we will cut the budget` here", "budget"),
            ("unfinished 'we will cut the budget", "budget"),
            ("it's the line 'we can't cut the budget' again", "budget"),
        ] {
            let out = clean(from, None);
            assert!(!out.contains(secret), "{from} -> {out}");
        }
    }

    #[test]
    fn ordinary_errors_stay_readable() {
        for text in [
            "cannot open meetings/0f8b1c2d-1111-4222-8333-944455556666/parts/001/mic.flac: No space left on device",
            "the language model server refused the key",
            "alsa_input.usb-Logitech_Webcam_C920_A1B2C3D4-02.analog-stereo",
            "the call app's microphone can't be opened; the users' files stay; run `record recover`",
        ] {
            assert_eq!(clean(text, None), text);
        }
        assert_eq!(
            clean("no file /home/someone/x", Some("/home/someone")), // scan:allow
            "no file ~/x"
        );
        assert!(clean(&"word ".repeat(1000), None).len() < LONGEST + 4);
    }
}
