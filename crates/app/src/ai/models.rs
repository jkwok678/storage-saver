//! Which models and efforts can be picked, and what each one asks the CLI for.

use storage_saver_core::ai::AiModel;

use super::providers::ProviderId;

/// What a query is sent for one effort of a model. `None` leaves the CLI's own default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffortChoice {
    pub label: &'static str,
    pub model: Option<String>,
    pub effort: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    pub key: String,
    pub label: String,
    /// Never empty.
    pub efforts: Vec<EffortChoice>,
    /// The effort label to start at.
    pub default_effort: &'static str,
}

impl ModelChoice {
    /// Keeps the effort the user had when this model offers it, else the model's default.
    pub fn effort(&self, wanted: Option<&str>) -> &EffortChoice {
        let find = |label| self.efforts.iter().find(|effort| effort.label == label);
        wanted
            .and_then(find)
            .or_else(|| find(self.default_effort))
            .unwrap_or(&self.efforts[0])
    }
}

pub const DEFAULT_LABEL: &str = "Default";

const CLAUDE_EFFORTS: [(&str, &str); 5] = [
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
];

/// Id, rank and label. `extra-high` comes before `high`, which it also ends in.
const CURSOR_EFFORTS: [(&str, u8, &str); 8] = [
    ("extra-high", 6, "Extra high"),
    ("xhigh", 6, "Extra high"),
    ("none", 1, "None"),
    ("minimal", 2, "Minimal"),
    ("low", 3, "Low"),
    ("medium", 4, "Medium"),
    ("high", 5, "High"),
    ("max", 7, "Max"),
];

/// Efforts as Cursor writes them in a model's label.
const EFFORT_WORDS: [&str; 7] = [
    "Extra High",
    "None",
    "Minimal",
    "Low",
    "Medium",
    "High",
    "Max",
];

pub fn model_choices(provider: ProviderId, models: &[AiModel]) -> Vec<ModelChoice> {
    match provider {
        ProviderId::Cursor => cursor_choices(models),
        ProviderId::Claude => {
            let listed = models
                .iter()
                .map(|model| claude_choice(&model.id, &model.label, Some(&model.id)));
            std::iter::once(claude_choice("default", DEFAULT_LABEL, None))
                .chain(listed)
                .collect()
        }
    }
}

fn claude_choice(key: &str, label: &str, model: Option<&str>) -> ModelChoice {
    let effort = |label, effort| EffortChoice {
        label,
        model: model.map(Into::into),
        effort,
    };
    let named = CLAUDE_EFFORTS.map(|(id, label)| effort(label, Some(id)));
    ModelChoice {
        key: key.into(),
        label: label.into(),
        efforts: std::iter::once(effort(DEFAULT_LABEL, None))
            .chain(named)
            .collect(),
        default_effort: DEFAULT_LABEL,
    }
}

struct CursorGroup {
    key: String,
    label: String,
    default_effort: Option<&'static str>,
    /// By rank.
    variants: Vec<(u8, EffortChoice)>,
}

/// Cursor lists every effort as its own model, such as `claude-opus-5-5-high-fast`. Groups them so
/// the effort can be picked on its own.
fn cursor_choices(models: &[AiModel]) -> Vec<ModelChoice> {
    let mut groups: Vec<CursorGroup> = Vec::new();
    for model in models {
        let (key, rank, effort) = split_cursor_id(&model.id);
        let plain_label = without_effort(&model.label);
        let index = groups
            .iter()
            .position(|group| group.key == key)
            .unwrap_or_else(|| {
                groups.push(CursorGroup {
                    key,
                    label: plain_label.clone(),
                    default_effort: None,
                    variants: Vec::new(),
                });
                groups.len() - 1
            });
        let group = &mut groups[index];
        // Cursor leaves the effort out of the label of the variant it uses by default.
        if plain_label == model.label && group.default_effort.is_none() {
            group.label = plain_label;
            group.default_effort = Some(effort);
        }
        let choice = EffortChoice {
            label: effort,
            model: Some(model.id.clone()),
            effort: None,
        };
        group.variants.push((rank, choice));
    }
    groups
        .into_iter()
        .map(|mut group| {
            group.variants.sort_by_key(|(rank, _)| *rank);
            let efforts: Vec<_> = group
                .variants
                .into_iter()
                .map(|(_, choice)| choice)
                .collect();
            let medium = efforts.iter().find(|effort| effort.label == "Medium");
            ModelChoice {
                key: group.key,
                label: group.label,
                default_effort: group
                    .default_effort
                    .unwrap_or(medium.unwrap_or(&efforts[0]).label),
                efforts,
            }
        })
        .collect()
}

/// The id without its effort, then that effort's rank and label. Thinking and fast variants stay
/// models of their own.
fn split_cursor_id(id: &str) -> (String, u8, &'static str) {
    let (rest, fast) = split_suffix(id, "-fast");
    let (rest, thinking) = split_suffix(rest, "-thinking");
    let effort = CURSOR_EFFORTS.iter().find_map(|(effort, rank, label)| {
        let base = rest.strip_suffix(effort)?.strip_suffix('-')?;
        (!base.is_empty()).then_some((base, *rank, *label))
    });
    let (base, rank, label) = effort.unwrap_or((rest, 0, DEFAULT_LABEL));
    (format!("{base}{thinking}{fast}"), rank, label)
}

