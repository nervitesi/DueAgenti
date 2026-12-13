//! The reviewers outside the group who read a meeting and say what the group did not see: Gemini,
//! a free model of OpenRouter, and Luna on the user's ChatGPT. Each is switched on by itself.

use super::*;
use crate::reasoning::Effort;

/// Luna, the small and cheap GPT model, on the user's ChatGPT account.
pub const LUNA: &str = "gpt-6-luna";

/// Whether Luna takes part, and how deeply it reasons.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Luna {
    pub enabled: bool,
    pub effort: Effort,
}

impl Default for Luna {
    fn default() -> Self {
        Self {
            enabled: false,
            effort: Effort::Medium,
        }
    }
}

impl Luna {
    /// The choice of the window.
    pub fn saved() -> Self {
        saved("luna.json")
    }

    pub fn keep(&self) -> Result<()> {
        keep("luna.json", self)
    }
}

/// A choice of the window, or the default when it was never made.
pub(super) fn saved<T: Default + serde::de::DeserializeOwned>(file: &str) -> T {
    storage()
        .ok()
        .and_then(|dir| fs::read_to_string(dir.join(file)).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub(super) fn keep(file: &str, choice: &impl Serialize) -> Result<()> {
    fs::write(storage()?.join(file), serde_json::to_string_pretty(choice)?)?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reviewer {
    Gemini,
    OpenRouter,
    Luna,
}

impl Reviewer {
    pub const ALL: [Self; 3] = [Self::Gemini, Self::OpenRouter, Self::Luna];

    /// The name in the group chat.
    pub fn name(self) -> &'static str {
        match self {
            Self::Gemini => gemini::NAME,
            Self::OpenRouter => openrouter::NAME,
            Self::Luna => "Luna",
        }
    }

    /// Whether `name` is one of them.
    pub fn named(name: &str) -> bool {
        Self::ALL.iter().any(|reviewer| reviewer.name() == name)
    }

    pub fn enabled(self, settings: &Settings) -> bool {
        match self {
            Self::Gemini => settings.gemini.enabled,
            Self::OpenRouter => settings.openrouter.enabled,
            Self::Luna => settings.luna.enabled,
        }
    }

    /// Where it comes from, for itself and for the moderator.
    pub fn origin(self, settings: &Settings) -> String {
        match self {
            Self::Gemini => "a Google model, of another family than the whole group".into(),
            Self::OpenRouter => format!(
                "the model {}, of another family than the Moderatore",
                settings.openrouter.model
            ),
            Self::Luna => {
                "a small GPT model, of the same house as the Moderatore but with fresh eyes".into()
            }
        }
    }

    /// How the job remembers that it had its turn at `moment`.
    pub fn mark(self, moment: &str) -> String {
        match self {
            // As in the jobs saved when Gemini was the only one.
            Self::Gemini => moment.to_owned(),
            _ => format!("{} · {moment}", self.name()),
        }
    }

    /// Its words on `input`, with the tokens they took. The turn appears in the chats.
    pub fn words(
        self,
        job: &mut Job,
        instructions: &str,
        input: &str,
        stop: &AtomicBool,
    ) -> Result<(String, u64)> {
        match self {
            Self::Gemini => {
                let guest = job.settings.gemini.clone();
                let ticket = metrics::outside_begin(job, gemini::AGENT, "Google", &guest.model)?;
                let turn = chat::begin_outside(
                    job,
                    gemini::AGENT,
                    "Google",
                    &guest.model,
                    instructions,
                    input,
                )?;
                let answer = gemini::ask(&guest, &format!("{instructions}\n\n{input}"), stop);
                metrics::finish(
                    job,
                    ticket,
                    None,
                    answer.as_ref().ok().map(|(_, tokens)| *tokens),
                    answer.is_ok(),
                )?;
                turn.finish(answer.as_ref().map(|(text, _)| text.as_str()))?;
                answer
            }
            Self::OpenRouter => {
                let guest = job.settings.openrouter.clone();
                let ticket =
                    metrics::outside_begin(job, openrouter::AGENT, "OpenRouter", &guest.model)?;
                let turn = chat::begin_outside(
                    job,
                    openrouter::AGENT,
                    openrouter::NAME,
                    &guest.model,
                    instructions,
                    input,
                )?;
                #[cfg(test)]
                let answer = fake::answer(self, instructions, input);
                #[cfg(not(test))]
                let answer = openrouter::ask(&guest, instructions, input, stop);
                metrics::finish(
                    job,
                    ticket,
                    None,
                    answer.as_ref().ok().map(|(_, tokens)| *tokens),
                    answer.is_ok(),
                )?;
                turn.finish(answer.as_ref().map(|(text, _)| text.as_str()))?;
                answer
            }
            Self::Luna => {
                #[cfg(test)]
                if let Some(answer) = fake::scripted(self, instructions, input) {
                    return answer;
                }
                let before = job.total_gpt_tokens();
                let effort = job.settings.luna.effort;
                let text = roles::gpt_request(
                    job,
                    LUNA,
                    effort,
                    "Luna · revisore esterno",
                    "Luna · gruppo",
                    instructions,
                    input,
                )?;
                Ok((text, job.total_gpt_tokens() - before))
            }
        }
    }

    /// What is left after its turn, when it can be known without spending any.
    pub fn left(self, settings: &Settings) -> Option<String> {
        match self {
            Self::Gemini => gemini::quota(&settings.gemini)
                .ok()
                .map(|quota| quota.text()),
            Self::OpenRouter if !cfg!(test) => openrouter::quota()
                .ok()
                .flatten()
                .map(openrouter::Quota::text),
            _ => None,
        }
    }
}

/// Scripted answers of OpenRouter and Luna, for the tests of the meetings.
#[cfg(test)]
pub(super) mod fake {
    use super::*;
    use std::cell::RefCell;

    type Script = Vec<(Reviewer, Result<String>)>;

    thread_local! {
        static ANSWERS: RefCell<Script> = const { RefCell::new(Vec::new()) };
        static ASKED: RefCell<Vec<(Reviewer, String)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn set(answers: Script) {
        ANSWERS.set(answers);
        ASKED.take();
    }

    pub fn asked() -> Vec<(Reviewer, String)> {
        ASKED.with_borrow(Clone::clone)
    }

    /// The next answer of `who`, when the script has one.
    pub fn scripted(
        who: Reviewer,
        instructions: &str,
        input: &str,
    ) -> Option<Result<(String, u64)>> {
        ASKED.with_borrow_mut(|asked| asked.push((who, format!("{instructions}\n\n{input}"))));
        ANSWERS.with_borrow_mut(|answers| {
            let index = answers.iter().position(|(name, _)| *name == who)?;
            Some(answers.remove(index).1.map(|text| (text, 100)))
        })
    }

    pub fn answer(who: Reviewer, instructions: &str, input: &str) -> Result<(String, u64)> {
        scripted(who, instructions, input).unwrap_or_else(|| Err(anyhow::anyhow!("copione finito")))
    }
}
