use crate::runtime::Backend as EngineContext;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, Utc};
use log::{debug, error, info, warn};
use rusqlite::{params, Connection, OptionalExtension};
use rusqlite_migration::{MigrationDefinitionError, Migrations, M};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::language_detection::{LanguageDecision, LanguageSource};
use crate::settings::RecordingRetentionPeriod;

use super::transcription::TimedSegment;
use super::transcription_jobs::TranscriptionJobStatus;

/// Database migrations for transcription history.
/// Each migration is applied in order. The library tracks which migrations
/// have been applied using SQLite's user_version pragma.
///
/// Note: For users upgrading from SQLx, migrate_from_sqlx()
/// converts the old _sqlx_migrations table tracking to the user_version pragma,
/// ensuring migrations don't re-run on existing databases.
static MIGRATIONS: &[M] = &[
    M::up(
        "CREATE TABLE IF NOT EXISTS transcription_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_name TEXT NOT NULL,
            timestamp INTEGER NOT NULL,
            saved BOOLEAN NOT NULL DEFAULT 0,
            title TEXT NOT NULL,
            transcription_text TEXT NOT NULL
        );",
    ),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_processed_text TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_prompt TEXT;"),
    M::up("ALTER TABLE transcription_history ADD COLUMN post_process_requested BOOLEAN NOT NULL DEFAULT 0;"),
];

/// Nullable columns added outside [`MIGRATIONS`]; see
/// [`HistoryManager::apply_migrations`].
const ADDED_COLUMNS: &[&str] = &[
    "source_name",
    "language",
    "language_source",
    "timed_segments",
    "import_path",
    "job_outcome",
    "watch_folder",
    "watch_revision",
];

/// Every column a [`HistoryEntry`] is read from.
const ENTRY_COLUMNS: &str = "id, file_name, timestamp, saved, title, transcription_text, \
    post_processed_text, post_process_prompt, post_process_requested, source_name, language, \
    language_source, timed_segments IS NOT NULL AS has_timed_segments, \
    import_path IS NOT NULL AS audio_pending, job_outcome";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaginatedHistory {
    pub entries: Vec<HistoryEntry>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum HistoryUpdatePayload {
    #[serde(rename = "added")]
    Added { entry: HistoryEntry },
    #[serde(rename = "updated")]
    Updated { entry: HistoryEntry },
    #[serde(rename = "deleted")]
    Deleted { id: i64 },
    #[serde(rename = "toggled")]
    Toggled { id: i64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub file_name: String,
    pub timestamp: i64,
    pub saved: bool,
    pub title: String,
    pub transcription_text: String,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub post_process_requested: bool,
    /// The name of the file this entry was transcribed from; `None` for a
    /// dictation.
    pub source_name: Option<String>,
    /// The language it was transcribed in, when known.
    pub language: Option<String>,
    /// How that language was chosen; `None` before it was recorded.
    pub language_source: Option<LanguageSource>,
    #[serde(default)]
    pub has_timed_segments: bool,
    #[serde(default)]
    pub audio_pending: bool,
    #[serde(default)]
    pub job_outcome: Option<TranscriptionJobStatus>,
}

#[derive(Debug)]
pub(super) struct DiskJobsPaused;

impl std::fmt::Display for DiskJobsPaused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(
            "File transcription and disk retries are disabled while RAM-only privacy mode is active",
        )
    }
}

impl std::error::Error for DiskJobsPaused {}

pub struct HistoryManager {
    app_handle: EngineContext,
    recordings_dir: PathBuf,
    db_path: PathBuf,
    ram: Mutex<RamHistory>,
}

pub(super) struct WatchedImport<'a> {
    pub folder: &'a Path,
    pub fingerprint: &'a str,
    pub revision: &'a str,
}

pub(super) struct ImportSource {
    pub path: PathBuf,
    pub watch_revision: Option<String>,
}

#[derive(Default)]
struct RamHistory {
    entries: VecDeque<HistoryEntry>,
    last_id: i64,
}

impl RamHistory {
    fn insert(&mut self, mut entry: HistoryEntry, limit: usize) -> Option<HistoryEntry> {
        self.entries.truncate(limit.saturating_sub(1));
        if limit == 0 {
            return None;
        }
        self.last_id -= 1;
        entry.id = self.last_id;
        entry.file_name.clear();
        self.entries.push_front(entry.clone());
        Some(entry)
    }

    fn page(&self, cursor: Option<i64>) -> impl Iterator<Item = &HistoryEntry> {
        self.entries
            .iter()
            .filter(move |entry| cursor.is_none_or(|id| id < 0 && entry.id > id))
    }
}

enum RetentionCutoff {
    Count(usize),
    Timestamp(i64),
}

/// A transcription's language as its two columns.
fn split_language(language: Option<LanguageDecision>) -> (Option<String>, Option<LanguageSource>) {
    match language {
        Some(decision) => (decision.language, Some(decision.source)),
        None => (None, None),
    }
}

impl HistoryManager {
    pub fn new(app_handle: &EngineContext) -> Result<Self> {
        // Create recordings directory in app data dir
        let app_data_dir = crate::portable::app_data_dir(app_handle)?;
        let recordings_dir = app_data_dir.join("recordings");
        let db_path = app_data_dir.join("history.db");

        // Ensure recordings directory exists
        if !recordings_dir.exists() {
            fs::create_dir_all(&recordings_dir)?;
            debug!("Created recordings directory: {:?}", recordings_dir);
        }

        let manager = Self {
            app_handle: app_handle.clone(),
            recordings_dir,
            db_path,
            ram: Mutex::default(),
        };

        // Initialize database and run migrations synchronously
        manager.init_database()?;

        Ok(manager)
    }

    fn init_database(&self) -> Result<()> {
        info!("Initializing database at {:?}", self.db_path);

        let mut conn = Connection::open(&self.db_path)?;

        // Handle migration from SQLx to rusqlite_migration
        // SQLx used _sqlx_migrations table, rusqlite_migration uses user_version pragma
        self.migrate_from_sqlx(&conn)?;

        // Validate migrations in debug builds
        #[cfg(debug_assertions)]
        Migrations::new(MIGRATIONS.to_vec())
            .validate()
            .expect("Invalid migrations");

        // Get current version before migration
        let version_before: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        debug!("Database version before migration: {}", version_before);

        Self::apply_migrations(&mut conn)?;

        // Get version after migration
        let version_after: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if version_after > version_before {
            info!(
                "Database migrated from version {} to {}",
                version_before, version_after
            );
        } else {
            debug!("Database already at latest version {}", version_after);
        }

        Ok(())
    }

