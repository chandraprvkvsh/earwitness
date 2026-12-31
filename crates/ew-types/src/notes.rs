//! What is made from a transcript: titles, summaries, decisions, tasks. The notes worker makes them, the runner
//! stores them.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The environment variable that holds the key of the language model server. Only the programs that talk to it may
/// see it.
pub const KEY_ENV: &str = "LOCAL_LLM_API_KEY";
pub const URL_ENV: &str = "LOCAL_LLM_BASE_URL";
pub const MODEL_ENV: &str = "LOCAL_LLM_MODEL";

/// What kind of meeting it was, which decides what the notes look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Template {
    #[default]
    General,
    Standup,
    Sales,
    Interview,
    OneOnOne,
}

impl Template {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Standup,
        Self::Sales,
        Self::Interview,
        Self::OneOnOne,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Standup => "standup",
            Self::Sales => "sales",
            Self::Interview => "interview",
            Self::OneOnOne => "one-on-one",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// One segment of a transcript, as the language model gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// The segment in the database. The model never sees this number.
    pub segment: i64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: String,
    pub text: String,
    /// The speech model was not sure of the words.
    pub unclear: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotesInput {
    /// Local date of the meeting, `YYYY-MM-DD`.
    pub date: String,
    pub template: Template,
    pub lines: Vec<Line>,
    /// Where the settings of the server are, if not in the environment.
    pub env_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// A line of the detailed summary.
    Point,
    Decision,
    Action,
    Question,
    Risk,
    Highlight,
    Chapter,
}

impl ItemKind {
    pub const ALL: [Self; 7] = [
        Self::Point,
        Self::Decision,
        Self::Action,
        Self::Question,
        Self::Risk,
        Self::Highlight,
        Self::Chapter,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Point => "point",
            Self::Decision => "decision",
            Self::Action => "action",
            Self::Question => "question",
            Self::Risk => "risk",
            Self::Highlight => "highlight",
            Self::Chapter => "chapter",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Words that were said, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cite {
    pub segment: i64,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub kind: ItemKind,
    pub text: String,
    /// The cited words were really said there and they show that the item is true. Never set for a chapter, whose
    /// title nothing checks.
    pub supported: bool,
    pub cites: Vec<Cite>,
    /// For an action.
    pub owner: Option<String>,
    /// For an action: when it is due, in the words that were said.
    pub due: Option<String>,
    /// For an action: the day meant by `due`, `YYYY-MM-DD`.
    pub due_date: Option<String>,
    pub done: bool,
    /// For a highlight or a chapter.
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Everything made from one transcript.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Notes {
    pub title: Option<String>,
    /// Written from supported items only, but not checked itself.
    pub summary: String,
    pub follow_up: String,
    pub keywords: Vec<String>,
    pub items: Vec<Item>,
}
