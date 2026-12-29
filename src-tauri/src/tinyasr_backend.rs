//! TinyASR (`dkaraush/tinyasr`) integration: metadata probing, lazy `.tzf.gz`
//! caching, word joining, candidate language selection, and batch/streaming
//! runtime wrappers.

use crate::managers::model::canonical_language_code;
use flate2::read::GzDecoder;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const TINYASR_ARCH: &str = "tinyasr";
pub const SUPPORT_DIR_NAME: &str = "tinyasr";
pub const CACHE_DIR_NAME: &str = ".cache";
pub const VAD_FILENAME: &str = "silero_vad.onnx";
pub const LID_FILENAME: &str = "tinylid.bin";
pub const PARA_FILENAME: &str = "tinypar.tpar";

const MAX_HEADER_ENTRIES: usize = 10_000;
const MAX_HEADER_STRING_BYTES: usize = 16_384;
const LEGACY_V2_LANGS: [&str; 9] = ["en", "ru", "uk", "es", "it", "pt", "uz", "fa", "km"];

/// Metadata extracted cheaply from the header of a `.tzf` / `.tzf.gz` model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TinyAsrMeta {
    pub languages: Vec<String>,
}

pub fn is_tinyasr_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| tinyasr_stem(name).is_some())
}

pub fn tinyasr_stem(filename: &str) -> Option<&str> {
    let stem = filename
        .strip_suffix(".tzf.gz")
        .or_else(|| filename.strip_suffix(".tzf"))?;
    (!stem.is_empty()).then_some(stem)
}

pub fn support_dir_for_model(model_path: &Path) -> PathBuf {
    model_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(SUPPORT_DIR_NAME)
}

pub fn has_tinylid(models_dir: &Path) -> bool {
    models_dir
        .join(SUPPORT_DIR_NAME)
        .join(LID_FILENAME)
        .is_file()
}

fn read_u16_le(r: &mut impl Read) -> Result<usize, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(u16::from_le_bytes(b) as usize)
}

fn read_u32_le(r: &mut impl Read) -> Result<usize, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(u32::from_le_bytes(b) as usize)
}

fn read_i32_le(r: &mut impl Read) -> Result<i32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| format!("model header truncated: {e}"))?;
    Ok(i32::from_le_bytes(b))
}