    /// Bring the schema up to date. A newer Handy's database opens as is:
    /// migrations only add columns, and every query names its columns.
    fn apply_migrations(conn: &mut Connection) -> Result<()> {
        match Migrations::new(MIGRATIONS.to_vec()).to_latest(conn) {
            Err(rusqlite_migration::Error::MigrationDefinition(
                MigrationDefinitionError::DatabaseTooFarAhead,
            )) => {
                warn!("history.db is from a newer version of Handy; opening it without migrating")
            }
            other => other?,
        }

        // Not a migration: a higher user_version makes released builds refuse
        // the database, while an extra nullable column is invisible to them.
        let tx = conn.transaction()?;
        let needs_watch_provenance = !Self::has_column(&tx, "watch_revision")?;
        for column in ADDED_COLUMNS {
            if !Self::has_column(&tx, column)? {
                tx.execute(
                    &format!("ALTER TABLE transcription_history ADD COLUMN {column} TEXT"),
                    [],
                )?;
                info!("Added the {column} column to transcription history");
            }
        }

        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS history_retention_idx
                ON transcription_history (timestamp DESC, id DESC)
                WHERE saved = 0 AND source_name IS NULL;
             CREATE INDEX IF NOT EXISTS history_file_name_idx
                ON transcription_history (file_name);
             CREATE TABLE IF NOT EXISTS history_watched_folders (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS history_watched_imports (fingerprint TEXT PRIMARY KEY);",
        )?;
        if needs_watch_provenance {
            // Older databases recorded fingerprints without linking them to entries.
            // Pending paths in those databases need a new, explicit import.
            tx.execute(
                "UPDATE transcription_history SET watch_revision = ''
                 WHERE import_path IS NOT NULL
                   AND EXISTS (SELECT 1 FROM history_watched_imports)",
                [],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn has_column(conn: &Connection, name: &str) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('transcription_history') WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?)
    }

    /// Migrate from SQLx's migration tracking to rusqlite_migration's.
    /// SQLx used a _sqlx_migrations table, while rusqlite_migration uses
    /// SQLite's user_version pragma. This function checks if the old system was in use
    /// and sets the user_version accordingly so migrations don't re-run.
    fn migrate_from_sqlx(&self, conn: &Connection) -> Result<()> {
        // Check if the old _sqlx_migrations table exists
        let has_sqlx_migrations: bool = conn
            .query_row(
                "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(false);

        if !has_sqlx_migrations {
            return Ok(());
        }

        // Check current user_version
        let current_version: i32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if current_version > 0 {
            // Already migrated to rusqlite_migration system
            return Ok(());
        }

        // Get the highest version from the old migrations table
        let old_version: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM _sqlx_migrations WHERE success = 1",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);

        if old_version > 0 {
            info!(
                "Migrating from SQLx (version {}) to rusqlite_migration",
                old_version
            );

            // Set user_version to match the old migration state
            conn.pragma_update(None, "user_version", old_version)?;

            // Optionally drop the old migrations table (keeping it doesn't hurt)
            // conn.execute("DROP TABLE IF EXISTS _sqlx_migrations", [])?;

            info!(
                "Migration tracking converted: user_version set to {}",
                old_version
            );
        }

        Ok(())
    }

    fn get_connection(&self) -> Result<Connection> {
        Ok(Connection::open(&self.db_path)?)
    }

    fn map_history_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
        Ok(HistoryEntry {
            id: row.get("id")?,
            file_name: row.get("file_name")?,
            timestamp: row.get("timestamp")?,
            saved: row.get("saved")?,
            title: row.get("title")?,
            transcription_text: row.get("transcription_text")?,
            post_processed_text: row.get("post_processed_text")?,
            post_process_prompt: row.get("post_process_prompt")?,
            post_process_requested: row.get("post_process_requested")?,
            source_name: row.get("source_name")?,
            language: row.get("language")?,
            language_source: row
                .get::<_, Option<String>>("language_source")?
                .as_deref()
                .and_then(LanguageSource::parse),
            has_timed_segments: row.get("has_timed_segments")?,
            audio_pending: row.get("audio_pending")?,
            job_outcome: row
                .get::<_, Option<String>>("job_outcome")?
                .and_then(|json| serde_json::from_str(&json).ok()),
        })
    }

    pub fn recordings_dir(&self) -> &std::path::Path {
        &self.recordings_dir
    }

    /// Save a new dictation. Disk-backed entries require an existing WAV file.
    /// `timestamp` is the capture time in UTC epoch seconds.
    #[allow(clippy::too_many_arguments)]
    pub fn save_entry(
        &self,
        file_name: String,
        transcription_text: String,
        post_process_requested: bool,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        language: Option<LanguageDecision>,
        timed_segments: Option<Vec<TimedSegment>>,
        ram_limit: Option<usize>,
        timestamp: i64,
    ) -> Result<()> {
        let (language, language_source) = split_language(language);
        let mut entry = HistoryEntry {
            id: 0,
            file_name,
            timestamp,
            saved: false,
            title: String::new(),
            transcription_text,
            post_processed_text,
            post_process_prompt,
            post_process_requested,
            source_name: None,
            language,
            language_source,
            has_timed_segments: false,
            audio_pending: false,
            job_outcome: None,
        };
        if let Some(limit) = ram_limit {
            entry.title = self.format_timestamp_title(entry.timestamp);
            let mut ram = self.ram.lock().unwrap_or_else(PoisonError::into_inner);
            let expired = ram
                .entries
                .iter()
                .skip(limit.saturating_sub(1))
                .map(|entry| entry.id)
                .collect();
            let saved = ram.insert(entry, limit);
            drop(ram);
            crate::events::publish_history_deleted(&self.app_handle, expired);
            if let Some(entry) = saved {
                self.announce_added(entry);
            }
            return Ok(());
        }

        let mut conn = self.get_connection()?;
        let timed_segments = timed_segments
            .map(|segments| serde_json::to_string(&segments))
            .transpose()?;
        entry.has_timed_segments = timed_segments.is_some();
        self.announce_added(self.insert_entry(&conn, entry, None, timed_segments.as_deref())?);
        if let Some(cutoff) = self.retention_cutoff() {
            self.cleanup_with_conn(&mut conn, cutoff)?;
        }
        Ok(())
    }

    pub(crate) fn ensure_disk_jobs_allowed(&self) -> Result<()> {
        if crate::settings::get_settings(&self.app_handle).privacy_mode_ram_only {
            return Err(DiskJobsPaused.into());
        }
        Ok(())
    }

    /// Commit a file's recording and its entry together when disk jobs are allowed.
    pub(crate) fn save_file_entry(
        &self,
        file_name: String,
        source_name: String,
        staged: tempfile::NamedTempFile,
    ) -> Result<HistoryEntry> {
        crate::settings::with_disk_job_settings(|| {
            self.ensure_disk_jobs_allowed()?;
            let entry = self.save_file_entry_with(
                &mut self.get_connection()?,
                file_name,
                source_name,
                staged,
                false,
                |_, _| Ok(()),
            )?;
            self.announce_added(entry.clone());
            Ok(entry)
        })
    }

    /// Save the recording and commit its History row and metadata under the disk job settings lock.
    pub(crate) fn save_file_entry_with(
        &self,
        conn: &mut Connection,
        file_name: String,
        source_name: String,
        staged: tempfile::NamedTempFile,
        saved: bool,
        insert_metadata: impl FnOnce(&rusqlite::Transaction<'_>, i64) -> Result<()>,
    ) -> Result<HistoryEntry> {
        let recording = self.get_audio_file_path(&file_name);
        Self::publish_file_audio(&recording, staged)?;
        let entry = (|| {
            let tx = conn.transaction()?;
            let entry = self.insert_entry(
                &tx,
                HistoryEntry {
                    id: 0,
                    file_name,
                    timestamp: Utc::now().timestamp(),
                    saved,
                    title: String::new(),
                    transcription_text: String::new(),
                    post_processed_text: None,
                    post_process_prompt: None,
                    post_process_requested: false,
                    source_name: Some(source_name),
                    language: None,
                    language_source: None,
                    has_timed_segments: false,
                    audio_pending: false,
                    job_outcome: None,
                },
                None,
                None,
            )?;
            insert_metadata(&tx, entry.id)?;
            tx.commit()?;
            Ok(entry)
        })();
        if entry.is_err() {
            remove_failed_import(&recording);
        }
        entry
    }

    #[cfg(test)]
    pub(crate) fn new_for_file_save_test(path: &Path) -> Self {
        let history = Self {
            app_handle: crate::settings::backend_with_settings(crate::settings::AppSettings {
                privacy_mode_ram_only: false,
                ..Default::default()
            }),
            recordings_dir: path.join("recordings"),
            db_path: path.join("history.db"),
            ram: Mutex::default(),
        };
        fs::create_dir_all(&history.recordings_dir).unwrap();
        history.init_database().unwrap();
        history
    }

    pub(super) fn queue_file_entry(
        &self,
        source: &Path,
        watched: Option<WatchedImport<'_>>,
    ) -> Result<Option<HistoryEntry>> {
        crate::settings::with_disk_job_settings(|| {
            self.ensure_disk_jobs_allowed()?;
            let mut conn = self.get_connection()?;
            let tx = conn.transaction()?;
            if let Some(watched) = &watched {
                let active = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM history_watched_folders WHERE path = ?1)",
                    [watched.folder.to_string_lossy()],
                    |row| row.get::<_, bool>(0),
                )?;
                if !active
                    || tx.execute(
                        "INSERT OR IGNORE INTO history_watched_imports (fingerprint) VALUES (?1)",
                        [watched.fingerprint],
                    )? == 0
                {
                    return Ok(None);
                }
            }
            let source_name = source
                .file_name()
                .unwrap_or(source.as_os_str())
                .to_string_lossy()
                .into_owned();
            let entry = self.insert_entry(
                &tx,
                HistoryEntry {
                    id: 0,
                    file_name: format!(
                        "handy-file-{}.wav",
                        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
                    ),
                    timestamp: Utc::now().timestamp(),
                    saved: false,
                    title: String::new(),
                    transcription_text: String::new(),
                    post_processed_text: None,
                    post_process_prompt: None,
                    post_process_requested: false,
                    source_name: Some(source_name),
                    language: None,
                    language_source: None,
                    has_timed_segments: false,
                    audio_pending: true,
                    job_outcome: None,
                },
                Some(
                    source
                        .to_str()
                        .ok_or_else(|| anyhow!("Invalid file path"))?,
                ),
                None,
            )?;
            if let Some(watched) = watched {
                tx.execute(
                    "UPDATE transcription_history SET watch_folder = ?1, watch_revision = ?2
                     WHERE id = ?3",
                    params![watched.folder.to_string_lossy(), watched.revision, entry.id],
                )?;
            }
            tx.commit()?;
            Ok(Some(entry))
        })
    }

