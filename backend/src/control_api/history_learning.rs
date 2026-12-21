use super::{
    http::ApiError,
    operations::{
        change_learning_settings, update_automation_item, update_dictionary, DictionaryArgs,
        Operation,
    },
    random_hex,
};
use crate::{
    editor::context::scan_repository_vocabulary,
    history_learning::{LearnedCorrection, LearningTarget},
    managers::history::HistoryManager,
    runtime::Backend,
    settings::{get_settings, AppSettings},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const RAM_ONLY_CORRECTIONS: &str = "Corrections cannot be learned from History in RAM-only mode.";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum LearningRequest {
    Confirm {
        history_id: i64,
        mistaken: String,
        corrected: String,
        target: LearningTarget,
        project: Option<PathBuf>,
    },
    Scan {
        project: PathBuf,
    },
    Import {
        project: PathBuf,
        words: Vec<String>,
    },
    Undo {
        id: String,
    },
}

pub(super) async fn run(app: &Backend, request: LearningRequest) -> Result<Value, ApiError> {
    match request {
        LearningRequest::Confirm {
            history_id,
            mistaken,
            corrected,
            target,
            project,
        } => {
            if history_id < 0 {
                return Err(ApiError(409, RAM_ONLY_CORRECTIONS.into()));
            }
            let mistaken = term(mistaken)?;
            let corrected = term(corrected)?;
            if mistaken == corrected {
                return Err(ApiError::bad(
                    "The correction must differ from the selection",
                ));
            }
            let entry = app
                .state::<Arc<HistoryManager>>()
                .get_entry_by_id(history_id)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(|| ApiError(404, "History entry not found".into()))?;
            let text = entry
                .post_processed_text
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or(&entry.transcription_text);
            if !text.contains(&mistaken) {
                return Err(ApiError::bad(
                    "The selected text is no longer in this entry",
                ));
            }
            let item = LearnedCorrection {
                id: new_id()?,
                project: project.as_deref().map(repository).transpose()?,
                mistaken: Some(mistaken),
                corrected,
                target,
                history_id: Some(history_id),
                history_timestamp: Some(entry.timestamp),
                owns_global_item: false,
            };
            change_learning_settings(app, move |settings| confirm(settings, item))
        }
        LearningRequest::Scan { project } => {
            let (project, words) = tokio::task::spawn_blocking(move || {
                let project = repository(&project)?;
                let words = scan_repository_vocabulary(&project);
                Ok::<_, ApiError>((project, words))
            })
            .await
            .map_err(ApiError::internal)??;
            Ok(json!({ "project": project, "words": words }))
        }
        LearningRequest::Import { project, words } => {
            let project = repository(&project)?;
            if words.len() > crate::editor::context::MAX_TERMS {
                return Err(ApiError::bad("Too many vocabulary terms"));
            }
            let words = words.into_iter().map(term).collect::<Result<Vec<_>, _>>()?;
            change_learning_settings(app, move |settings| {
                for corrected in words {
                    confirm(
                        settings,
                        LearnedCorrection {
                            id: new_id()?,
                            project: Some(project.clone()),
                            mistaken: None,
                            corrected,
                            target: LearningTarget::Dictionary,
                            history_id: None,
                            history_timestamp: None,
                            owns_global_item: false,
                        },
                    )?;
                }
                Ok(())
            })
        }
        LearningRequest::Undo { id } => {
            change_learning_settings(app, |settings| undo(settings, &id))
        }
    }
}

pub(super) fn list(app: &Backend) -> Value {
    json!(get_settings(app).learned_corrections)
}

fn repository(path: &Path) -> Result<PathBuf, ApiError> {
    if !path.is_absolute() {
        return Err(ApiError::bad("Choose a repository folder"));
    }
    let path = path
        .canonicalize()
        .map_err(|_| ApiError::bad("Repository folder is unavailable"))?;
    let marker = std::fs::symlink_metadata(path.join(".git"))
        .map_err(|_| ApiError::bad("Choose the root of a Git repository"))?;
    if !marker.is_dir() && !marker.is_file() {
        return Err(ApiError::bad("Choose the root of a Git repository"));
    }
    Ok(path)
}

fn term(value: String) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 256 || value.chars().any(char::is_control) {
        return Err(ApiError::bad("Use a single line of 1 to 256 characters"));
    }
    Ok(value.to_owned())
}

