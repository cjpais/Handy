//! Local Markdown archives for Voice Canvas sessions.

use super::{
    convo::{ConversationMode, VoiceDiagram, VoiceTranscriptEntry},
    plan::LivingPlanDocument,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, Deserialize, Serialize, specta::Type)]
pub struct VoiceSessionRecordSummary {
    pub id: String,
    pub filename: String,
    pub path: String,
    pub title: String,
    pub created_at_ms: i64,
    pub turn_count: usize,
    pub diagram_count: usize,
    pub mode: String,
}

#[derive(Debug, Serialize)]
pub struct VoiceSessionSearchHit {
    pub id: String,
    pub title: String,
    pub path: String,
    pub snippet: String,
    pub score: usize,
}

pub struct VoiceSessionSnapshot<'a> {
    pub created_at_ms: i64,
    pub mode: ConversationMode,
    pub plan: &'a LivingPlanDocument,
    pub diagrams: &'a [VoiceDiagram],
    pub transcript: &'a [VoiceTranscriptEntry],
    pub workspace_path: Option<&'a Path>,
    pub t3_thread_id: Option<&'a str>,
}

pub fn default_sessions_dir(app_data_dir: Option<&Path>) -> PathBuf {
    app_data_dir
        .unwrap_or_else(|| Path::new(""))
        .join("voice/sessions")
}

pub(super) fn safe_slug(title: &str) -> String {
    // Use characters accepted by both filenames and Wiki ingest slugs.
    static ALNUM: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[\p{Ll}\p{Lo}0-9]$").expect("valid slug character class")
    });
    let mut slug = String::new();
    let mut separator = false;
    for ch in title.chars().flat_map(char::to_lowercase) {
        if !ALNUM.is_match(ch.encode_utf8(&mut [0; 4])) {
            separator = !slug.is_empty();
            continue;
        }
        if slug.len() + ch.len_utf8() + usize::from(separator) > 64 {
            break;
        }
        if separator {
            slug.push('-');
            separator = false;
        }
        slug.push(ch);
    }
    if slug.is_empty() {
        slug.push_str("voice-session");
    }
    slug
}

pub fn save_session_record(
    dir: &Path,
    snapshot: &VoiceSessionSnapshot<'_>,
) -> Result<VoiceSessionRecordSummary, String> {
    write_record(dir, snapshot, None).map_err(|err| err.to_string())
}

pub(super) fn update_session_record(
    dir: &Path,
    snapshot: &VoiceSessionSnapshot<'_>,
    previous: &VoiceSessionRecordSummary,
) -> Result<VoiceSessionRecordSummary, String> {
    write_record(dir, snapshot, Some(&previous.id)).map_err(|err| err.to_string())
}

#[derive(Serialize, Deserialize)]
struct Frontmatter {
    id: String,
    title: String,
    created_at_ms: i64,
    mode: String,
    turn_count: usize,
    diagram_count: usize,
    workspace_path: Option<String>,
    t3_thread_id: Option<String>,
}

impl Frontmatter {
    fn summary(self, path: &Path) -> VoiceSessionRecordSummary {
        VoiceSessionRecordSummary {
            id: self.id,
            filename: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: path.to_string_lossy().into_owned(),
            title: self.title,
            created_at_ms: self.created_at_ms,
            turn_count: self.turn_count,
            diagram_count: self.diagram_count,
            mode: self.mode,
        }
    }
}

