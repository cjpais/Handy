use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug, Clone, Default)]
#[command(name = "handy", about = "Handy - Speech to Text")]
pub struct CliArgs {
    /// Start with the main window hidden
    #[arg(long)]
    pub start_hidden: bool,

    /// Disable the system tray icon
    #[arg(long)]
    pub no_tray: bool,

    /// Toggle transcription on/off (sent to the running instance, or starts
    /// recording once Handy has launched)
    #[arg(long)]
    pub toggle_transcription: bool,

    /// Toggle transcription with post-processing on/off (sent to the running
    /// instance, or starts recording once Handy has launched)
    #[arg(long)]
    pub toggle_post_process: bool,

    /// Toggle voice editing of the selected text
    #[arg(long)]
    pub toggle_edit_selection: bool,

    /// Run post-processing again on the last pasted dictation
    #[arg(long)]
    pub reedit_last: bool,

    /// Cancel the current operation (sent to the running instance; does
    /// nothing if Handy isn't running yet)
    #[arg(long)]
    pub cancel: bool,

    /// Enable debug mode with verbose logging
    #[arg(long)]
    pub debug: bool,

    /// Transcribe this WAV (16 kHz mono) headlessly and exit. Runs the same
    /// batch transcription path as the app — no mic, no silence removal, no
    /// download (the model must already be installed). Long audio is still
    /// chunked at pauses, as in the app.
    #[arg(short = 'f', long, value_name = "WAV")]
    pub transcribe_file: Option<PathBuf>,

    /// Model id to load for --transcribe-file (default: the selected model).
    #[arg(long)]
    pub model: Option<String>,

    /// Compare an explicitly named installed model using read-only local inference.
    #[arg(long, requires_all = ["transcribe_file", "model", "json"])]
    pub local_only: bool,

    /// Language code for this local run, or "auto". Never persisted.
    #[arg(long, requires = "local_only")]
    pub language: Option<String>,

    /// Hard-select the compute device for --transcribe-file by its registry
    /// index (see --list-devices). Omit to use the persisted accelerator
    /// setting. transcribe-cpp (whisper-family) models only.
    #[arg(long, value_name = "N")]
    pub device_index: Option<usize>,

    /// List the transcribe-cpp compute devices (with indices) and exit.
    #[arg(long)]
    pub list_devices: bool,

    /// List the available models (with ids) and exit. Pass an id to --model.
    /// Honors --json for machine-readable output.
    #[arg(long)]
    pub list_models: bool,

    /// Repeat the transcription N times (best_ms reports the fastest run).
    #[arg(long, value_name = "N")]
    pub repeat: Option<usize>,

    /// Emit --transcribe-file results as JSON.
    #[arg(long)]
    pub json: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_only_requires_an_explicit_model_file_and_json() {
        for incomplete in [
            vec![
                "handy",
                "--local-only",
                "--transcribe-file=input.wav",
                "--json",
            ],
            vec!["handy", "--local-only", "--model=one", "--json"],
            vec![
                "handy",
                "--local-only",
                "--transcribe-file=input.wav",
                "--model=one",
            ],
        ] {
            assert!(CliArgs::try_parse_from(incomplete).is_err());
        }
        let case = CliArgs::try_parse_from([
            "handy",
            "--local-only",
            "--transcribe-file=input.wav",
            "--model=one",
            "--json",
            "--language=ru",
        ])
        .unwrap();
        assert!(case.local_only);
        assert_eq!(case.model.as_deref(), Some("one"));
        assert_eq!(case.language.as_deref(), Some("ru"));
    }
}
