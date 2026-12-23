//! Per-model speed statistics on this machine.
//!
//! Two kinds of measurements live in the history database:
//!
//! - **Usage**: every batch transcription records how long the model took for
//!   how much audio. Rows are running totals per model, so the Performance
//!   page can show an all-time average speed per model.
//! - **Benchmark**: an explicit measurement of one model on the fixed clip in
//!   [`crate::benchmark`] (cold load time, best/average run). Only the latest
//!   benchmark per model is kept.

use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;
use tauri::AppHandle;

/// The latest explicit benchmark of one model on this machine.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ModelBenchmark {
    pub model_id: String,
    /// Length of the benchmark clip, in seconds.
    pub audio_secs: f64,
    /// Fastest measured run (the warm-up run is not counted), in ms.
    pub best_ms: i64,
    /// Mean of the measured runs, in ms.
    pub avg_ms: i64,
    /// How long loading the model from cold took, in ms. `None` when it was
    /// already loaded (nothing was loaded for the benchmark).
    pub load_ms: Option<i64>,
    /// How many runs were measured.
    pub runs: i64,
    /// The engine that ran it (`mlx`, `mlx-audio`, `Metal`, …).
    pub backend: Option<String>,
    /// The device it ran on.
    pub device: Option<String>,
    /// When the benchmark ran (unix milliseconds).
    pub at: i64,
}

/// A model's measured speed on this machine: transcription totals plus its
/// latest benchmark, if it has one.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ModelPerf {
    pub model_id: String,
    /// How many batch transcriptions contributed to the totals.
    pub run_count: i64,
    /// Total seconds of audio transcribed.
    pub audio_secs: f64,
    /// Total seconds the model spent producing those transcripts.
    pub compute_secs: f64,
    /// When the totals were last updated (unix milliseconds).
    pub updated_at: i64,
    pub benchmark: Option<ModelBenchmark>,
}

pub struct PerformanceManager {
    db_path: PathBuf,
}

impl PerformanceManager {
    pub fn new(app_handle: &AppHandle) -> Result<Self> {
        // Same database as the history: app data dir/history.db.
        let db_path = crate::portable::app_data_dir(app_handle)?.join("history.db");
        let manager = Self { db_path };
        manager.init()?;
        Ok(manager)
    }

    /// Open a connection with a busy timeout so a read (Performance page) and
    /// a write (transcription finishing) on two connections don't fail.
    fn connect(&self) -> Result<Connection> {
        let conn = Connection::open(&self.db_path)?;
        conn.busy_timeout(std::time::Duration::from_millis(2000))?;
        Ok(conn)
    }

    fn init(&self) -> Result<()> {
        let conn = self.connect()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS model_usage (
                model_id TEXT PRIMARY KEY,
                run_count INTEGER NOT NULL DEFAULT 0,
                audio_secs REAL NOT NULL DEFAULT 0,
                compute_secs REAL NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS model_benchmark (
                model_id TEXT PRIMARY KEY,
                audio_secs REAL NOT NULL,
                best_ms INTEGER NOT NULL,
                avg_ms INTEGER NOT NULL,
                load_ms INTEGER,
                runs INTEGER NOT NULL,
                backend TEXT,
                device TEXT,
                at INTEGER NOT NULL
            );",
        )?;
        Ok(())
    }

    /// Add one transcription's timing to the model's running totals.
    pub fn record_usage(&self, model_id: &str, audio_secs: f64, compute_secs: f64) -> Result<()> {
        let conn = self.connect()?;
        let now = unix_ms();
        conn.execute(
            "INSERT INTO model_usage (model_id, run_count, audio_secs, compute_secs, updated_at)
             VALUES (?1, 1, ?2, ?3, ?4)
             ON CONFLICT(model_id) DO UPDATE SET
                 run_count = run_count + 1,
                 audio_secs = audio_secs + excluded.audio_secs,
                 compute_secs = compute_secs + excluded.compute_secs,
                 updated_at = excluded.updated_at",
            params![model_id, audio_secs, compute_secs, now],
        )?;
        Ok(())
    }

