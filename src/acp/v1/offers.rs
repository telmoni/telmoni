//! What an agent offers to choose among: its models and its modes.

use super::protocol;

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

    /// The name of the current choice.
    pub fn current_name(&self) -> &str {
        self.name(&self.current)
    }
}

/// The available modes and the option used to change them, when one is offered.
pub(crate) struct Modes {
    pub(crate) option: Option<String>,
    pub(crate) offer: Offer,
}

impl Modes {
    pub(crate) fn offered(
        options: Option<&[protocol::SessionConfigOption]>,
        legacy: Option<&protocol::SessionModeState>,
    ) -> Option<Self> {
        if let Some((id, offer)) = options.and_then(mode_option) {
            return Some(Self {
                option: Some(id),
                offer,
            });
        }
        legacy.map(|state| Self {
            option: None,
            offer: modes(state),
        })
    }
}

/// The models among a session's `options`: the selector in the category
/// `model`, with its id, which a change of model names.
pub fn models(options: &[protocol::SessionConfigOption]) -> Option<(String, Offer)> {
    selector(options, &protocol::SessionConfigOptionCategory::Model)
}

/// The modes among a session's `options`, where it offers them as an
/// option: the selector in the category `mode`, with its id.
pub fn mode_option(options: &[protocol::SessionConfigOption]) -> Option<(String, Offer)> {
    selector(options, &protocol::SessionConfigOptionCategory::Mode)
}

/// The selector in `category` among `options`, with its id.
fn selector(
    options: &[protocol::SessionConfigOption],
    category: &protocol::SessionConfigOptionCategory,
) -> Option<(String, Offer)> {
    let (option, select) = options.iter().find_map(|option| match &option.kind {
        protocol::SessionConfigKind::Select(select)
            if option.category.as_ref() == Some(category) =>
        {
            Some((option, select))
        }
        _ => None,
    })?;
    let choice = |one: &protocol::SessionConfigSelectOption| Choice {
        id: one.value.to_string(),
        name: one.name.clone(),
        about: one.description.clone(),
    };
    let choices = match &select.options {
        protocol::SessionConfigSelectOptions::Ungrouped(all) => all.iter().map(choice).collect(),
        protocol::SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter().map(choice))
            .collect(),
        _ => Vec::new(),
    };
    let offer = Offer {
        current: select.current_value.to_string(),
        choices,
    };
    Some((option.id.to_string(), offer))
}

/// The modes in `state`, a session's `modes`.
pub fn modes(state: &protocol::SessionModeState) -> Offer {
    let choices = state
        .available_modes
        .iter()
        .map(|mode| Choice {
            id: mode.id.to_string(),
            name: mode.name.clone(),
            about: mode.description.clone(),
        })
        .collect();
    Offer {
        current: state.current_mode_id.to_string(),
        choices,
    }
}
