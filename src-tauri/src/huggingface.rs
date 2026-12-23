//! Read-only Hugging Face Hub lookups for adding a model by its repo id.
//!
//! Handy ships a model catalog, but a user can also type any public Hugging
//! Face repo id (`mlx-community/whisper-large-v3-turbo-q4`,
//! `handy-computer/whisper-small-gguf`, …). This module parses that input and
//! asks the Hub API what the repo contains — its current commit and every
//! file's size — so the model manager can register it and download it through
//! the ordinary model paths.

use serde::Deserialize;
use std::time::Duration;

const ENDPOINT: &str = "https://huggingface.co";
/// The Hub API answers in a few hundred ms; a wedged request must not hang the
/// command forever.
const TIMEOUT: Duration = Duration::from_secs(30);
/// `config.json` is a couple of KB; anything larger is not a config file.
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// What the user typed, split into the parts the lookup needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    /// `owner/name`
    pub repo_id: String,
    /// `@revision` suffix, pinning a branch, tag or commit instead of the
    /// repo's current commit.
    pub revision: Option<String>,
    /// A `.gguf` file inside the repo, when the input was
    /// `owner/name/path/to/file.gguf`.
    pub file: Option<String>,
}

/// One file of a repo as the Hub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoFile {
    /// Path inside the repo.
    pub path: String,
    /// Size in bytes (`lfs.size` for large files).
    pub size: u64,
    /// LFS content hash (SHA-256) when the Hub reports one.
    pub sha256: Option<String>,
}

/// A repo's contents at one commit.
#[derive(Debug, Clone)]
pub struct RepoInfo {
    /// The commit every URL for this lookup is pinned to.
    pub sha: String,
    pub files: Vec<RepoFile>,
}

/// Whether `component` may appear in a Hugging Face owner or repo name.
fn valid_name_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Parse what the user typed into a [`RepoRef`].
///
/// Accepts `owner/name`, `https://huggingface.co/owner/name`,
/// `owner/name@revision`, and `owner/name/file.gguf` (to pick one file from a
/// repo that publishes several). Anything else is refused with a message that
/// says what was expected.
pub fn parse_repo_ref(input: &str) -> Result<RepoRef, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter a Hugging Face model id, like mlx-community/whisper-large-v3-turbo-q4"
                .to_string(),
        );
    }

    // A pasted URL: keep only the path. Links into the file browser
    // (`/tree/main`, `/blob/main/...`) still name the repo they start with.
    let mut path = trimmed;
    for scheme in ["https://", "http://"] {
        if let Some(rest) = path.strip_prefix(scheme) {
            let (host, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if !matches!(host, "huggingface.co" | "www.huggingface.co" | "hf.co") {
                return Err(format!(
                    "'{}' is not a huggingface.co link; use the model id (owner/name) instead",
                    host
                ));
            }
            path = rest;
            break;
        }
    }
    // Drop query string / fragment.
    if let Some(cut) = path.find(['?', '#']) {
        path = &path[..cut];
    }
    // `/tree/`, `/blob/` and `/resolve/` open the file browser, not a file
    // picker input; the repo before them is what the user meant.
    if let Some(cut) = path.find("/tree/").or_else(|| path.find("/blob/")) {
        path = &path[..cut];
    }

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() < 2 {
        return Err(format!(
            "'{}' is not a Hugging Face model id; expected owner/name, like mlx-community/whisper-large-v3-turbo-q4",
            trimmed
        ));
    }
    let owner = segments[0];
    let (name, revision) = match segments[1].split_once('@') {
        Some((name, rev)) => (name, Some(rev)),
        None => (segments[1], None),
    };
    if !valid_name_part(owner) || !valid_name_part(name) {
        return Err(format!(
            "'{}' is not a Hugging Face model id; expected owner/name, like mlx-community/whisper-large-v3-turbo-q4",
            trimmed
        ));
    }
    if let Some(rev) = revision {
        if rev.is_empty() || rev.contains('@') {
            return Err(format!("'{}' has an empty or malformed @revision", trimmed));
        }
    }

    let file = if segments.len() > 2 {
        let file = segments[2..].join("/");
        if !file.ends_with(".gguf") {
            return Err(format!(
                "'{}' names a file inside the repo, but only a .gguf file can be picked that way",
                file
            ));
        }
        Some(file)
    } else {
        None
    };

    Ok(RepoRef {
        repo_id: format!("{}/{}", owner, name),
        revision: revision.map(str::to_string),
        file,
    })
}

#[derive(Deserialize)]
struct RawSibling {
    rfilename: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    lfs: Option<RawLfs>,
}

#[derive(Deserialize)]
struct RawLfs {
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Deserialize)]
struct RawModel {
    sha: String,
    #[serde(default)]
    siblings: Vec<RawSibling>,
    #[serde(default)]
    gated: serde_json::Value,
    #[serde(default)]
    private: bool,
}

async fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent("handy-app")
        .build()
        .map_err(|e| format!("Could not create the HTTP client: {}", e))
}