fn read_header_string(r: &mut impl Read) -> Result<String, String> {
    let len = read_u16_le(r)?;
    if len > MAX_HEADER_STRING_BYTES {
        return Err(format!("model header string too large: {len}"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)
        .map_err(|e| format!("model header truncated: {e}"))?;
    String::from_utf8(buf).map_err(|_| "model header contains invalid UTF-8".to_string())
}

fn parse_tzf_header(r: &mut impl Read) -> Result<TinyAsrMeta, String> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)
        .map_err(|e| format!("model header truncated: {e}"))?;
    let has_text_map = match &magic {
        b"TZF1" | b"TZF2" => false,
        b"TZF3" | b"TZF4" | b"TZF5" | b"TZF6" | b"TZF7" => true,
        _ => return Err("not a TinyASR model file (expected TZF1..TZF7)".to_string()),
    };

    let cfg_count = read_u32_le(r)?;
    if cfg_count > MAX_HEADER_ENTRIES {
        return Err(format!("model header cfg count too large: {cfg_count}"));
    }
    let mut cfg = BTreeMap::new();
    for _ in 0..cfg_count {
        let key = read_header_string(r)?;
        let value = read_i32_le(r)?;
        cfg.insert(key, value);
    }

    let mut text = BTreeMap::new();
    if has_text_map {
        let text_count = read_u32_le(r)?;
        if text_count > MAX_HEADER_ENTRIES {
            return Err(format!("model header text count too large: {text_count}"));
        }
        for _ in 0..text_count {
            let key = read_header_string(r)?;
            let value = read_header_string(r)?;
            text.insert(key, value);
        }
    }

    let n_langs = cfg
        .get("n_langs")
        .copied()
        .ok_or_else(|| "model header missing n_langs".to_string())?;
    if !(1..=256).contains(&n_langs) {
        return Err(format!("model header n_langs out of range: {n_langs}"));
    }
    let n_langs = n_langs as usize;

    let languages = if text.is_empty() {
        if cfg.contains_key("lang.0") {
            (0..n_langs)
                .map(|k| {
                    let idx = cfg
                        .get(&format!("lang.{k}"))
                        .copied()
                        .ok_or_else(|| format!("model header missing lang.{k}"))?;
                    LEGACY_V2_LANGS
                        .get(idx as usize)
                        .map(|code| (*code).to_string())
                        .ok_or_else(|| format!("model header unknown legacy lang index: {idx}"))
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            match n_langs {
                3 => vec!["en", "ru", "uk"].into_iter().map(String::from).collect(),
                4 => vec!["en", "es", "it", "pt"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                _ => return Err("model header unknown legacy language set".to_string()),
            }
        }
    } else {
        (0..n_langs)
            .map(|k| {
                text.get(&format!("lang.{k}"))
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .ok_or_else(|| format!("model header missing lang.{k}"))
            })
            .collect::<Result<Vec<_>, _>>()?
    };

    Ok(TinyAsrMeta { languages })
}

pub fn probe_tinyasr_metadata(path: &Path) -> Result<TinyAsrMeta, String> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid model path".to_string())?;
    let file = File::open(path).map_err(|e| format!("cannot open model {}: {e}", path.display()))?;
    let reader = BufReader::new(file);
    if filename.ends_with(".tzf.gz") {
        let mut decoder = GzDecoder::new(reader);
        parse_tzf_header(&mut decoder)
    } else if filename.ends_with(".tzf") {
        let mut reader = reader;
        parse_tzf_header(&mut reader)
    } else {
        Err(format!("not a TinyASR model file: {filename}"))
    }
}

fn source_fingerprint(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Ok(format!("{}:{modified_ns}", meta.len()))
}

fn cache_paths(cache_dir: &Path, stem: &str) -> (PathBuf, PathBuf) {
    (
        cache_dir.join(format!("{stem}.tzf")),
        cache_dir.join(format!("{stem}.tzf.meta")),
    )
}

pub fn ensure_uncompressed_tzf(path: &Path, cache_dir: &Path) -> Result<PathBuf, String> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid model path".to_string())?;
    if filename.ends_with(".tzf") {
        return Ok(path.to_path_buf());
    }
    let Some(stem) = filename.strip_suffix(".tzf.gz").filter(|s| !s.is_empty()) else {
        return Err(format!("not a TinyASR model file: {filename}"));
    };

    let (cached_path, meta_path) = cache_paths(cache_dir, stem);
    let fingerprint = source_fingerprint(path)?;
    if cached_path.is_file()
        && fs::read_to_string(&meta_path)
            .ok()
            .is_some_and(|saved| saved.trim() == fingerprint)
    {
        return Ok(cached_path);
    }

    fs::create_dir_all(cache_dir)
        .map_err(|e| format!("cannot create TinyASR cache dir {}: {e}", cache_dir.display()))?;
    let tmp_path = cache_dir.join(format!("{stem}.tzf.tmp.{}", std::process::id()));
    let decompress_result = (|| -> Result<(), String> {
        let src = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let mut decoder = GzDecoder::new(BufReader::new(src));
        let dst = File::create(&tmp_path)
            .map_err(|e| format!("cannot create temp cache {}: {e}", tmp_path.display()))?;
        let mut writer = io::BufWriter::new(dst);
        io::copy(&mut decoder, &mut writer)
            .map_err(|e| format!("failed to decompress {}: {e}", path.display()))?;
        writer
            .flush()
            .map_err(|e| format!("failed to flush {}: {e}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(err) = decompress_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(e) = fs::rename(&tmp_path, &cached_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed to move decompressed model to {}: {e}",
            cached_path.display()
        ));
    }
    let _ = fs::write(&meta_path, format!("{fingerprint}\n"));
    Ok(cached_path)
}

pub fn remove_cached_tzf(models_dir: &Path, filename: &str) {
    let Some(stem) = filename.strip_suffix(".tzf.gz").filter(|s| !s.is_empty()) else {
        return;
    };
    let cache_dir = models_dir.join(SUPPORT_DIR_NAME).join(CACHE_DIR_NAME);
    let (cached_path, meta_path) = cache_paths(&cache_dir, stem);
    let _ = fs::remove_file(cached_path);
    let _ = fs::remove_file(meta_path);
}

pub fn select_candidates(model_langs: &[String], requested: Option<&[String]>) -> Vec<String> {
    let Some(requested) = requested.filter(|list| !list.is_empty()) else {
        return model_langs.to_vec();
    };
    let mut selected = Vec::new();
    for req in requested {
        let req_id = canonical_language_code(&req.to_ascii_lowercase()).to_string();
        if let Some(code) = model_langs
            .iter()
            .find(|m| canonical_language_code(&m.to_ascii_lowercase()) == req_id)
        {
            if !selected.iter().any(|existing| existing == code) {
                selected.push(code.clone());
            }
        }
    }
    if selected.is_empty() {
        model_langs.to_vec()
    } else {
        selected
    }
}

pub fn join_words(words: &[tinyasr::Word]) -> String {
    let mut out = String::new();
    append_words(&mut out, words);
    out
}

pub fn append_words(target: &mut String, words: &[tinyasr::Word]) {
    for word in words {
        if word.text.is_empty() {
            continue;
        }
        if !target.is_empty() && !word.join {
            target.push(' ');
        }
        target.push_str(&word.text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    fn push_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u16).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn make_tzf3_header(magic: &[u8; 4], langs: &[&str]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(magic);
        // cfg map: n_langs
        buf.extend_from_slice(&1u32.to_le_bytes());
        push_str(&mut buf, "n_langs");
        buf.extend_from_slice(&(langs.len() as i32).to_le_bytes());
        // text map: lang.K
        buf.extend_from_slice(&(langs.len() as u32).to_le_bytes());
        for (i, lang) in langs.iter().enumerate() {
            push_str(&mut buf, &format!("lang.{i}"));
            push_str(&mut buf, lang);
        }
        buf
    }

    fn make_tzf2_header(lang_indices: &[i32]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TZF2");
        let count = 1 + lang_indices.len();
        buf.extend_from_slice(&(count as u32).to_le_bytes());
        push_str(&mut buf, "n_langs");
        buf.extend_from_slice(&(lang_indices.len() as i32).to_le_bytes());
        for (i, &idx) in lang_indices.iter().enumerate() {
            push_str(&mut buf, &format!("lang.{i}"));
            buf.extend_from_slice(&idx.to_le_bytes());
        }
        buf
    }

    fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(bytes).unwrap();
        enc.finish().unwrap()
    }

    fn strs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn path_detection_matches_tzf_and_tzf_gz_only() {
        assert!(is_tinyasr_path(Path::new("/tmp/en-fa.tzf")));
        assert!(is_tinyasr_path(Path::new("/tmp/en-fa.tzf.gz")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.gguf")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.bin")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.tzf.partial")));
        assert!(!is_tinyasr_path(Path::new("/tmp/model.TZF")));
        assert!(!is_tinyasr_path(Path::new("/tmp/silero_vad.onnx")));
    }

    #[test]
    fn tinyasr_stem_strips_longest_suffix() {
        assert_eq!(tinyasr_stem("en-fa.tzf.gz"), Some("en-fa"));
        assert_eq!(tinyasr_stem("fa.tzf"), Some("fa"));
        assert_eq!(tinyasr_stem("a.bin"), None);
        assert_eq!(tinyasr_stem(".tzf"), None);
        assert_eq!(tinyasr_stem(".tzf.gz"), None);
    }

    #[test]
    fn probe_tzf3_and_gz_extracts_languages_without_reading_tensors() {
        let dir = TempDir::new().unwrap();
        let header = make_tzf3_header(b"TZF7", &["en", "fa"]);
        let tzf = dir.path().join("en-fa.tzf");
        let gz = dir.path().join("en-fa.tzf.gz");
        fs::write(&tzf, &header).unwrap();
        fs::write(&gz, gzip_bytes(&header)).unwrap();

        assert_eq!(
            probe_tinyasr_metadata(&tzf).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
        assert_eq!(
            probe_tinyasr_metadata(&gz).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
    }

    #[test]
    fn probe_tzf2_uses_legacy_lang_table() {
        let dir = TempDir::new().unwrap();
        let tzf = dir.path().join("legacy.tzf");
        fs::write(&tzf, make_tzf2_header(&[0, 7])).unwrap();
        assert_eq!(
            probe_tinyasr_metadata(&tzf).unwrap(),
            TinyAsrMeta {
                languages: strs(&["en", "fa"]),
            }
        );
    }

    #[test]
    fn probe_rejects_bad_magic_and_truncated_headers() {
        let dir = TempDir::new().unwrap();
        let bad = dir.path().join("bad.tzf");
        let short = dir.path().join("short.tzf");
        let bad_gz = dir.path().join("bad.tzf.gz");
        fs::write(&bad, b"NOPE1234567890").unwrap();
        fs::write(&short, b"TZF").unwrap();
        fs::write(&bad_gz, b"not gzip at all").unwrap();

        assert!(probe_tinyasr_metadata(&bad).is_err());
        assert!(probe_tinyasr_metadata(&short).is_err());
        assert!(probe_tinyasr_metadata(&bad_gz).is_err());
    }

    #[test]
    fn ensure_uncompressed_tzf_caches_refreshes_and_cleans_up() {
        let dir = TempDir::new().unwrap();
        let models_dir = dir.path();
        let cache_dir = models_dir.join(SUPPORT_DIR_NAME).join(CACHE_DIR_NAME);
        let gz = models_dir.join("en-fa.tzf.gz");
        let other = cache_dir.join("keep.tzf");

        let payload_v1 = b"TZF7-payload-v1";
        fs::write(&gz, gzip_bytes(payload_v1)).unwrap();
        let cached = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(fs::read(&cached).unwrap(), payload_v1);
        fs::write(&other, b"keep").unwrap();

        // Calling again with unchanged source keeps cached bytes intact.
        let cached_again = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(cached_again, cached);
        assert_eq!(fs::read(&cached_again).unwrap(), payload_v1);

        // Replacing source with new length/content refreshes cache atomically.
        let payload_v2 = b"TZF7-payload-version-two-longer";
        fs::write(&gz, gzip_bytes(payload_v2)).unwrap();
        let refreshed = ensure_uncompressed_tzf(&gz, &cache_dir).unwrap();
        assert_eq!(fs::read(&refreshed).unwrap(), payload_v2);

        // Plain .tzf returns itself without caching.
        let plain = models_dir.join("fa.tzf");
        fs::write(&plain, b"TZF7").unwrap();
        assert_eq!(ensure_uncompressed_tzf(&plain, &cache_dir).unwrap(), plain);

        // Cleanup removes only the targeted cached file.
        remove_cached_tzf(models_dir, "en-fa.tzf.gz");
        assert!(!cached.exists());
        assert!(other.exists());
    }

    #[test]
    fn select_candidates_intersects_spoken_languages_and_falls_back() {
        let pack = strs(&["en", "es", "it", "pt"]);
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["en", "es", "it"]))),
            strs(&["en", "es", "it"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["EN-US", "it_IT"]))),
            strs(&["en", "it"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&strs(&["ja"]))),
            strs(&["en", "es", "it", "pt"])
        );
        assert_eq!(
            select_candidates(&pack, None),
            strs(&["en", "es", "it", "pt"])
        );
        assert_eq!(
            select_candidates(&pack, Some(&[])),
            strs(&["en", "es", "it", "pt"])
        );
    }

    #[test]
    fn join_and_append_words_respect_join_flag() {
        assert_eq!(
            join_words(&[word("Hello,", false), word("world.", false)]),
            "Hello, world."
        );
        assert_eq!(
            join_words(&[word("你", false), word("好", true), word("!", true)]),
            "你好!"
        );
        assert_eq!(
            join_words(&[word("سلام", false), word("دنیا.", false)]),
            "سلام دنیا."
        );

        let mut committed = String::new();
        append_words(&mut committed, &[word("First", false), word("line.", false)]);
        append_words(&mut committed, &[word("Second", false), word("!", true)]);
        assert_eq!(committed, "First line. Second!");
    }
}
