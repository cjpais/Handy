use crate::settings::{AppSettings, ReplacementRule};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LearningTarget {
    Observation,
    Dictionary,
    Replacement,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LearnedCorrection {
    pub id: String,
    pub project: Option<PathBuf>,
    pub mistaken: Option<String>,
    pub corrected: String,
    pub target: LearningTarget,
    pub history_id: Option<i64>,
    pub history_timestamp: Option<i64>,
    #[serde(default)]
    pub owns_global_item: bool,
}

impl LearnedCorrection {
    pub fn replacement(&self) -> ReplacementRule {
        ReplacementRule {
            id: self.id.clone(),
            pattern: self.mistaken.clone().unwrap_or_default(),
            replacement: self.corrected.clone(),
            is_regex: false,
            case_sensitive: false,
            enabled: true,
        }
    }
}

/// Only the most specific configured repository gets vocabulary for a document.
pub(crate) fn apply_project_vocabulary(settings: &mut AppSettings, document: &Path) {
    let Some(project) = settings
        .learned_corrections
        .iter()
        .filter(|item| item.target != LearningTarget::Observation)
        .filter_map(|item| item.project.as_deref())
        .filter(|root| document.starts_with(root))
        .max_by_key(|root| root.components().count())
    else {
        return;
    };
    for item in settings
        .learned_corrections
        .iter()
        .filter(|item| item.project.as_deref() == Some(project))
    {
        match item.target {
            LearningTarget::Dictionary => {
                if !settings
                    .custom_words
                    .iter()
                    .any(|word| word.to_lowercase() == item.corrected.to_lowercase())
                {
                    settings.custom_words.push(item.corrected.clone());
                }
            }
            LearningTarget::Replacement => {
                let rule = item.replacement();
                let pattern = rule.pattern.to_lowercase();
                settings.replacement_rules.retain(|existing| {
                    existing.is_regex || existing.pattern.to_lowercase() != pattern
                });
                settings.replacement_rules.insert(0, rule);
            }
            LearningTarget::Observation => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_toolkit::text::apply_replacement_rules;

    #[test]
    fn project_replacement_is_not_rewritten_by_the_global_rule() {
        let mut settings = AppSettings::default();
        let item = LearnedCorrection {
            id: "local".into(),
            project: Some("/repo".into()),
            mistaken: Some("hand tea".into()),
            corrected: "Hand Tea SDK".into(),
            target: LearningTarget::Replacement,
            history_id: None,
            history_timestamp: None,
            owns_global_item: false,
        };
        settings.replacement_rules.push(ReplacementRule {
            id: "global".into(),
            pattern: "Hand Tea".into(),
            replacement: "Handy".into(),
            ..item.replacement()
        });
        settings.learned_corrections.push(item);
        for (path, expected) in [("/repo/file", "Hand Tea SDK"), ("/other/file", "Handy")] {
            let mut session = settings.clone();
            apply_project_vocabulary(&mut session, Path::new(path));
            assert_eq!(
                apply_replacement_rules("hand tea", &session.replacement_rules),
                expected
            );
        }
    }

    #[test]
    fn document_uses_only_its_most_specific_project() {
        let mut settings = AppSettings::default();
        for (index, (project, corrected)) in [
            ("/Repos/Handy", "Handy"),
            ("/Repos/Handy/nested", "Nested"),
            ("/Repos/Handy-other", "Other"),
        ]
        .into_iter()
        .enumerate()
        {
            settings.learned_corrections.push(LearnedCorrection {
                id: index.to_string(),
                project: Some(project.into()),
                mistaken: Some("hand tea".into()),
                corrected: corrected.into(),
                target: LearningTarget::Replacement,
                history_id: None,
                history_timestamp: None,
                owns_global_item: false,
            });
        }
        for (path, expected) in [
            ("/Repos/Handy/src/main.rs", "Handy"),
            ("/Repos/Handy/nested/index", "Nested"),
            ("/Repos/Handy-other/src/main.rs", "Other"),
            ("/Repos/Handy-ish/src/main.rs", "hand tea"),
        ] {
            let mut effective = settings.clone();
            apply_project_vocabulary(&mut effective, Path::new(path));
            assert_eq!(
                apply_replacement_rules("hand tea", &effective.replacement_rules),
                expected
            );
        }
        assert!(settings.replacement_rules.is_empty());
    }
}
