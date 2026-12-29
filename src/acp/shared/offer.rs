//! What an agent offers a choice among: its models, and its modes.

use serde_json::Value;

use super::message::text;
use super::version::Protocol;
use crate::acp::{v1, v2};

/// One of the things an agent offers a choice among: a model, or a mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// What the agent says it is, when it says.
    pub about: Option<String>,
}

/// What an agent offers one choice among, and which is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub current: String,
    pub choices: Vec<Choice>,
}

impl Offer {
    /// The name of the choice `id`, else the id itself.
    pub fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.choices
            .iter()
            .find(|choice| choice.id == id)
            .map_or(id, |choice| choice.name.as_str())
    }
}

impl Protocol {
    /// The models among `options`, a session's `configOptions`: the selector in
    /// the category `model`, with its id, which a change of model names.
    pub fn models(self, options: &Value) -> Option<(String, Offer)> {
        self.selector(options, "model")
    }

    /// The modes among `options`, where a session offers them as an option:
    /// the selector in the category `mode`, with its id.
    pub fn mode_option(self, options: &Value) -> Option<(String, Offer)> {
        self.selector(options, "mode")
    }

    /// The modes in `said`, an agent's answer that opened a session or tells what
    /// one would start with: those an option holds, the protocol's later way,
    /// with the id a change of mode names, else the session's own list of them.
    pub fn modes(self, said: &Value) -> Option<(Option<String>, Offer)> {
        if let Some((option, offer)) = said
            .get("configOptions")
            .and_then(|options| self.mode_option(options))
        {
            return Some((Some(option), offer));
        }
        let modes = match self {
            Self::V1 => v1::modes(said),
            Self::V2 => v2::modes(said),
        };
        Some((None, modes?))
    }

    /// The selector in `category` among `options`, with its id.
    fn selector(self, options: &Value, category: &str) -> Option<(String, Offer)> {
        let option = options.as_array()?.iter().find(|option| {
            text(option, "category") == Some(category) && text(option, "type") == Some("select")
        })?;
        let choice = |entry: &Value| {
            let id = text(entry, "value")?;
            Some(Choice {
                id: id.to_owned(),
                name: text(entry, "name").unwrap_or(id).to_owned(),
                about: text(entry, "description").map(str::to_owned),
            })
        };
        let mut choices = Vec::new();
        for entry in option.get("options")?.as_array()? {
            // A group holds a list of its own.
            match entry.get("options").and_then(Value::as_array) {
                Some(grouped) => choices.extend(grouped.iter().filter_map(choice)),
                None => choices.extend(choice(entry)),
            }
        }
        let offer = Offer {
            current: text(option, "currentValue")?.to_owned(),
            choices,
        };
        let key = match self {
            Self::V1 => v1::OPTION_ID,
            Self::V2 => v2::OPTION_ID,
        };
        Some((text(option, key)?.to_owned(), offer))
    }
}
