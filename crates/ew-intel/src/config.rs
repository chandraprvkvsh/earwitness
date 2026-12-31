//! Where the language model server is. The settings come from the environment, or from a file that the user chose.

use crate::Fault;
use ew_types::notes::{KEY_ENV, MODEL_ENV, URL_ENV};
use std::collections::HashMap;
use std::fmt;
use std::path::Path;

/// Settings of the server. They are never printed, not even for debugging.
#[derive(Clone)]
pub struct Config {
    pub(crate) url: String,
    pub(crate) model: String,
    pub(crate) key: Option<String>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Config { .. }")
    }
}

fn missing(what: &str) -> Fault {
    Fault::Settings(format!("{what} is not set for the language model server"))
}

/// The lines `NAME=value` of an env file. Values may be quoted; nothing in them is expanded.
fn parse(text: &str) -> HashMap<&str, &str> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            if line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let value = value.trim();
            let value = ['"', '\'']
                .into_iter()
                .find_map(|q| value.strip_prefix(q)?.strip_suffix(q))
                .unwrap_or(value);
            Some((name.trim(), value))
        })
        .collect()
}

impl Config {
    pub fn new(url: &str, model: &str, key: Option<&str>) -> Self {
        Self {
            url: url.trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            key: key.filter(|k| !k.is_empty()).map(str::to_owned),
        }
    }

    /// Whether [`Config::load`] has a place to look at.
    pub fn is_set(env_file: Option<&Path>) -> bool {
        std::env::var_os(URL_ENV).is_some_and(|v| !v.is_empty()) || env_file.is_some()
    }

    /// From the environment if it names a server, otherwise from the file. The two are never mixed, so that the key
    /// of one server is not sent to another.
    pub fn load(env_file: Option<&Path>) -> Result<Self, Fault> {
        let env = |name: &str| std::env::var(name).ok();
        if env(URL_ENV).is_some_and(|v| !v.is_empty()) {
            return Self::from(env);
        }
        let path = env_file.ok_or_else(|| missing(URL_ENV))?;
        let text = std::fs::read_to_string(path).map_err(|e| {
            Fault::Settings(format!(
                "the settings of the language model server cannot be read ({})",
                e.kind()
            ))
        })?;
        let values = parse(&text);
        Self::from(|name| values.get(name).map(|v| (*v).to_owned()))
    }

    fn from(get: impl Fn(&str) -> Option<String>) -> Result<Self, Fault> {
        let need = |name| {
            get(name)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| missing(name))
        };
        Ok(Self::new(
            &need(URL_ENV)?,
            &need(MODEL_ENV)?,
            get(KEY_ENV).as_deref(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_read_and_nothing_of_it_is_printed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my.env");
        std::fs::write(
            &path,
            "# comment\nOTHER=x\nexport LOCAL_LLM_BASE_URL=\"http://localhost:1/v1/\"\nLOCAL_LLM_MODEL='m'\n\
             LOCAL_LLM_API_KEY=se=cret\n",
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let values = parse(&text);
        let c = Config::from(|n| values.get(n).map(|v| (*v).to_owned())).unwrap();
        assert_eq!(
            (c.url.as_str(), c.model.as_str(), c.key.as_deref()),
            ("http://localhost:1/v1", "m", Some("se=cret"))
        );
        let shown = format!("{c:?}");
        assert!(
            !shown.contains("se=cret") && !shown.contains("localhost"),
            "{shown}"
        );
        assert!(matches!(
            Config::from(|n| (n != MODEL_ENV).then(|| "x".to_owned())),
            Err(Fault::Settings(m)) if m.contains(MODEL_ENV)
        ));
    }
}