fn write_record(
    dir: &Path,
    snapshot: &VoiceSessionSnapshot<'_>,
    previous_id: Option<&str>,
) -> io::Result<VoiceSessionRecordSummary> {
    fs::create_dir_all(dir)?;
    let dir = dir.canonicalize()?;
    let date = DateTime::<Utc>::from_timestamp_millis(snapshot.created_at_ms)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid session date"))?;
    let title = snapshot.plan.title.trim();
    let stem = format!("{}-{}", date.format("%Y-%m-%d-%H%M%S"), safe_slug(title));
    let body = render_body(snapshot);
    for sequence in 1_u64.. {
        let id = match previous_id {
            Some(id) => id.to_owned(),
            None if sequence == 1 => stem.clone(),
            None => format!("{stem}-{sequence}"),
        };
        let path = record_path(&dir, &id)?;
        let metadata = Frontmatter {
            id,
            title: title.to_owned(),
            created_at_ms: snapshot.created_at_ms,
            mode: match snapshot.mode {
                ConversationMode::Brainstorm => "brainstorm",
                ConversationMode::PairProgramming => "pair_programming",
                ConversationMode::BackgroundCompanion => "background_companion",
            }
            .into(),
            turn_count: snapshot
                .transcript
                .iter()
                .filter(|turn| turn.role == "user")
                .count(),
            diagram_count: snapshot.diagrams.len(),
            workspace_path: snapshot
                .workspace_path
                .map(|path| path.to_string_lossy().into_owned()),
            t3_thread_id: snapshot.t3_thread_id.map(str::to_owned),
        };
        // JSON scalar values are valid YAML and keep arbitrary titles and paths on one line.
        let fields = serde_json::to_value(&metadata)?;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        writeln!(file, "---")?;
        if let Some(fields) = fields.as_object() {
            for (key, value) in fields {
                writeln!(file, "{key}: {value}")?;
            }
        }
        write!(file, "---\n\n{body}")?;
        file.as_file().sync_all()?;
        if previous_id.is_some() {
            file.persist(&path)?;
        } else if let Err(error) = file.persist_noclobber(&path) {
            if error.error.kind() == io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(error.error);
        }
        return Ok(metadata.summary(&path));
    }
    unreachable!("archive filename sequence exhausted")
}

pub fn create_immutable_snapshot(dir: &Path, source_path: &Path) -> Result<PathBuf, String> {
    let copy = || -> io::Result<PathBuf> {
        let stem = source_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Invalid archive filename")
            })?;
        let snapshots = dir.join("snapshots");
        fs::create_dir_all(&snapshots)?;
        let snapshots = snapshots.canonicalize()?;
        let mut source = fs::File::open(source_path)?;
        let mut snapshot = tempfile::NamedTempFile::new_in(&snapshots)?;
        io::copy(&mut source, &mut snapshot)?;
        for timestamp_ms in Utc::now().timestamp_millis().. {
            let path = snapshots.join(format!("{stem}-{timestamp_ms}.md"));
            match snapshot.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    snapshot = error.file;
                }
                Err(error) => return Err(error.error),
            }
        }
        unreachable!("snapshot timestamp sequence exhausted")
    };
    copy().map_err(|err| format!("Could not snapshot the voice archive: {err}"))
}

fn render_body(snapshot: &VoiceSessionSnapshot<'_>) -> String {
    use std::fmt::Write as _;
    let mut body = format!(
        "## Living Plan\n\n{}\n## Mermaid Diagrams\n\n",
        snapshot.plan.to_markdown()
    );
    for diagram in snapshot.diagrams {
        let fence = "`".repeat(
            diagram
                .mermaid
                .split(|ch| ch != '`')
                .map(str::len)
                .max()
                .unwrap_or(0)
                .max(2)
                + 1,
        );
        let _ = writeln!(
            body,
            "### {}\n\n{fence}mermaid\n{}\n{fence}\n",
            diagram.title, diagram.mermaid
        );
    }
    body.push_str("## Transcript\n\n");
    for turn in snapshot.transcript {
        let interrupted = if turn.interrupted {
            " (interrupted)"
        } else {
            ""
        };
        let _ = writeln!(body, "### {}{interrupted}\n\n{}\n", turn.role, turn.content);
        if !turn.tools_used.is_empty() {
            let _ = writeln!(body, "Tools: {}\n", turn.tools_used.join(", "));
        }
    }
    body
}

fn record_path(dir: &Path, id: &str) -> io::Result<PathBuf> {
    if id.is_empty() || !id.chars().all(|ch| ch.is_alphanumeric() || ch == '-') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid voice session record ID",
        ));
    }
    Ok(dir.join(format!("{id}.md")))
}