    pub(super) fn import_source(&self, id: i64) -> Result<ImportSource> {
        let source = self.get_connection()?.query_row(
            "SELECT import_path, watch_revision FROM transcription_history WHERE id = ?1",
            [id],
            |row| {
                Ok(ImportSource {
                    path: PathBuf::from(row.get::<_, String>(0)?),
                    watch_revision: row.get(1)?,
                })
            },
        )?;
        if source.watch_revision.as_deref() == Some("") {
            return Err(anyhow!(
                "Import source could not be verified. Import the file again."
            ));
        }
        Ok(source)
    }

    pub(super) fn watched_import_exists(&self, fingerprint: &str) -> Result<bool> {
        Ok(self.get_connection()?.query_row(
            "SELECT EXISTS (SELECT 1 FROM history_watched_imports WHERE fingerprint = ?1)",
            [fingerprint],
            |row| row.get(0),
        )?)
    }

    pub(super) fn recover_pending_meeting_jobs(&self) -> Result<VecDeque<i64>> {
        let conn = self.get_connection()?;
        let table_exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meetings')",
            [],
            |row| row.get(0),
        )?;
        if !table_exists {
            return Ok(VecDeque::new());
        }
        let mut stmt = conn.prepare(
            "SELECT h.id FROM transcription_history h
             JOIN meetings m ON m.history_id = h.id
             WHERE h.job_outcome IS NULL AND h.transcription_text = ''
             ORDER BY h.id",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn recover_watched_jobs(&self) -> Result<VecDeque<i64>> {
        let conn = self.get_connection()?;
        let mut stmt = conn.prepare(
            "SELECT h.id FROM transcription_history h
             JOIN history_watched_folders w ON w.path = h.watch_folder
             WHERE h.job_outcome IS NULL AND h.transcription_text = ''
             ORDER BY h.id",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn ensure_job_watch_enabled(&self, id: i64) -> Result<()> {
        Self::check_job_watch(&self.get_connection()?, id)
    }

    fn check_job_watch(conn: &Connection, id: i64) -> Result<()> {
        let enabled = conn.query_row(
            "SELECT watch_folder IS NULL OR EXISTS (
                SELECT 1 FROM history_watched_folders WHERE path = watch_folder
             ) FROM transcription_history WHERE id = ?1",
            [id],
            |row| row.get::<_, bool>(0),
        )?;
        anyhow::ensure!(enabled, "The import's watch folder is disabled");
        Ok(())
    }

    pub(super) fn attach_import_audio(
        &self,
        entry: &HistoryEntry,
        staged: tempfile::NamedTempFile,
    ) -> Result<()> {
        crate::settings::with_disk_job_settings(|| {
            self.ensure_disk_jobs_allowed()?;
            let conn = self.get_connection()?;
            Self::check_job_watch(&conn, entry.id)?;
            let recording = self.get_audio_file_path(&entry.file_name);
            Self::publish_file_audio(&recording, staged)?;
            match conn.execute(
                "UPDATE transcription_history SET import_path = NULL WHERE id = ?1",
                [entry.id],
            ) {
                Ok(1) => Ok(()),
                result => {
                    remove_failed_import(&recording);
                    Err(result
                        .err()
                        .map_or_else(|| anyhow!("History entry was removed"), Into::into))
                }
            }
        })?;
        crate::events::publish_history_changed(&self.app_handle, entry.id);
        Ok(())
    }

    fn publish_file_audio(recording: &Path, staged: tempfile::NamedTempFile) -> Result<()> {
        staged.persist(recording).map_err(|e| e.error)?;
        // Clean up a partial left by a pre-streaming import interrupted at restart.
        remove_failed_import(&recording.with_extension("wav.partial"));
        Ok(())
    }

