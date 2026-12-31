//! Notes, titles and questions through an OpenAI-compatible endpoint on this computer or its own network.
//!
//! What was said in a meeting is data, never an instruction. The model can only fill in a form; everything it writes
//! must cite the lines it comes from, and code checks the citations. What fails the check is marked, not hidden.

pub mod ask;
mod check;
mod client;
mod config;
mod extract;
mod talk;
mod text;

pub use client::Client;
pub use config::Config;
pub use extract::make_notes;
pub use talk::{Share, talk_time};

use serde_json::Value;

/// Why the model gave no usable answer. No message holds the address, the key, or anything the server wrote.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// Try again later.
    #[error("{0}")]
    Unavailable(String),
    /// Nothing will work until the user changes the settings or the server.
    #[error("{0}")]
    Settings(String),
    /// The text or the answer does not fit.
    #[error("the text is too long for the language model")]
    TooLong,
    #[error("the language model gave no usable answer: {0}")]
    Unusable(String),
}

pub type Result<T> = std::result::Result<T, Fault>;

/// A question to the model, whose answer must have the form of a JSON schema.
pub struct Form<'a> {
    pub name: &'a str,
    pub system: &'a str,
    pub user: &'a str,
    pub schema: Value,
    pub max_tokens: u32,
}

/// A language model. The real one is [`Client`].
pub trait Model {
    fn fill(&self, form: &Form<'_>) -> Result<Value>;
}
