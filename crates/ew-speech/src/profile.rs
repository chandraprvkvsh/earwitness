use crate::Error;
use ew_types::job::Language;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecialTokens {
    pub eot: i32,
    pub sot: i32,
    pub en: i32,
    pub hi: i32,
    pub mixedcode: i32,
    pub transcribe: i32,
    pub nospeech: i32,
    pub notimestamps: i32,
}

impl SpecialTokens {
    /// Each id with the text the model's own vocabulary must hold for it.
    pub(crate) fn expected_text(&self) -> [(i32, &'static str); 8] {
        [
            (self.eot, "<|endoftext|>"),
            (self.sot, "<|startoftranscript|>"),
            (self.en, "<|en|>"),
            (self.hi, "<|hi|>"),
            (self.mixedcode, "<|mixedcode|>"),
            (self.transcribe, "<|transcribe|>"),
            (self.nospeech, "<|nospeech|>"),
            (self.notimestamps, "<|notimestamps|>"),
        ]
    }

    /// Decoder prompt for a language. Always transcribe, never translate.
    pub fn prompt(&self, lang: Language) -> Vec<i32> {
        let (sot, end) = (self.sot, [self.transcribe, self.notimestamps]);
        let lang: &[i32] = match lang {
            Language::Hinglish => &[self.hi, self.mixedcode],
            Language::Hindi => &[self.hi],
            Language::English => &[self.en],
        };
        [&[sot], lang, &end].concat()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suppress {
    /// Never generated.
    pub always: Vec<i32>,
    /// Not generated as the first token.
    pub first: Vec<i32>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProfile {
    pub vocab_size: usize,
    pub tokens: SpecialTokens,
    pub suppress: Suppress,
}

impl ModelProfile {
    /// Look up a model in the built-in `models.toml`.
    pub fn builtin(name: &str) -> Result<Self, Error> {
        let mut all: BTreeMap<String, Self> = toml::from_str(include_str!("../models.toml"))?;
        all.remove(name)
            .ok_or_else(|| Error::UnknownModel(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tara_prompts_use_the_models_own_ids() {
        let t = ModelProfile::builtin("tara").unwrap().tokens;
        assert_eq!(
            t.prompt(Language::Hinglish),
            [50258, 50276, 51866, 50360, 50364]
        );
        assert_eq!(t.prompt(Language::Hindi), [50258, 50276, 50360, 50364]);
        assert_eq!(t.prompt(Language::English), [50258, 50259, 50360, 50364]);
    }

    #[test]
    fn ids_are_inside_the_vocabulary() {
        let p = ModelProfile::builtin("tara").unwrap();
        let special = p.tokens.expected_text().map(|(id, _)| id);
        let suppressed = p.suppress.always.iter().chain(&p.suppress.first);
        assert!(
            special
                .iter()
                .chain(suppressed)
                .all(|&id| (0..p.vocab_size as i32).contains(&id))
        );
    }

    #[test]
    fn unknown_model_is_an_error() {
        assert!(matches!(
            ModelProfile::builtin("nope"),
            Err(Error::UnknownModel(_))
        ));
    }
}