pub fn read_session_record(dir: &Path, id: &str) -> Result<String, String> {
    let read = || -> io::Result<String> {
        let path = record_path(dir, id)?;
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Voice session record must be a regular file",
            ));
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let mut file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Voice session record must be a regular file",
            ));
        }
        let mut content = String::new();
        file.read_to_string(&mut content)?;
        Ok(content)
    };
    read().map_err(|err| err.to_string())
}

fn parse_record<'a>(id: &str, content: &'a str) -> Option<(Frontmatter, &'a str)> {
    let (header, body) = content.strip_prefix("---\n")?.split_once("\n---\n")?;
    let fields = header
        .lines()
        .map(|line| {
            let (key, value) = line.split_once(": ")?;
            Some((key.to_owned(), serde_json::from_str(value).ok()?))
        })
        .collect::<Option<serde_json::Map<_, _>>>()?;
    let metadata: Frontmatter = serde_json::from_value(fields.into()).ok()?;
    (metadata.id == id).then_some((metadata, body))
}

pub(crate) fn read_session_body(dir: &Path, id: &str) -> Result<String, String> {
    let mut content = read_session_record(dir, id)?;
    let (_, body) = parse_record(id, &content).ok_or("Invalid voice session record")?;
    content.drain(..content.len() - body.len());
    Ok(content)
}

fn records(dir: &Path) -> impl Iterator<Item = (VoiceSessionRecordSummary, String)> {
    let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
    fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(move |entry| {
            let path = entry.path();
            if path.extension()?.to_str()? != "md" {
                return None;
            }
            let id = path.file_stem()?.to_str()?;
            let content = read_session_record(&dir, id).ok()?;
            let (metadata, body) = parse_record(id, &content)?;
            Some((metadata.summary(&path), body.to_owned()))
        })
}

pub(super) fn find_session_record(
    dir: &Path,
    id: &str,
) -> Result<VoiceSessionRecordSummary, String> {
    let dir = dir.canonicalize().map_err(|err| err.to_string())?;
    let content = read_session_record(&dir, id)?;
    let (metadata, _) = parse_record(id, &content).ok_or("Invalid voice session record")?;
    let path = record_path(&dir, id).map_err(|err| err.to_string())?;
    Ok(metadata.summary(&path))
}

pub fn list_session_records(dir: &Path, limit: usize) -> Vec<VoiceSessionRecordSummary> {
    let mut summaries: Vec<_> = records(dir).map(|(summary, _)| summary).collect();
    summaries.sort_by_key(|summary| Reverse((summary.created_at_ms, summary.id.clone())));
    summaries.truncate(limit);
    summaries
}