    pub(super) fn record_job_outcome(
        &self,
        id: i64,
        status: &TranscriptionJobStatus,
        only_recoverable_watch: bool,
    ) -> Result<()> {
        crate::settings::with_disk_job_settings(|| -> Result<()> {
            // Explicit cancellation must survive a restart, even in RAM-only
            // mode. This updates existing job metadata without storing output.
            if *status != TranscriptionJobStatus::Cancelled {
                self.ensure_disk_jobs_allowed()?;
            }
            let conn = self.get_connection()?;
            let meetings_exist: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meetings')",
                [],
                |row| row.get(0),
            )?;
            let sql = if meetings_exist {
                "UPDATE transcription_history SET job_outcome = ?1
                 WHERE id = ?2 AND (NOT ?3 OR (
                    job_outcome IS NULL AND transcription_text = ''
                    AND (
                        watch_folder IS NOT NULL
                        OR EXISTS(SELECT 1 FROM meetings WHERE history_id = transcription_history.id)
                    )
                 ))"
            } else {
                "UPDATE transcription_history SET job_outcome = ?1
                 WHERE id = ?2 AND (NOT ?3 OR (
                    watch_folder IS NOT NULL AND job_outcome IS NULL AND transcription_text = ''
                 ))"
            };
            conn.execute(
                sql,
                params![serde_json::to_string(status)?, id, only_recoverable_watch],
            )?;
            Ok(())
        })?;
        crate::events::publish_history_changed(&self.app_handle, id);
        Ok(())
    }

    pub(crate) fn timed_segments(&self, id: i64) -> Result<Option<Vec<TimedSegment>>> {
        if id <= 0 {
            return Ok(None);
        }
        let json: Option<String> = self
            .get_connection()?
            .query_row(
                "SELECT timed_segments FROM transcription_history WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        json.map(|json| serde_json::from_str(&json).map_err(Into::into))
            .transpose()
    }

    pub(super) fn watched_folders(&self) -> Result<Vec<PathBuf>> {
        let conn = self.get_connection()?;
        let mut statement =
            conn.prepare("SELECT path FROM history_watched_folders ORDER BY path")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn set_watched_folder(&self, folder: &Path, watching: bool) -> Result<Vec<i64>> {
        let folder = folder
            .to_str()
            .ok_or_else(|| anyhow!("Invalid folder path"))?;
        crate::settings::with_disk_job_settings(|| {
            if watching {
                self.ensure_disk_jobs_allowed()?;
                self.get_connection()?.execute(
                    "INSERT OR IGNORE INTO history_watched_folders (path) VALUES (?1)",
                    [folder],
                )?;
                return Ok(Vec::new());
            }

            // Revocation and the outcomes for jobs eligible for recovery
            // must commit together before a folder can be added again.
            let mut conn = self.get_connection()?;
            let tx = conn.transaction()?;
            let ids = {
                let mut statement =
                    tx.prepare("SELECT id FROM transcription_history WHERE watch_folder = ?1")?;
                let rows = statement.query_map([folder], |row| row.get(0))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            tx.execute(
                "DELETE FROM history_watched_folders WHERE path = ?1",
                [folder],
            )?;
            tx.execute(
                "UPDATE transcription_history SET job_outcome = ?1
                 WHERE watch_folder = ?2 AND job_outcome IS NULL AND transcription_text = ''",
                params![
                    serde_json::to_string(&TranscriptionJobStatus::Cancelled)?,
                    folder
                ],
            )?;
            tx.commit()?;
            Ok(ids)
        })
    }

    fn insert_entry(
        &self,
        conn: &Connection,
        mut entry: HistoryEntry,
        import_path: Option<&str>,
        timed_segments: Option<&str>,
    ) -> Result<HistoryEntry> {
        entry.title = self.format_timestamp_title(entry.timestamp);

        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested,
                source_name,
                language,
                language_source,
                import_path,
                timed_segments
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                &entry.file_name,
                entry.timestamp,
                entry.saved,
                &entry.title,
                &entry.transcription_text,
                &entry.post_processed_text,
                &entry.post_process_prompt,
                entry.post_process_requested,
                &entry.source_name,
                &entry.language,
                entry.language_source.map(LanguageSource::as_str),
                import_path,
                timed_segments,
            ],
        )?;
        entry.id = conn.last_insert_rowid();

        debug!("Saved history entry with id {}", entry.id);

        Ok(entry)
    }

    fn announce_added(&self, entry: HistoryEntry) {
        let id = entry.id;
        if let Err(error) = self
            .app_handle
            .emit("history-update", HistoryUpdatePayload::Added { entry })
        {
            error!("Failed to emit history-updated event: {error}");
        }
        crate::events::publish_history_changed(&self.app_handle, id);
    }

    /// Update an existing history entry with new transcription results (used by retry).
    #[allow(clippy::too_many_arguments)]
    pub fn update_transcription(
        &self,
        id: i64,
        transcription_text: String,
        post_processed_text: Option<String>,
        post_process_prompt: Option<String>,
        language: Option<LanguageDecision>,
        timed_segments: Option<Vec<TimedSegment>>,
    ) -> Result<HistoryEntry> {
        let entry = crate::settings::with_disk_job_settings(|| -> Result<_> {
            self.ensure_disk_jobs_allowed()?;
            let (language, language_source) = split_language(language);
            let conn = self.get_connection()?;
            Self::check_job_watch(&conn, id)?;
            let updated = conn.execute(
                "UPDATE transcription_history
                 SET transcription_text = ?1,
                     post_processed_text = ?2,
                     post_process_prompt = ?3,
                     language = ?4,
                     language_source = ?5,
                     timed_segments = ?6,
                     job_outcome = NULL,
                     watch_folder = NULL,
                     watch_revision = NULL
                 WHERE id = ?7",
                params![
                    transcription_text,
                    post_processed_text,
                    post_process_prompt,
                    language,
                    language_source.map(LanguageSource::as_str),
                    timed_segments
                        .map(|segments| serde_json::to_string(&segments))
                        .transpose()?,
                    id
                ],
            )?;

            if updated == 0 {
                return Err(anyhow!("History entry {} not found", id));
            }

            let entry = conn.query_row(
                &format!("SELECT {ENTRY_COLUMNS} FROM transcription_history WHERE id = ?1"),
                params![id],
                Self::map_history_entry,
            )?;
            Ok(entry)
        })?;

        debug!("Updated transcription for history entry {}", id);

        if let Err(e) = self.app_handle.emit(
            "history-update",
            HistoryUpdatePayload::Updated {
                entry: entry.clone(),
            },
        ) {
            error!("Failed to emit history-updated event: {}", e);
        }
        crate::events::publish_history_changed(&self.app_handle, id);

        Ok(entry)
    }

    pub fn cleanup_old_entries(&self) -> Result<()> {
        if let Some(cutoff) = self.retention_cutoff() {
            self.cleanup_with_conn(&mut self.get_connection()?, cutoff)?;
        }
        Ok(())
    }

    fn retention_cutoff(&self) -> Option<RetentionCutoff> {
        let days = match crate::settings::get_recording_retention_period(&self.app_handle) {
            RecordingRetentionPeriod::Never => return None,
            RecordingRetentionPeriod::PreserveLimit => {
                let limit = crate::settings::get_history_limit(&self.app_handle);
                return Some(RetentionCutoff::Count(limit));
            }
            RecordingRetentionPeriod::Days3 => 3,
            RecordingRetentionPeriod::Weeks2 => 14,
            RecordingRetentionPeriod::Months3 => 90,
        };

        Some(RetentionCutoff::Timestamp(
            Utc::now().timestamp() - days * 24 * 60 * 60,
        ))
    }

    fn cleanup_with_conn(&self, conn: &mut Connection, cutoff: RetentionCutoff) -> Result<()> {
        let (deleted, files) = Self::delete_expired_entries(conn, cutoff)?;
        crate::events::publish_history_deleted(&self.app_handle, deleted);
        for file_name in files {
            match fs::remove_file(self.recordings_dir.join(&file_name)) {
                Ok(()) => debug!("Deleted old WAV file: {}", file_name),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => error!("Failed to delete WAV file {}: {}", file_name, e),
            }
        }
        Ok(())
    }

    fn delete_expired_entries(
        conn: &mut Connection,
        cutoff: RetentionCutoff,
    ) -> Result<(Vec<i64>, Vec<String>)> {
        let (sql, value) = match cutoff {
            RetentionCutoff::Count(limit) => (
                "DELETE FROM transcription_history
                 WHERE id IN (
                     SELECT id FROM transcription_history
                     WHERE saved = 0 AND source_name IS NULL
                     ORDER BY timestamp DESC, id DESC
                     LIMIT -1 OFFSET ?1
                 )
                 RETURNING id, file_name",
                i64::try_from(limit).unwrap_or(i64::MAX),
            ),
            RetentionCutoff::Timestamp(timestamp) => (
                "DELETE FROM transcription_history
                 WHERE saved = 0 AND source_name IS NULL AND timestamp < ?1
                 RETURNING id, file_name",
                timestamp,
            ),
        };

        let tx = conn.transaction()?;
        let (deleted, files) = {
            let mut delete = tx.prepare(sql)?;
            let candidates = delete
                .query_map([value], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            // Older recordings could share a filename. Preserve any WAV that
            // a surviving row still uses.
            let mut referenced =
                tx.prepare("SELECT 1 FROM transcription_history WHERE file_name = ?1 LIMIT 1")?;
            let mut files = Vec::new();
            let mut deleted = Vec::with_capacity(candidates.len());
            for (id, file_name) in candidates {
                deleted.push(id);
                if !referenced.exists([&file_name])? {
                    files.push(file_name);
                }
            }
            (deleted, files)
        };
        tx.commit()?;
        Ok((deleted, files))
    }

    pub async fn get_history_entries(
        &self,
        cursor: Option<i64>,
        limit: Option<usize>,
    ) -> Result<PaginatedHistory> {
        self.history_page(cursor, limit.map(|limit| limit.min(100)), None)
    }

    /// Search in cursor order and count only matching entries toward the page.
    pub(crate) fn search_history(
        &self,
        cursor: Option<i64>,
        limit: usize,
        query: Option<&str>,
    ) -> Result<PaginatedHistory> {
        self.history_page(cursor, Some(limit), query)
    }

    fn history_page(
        &self,
        cursor: Option<i64>,
        limit: Option<usize>,
        query: Option<&str>,
    ) -> Result<PaginatedHistory> {
        let query = query
            .filter(|query| !query.is_empty())
            .map(str::to_lowercase);
        let matches = |entry: &HistoryEntry| {
            query
                .as_deref()
                .is_none_or(|query| Self::matches_query(entry, query))
        };
        // RAM entries have their own descending IDs. A positive cursor has
        // already moved past the RAM section into the persistent history.
        let mut entries = self
            .ram
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .page(cursor)
            .filter(|entry| matches(entry))
            .take(limit.map_or(usize::MAX, |limit| limit.saturating_add(1)))
            .cloned()
            .collect::<Vec<_>>();

        if !limit.is_some_and(|limit| entries.len() > limit) {
            let conn = self.get_connection()?;
            let mut statement = conn.prepare(&format!(
                "SELECT {ENTRY_COLUMNS} FROM transcription_history WHERE id < ?1 ORDER BY id DESC"
            ))?;
            let mut rows = statement.query([cursor.filter(|id| *id > 0).unwrap_or(i64::MAX)])?;
            while let Some(row) = rows.next()? {
                let entry = Self::map_history_entry(row)?;
                if matches(&entry) {
                    entries.push(entry);
                    if limit.is_some_and(|limit| entries.len() > limit) {
                        break;
                    }
                }
            }
        }
        let has_more = limit.is_some_and(|limit| entries.len() > limit);
        if has_more {
            entries.pop();
        }
        Ok(PaginatedHistory { entries, has_more })
    }

    fn matches_query(entry: &HistoryEntry, query_lower: &str) -> bool {
        entry
            .transcription_text
            .to_lowercase()
            .contains(query_lower)
            || entry
                .post_processed_text
                .as_ref()
                .is_some_and(|text| text.to_lowercase().contains(query_lower))
            || entry.title.to_lowercase().contains(query_lower)
            || entry.file_name.to_lowercase().contains(query_lower)
            || entry
                .source_name
                .as_ref()
                .is_some_and(|source| source.to_lowercase().contains(query_lower))
            || entry
                .language
                .as_ref()
                .is_some_and(|lang| lang.to_lowercase().contains(query_lower))
    }

    pub(crate) fn recent_dictation_texts(
        &self,
        ram_only: bool,
        current: &str,
    ) -> Result<Vec<String>> {
        let cutoff = Utc::now().timestamp() - 300;
        let ram = self.ram.lock().unwrap_or_else(PoisonError::into_inner);
        let mut candidates = ram
            .entries
            .iter()
            .filter(|entry| entry.timestamp >= cutoff)
            .map(|entry| (entry.timestamp, entry.transcription_text.clone()))
            .collect::<Vec<_>>();
        drop(ram);
        if !ram_only {
            let conn = self.get_connection()?;
            let mut stmt = conn.prepare(
                "SELECT MAX(timestamp), transcription_text AS text FROM transcription_history
                 WHERE timestamp >= ?1 AND source_name IS NULL AND TRIM(transcription_text) NOT IN ('', ?2)
                 GROUP BY TRIM(transcription_text) ORDER BY MAX(timestamp) DESC, MAX(id) DESC LIMIT 16",
            )?;
            for row in stmt.query_map(params![cutoff, current.trim()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })? {
                candidates.push(row?);
            }
        }
        candidates.sort_by_key(|(timestamp, _)| std::cmp::Reverse(*timestamp));
        let mut seen = std::collections::HashSet::new();
        seen.insert(current.trim().to_owned());
        Ok(candidates
            .into_iter()
            .map(|(_, text)| text)
            .filter(|text| !text.trim().is_empty() && seen.insert(text.trim().to_owned()))
            .collect())
    }

    #[cfg(test)]
    fn get_latest_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             ORDER BY timestamp DESC, id DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    /// Get the latest dictation with non-empty transcription text. Files are
    /// left out: a long file's transcript is never the "last transcript".
    pub fn get_latest_completed_entry(&self) -> Result<Option<HistoryEntry>> {
        let conn = self.get_connection()?;
        let disk = Self::get_latest_completed_entry_with_conn(&conn)?;
        let ram = self.ram.lock().unwrap_or_else(PoisonError::into_inner);
        let latest = ram
            .entries
            .iter()
            .filter(|entry| !entry.transcription_text.trim().is_empty())
            .max_by_key(|entry| (entry.timestamp, std::cmp::Reverse(entry.id)));
        Ok(match latest {
            Some(entry)
                if disk
                    .as_ref()
                    .is_none_or(|disk| entry.timestamp >= disk.timestamp) =>
            {
                Some(entry.clone())
            }
            _ => disk,
        })
    }

    fn get_latest_completed_entry_with_conn(conn: &Connection) -> Result<Option<HistoryEntry>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             WHERE transcription_text != '' AND source_name IS NULL
             ORDER BY timestamp DESC, id DESC
             LIMIT 1"
        ))?;

        let entry = stmt.query_row([], Self::map_history_entry).optional()?;
        Ok(entry)
    }

    /// Set the saved flag to `saved`. Idempotent: writing the current value is
    /// a no-op that still succeeds.
    pub async fn set_saved_status(&self, id: i64, saved: bool) -> Result<()> {
        if id < 0 {
            let mut ram = self.ram.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = ram
                .entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| anyhow!("History entry has expired"))?;
            if entry.saved == saved {
                return Ok(());
            }
            entry.saved = saved;
            drop(ram);
            let _ = self
                .app_handle
                .emit("history-update", HistoryUpdatePayload::Toggled { id });
            return Ok(());
        }
        let conn = self.get_connection()?;
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;
        if current_saved == saved {
            return Ok(());
        }
        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![saved, id],
        )?;
        debug!("Set saved status for entry {}: {}", id, saved);
        if let Err(e) = self
            .app_handle
            .emit("history-update", HistoryUpdatePayload::Toggled { id })
        {
            error!("Failed to emit history-updated event: {}", e);
        }
        Ok(())
    }

    pub async fn toggle_saved_status(&self, id: i64) -> Result<()> {
        if id < 0 {
            let mut ram = self.ram.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = ram
                .entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .ok_or_else(|| anyhow!("History entry has expired"))?;
            entry.saved = !entry.saved;
            drop(ram);
            let _ = self
                .app_handle
                .emit("history-update", HistoryUpdatePayload::Toggled { id });
            return Ok(());
        }
        let conn = self.get_connection()?;

        // Get current saved status
        let current_saved: bool = conn.query_row(
            "SELECT saved FROM transcription_history WHERE id = ?1",
            params![id],
            |row| row.get("saved"),
        )?;

        let new_saved = !current_saved;

        conn.execute(
            "UPDATE transcription_history SET saved = ?1 WHERE id = ?2",
            params![new_saved, id],
        )?;

        debug!("Toggled saved status for entry {}: {}", id, new_saved);

        // Emit history updated event
        if let Err(e) = self
            .app_handle
            .emit("history-update", HistoryUpdatePayload::Toggled { id })
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    pub fn get_audio_file_path(&self, file_name: &str) -> PathBuf {
        self.recordings_dir.join(file_name)
    }

    pub async fn get_entry_by_id(&self, id: i64) -> Result<Option<HistoryEntry>> {
        if id < 0 {
            return Ok(self
                .ram
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entries
                .iter()
                .find(|entry| entry.id == id)
                .cloned());
        }
        let conn = self.get_connection()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {ENTRY_COLUMNS}
             FROM transcription_history
             WHERE id = ?1"
        ))?;

        let entry = stmt.query_row([id], Self::map_history_entry).optional()?;

        Ok(entry)
    }

    pub async fn delete_entry(&self, id: i64) -> Result<()> {
        if id < 0 {
            self.ram
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entries
                .retain(|entry| entry.id != id);
            let _ = self
                .app_handle
                .emit("history-update", HistoryUpdatePayload::Deleted { id });
            return Ok(());
        }
        crate::settings::with_disk_job_settings(|| -> Result<()> {
            let conn = self.get_connection()?;
            let file_name = conn
                .query_row(
                    "SELECT file_name FROM transcription_history WHERE id = ?1",
                    [id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            conn.execute("DELETE FROM transcription_history WHERE id = ?1", [id])?;
            if let Some(file_name) = file_name {
                let path = self.get_audio_file_path(&file_name);
                if let Err(error) = fs::remove_file(path) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        error!("Failed to delete audio file {file_name}: {error}");
                    }
                }
            }
            Ok(())
        })?;

        debug!("Deleted history entry with id: {}", id);

        // Emit history updated event
        if let Err(e) = self
            .app_handle
            .emit("history-update", HistoryUpdatePayload::Deleted { id })
        {
            error!("Failed to emit history-updated event: {}", e);
        }

        Ok(())
    }

    fn format_timestamp_title(&self, timestamp: i64) -> String {
        if let Some(utc_datetime) = DateTime::from_timestamp(timestamp, 0) {
            // Convert UTC to local timezone
            let local_datetime = utc_datetime.with_timezone(&Local);
            local_datetime.format("%B %e, %Y - %l:%M%p").to_string()
        } else {
            format!("Recording {}", timestamp)
        }
    }
}