    /// Store a model's new benchmark result, replacing its previous one.
    pub fn record_benchmark(&self, benchmark: &ModelBenchmark) -> Result<()> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO model_benchmark
                (model_id, audio_secs, best_ms, avg_ms, load_ms, runs, backend, device, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(model_id) DO UPDATE SET
                 audio_secs = excluded.audio_secs,
                 best_ms = excluded.best_ms,
                 avg_ms = excluded.avg_ms,
                 load_ms = excluded.load_ms,
                 runs = excluded.runs,
                 backend = excluded.backend,
                 device = excluded.device,
                 at = excluded.at",
            params![
                benchmark.model_id,
                benchmark.audio_secs,
                benchmark.best_ms,
                benchmark.avg_ms,
                benchmark.load_ms,
                benchmark.runs,
                benchmark.backend,
                benchmark.device,
                benchmark.at,
            ],
        )?;
        Ok(())
    }

    /// Every model with usage totals or a benchmark, most recently active
    /// first.
    pub fn list(&self) -> Result<Vec<ModelPerf>> {
        let conn = self.connect()?;

        let mut perfs: std::collections::HashMap<String, ModelPerf> =
            std::collections::HashMap::new();

        let mut usage = conn.prepare(
            "SELECT model_id, run_count, audio_secs, compute_secs, updated_at FROM model_usage",
        )?;
        let usage_rows = usage.query_map([], |row| {
            let model_id: String = row.get(0)?;
            Ok(ModelPerf {
                model_id,
                run_count: row.get(1)?,
                audio_secs: row.get(2)?,
                compute_secs: row.get(3)?,
                updated_at: row.get(4)?,
                benchmark: None,
            })
        })?;
        for row in usage_rows {
            let row = row?;
            perfs.insert(row.model_id.clone(), row);
        }

        let mut bench = conn.prepare(
            "SELECT model_id, audio_secs, best_ms, avg_ms, load_ms, runs, backend, device, at
             FROM model_benchmark",
        )?;
        let bench_rows = bench.query_map([], |row| {
            let model_id: String = row.get(0)?;
            Ok((
                model_id.clone(),
                ModelBenchmark {
                    model_id,
                    audio_secs: row.get(1)?,
                    best_ms: row.get(2)?,
                    avg_ms: row.get(3)?,
                    load_ms: row.get(4)?,
                    runs: row.get(5)?,
                    backend: row.get(6)?,
                    device: row.get(7)?,
                    at: row.get(8)?,
                },
            ))
        })?;
        for row in bench_rows {
            let (model_id, benchmark) = row?;
            let entry = perfs.entry(model_id.clone()).or_insert_with(|| ModelPerf {
                model_id: model_id.clone(),
                run_count: 0,
                audio_secs: 0.0,
                compute_secs: 0.0,
                updated_at: benchmark.at,
                benchmark: None,
            });
            entry.updated_at = entry.updated_at.max(benchmark.at);
            entry.benchmark = Some(benchmark);
        }

        let mut list: Vec<ModelPerf> = perfs.into_values().collect();
        // Most recently active first.
        list.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(list)
    }

    /// Forget every timing total and benchmark.
    pub fn clear(&self) -> Result<()> {
        let conn = self.connect()?;
        conn.execute_batch("DELETE FROM model_usage; DELETE FROM model_benchmark;")?;
        Ok(())
    }
}

/// Unix milliseconds, matching the history table's timestamps.
fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (PerformanceManager, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("history.db");
        let manager = PerformanceManager { db_path };
        manager.init().unwrap();
        (manager, dir)
    }

    #[test]
    fn usage_totals_add_up_per_model() {
        let (perf, _dir) = manager();
        perf.record_usage("mlx:whisper-tiny", 4.0, 1.0).unwrap();
        perf.record_usage("mlx:whisper-tiny", 6.0, 1.5).unwrap();
        perf.record_usage("other-model", 2.0, 2.0).unwrap();

        let list = perf.list().unwrap();
        assert_eq!(list.len(), 2);
        let tiny = list
            .iter()
            .find(|m| m.model_id == "mlx:whisper-tiny")
            .unwrap();
        assert_eq!(tiny.run_count, 2);
        assert!((tiny.audio_secs - 10.0).abs() < 1e-9);
        assert!((tiny.compute_secs - 2.5).abs() < 1e-9);
        assert!(tiny.benchmark.is_none());
    }

    #[test]
    fn benchmark_upserts_and_joins_usage() {
        let (perf, _dir) = manager();
        perf.record_usage("a", 5.0, 1.0).unwrap();
        let bench = |best_ms| ModelBenchmark {
            model_id: "a".into(),
            audio_secs: 6.8,
            best_ms,
            avg_ms: best_ms + 10,
            load_ms: Some(1500),
            runs: 3,
            backend: Some("mlx-audio".into()),
            device: Some("Apple GPU (MLX)".into()),
            at: 1_700_000_000_000,
        };
        perf.record_benchmark(&bench(300)).unwrap();
        perf.record_benchmark(&bench(280)).unwrap();

        let list = perf.list().unwrap();
        assert_eq!(list.len(), 1);
        let row = &list[0];
        assert_eq!(row.run_count, 1);
        let b = row.benchmark.as_ref().unwrap();
        assert_eq!(b.best_ms, 280);
        assert_eq!(b.avg_ms, 290);
        assert_eq!(b.load_ms, Some(1500));
        assert_eq!(b.backend.as_deref(), Some("mlx-audio"));
    }

    #[test]
    fn benchmark_without_usage_is_listed_and_clear_empties() {
        let (perf, _dir) = manager();
        perf.record_benchmark(&ModelBenchmark {
            model_id: "bench-only".into(),
            audio_secs: 6.8,
            best_ms: 400,
            avg_ms: 420,
            load_ms: None,
            runs: 3,
            backend: None,
            device: None,
            at: 42,
        })
        .unwrap();
        let list = perf.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].model_id, "bench-only");
        assert_eq!(list[0].run_count, 0);

        perf.clear().unwrap();
        assert!(perf.list().unwrap().is_empty());
    }
}
