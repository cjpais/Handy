//! Living Plan document for Voice Brainstorm Mode.
//! Persists structured decisions, architecture notes, open questions, and next steps
//! to a markdown file and extracts/strips `<plan_update>{...}</plan_update>` blocks
//! from assistant replies so structured metadata is never spoken aloud.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::LazyLock,
};

static PLAN_UPDATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)<plan_update>\s*(\{.*?\})\s*</plan_update>").expect("valid plan_update regex")
});

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LivingPlanDocument {
    pub title: String,
    pub goal: String,
    pub decisions: Vec<String>,
    pub architecture: Vec<String>,
    pub open_questions: Vec<String>,
    pub next_steps: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanPatch {
    pub title: Option<String>,
    pub goal: Option<String>,
    #[serde(default)]
    pub add_decisions: Vec<String>,
    #[serde(default)]
    pub add_architecture: Vec<String>,
    #[serde(default)]
    pub add_open_questions: Vec<String>,
    #[serde(default)]
    pub resolve_open_questions: Vec<String>,
    #[serde(default)]
    pub add_next_steps: Vec<String>,
}

impl LivingPlanDocument {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    pub fn apply_patch(&mut self, patch: PlanPatch) -> bool {
        let mut changed = false;
        if let Some(title) = patch
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            if self.title != title {
                self.title = title;
                changed = true;
            }
        }
        if let Some(goal) = patch
            .goal
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            if self.goal != goal {
                self.goal = goal;
                changed = true;
            }
        }
        changed |= push_unique(&mut self.decisions, patch.add_decisions);
        changed |= push_unique(&mut self.architecture, patch.add_architecture);
        changed |= push_unique(&mut self.open_questions, patch.add_open_questions);
        changed |= push_unique(&mut self.next_steps, patch.add_next_steps);

        if !patch.resolve_open_questions.is_empty() {
            let before = self.open_questions.len();
            let needles: Vec<String> = patch
                .resolve_open_questions
                .into_iter()
                .map(|q| q.trim().to_lowercase())
                .filter(|q| !q.is_empty())
                .collect();
            self.open_questions.retain(|existing| {
                let lower = existing.to_lowercase();
                !needles.iter().any(|needle| lower.contains(needle))
            });
            if self.open_questions.len() != before {
                changed = true;
            }
        }
        changed
    }

    pub fn to_markdown(&self) -> String {
        let title = if self.title.trim().is_empty() {
            "Voice Brainstorm Plan"
        } else {
            self.title.trim()
        };
        let mut out = format!("# {title}\n\n");
        if !self.goal.trim().is_empty() {
            out.push_str("## Goal\n\n");
            out.push_str(self.goal.trim());
            out.push_str("\n\n");
        }
        write_section(&mut out, "Decisions", &self.decisions);
        write_section(&mut out, "Architecture", &self.architecture);
        write_section(&mut out, "Open Questions", &self.open_questions);
        write_section(&mut out, "Next Steps", &self.next_steps);
        out
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("Failed creating plan directory '{}': {e}", parent.display())
            })?;
        }
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|e| format!("Failed creating temp plan file: {e}"))?;
        tmp.write_all(self.to_markdown().as_bytes())
            .map_err(|e| format!("Failed writing plan markdown: {e}"))?;
        tmp.as_file()
            .sync_all()
            .map_err(|e| format!("Failed syncing plan file: {e}"))?;
        tmp.persist(path)
            .map_err(|e| format!("Failed persisting plan '{}': {}", path.display(), e.error))?;
        Ok(())
    }
}

fn push_unique(target: &mut Vec<String>, items: Vec<String>) -> bool {
    let mut changed = false;
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !target
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            target.push(trimmed.to_string());
            changed = true;
        }
    }
    changed
}

fn write_section(out: &mut String, heading: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("## {heading}\n\n"));
    for item in items {
        out.push_str(&format!("- {item}\n"));
    }
    out.push('\n');
}

/// Extract any `<plan_update>{...}</plan_update>` blocks from an assistant reply
/// and return `(spoken_text_without_tags, parsed_patches)`.
pub fn extract_plan_updates(raw: &str) -> (String, Vec<PlanPatch>) {
    let mut patches = Vec::new();
    for caps in PLAN_UPDATE_RE.captures_iter(raw) {
        if let Some(json_str) = caps.get(1).map(|m| m.as_str()) {
            if let Ok(patch) = serde_json::from_str::<PlanPatch>(json_str) {
                patches.push(patch);
            }
        }
    }
    let spoken = PLAN_UPDATE_RE.replace_all(raw, "").trim().to_string();
    (spoken, patches)
}

pub fn default_plan_path(app_data_dir: Option<&Path>) -> Option<PathBuf> {
    app_data_dir.map(|dir| dir.join("voice").join("living-plan.md"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plan_update_tags_and_strips_them_from_spoken_text() {
        let reply = "Отлично, фиксирую тарифы по локациям. Первая локация бесплатная?\n<plan_update>{\"goal\":\"B2B subscriptions\",\"add_decisions\":[\"Pricing is per-location with three tiers\"],\"add_open_questions\":[\"Should the first location be free?\"]}</plan_update>";
        let (spoken, patches) = extract_plan_updates(reply);
        assert_eq!(
            spoken,
            "Отлично, фиксирую тарифы по локациям. Первая локация бесплатная?"
        );
        assert_eq!(patches.len(), 1);

        let mut doc = LivingPlanDocument::new("Checkin Subscriptions");
        assert!(doc.apply_patch(patches[0].clone()));
        assert_eq!(doc.goal, "B2B subscriptions");
        assert_eq!(
            doc.decisions,
            vec!["Pricing is per-location with three tiers"]
        );
        assert_eq!(
            doc.open_questions,
            vec!["Should the first location be free?"]
        );

        // Resolving an open question removes it idempotently.
        assert!(doc.apply_patch(PlanPatch {
            add_decisions: vec!["First location is free".into()],
            resolve_open_questions: vec!["first location".into()],
            ..PlanPatch::default()
        }));
        assert!(doc.open_questions.is_empty());
        assert_eq!(doc.decisions.len(), 2);

        let md = doc.to_markdown();
        assert!(md.contains("# Checkin Subscriptions"));
        assert!(md.contains("- Pricing is per-location with three tiers"));
        assert!(md.contains("- First location is free"));
    }

    #[test]
    fn saves_living_plan_atomically_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plan.md");
        let mut doc = LivingPlanDocument::new("Demo");
        doc.apply_patch(PlanPatch {
            add_next_steps: vec!["Update entitlement calculation".into()],
            ..PlanPatch::default()
        });
        doc.save_atomic(&path).unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.contains("# Demo"));
        assert!(saved.contains("- Update entitlement calculation"));
    }
}