fn split_suffix<'a>(id: &'a str, suffix: &str) -> (&'a str, &'a str) {
    match id.strip_suffix(suffix) {
        Some(rest) if !rest.is_empty() => id.split_at(rest.len()),
        _ => (id, ""),
    }
}

/// `label` without the words for an effort and the space before them.
fn without_effort(label: &str) -> String {
    let mut label = label.to_string();
    for word in EFFORT_WORDS {
        let mut from = 0;
        while let Some(found) = label[from..].find(word) {
            let (start, end) = (from + found, from + found + word.len());
            let in_word =
                |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if in_word(label[..start].chars().next_back()) || in_word(label[end..].chars().next()) {
                from = end;
                continue;
            }
            let start = label[..start].trim_end().len();
            label.replace_range(start..end, "");
            from = start;
        }
    }
    label.trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(provider: ProviderId, models: &[(&str, &str)]) -> Vec<ModelChoice> {
        let models: Vec<_> = models
            .iter()
            .map(|(id, label)| AiModel {
                id: id.to_string(),
                label: label.to_string(),
            })
            .collect();
        model_choices(provider, &models)
    }

    fn efforts(choice: &ModelChoice) -> Vec<&str> {
        choice.efforts.iter().map(|effort| effort.label).collect()
    }

    #[test]
    fn claude_offers_its_default_first_and_every_effort_per_model() {
        let choices = choices(ProviderId::Claude, &[("opus", "Opus")]);
        assert_eq!(choices[0].key, "default");
        assert_eq!(choices[1].key, "opus");
        assert_eq!(
            efforts(&choices[1]),
            ["Default", "Low", "Medium", "High", "Extra high", "Max"]
        );
        let medium = &choices[1].efforts[2];
        assert_eq!(
            (medium.model.as_deref(), medium.effort),
            (Some("opus"), Some("medium"))
        );
        let default = &choices[0].efforts[0];
        assert_eq!((&default.model, default.effort), (&None, None));
    }

    #[test]
    fn cursor_efforts_are_grouped_and_start_at_the_unlabelled_one() {
        let choices = choices(
            ProviderId::Cursor,
            &[
                ("gpt-5-high", "GPT-5 High"),
                ("gpt-5", "GPT-5"),
                ("gpt-5-low", "GPT-5 Low"),
            ],
        );
        assert_eq!(choices.len(), 1);
        let choice = &choices[0];
        assert_eq!((&*choice.key, &*choice.label), ("gpt-5", "GPT-5"));
        assert_eq!(choice.default_effort, "Default");
        let models: Vec<_> = choice
            .efforts
            .iter()
            .map(|effort| {
                (
                    effort.label,
                    effort.model.as_deref().unwrap(),
                    effort.effort,
                )
            })
            .collect();
        assert_eq!(
            models,
            [
                ("Default", "gpt-5", None),
                ("Low", "gpt-5-low", None),
                ("High", "gpt-5-high", None),
            ]
        );
    }

    #[test]
    fn cursor_thinking_and_fast_variants_are_their_own_models() {
        let choices = choices(
            ProviderId::Cursor,
            &[
                ("claude-opus-high-thinking", "Opus High Thinking"),
                ("claude-opus-max-thinking", "Opus Max Thinking"),
                ("claude-opus-high-fast", "Opus High Fast"),
            ],
        );
        assert_eq!(choices[0].key, "claude-opus-thinking");
        assert_eq!(choices[1].key, "claude-opus-fast");
        assert_eq!(choices[0].label, "Opus Thinking");
        assert_eq!(efforts(&choices[0]), ["High", "Max"]);
    }

    #[test]
    fn cursor_starts_at_medium_or_the_lowest_when_every_variant_names_one() {
        let choices = choices(
            ProviderId::Cursor,
            &[
                ("a-low", "A Low"),
                ("a-medium", "A Medium"),
                ("b-extra-high", "B Extra High"),
                ("b-high", "B High"),
            ],
        );
        assert_eq!(choices[0].default_effort, "Medium");
        assert_eq!((&*choices[1].key, &*choices[1].label), ("b", "B"));
        assert_eq!(choices[1].default_effort, "High");
        assert_eq!(efforts(&choices[1]), ["High", "Extra high"]);
    }

    #[test]
    fn effort_words_inside_other_words_stay() {
        assert_eq!(without_effort("MiniMax Highlight"), "MiniMax Highlight");
        assert_eq!(without_effort("Opus High Fast"), "Opus Fast");
    }

    #[test]
    fn a_wanted_effort_is_kept_when_offered() {
        let opus = &choices(ProviderId::Claude, &[("opus", "Opus")])[1];
        assert_eq!(opus.effort(Some("High")).effort, Some("high"));
        assert_eq!(opus.effort(Some("Turbo")).label, "Default");
        assert_eq!(opus.effort(None).label, "Default");
    }
}
