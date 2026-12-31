//! A meeting as a Markdown file.

use crate::{Result, Store, clean};
use ew_intel::talk_time;
use ew_types::job::Flag;
use ew_types::notes::ItemKind;
use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Include {
    pub transcript: bool,
    /// Hindi in Latin letters.
    pub roman: bool,
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Text on one line that Markdown shows as it is. What was said must not become a link, a picture or HTML.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in clean(text).chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '~' | '!' | '&'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn export(store: &Store, id: &str, include: Include) -> Result<String> {
    let meeting = store.show(id)?.meeting;
    let notes = store.notes(id)?;
    let title = meeting.title.as_deref().unwrap_or("Untitled meeting");
    let mut out = format!("# {}\n\n{}", plain(title), meeting.created);
    if let Some(s) = meeting.duration_s {
        let _ = write!(out, ", {}", clock(s * 1000));
    }
    out.push('\n');
    let paragraph = |out: &mut String, heading: &str, text: &str| {
        let _ = write!(out, "\n## {heading}\n\n");
        for line in text.lines() {
            let _ = writeln!(out, "{}", plain(line));
        }
    };
    if let Some(summary) = &notes.summary {
        paragraph(&mut out, "Summary", &summary.text);
    }
    for (kind, heading) in [
        (ItemKind::Action, "Action items"),
        (ItemKind::Decision, "Decisions"),
        (ItemKind::Question, "Open questions"),
        (ItemKind::Risk, "Risks"),
        (ItemKind::Point, "In detail"),
        (ItemKind::Highlight, "Highlights"),
        (ItemKind::Chapter, "Chapters"),
    ] {
        let mut items = notes.items.iter().filter(|i| i.kind == kind).peekable();
        if items.peek().is_none() {
            continue;
        }
        let _ = write!(out, "\n## {heading}\n\n");
        for item in items {
            out.push_str("- ");
            if kind == ItemKind::Action {
                out.push_str(if item.done { "[x] " } else { "[ ] " });
            }
            if matches!(kind, ItemKind::Highlight | ItemKind::Chapter) {
                let _ = write!(out, "{} ", clock(item.start_ms));
            }
            out.push_str(&plain(&item.text));
            if let Some(owner) = &item.owner {
                let _ = write!(out, " ({})", plain(owner));
            }
            if let Some(due) = item.due_date.as_ref().or(item.due.as_ref()) {
                let _ = write!(out, ", due {}", plain(due));
            }
            if item.supported == Some(false) && !item.edited {
                out.push_str(" *(not supported by the transcript)*");
            }
            if let Some(q) = item.quotes.iter().find(|q| q.segment.is_some())
                && kind != ItemKind::Highlight
            {
                let _ = write!(out, " [{}]", clock(q.start_ms));
            }
            out.push('\n');
        }
    }
    let shares = talk_time(&store.notes_input(id)?.lines);
    if !shares.is_empty() {
        out.push_str("\n## Talk time\n\n");
        for s in shares {
            let _ = writeln!(
                out,
                "- {}: {} ({:.0} %)",
                plain(&s.speaker),
                clock(s.ms),
                s.share * 100.0
            );
        }
    }
    if include.transcript {
        out.push_str("\n## Transcript\n");
        let mut last = None;
        for s in store.transcript(id)? {
            if s.flags.contains(&Flag::Bleed) {
                continue;
            }
            let who = s.speaker.unwrap_or_else(|| "Unknown".into());
            if last.as_ref() != Some(&who) {
                let _ = write!(out, "\n**{}** {}\n\n", plain(&who), clock(s.start_ms));
                last = Some(who);
            }
            let text = match &s.text_roman {
                Some(roman) if include.roman => roman,
                _ => &s.text,
            };
            let _ = writeln!(out, "{}", plain(text));
        }
    }
    Ok(out)
}