pub fn search_session_records(dir: &Path, query: &str, limit: usize) -> Vec<VoiceSessionSearchHit> {
    if limit == 0 || query.trim().is_empty() {
        return Vec::new();
    }
    let query = query.to_lowercase();
    let terms: BTreeSet<_> = query.split_whitespace().collect();
    let mut matches = Vec::new();
    for (summary, body) in records(dir) {
        let title = summary.title.to_lowercase();
        let searchable = body
            .lines()
            .filter(|line| {
                !matches!(
                    *line,
                    "## Living Plan"
                        | "## Mermaid Diagrams"
                        | "## Transcript"
                        | "## Goal"
                        | "## Decisions"
                        | "## Architecture"
                        | "## Open Questions"
                        | "## Next Steps"
                        | "### user"
                        | "### assistant"
                        | "### user (interrupted)"
                        | "### assistant (interrupted)"
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let text = searchable.to_lowercase();
        if !terms
            .iter()
            .all(|term| title.contains(term) || text.contains(term))
        {
            continue;
        }
        let score = terms
            .iter()
            .map(|term| 3 * usize::from(title.contains(term)) + text.matches(term).count())
            .sum();
        let line = body
            .lines()
            .filter(|line| !line.trim().starts_with('#'))
            .find(|line| {
                let lower = line.to_lowercase();
                terms.iter().any(|term| lower.contains(term))
            })
            .unwrap_or(&summary.title);
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        let lower = line.to_lowercase();
        let start = terms
            .iter()
            .filter_map(|term| lower.find(term))
            .min()
            .map_or(0, |offset| {
                lower[..offset].chars().count().saturating_sub(50)
            });
        let excerpt = line.chars().skip(start).take(178);
        let mut snippet = String::new();
        if start > 0 {
            snippet.push('…');
        }
        snippet.extend(excerpt);
        if line.chars().nth(start + 178).is_some() {
            snippet.push('…');
        }
        matches.push((
            summary.created_at_ms,
            VoiceSessionSearchHit {
                id: summary.id,
                title: summary.title,
                path: summary.path,
                snippet,
                score,
            },
        ));
    }
    matches.sort_by_key(|(created, hit)| (Reverse(hit.score), Reverse(*created), hit.id.clone()));
    matches
        .into_iter()
        .take(limit)
        .map(|(_, hit)| hit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot<'a>(
        plan: &'a LivingPlanDocument,
        diagrams: &'a [VoiceDiagram],
        transcript: &'a [VoiceTranscriptEntry],
    ) -> VoiceSessionSnapshot<'a> {
        VoiceSessionSnapshot {
            created_at_ms: 1_700_000_000_123,
            mode: ConversationMode::PairProgramming,
            plan,
            diagrams,
            transcript,
            workspace_path: Some(Path::new("/work/a \"quote\"")),
            t3_thread_id: Some("thread-123"),
        }
    }

    #[test]
    fn saves_metadata_plan_mermaid_and_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let dir = default_sessions_dir(Some(temp.path()));
        assert_eq!(dir, temp.path().join("voice/sessions"));
        let mut plan = LivingPlanDocument::new("Café: \"Voice\"\n---");
        plan.goal = "Ship an archive".into();
        let diagrams = [VoiceDiagram {
            id: "flow".into(),
            title: "Archive flow".into(),
            mermaid: "graph TD\na --> b".into(),
            updated_at_ms: 1,
        }];
        let transcript = [VoiceTranscriptEntry {
            id: 1,
            role: "user".into(),
            content: "Save the audio notes".into(),
            interrupted: true,
            tools_used: vec!["save_voice_record".into()],
            timestamp_ms: 2,
        }];
        let record = save_session_record(&dir, &snapshot(&plan, &diagrams, &transcript)).unwrap();
        assert_eq!(record.filename, "2023-11-14-221320-café-voice.md");
        assert_eq!(record.turn_count, 1);
        assert_eq!(record.diagram_count, 1);
        assert_eq!(record.mode, "pair_programming");
        let content = read_session_record(&dir, &record.id).unwrap();
        let (metadata, _) = parse_record(&record.id, &content).unwrap();
        assert_eq!(
            metadata.workspace_path.as_deref(),
            Some("/work/a \"quote\"")
        );
        assert_eq!(metadata.t3_thread_id.as_deref(), Some("thread-123"));
        let body = read_session_body(&dir, &record.id).unwrap();
        assert!(body.trim_start().starts_with("## Living Plan"));
        assert!(!body.contains("thread-123"));
        assert!(body.contains("Save the audio notes"));
        assert!(content.contains("## Living Plan\n\n"));
        assert!(content.contains("Ship an archive"));
        assert!(content.contains("```mermaid\ngraph TD\na --> b\n```"));
        assert!(content.contains("## Transcript\n\n### user (interrupted)\n\nSave the audio notes"));
        let listed = list_session_records(&dir, 1);
        assert_eq!(listed[0].title, plan.title);
        assert_eq!(listed[0].path, record.path);
    }

    #[test]
    fn assigns_unique_filenames_and_updates_the_existing_record() {
        let dir = tempfile::tempdir().unwrap();
        let plan = LivingPlanDocument::new("Same title");
        let mut snap = snapshot(&plan, &[], &[]);
        let earlier = save_session_record(dir.path(), &snap).unwrap();
        snap.created_at_ms += 100;
        let later = save_session_record(dir.path(), &snap).unwrap();
        assert_ne!(earlier.id, later.id);
        assert_eq!(list_session_records(dir.path(), 1)[0].id, later.id);

        let new_plan = LivingPlanDocument::new("Renamed plan");
        snap.plan = &new_plan;
        let updated = update_session_record(dir.path(), &snap, &later).unwrap();
        assert_eq!(updated.id, later.id);
        assert_eq!(list_session_records(dir.path(), 10).len(), 2);
        assert_eq!(
            find_session_record(dir.path(), &later.id).unwrap().title,
            new_plan.title
        );
    }

    #[test]
    fn snapshots_survive_live_archive_updates() {
        let dir = tempfile::tempdir().unwrap();
        let original_plan = LivingPlanDocument::new("Original plan");
        let record = save_session_record(dir.path(), &snapshot(&original_plan, &[], &[])).unwrap();
        let source = Path::new(&record.path);
        let original = fs::read(source).unwrap();
        let first = create_immutable_snapshot(dir.path(), source).unwrap();

        let revised_plan = LivingPlanDocument::new("Revised plan");
        update_session_record(dir.path(), &snapshot(&revised_plan, &[], &[]), &record).unwrap();
        let second = create_immutable_snapshot(dir.path(), source).unwrap();

        assert_eq!(
            first.parent(),
            Some(
                dir.path()
                    .canonicalize()
                    .unwrap()
                    .join("snapshots")
                    .as_path()
            )
        );
        assert_ne!(first, second);
        assert_eq!(fs::read(first).unwrap(), original);
        assert_eq!(fs::read(second).unwrap(), fs::read(source).unwrap());
        assert_eq!(list_session_records(dir.path(), 10).len(), 1);
    }

    #[test]
    fn search_matches_all_terms_and_ranks_title_hits() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = LivingPlanDocument::new("Voice ARCHIVE");
        first.goal = format!("{} Mermaid figures", "text ".repeat(100));
        let mut second = LivingPlanDocument::new("Another session");
        second.goal = "Draft a Mermaid archive".into();
        let partial = LivingPlanDocument::new("Archive only");
        let record = save_session_record(dir.path(), &snapshot(&first, &[], &[])).unwrap();
        save_session_record(dir.path(), &snapshot(&second, &[], &[])).unwrap();
        save_session_record(dir.path(), &snapshot(&partial, &[], &[])).unwrap();

        let results = search_session_records(dir.path(), "MERMAID archive archive", 10);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].id, record.id);
        assert!(results[0].snippet.contains("Mermaid"));
        assert!(results[0].snippet.chars().count() <= 180);
        assert_eq!(
            search_session_records(dir.path(), "mermaid archive", 1).len(),
            1
        );
        assert!(search_session_records(dir.path(), "   ", 10).is_empty());
        assert!(search_session_records(dir.path(), "archive", 0).is_empty());
    }

    #[test]
    fn slug_is_safe_lowercase_and_bounded() {
        assert_eq!(safe_slug("../ПРИВЕТ\\Café: test 🚀"), "привет-café-test");
        assert_eq!(safe_slug(" -../🦀 "), "voice-session");
        let slug = safe_slug(&"漢".repeat(100));
        assert!(slug.len() <= 64);
        assert!(slug.chars().all(char::is_alphanumeric));
    }

    #[test]
    fn rejects_path_traversal_and_non_records() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("archive");
        fs::create_dir(&dir).unwrap();
        let outside = root.path().join("outside.md");
        fs::write(&outside, "private").unwrap();
        for id in [
            "../outside",
            "..\\outside",
            "outside.md",
            "a..b",
            "sub/d",
            "",
            "/outside",
        ] {
            assert!(read_session_record(&dir, id).is_err(), "{id:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside, dir.join("alias.md")).unwrap();
            assert!(read_session_record(&dir, "alias").is_err());
        }
        fs::write(dir.join("unrelated.md"), "ordinary Markdown").unwrap();
        assert!(list_session_records(&dir, 10).is_empty());
    }
}