fn new_id() -> Result<String, ApiError> {
    Ok(format!(
        "history_{}",
        random_hex::<16>().map_err(ApiError::internal)?
    ))
}

fn confirm(settings: &mut AppSettings, mut item: LearnedCorrection) -> Result<(), ApiError> {
    if item.history_id.is_some() && settings.privacy_mode_ram_only {
        return Err(ApiError(409, RAM_ONLY_CORRECTIONS.into()));
    }
    use LearningTarget::*;
    let pattern = item.mistaken.as_deref().unwrap_or_default();
    let already_applied = match (item.project.as_ref(), item.target) {
        (_, Observation) => false,
        (None, Dictionary) => settings
            .custom_words
            .iter()
            .any(|word| word.to_lowercase() == item.corrected.to_lowercase()),
        (project, Replacement) => {
            let matches = |rule: &crate::settings::ReplacementRule| {
                !rule.is_regex && rule.pattern.to_lowercase() == pattern.to_lowercase()
            };
            let existing = if project.is_some() {
                settings
                    .learned_corrections
                    .iter()
                    .filter(|record| {
                        record.project.as_ref() == project && record.target == Replacement
                    })
                    .map(LearnedCorrection::replacement)
                    .find(matches)
            } else {
                settings
                    .replacement_rules
                    .iter()
                    .find(|rule| matches(rule))
                    .cloned()
            };
            match existing {
                Some(rule)
                    if rule.enabled
                        && !rule.case_sensitive
                        && rule.replacement == item.corrected =>
                {
                    true
                }
                Some(_) => {
                    return Err(ApiError(409, "A replacement already uses this text".into()))
                }
                None => false,
            }
        }
        (Some(project), Dictionary) => settings.learned_corrections.iter().any(|record| {
            record.project.as_ref() == Some(project)
                && record.target == Dictionary
                && record.corrected.to_lowercase() == item.corrected.to_lowercase()
        }),
    };
    let same_observation = settings.learned_corrections.iter().any(|prior| {
        prior.project == item.project
            && prior.mistaken == item.mistaken
            && prior.corrected == item.corrected
            && prior.history_id == item.history_id
            && prior.history_timestamp == item.history_timestamp
    });
    if already_applied && (same_observation || item.history_id.is_none()) {
        return Ok(());
    }
    if already_applied {
        item.target = Observation;
    }
    if item.target == Observation && same_observation {
        return Ok(());
    }
    if item.project.is_none() {
        match item.target {
            Dictionary => update_dictionary(
                &mut settings.custom_words,
                DictionaryArgs {
                    add: vec![item.corrected.clone()],
                    remove: vec![],
                },
            ),
            Replacement => {
                update_automation_item(
                    settings,
                    Operation::UpsertReplacement,
                    json!(item.replacement()),
                )?;
            }
            Observation => {}
        }
        item.owns_global_item = item.target != Observation;
    }
    settings.learned_corrections.push(item);
    Ok(())
}

