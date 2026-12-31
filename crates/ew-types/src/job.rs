//! What the job runner and its worker process say to each other: one JSON line to the worker, then JSON lines back.
//! The worker only reads the meeting; the runner alone writes results to the database.

use crate::Track;
use crate::notes::{Notes, NotesInput};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The step of a job. Each runs in a process of its own, so that memory and the GPU are free afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Find speech and speakers, and cut the sound into chunks.
    Plan,
    /// Turn chunks into text.
    Text,
    /// Write notes from the text, with a language model on another computer or this one.
    Notes,
}

impl Stage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Text => "text",
            Self::Notes => "notes",
        }
    }
}

/// What the user says the meeting is in. Never detected per chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// Hindi in Devanagari with English words in Latin script.
    Hinglish,
    Hindi,
    English,
}

impl Language {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hinglish => "hinglish",
            Self::Hindi => "hindi",
            Self::English => "english",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Hinglish, Self::Hindi, Self::English]
            .into_iter()
            .find(|l| l.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    /// The microphone.
    You,
    /// The loudspeakers, heard again by the microphone.
    Bleed,
    /// A voice on the remote track, counted from 1.
    Remote(u32),
    /// Speech on the remote track that no voice could be given to.
    Unknown,
}

/// A stretch of speech by one speaker, short enough for the speech model. Times are from the start of the meeting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub track: Track,
    pub part: u32,
    /// Where the file of this part begins.
    pub part_start_ms: u64,
    pub who: Who,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Something the reader of a transcript should know about a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Flag {
    /// The remote side, heard by the microphone. The remote track has the same words.
    Bleed,
    /// It sounded like bleed, but the words differ from the remote track.
    PossibleBleed,
    /// The model repeated itself; the repeats were cut and words may be missing.
    Loop,
    /// The model ran out of room; the end may be missing.
    Incomplete,
    /// Hindi was spoken but no Devanagari was written: perhaps a translation.
    Script,
    LowConfidence,
}

impl Flag {
    pub const ALL: [Self; 6] = [
        Self::Bleed,
        Self::PossibleBleed,
        Self::Loop,
        Self::Incomplete,
        Self::Script,
        Self::LowConfidence,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bleed => "bleed",
            Self::PossibleBleed => "possible_bleed",
            Self::Loop => "loop",
            Self::Incomplete => "incomplete",
            Self::Script => "script",
            Self::LowConfidence => "low_confidence",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub stage: Stage,
    pub meeting: PathBuf,
    pub models: PathBuf,
    pub threads: usize,
    /// Name or number of the GPU, or "cpu". Absent: the only plausible one.
    pub gpu: Option<String>,
    pub language: Language,
    /// For [`Stage::Text`]: number and chunk, in the order to do them.
    pub chunks: Vec<(usize, Chunk)>,
    /// For [`Stage::Notes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<NotesInput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "report", rename_all = "snake_case")]
pub enum Report {
    /// The device that does the work.
    Device {
        name: String,
    },
    Warning {
        message: String,
    },
    Plan {
        chunks: Vec<Chunk>,
    },
    /// One finished chunk. The text may be empty.
    Text {
        index: usize,
        text: String,
        flags: Vec<Flag>,
        avg_logprob: f32,
    },
    Notes {
        notes: Notes,
    },
    /// The language model server cannot be used now. The job stays in the queue.
    Unavailable {
        message: String,
    },
    Failed {
        message: String,
    },
    Done,
}

/// A device that the speech model can run on, as `ew-worker devices` lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpu {
    pub number: i32,
    pub name: String,
    pub free_mb: u64,
    pub total_mb: u64,
}