/// Ask the Hub what `repo_ref` holds. A gated or private repo is refused with
/// a message the user can act on (Handy downloads anonymously).
pub async fn repo_info(repo_ref: &RepoRef) -> Result<RepoInfo, String> {
    let client = client().await?;
    let url = format!("{}/api/models/{}", ENDPOINT, repo_ref.repo_id);
    let mut request = client.get(&url).query(&[("blobs", "true")]);
    if let Some(revision) = &repo_ref.revision {
        request = request.query(&[("revision", revision.as_str())]);
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("Hugging Face lookup failed for {}: {}", repo_ref.repo_id, e))?;

    let status = response.status();
    if !status.is_success() {
        let message = match status.as_u16() {
            401 | 403 => format!(
                "Hugging Face refused access to {}; Handy downloads public models only",
                repo_ref.repo_id
            ),
            404 => format!("Hugging Face has no model named {}", repo_ref.repo_id),
            code => format!(
                "Hugging Face returned HTTP {} for {}",
                code, repo_ref.repo_id
            ),
        };
        return Err(message);
    }

    let raw: RawModel = response.json().await.map_err(|e| {
        format!(
            "Could not read Hugging Face's answer for {}: {}",
            repo_ref.repo_id, e
        )
    })?;
    let gated = !matches!(
        raw.gated,
        serde_json::Value::Bool(false) | serde_json::Value::Null
    );
    if raw.private || gated {
        return Err(format!(
            "{} is a private or gated repo; Handy downloads public models only",
            repo_ref.repo_id
        ));
    }

    let files = raw
        .siblings
        .into_iter()
        .filter(|s| !s.rfilename.ends_with('/'))
        .map(|s| {
            let lfs_size = s.lfs.as_ref().and_then(|l| l.size);
            let sha256 = s.lfs.and_then(|l| l.sha256);
            RepoFile {
                path: s.rfilename,
                size: lfs_size.or(s.size).unwrap_or(0),
                sha256,
            }
        })
        .collect();

    Ok(RepoInfo {
        sha: raw.sha,
        files,
    })
}

/// Fetch a small text file (like `config.json`) from the repo at `revision`.
pub async fn fetch_file_text(repo_id: &str, revision: &str, path: &str) -> Result<String, String> {
    let client = client().await?;
    let url = format!("{}/{}/resolve/{}/{}", ENDPOINT, repo_id, revision, path);
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Fetching {} from {} failed: {}", path, repo_id, e))?;
    if !response.status().is_success() {
        return Err(format!(
            "Fetching {} from {} returned HTTP {}",
            path,
            repo_id,
            response.status().as_u16()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Reading {} from {} failed: {}", path, repo_id, e))?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("{} in {} is unexpectedly large", path, repo_id));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| format!("{} in {} is not UTF-8 text", path, repo_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(input: &str) -> RepoRef {
        parse_repo_ref(input).unwrap_or_else(|e| panic!("{input} should parse: {e}"))
    }

    #[test]
    fn parses_plain_ids_and_urls() {
        let expected = RepoRef {
            repo_id: "mlx-community/whisper-large-v3-turbo-q4".into(),
            revision: None,
            file: None,
        };
        assert_eq!(repo("mlx-community/whisper-large-v3-turbo-q4"), expected);
        assert_eq!(
            repo("  mlx-community/whisper-large-v3-turbo-q4  "),
            expected
        );
        assert_eq!(
            repo("https://huggingface.co/mlx-community/whisper-large-v3-turbo-q4"),
            expected
        );
        assert_eq!(
            repo("https://huggingface.co/mlx-community/whisper-large-v3-turbo-q4/"),
            expected
        );
        assert_eq!(
            repo("https://hf.co/mlx-community/whisper-large-v3-turbo-q4?foo=bar"),
            expected
        );
        assert_eq!(
            repo("https://huggingface.co/mlx-community/whisper-large-v3-turbo-q4/tree/main"),
            expected
        );
    }

    #[test]
    fn parses_revision_and_file_picker() {
        assert_eq!(
            repo("org/repo@main"),
            RepoRef {
                repo_id: "org/repo".into(),
                revision: Some("main".into()),
                file: None,
            }
        );
        assert_eq!(
            repo("org/repo/ggml-small-q8_0.gguf"),
            RepoRef {
                repo_id: "org/repo".into(),
                revision: None,
                file: Some("ggml-small-q8_0.gguf".into()),
            }
        );
        assert_eq!(
            repo("org/repo@abc123/sub/dir/model.gguf"),
            RepoRef {
                repo_id: "org/repo".into(),
                revision: Some("abc123".into()),
                file: Some("sub/dir/model.gguf".into()),
            }
        );
    }

    #[test]
    fn refuses_input_that_is_not_a_model_id() {
        for bad in [
            "",
            "   ",
            "whisper-small",
            "org/",
            "/repo",
            "org/repo/readme.txt",
            "org/repo@",
            "https://example.com/org/repo",
            "../org/repo",
            "org/.hidden",
        ] {
            assert!(parse_repo_ref(bad).is_err(), "{bad:?} must be refused");
        }
    }
}
