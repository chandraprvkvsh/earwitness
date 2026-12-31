//! Choices that are kept, in `settings.json` in the data directory.

use crate::recording::Result;
use ew_types::job::Language;
use ew_types::paths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name of the GPU, because numbers change with drivers and docks. "cpu" is the processor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu: Option<String>,
    /// File with the address, model and key of the language model server. Only its path is kept here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes_env_file: Option<PathBuf>,
    pub theme: Theme,
    /// Show Hindi in Latin letters.
    pub roman: bool,
    /// Ask "Record?" when a call app opens the microphone. Nothing is ever recorded without an answer.
    pub ask_to_record: bool,
    /// Programs that are never asked about.
    pub ignored_apps: Vec<String>,
    /// What the last meeting was in.
    pub language: Language,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gpu: None,
            notes_env_file: None,
            theme: Theme::System,
            roman: false,
            ask_to_record: true,
            ignored_apps: Vec::new(),
            language: Language::Hinglish,
        }
    }
}

fn file(root: &Path) -> PathBuf {
    root.join("settings.json")
}

pub fn load(root: &Path) -> Result<Settings> {
    match fs::read(file(root)) {
        Ok(bytes) => {
            Ok(serde_json::from_slice(&bytes)
                .map_err(|e| format!("{}: {e}", file(root).display()))?)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save(root: &Path, settings: &Settings) -> Result<()> {
    paths::create_private_dir(root)?;
    paths::write_private(&file(root), &serde_json::to_vec_pretty(settings)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_an_older_version_gets_the_defaults_and_nothing_is_lost() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(load(tmp.path()).unwrap(), Settings::default());
        fs::write(file(tmp.path()), r#"{"gpu":"Outside"}"#).unwrap();
        let mut s = load(tmp.path()).unwrap();
        assert!(s.ask_to_record && s.gpu.as_deref() == Some("Outside"));
        s.theme = Theme::Dark;
        s.ignored_apps.push("dictation".into());
        save(tmp.path(), &s).unwrap();
        assert_eq!(load(tmp.path()).unwrap(), s);
        fs::write(file(tmp.path()), "{").unwrap();
        assert!(load(tmp.path()).is_err());
    }
}