fn undo(settings: &mut AppSettings, id: &str) -> Result<(), ApiError> {
    let Some(index) = settings
        .learned_corrections
        .iter()
        .position(|item| item.id == id)
    else {
        return Ok(());
    };
    let item = settings.learned_corrections.remove(index);
    if item.owns_global_item {
        match item.target {
            LearningTarget::Dictionary => update_dictionary(
                &mut settings.custom_words,
                DictionaryArgs {
                    add: vec![],
                    remove: vec![item.corrected],
                },
            ),
            LearningTarget::Replacement
                if settings.replacement_rules.contains(&item.replacement()) =>
            {
                update_automation_item(
                    settings,
                    Operation::DeleteReplacement,
                    json!({ "id": item.id }),
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Drop ownership when Automation removes or edits a learned global item.
pub(super) fn reconcile(settings: &mut AppSettings) {
    for item in settings
        .learned_corrections
        .iter_mut()
        .filter(|item| item.owns_global_item)
    {
        item.owns_global_item = match item.target {
            LearningTarget::Dictionary => settings.custom_words.contains(&item.corrected),
            LearningTarget::Replacement => settings.replacement_rules.contains(&item.replacement()),
            LearningTarget::Observation => false,
        };
        if !item.owns_global_item {
            item.target = LearningTarget::Observation;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_toolkit::text::apply_replacement_rules;

    fn correction(id: &str, row: i64, target: LearningTarget) -> LearnedCorrection {
        LearnedCorrection {
            id: id.into(),
            project: None,
            mistaken: Some("hand tea".into()),
            corrected: "Handy".into(),
            target,
            history_id: Some(row),
            history_timestamp: Some(123),
            owns_global_item: false,
        }
    }

    #[tokio::test]
    async fn ram_history_cannot_be_learned_after_leaving_ram_only_mode() {
        let app = Backend::new();
        for project in [None, Some(PathBuf::from("/project"))] {
            let error = run(
                &app,
                LearningRequest::Confirm {
                    history_id: -1,
                    mistaken: "hand tea".into(),
                    corrected: "Handy".into(),
                    target: LearningTarget::Replacement,
                    project,
                },
            )
            .await
            .unwrap_err();
            assert_eq!(error.0, 409);
        }
    }

    #[test]
    fn global_ram_only_mode_blocks_all_persistent_correction_targets() {
        let mut settings = AppSettings {
            privacy_mode_ram_only: true,
            ..AppSettings::default()
        };
        for target in [
            LearningTarget::Observation,
            LearningTarget::Dictionary,
            LearningTarget::Replacement,
        ] {
            let item = correction("private", 1, target);
            assert_eq!(confirm(&mut settings, item).unwrap_err().0, 409);
        }
        assert!(settings.learned_corrections.is_empty());
        assert!(settings.custom_words.is_empty());
        assert!(settings.replacement_rules.is_empty());
    }

    #[test]
    fn repeated_confirmation_creates_one_literal_rule_and_distinct_evidence() {
        let mut settings = AppSettings::default();
        for (id, row) in [("first", 1), ("retry", 1), ("repeat", 2)] {
            confirm(
                &mut settings,
                correction(id, row, LearningTarget::Replacement),
            )
            .unwrap();
        }
        assert_eq!(settings.replacement_rules.len(), 1);
        assert_eq!(settings.learned_corrections.len(), 2);
        assert_eq!(
            apply_replacement_rules("Hand Tea, hand teas", &settings.replacement_rules),
            "Handy, hand teas"
        );
        undo(&mut settings, "first").unwrap();
        assert!(settings.replacement_rules.is_empty());
    }

    #[test]
    fn repository_terms_are_reviewable_and_only_apply_in_the_selected_repository() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("HandyRepo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(
            root.join("ComponentRegistry.swift"),
            "struct SpeechRegistry {}",
        )
        .unwrap();
        assert!(repository(directory.path()).is_err());
        let project = repository(&root).unwrap();
        let candidates = scan_repository_vocabulary(&project);
        assert!(candidates.iter().any(|word| word == "SpeechRegistry"));

        let mut settings = AppSettings::default();
        for id in ["import", "retry"] {
            confirm(
                &mut settings,
                LearnedCorrection {
                    id: id.into(),
                    project: Some(project.clone()),
                    mistaken: None,
                    corrected: "SpeechRegistry".into(),
                    target: LearningTarget::Dictionary,
                    history_id: None,
                    history_timestamp: None,
                    owns_global_item: false,
                },
            )
            .unwrap();
        }
        assert_eq!(settings.learned_corrections.len(), 1);
        assert!(settings.custom_words.is_empty());
        let document = project.join("ComponentRegistry.swift");
        let mut effective = settings.clone();
        crate::history_learning::apply_project_vocabulary(&mut effective, &document);
        assert_eq!(effective.custom_words, ["SpeechRegistry"]);
        undo(&mut settings, "import").unwrap();
        crate::history_learning::apply_project_vocabulary(&mut settings, &document);
        assert!(settings.custom_words.is_empty());
    }

    #[test]
    fn undo_leaves_preexisting_and_independently_readded_words() {
        let mut settings = AppSettings::default();
        settings.custom_words.push("Handy".into());
        confirm(
            &mut settings,
            correction("observation", 1, LearningTarget::Dictionary),
        )
        .unwrap();
        undo(&mut settings, "observation").unwrap();
        assert_eq!(settings.custom_words, ["Handy"]);

        settings.custom_words.clear();
        confirm(
            &mut settings,
            correction("created", 1, LearningTarget::Dictionary),
        )
        .unwrap();
        settings.custom_words.clear();
        reconcile(&mut settings);
        settings.custom_words.push("Handy".into());
        undo(&mut settings, "created").unwrap();
        assert_eq!(settings.custom_words, ["Handy"]);
    }
}
