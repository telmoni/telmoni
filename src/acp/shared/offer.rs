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

impl Choice {
    pub(crate) fn read(entry: &Value, key: &str) -> Option<Self> {
        let id = text(entry, key).filter(|id| !id.trim().is_empty())?;
        Some(Self {
            id: id.to_owned(),
            name: text(entry, "name")
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(id)
                .to_owned(),
            about: text(entry, "description").map(str::to_owned),
        })
    }
}

/// What an agent offers one choice among, and which is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub current: String,
    pub choices: Vec<Choice>,
}

impl Offer {
    /// An empty list gives the person nothing to pick and no change to send.
    pub(crate) fn new(current: &str, choices: Vec<Choice>) -> Option<Self> {
        (!choices.is_empty()).then(|| Self {
            current: current.to_owned(),
            choices,
        })
    }

    fn selected(option: &Value) -> Option<Self> {
        let choice = |entry: &Value| Choice::read(entry, "value");
        let mut choices = Vec::new();
        for entry in option.get("options")?.as_array()? {
            // A group holds a list of its own.
            match entry.get("options").and_then(Value::as_array) {
                Some(grouped) => choices.extend(grouped.iter().filter_map(choice)),
                None => choices.extend(choice(entry)),
            }
        }
        Self::new(text(option, "currentValue")?, choices)
    }

    /// The id of the choice behind the current one, the first behind the last.
    pub(crate) fn next(&self) -> Option<String> {
        let ids = || self.choices.iter().map(|choice| &choice.id);
        let behind = ids().skip_while(|id| **id != self.current).nth(1);
        behind.or_else(|| ids().next()).cloned()
    }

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

    /// How hard a model is to think, among `options`: the selector in the category
    /// `thought_level`.
    pub(crate) fn effort(self, options: &Value) -> Option<Offer> {
        Some(self.selector(options, "thought_level")?.1)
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
        let key = match self {
            Self::V1 => v1::OPTION_ID,
            Self::V2 => v2::OPTION_ID,
        };
        options.as_array()?.iter().find_map(|option| {
            if text(option, "category") != Some(category) || text(option, "type") != Some("select")
            {
                return None;
            }
            let id = text(option, key).filter(|id| !id.trim().is_empty())?;
            let offer = Offer::selected(option)?;
            Some((id.to_owned(), offer))
        })
    }
}