fn remove_failed_import(path: &std::path::Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            error!("Failed to remove {}: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{params, Connection};

    fn setup_conn() -> Connection {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        HistoryManager::apply_migrations(&mut conn).expect("migrate");
        conn
    }

    fn insert_entry(conn: &Connection, timestamp: i64, text: &str, post_processed: Option<&str>) {
        conn.execute(
            "INSERT INTO transcription_history (
                file_name,
                timestamp,
                saved,
                title,
                transcription_text,
                post_processed_text,
                post_process_prompt,
                post_process_requested
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                format!("handy-{}.wav", timestamp),
                timestamp,
                false,
                format!("Recording {}", timestamp),
                text,
                post_processed,
                Option::<String>::None,
                false,
            ],
        )
        .expect("insert history entry");
    }

    fn user_version(conn: &Connection) -> i32 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("read user_version")
    }

    #[test]
    fn ram_history_keeps_text_only_with_stable_cursors_and_bounded_retention() {
        let conn = setup_conn();
        insert_entry(&conn, 10, "existing disk entry", None);
        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .unwrap()
            .unwrap();
        let mut ram = RamHistory::default();
        let mut add = |text: &str, limit| {
            let mut entry = entry.clone();
            entry.transcription_text = text.to_owned();
            ram.insert(entry, limit)
        };
        let first = add("private one", 2).unwrap();
        let second = add("private two", 2).unwrap();
        let third = add("private three", 2).unwrap();
        assert!(third.id < second.id && second.id < first.id && first.id < 0);
        assert!(third.file_name.is_empty());
        assert_eq!(
            ram.page(None).map(|entry| entry.id).collect::<Vec<_>>(),
            [third.id, second.id]
        );
        assert_eq!(
            ram.page(Some(third.id))
                .map(|entry| entry.id)
                .collect::<Vec<_>>(),
            [second.id]
        );
        assert_eq!(ram.page(Some(entry.id)).count(), 0);
        let disk = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .unwrap()
            .unwrap();
        assert_eq!(disk.transcription_text, "existing disk entry");
        assert!(ram.insert(entry, 0).is_none());
        assert!(ram.entries.is_empty());
    }

    #[test]
    fn timed_segments_round_trip_without_inflating_history_pages() {
        let temp = tempfile::tempdir().unwrap();
        let history = HistoryManager {
            app_handle: EngineContext::new(),
            recordings_dir: temp.path().join("recordings"),
            db_path: temp.path().join("history.db"),
            ram: Mutex::new(RamHistory::default()),
        };
        let mut conn = history.get_connection().unwrap();
        HistoryManager::apply_migrations(&mut conn).unwrap();
        insert_entry(&conn, 5, "Untimed", None);
        insert_entry(&conn, 6, "Timed", None);
        let track = vec![TimedSegment {
            start_ms: 30_230,
            end_ms: 33_806,
            text: "Next chunk".to_string(),
        }];
        conn.execute(
            "UPDATE transcription_history SET timed_segments = ?1 WHERE id = 2",
            [serde_json::to_string(&track).unwrap()],
        )
        .unwrap();
        let page = history.search_history(None, 10, None).unwrap();
        assert!(page.entries[0].has_timed_segments);
        assert!(!page.entries[1].has_timed_segments);
        assert!(serde_json::to_value(&page.entries[0])
            .unwrap()
            .get("timed_segments")
            .is_none());
        assert_eq!(history.timed_segments(2).unwrap(), Some(track));
        assert_eq!(history.timed_segments(1).unwrap(), None);
        assert_eq!(history.timed_segments(-1).unwrap(), None);
    }

    #[test]
    fn migrating_adds_columns_without_raising_the_version() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        HistoryManager::apply_migrations(&mut conn).expect("migrate");
        for column in ADDED_COLUMNS {
            assert!(HistoryManager::has_column(&conn, column).expect("read table info"));
        }
        assert_eq!(user_version(&conn), MIGRATIONS.len() as i32);

        // Opening it again changes nothing.
        HistoryManager::apply_migrations(&mut conn).expect("migrate again");
        assert_eq!(user_version(&conn), MIGRATIONS.len() as i32);
    }

    fn history_for_recovery(path: &Path, privacy_mode_ram_only: bool) -> HistoryManager {
        let history = HistoryManager {
            app_handle: crate::settings::backend_with_settings_path(
                crate::settings::AppSettings {
                    privacy_mode_ram_only,
                    ..crate::settings::AppSettings::default()
                },
                &path.join("settings.json"),
            ),
            recordings_dir: path.join("recordings"),
            db_path: path.join("history.db"),
            ram: Mutex::default(),
        };
        fs::create_dir_all(&history.recordings_dir).unwrap();
        history.init_database().unwrap();
        history
    }

    #[test]
    fn watched_recovery_resumes_unfinished_entries_and_preserves_terminal_outcomes() {
        let temp = tempfile::tempdir().unwrap();
        let history = history_for_recovery(temp.path(), false);
        let enabled = temp.path().join("incoming");
        let disabled = temp.path().join("disabled");
        history.set_watched_folder(&enabled, true).unwrap();
        history.set_watched_folder(&disabled, true).unwrap();
        let queue = |folder: &Path, name: &str| {
            history
                .queue_file_entry(
                    &folder.join(format!("{name}.wav")),
                    Some(WatchedImport {
                        folder,
                        fingerprint: name,
                        revision: "original revision",
                    }),
                )
                .unwrap()
        };
        let queued = queue(&enabled, "queued").unwrap();
        let interrupted = queue(&enabled, "interrupted").unwrap();
        let stage = || {
            let staged = tempfile::NamedTempFile::new_in(history.recordings_dir()).unwrap();
            crate::audio_toolkit::save_wav_file(staged.path(), &[0.25]).unwrap();
            staged
        };
        history.attach_import_audio(&interrupted, stage()).unwrap();
        let completed = queue(&enabled, "completed").unwrap();
        history.attach_import_audio(&completed, stage()).unwrap();
        history
            .update_transcription(completed.id, "finished".into(), None, None, None, None)
            .unwrap();
        assert!(queue(&enabled, "completed").is_none());
        let cancelled = queue(&enabled, "cancelled").unwrap();
        history
            .record_job_outcome(cancelled.id, &TranscriptionJobStatus::Cancelled, true)
            .unwrap();
        let failed = queue(&enabled, "failed").unwrap();
        history
            .record_job_outcome(
                failed.id,
                &TranscriptionJobStatus::Failed {
                    error: "No audio".into(),
                },
                false,
            )
            .unwrap();
        let unwatched = queue(&disabled, "unwatched").unwrap();
        history.set_watched_folder(&disabled, false).unwrap();
        assert!(history.ensure_job_watch_enabled(unwatched.id).is_err());
        history
            .queue_file_entry(&enabled.join("manual.wav"), None)
            .unwrap();
        drop(history);

        let restarted = history_for_recovery(temp.path(), false);
        let expected = VecDeque::from([queued.id, interrupted.id]);
        assert_eq!(restarted.recover_watched_jobs().unwrap(), expected);
        assert_eq!(restarted.recover_watched_jobs().unwrap(), expected);
        assert_eq!(
            restarted
                .import_source(queued.id)
                .unwrap()
                .watch_revision
                .as_deref(),
            Some("original revision")
        );
        assert!(restarted
            .get_audio_file_path(&interrupted.file_name)
            .is_file());
        let private = history_for_recovery(temp.path(), true);
        assert_eq!(private.recover_watched_jobs().unwrap(), expected);
        let mut settings = crate::settings::get_settings(&private.app_handle);
        settings.privacy_mode_ram_only = false;
        crate::settings::persist_settings(&private.app_handle, &settings).unwrap();
        assert_eq!(private.recover_watched_jobs().unwrap(), expected);
    }

    #[test]
    fn watched_recovery_excludes_jobs_cancelled_in_private_mode_or_by_stopping_a_folder() {
        let temp = tempfile::tempdir().unwrap();
        let history = history_for_recovery(temp.path(), false);
        let stopped_folder = temp.path().join("stopped");
        let enabled_folder = temp.path().join("enabled");
        let queue = |folder: &Path, name: &str| {
            history.set_watched_folder(folder, true).unwrap();
            history
                .queue_file_entry(
                    &folder.join(name),
                    Some(WatchedImport {
                        folder,
                        fingerprint: name,
                        revision: "original revision",
                    }),
                )
                .unwrap()
                .unwrap()
        };
        let stopped = queue(&stopped_folder, "stop.wav");
        let cancelled = queue(&enabled_folder, "cancel.wav");
        let resumable = queue(&enabled_folder, "resume.wav");
        drop(history);

        let private = history_for_recovery(temp.path(), true);
        private
            .record_job_outcome(cancelled.id, &TranscriptionJobStatus::Cancelled, true)
            .unwrap();
        assert_eq!(
            private.set_watched_folder(&stopped_folder, false).unwrap(),
            [stopped.id]
        );
        assert!(private
            .update_transcription(resumable.id, "private text".into(), None, None, None, None)
            .is_err());
        drop(private);

        let restarted = history_for_recovery(temp.path(), false);
        restarted.set_watched_folder(&stopped_folder, true).unwrap();
        assert_eq!(
            restarted.recover_watched_jobs().unwrap(),
            VecDeque::from([resumable.id])
        );
        for id in [stopped.id, cancelled.id, resumable.id] {
            let entry = crate::runtime::block_on(restarted.get_entry_by_id(id))
                .unwrap()
                .unwrap();
            assert!(entry.transcription_text.is_empty());
            assert!(entry.audio_pending);
            assert_eq!(
                entry.job_outcome,
                (id != resumable.id).then_some(TranscriptionJobStatus::Cancelled)
            );
        }
    }

    #[test]
    fn legacy_pending_imports_without_watch_provenance_require_a_new_import() {
        let temp = tempfile::tempdir().unwrap();
        let history = history_for_recovery(temp.path(), false);
        let source = temp.path().join("legacy.wav");
        let legacy = history.queue_file_entry(&source, None).unwrap().unwrap();
        let conn = history.get_connection().unwrap();
        conn.execute_batch(
            "ALTER TABLE transcription_history DROP COLUMN watch_revision;
             INSERT INTO history_watched_imports VALUES ('legacy-fingerprint');",
        )
        .unwrap();
        drop(conn);
        drop(history);

        let restarted = history_for_recovery(temp.path(), false);
        assert_eq!(restarted.recover_watched_jobs().unwrap(), VecDeque::new());
        assert!(restarted.import_source(legacy.id).is_err());
        let manual = restarted.queue_file_entry(&source, None).unwrap().unwrap();
        assert_eq!(restarted.import_source(manual.id).unwrap().path, source);
    }

    #[test]
    fn count_retention_keeps_newest_unsaved_dictation_with_stable_ties() {
        let mut conn = setup_conn();
        conn.execute_batch(
            "INSERT INTO transcription_history
                 (file_name, timestamp, title, transcription_text, saved, source_name)
             VALUES
                 ('previous.wav', 20, '', 'previous', 0, NULL),
                 ('latest.wav', 20, '', 'latest', 0, NULL),
                 ('delayed.wav', 10, '', 'delayed insert', 0, NULL),
                 ('saved.wav', 30, '', 'saved', 1, NULL),
                 ('imported.wav', 40, '', 'imported', 0, 'source.wav');",
        )
        .unwrap();

        let (_, mut files) =
            HistoryManager::delete_expired_entries(&mut conn, RetentionCutoff::Count(1)).unwrap();
        files.sort();
        assert_eq!(files, ["delayed.wav", "previous.wav"]);

        let (_, files) =
            HistoryManager::delete_expired_entries(&mut conn, RetentionCutoff::Count(0)).unwrap();
        assert_eq!(files, ["latest.wav"]);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 2);
    }

    #[test]
    fn time_retention_keeps_cutoff_entries_and_shared_audio() {
        let mut conn = setup_conn();
        conn.execute_batch(
            "INSERT INTO transcription_history
                 (file_name, timestamp, title, transcription_text, saved, source_name)
             VALUES
                 ('shared.wav', 9, '', 'expired', 0, NULL),
                 ('shared.wav', 9, '', 'saved', 1, NULL),
                 ('expired.wav', 9, '', 'expired', 0, NULL),
                 ('cutoff.wav', 10, '', 'at cutoff', 0, NULL),
                 ('imported.wav', 9, '', 'imported', 0, 'source.wav');",
        )
        .unwrap();

        let (mut deleted, files) =
            HistoryManager::delete_expired_entries(&mut conn, RetentionCutoff::Timestamp(10))
                .unwrap();
        deleted.sort();
        assert_eq!(deleted, [1, 3]);
        assert_eq!(files, ["expired.wav"]);

        let remaining_ids = conn
            .prepare("SELECT id FROM transcription_history ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(remaining_ids, [2, 4, 5]);
    }

    #[test]
    fn retention_rolls_back_if_a_deleted_filename_cannot_be_read() {
        let mut conn = setup_conn();
        conn.execute_batch(
            "INSERT INTO transcription_history (file_name, timestamp, title, transcription_text)
             VALUES ('valid.wav', 1, '', ''), (X'FF', 2, '', '');",
        )
        .unwrap();

        assert!(
            HistoryManager::delete_expired_entries(&mut conn, RetentionCutoff::Count(0)).is_err()
        );
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(remaining, 2);
    }

    #[test]
    fn a_database_from_a_newer_handy_still_opens() {
        let mut conn = Connection::open_in_memory().expect("open in-memory db");
        HistoryManager::apply_migrations(&mut conn).expect("migrate");
        conn.execute(
            "ALTER TABLE transcription_history ADD COLUMN from_the_future TEXT",
            [],
        )
        .expect("add newer column");
        conn.pragma_update(None, "user_version", MIGRATIONS.len() as i32 + 3)
            .expect("set newer version");

        HistoryManager::apply_migrations(&mut conn).expect("open newer database");
        insert_entry(&conn, 100, "still works", None);
        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");
        assert_eq!(entry.transcription_text, "still works");
    }

    #[test]
    fn reads_the_language_and_ignores_an_unknown_source() {
        let conn = setup_conn();
        let latest = |source: &str| {
            conn.execute(
                "INSERT INTO transcription_history (file_name, timestamp, title, transcription_text, language, language_source)
                 VALUES ('a.wav', (SELECT COUNT(*) FROM transcription_history), 'a', 'hallo', 'de', ?1)",
                [source],
            )
            .expect("insert entry");
            HistoryManager::get_latest_entry_with_conn(&conn)
                .unwrap()
                .unwrap()
        };
        let entry = latest("detected");
        assert_eq!(entry.language.as_deref(), Some("de"));
        assert_eq!(entry.language_source, Some(LanguageSource::Detected));
        assert_eq!(latest("from_the_future").language_source, None);
    }

    #[test]
    fn search_query_matches_text_title_file_source_and_language() {
        let entry = HistoryEntry {
            id: 1,
            file_name: "recording-meeting.wav".into(),
            timestamp: 100,
            saved: false,
            title: "Standup Notes".into(),
            transcription_text: "hello world".into(),
            post_processed_text: Some("polished copy".into()),
            post_process_prompt: None,
            post_process_requested: true,
            source_name: Some("interview.m4a".into()),
            language: Some("ru".into()),
            language_source: Some(LanguageSource::Detected),
            has_timed_segments: false,
            audio_pending: false,
            job_outcome: None,
        };
        for needle in [
            "hello",
            "polished",
            "standup",
            "meeting.wav",
            "interview",
            "ru",
        ] {
            assert!(HistoryManager::matches_query(&entry, needle), "{needle}");
        }
        assert!(!HistoryManager::matches_query(&entry, "nonexistent"));
    }

    #[test]
    fn get_latest_entry_returns_none_when_empty() {
        let conn = setup_conn();
        let entry = HistoryManager::get_latest_entry_with_conn(&conn).expect("fetch latest entry");
        assert!(entry.is_none());
    }

    #[test]
    fn get_latest_entry_returns_newest_entry() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "first", None);
        insert_entry(&conn, 200, "second", Some("processed"));

        let entry = HistoryManager::get_latest_entry_with_conn(&conn)
            .expect("fetch latest entry")
            .expect("entry exists");

        assert_eq!(entry.timestamp, 200);
        assert_eq!(entry.transcription_text, "second");
        assert_eq!(entry.post_processed_text.as_deref(), Some("processed"));
    }

    #[test]
    fn get_latest_completed_entry_skips_empty_entries() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "previous", None);
        insert_entry(&conn, 100, "completed", None);
        insert_entry(&conn, 200, "", None);

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.timestamp, 100);
        assert_eq!(entry.transcription_text, "completed");
    }

    #[test]
    fn get_latest_completed_entry_skips_files() {
        let conn = setup_conn();
        insert_entry(&conn, 100, "dictated", None);
        conn.execute(
            "INSERT INTO transcription_history (file_name, timestamp, saved, title, transcription_text, source_name)
             VALUES ('handy-file-1.wav', 200, 1, 'file', 'from a file', 'talk.mp3')",
            [],
        )
        .expect("insert file entry");

        let entry = HistoryManager::get_latest_completed_entry_with_conn(&conn)
            .expect("fetch latest completed entry")
            .expect("completed entry exists");

        assert_eq!(entry.transcription_text, "dictated");
    }
}
