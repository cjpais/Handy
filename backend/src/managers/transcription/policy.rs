//! How audio is decoded: the one place the model's traits and the settings
//! choose between streaming, long-form chunking and a single run.

use crate::engine_supervisor::LoadedInfo;

/// What a model can do that decides how its audio is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelTraits {
    /// Decodes audio incrementally as it is recorded.
    pub streaming: bool,
    /// Keeps its accuracy on audio longer than its native window in one run
    /// (whisper today).
    pub long_form: bool,
}

impl ModelTraits {
    /// The loaded model's own traits: the authority once a model is loaded.
    pub fn of(info: &LoadedInfo) -> Self {
        Self {
            streaming: info.capabilities.supports_streaming,
            long_form: info.supports_long_form,
        }
    }
}

/// How a recording is decoded while it is still going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDecode {
    /// The model decodes the audio as it arrives.
    Stream,
    /// A non-streaming model shows rolling live preview text while recording,
    /// then decodes the full recording in batch once it stops.
    Preview,
    /// Long audio is cut at pauses and each chunk decoded once its cut is
    /// certain.
    Chunked,
    /// Nothing until the recording stops; then it is decoded in batch.
    None,
}

/// How a whole clip is decoded: a recording without a live result, a
/// re-transcribed history entry, or a file from the CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchDecode {
    /// Cut at pauses into chunks of about 30 s, each decoded in turn; a clip
    /// of 40 s or less is one chunk.
    Chunked,
    /// One run.
    Whole,
}

/// Streaming wins: a streaming model handles long audio itself. Otherwise,
/// live preview runs rolling previews on non-streaming models while recording.
/// Otherwise long audio is chunked unless the model keeps its accuracy on it.
pub fn live_decode(model: ModelTraits, long_form_chunking: bool, live_preview: bool) -> LiveDecode {
    if model.streaming {
        LiveDecode::Stream
    } else if live_preview {
        LiveDecode::Preview
    } else if long_form_chunking && !model.long_form {
        LiveDecode::Chunked
    } else {
        LiveDecode::None
    }
}

/// As live, except that a streaming model takes a whole clip in one run, as
/// it did before long-form chunking existed.
pub fn batch_decode(model: ModelTraits, long_form_chunking: bool) -> BatchDecode {
    if long_form_chunking && !model.long_form && !model.streaming {
        BatchDecode::Chunked
    } else {
        BatchDecode::Whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_model_always_streams() {
        for long_form in [false, true] {
            for long_form_chunking in [false, true] {
                for live_preview in [false, true] {
                    assert_eq!(
                        live_decode(
                            ModelTraits {
                                streaming: true,
                                long_form,
                            },
                            long_form_chunking,
                            live_preview,
                        ),
                        LiveDecode::Stream
                    );
                }
            }
        }
    }

    #[test]
    fn non_streaming_model_with_live_preview_uses_preview() {
        for long_form in [false, true] {
            for long_form_chunking in [false, true] {
                assert_eq!(
                    live_decode(
                        ModelTraits {
                            streaming: false,
                            long_form,
                        },
                        long_form_chunking,
                        true,
                    ),
                    LiveDecode::Preview
                );
            }
        }
    }

    #[test]
    fn non_streaming_model_without_live_preview_chunks_only_when_needed() {
        let short_window = ModelTraits {
            streaming: false,
            long_form: false,
        };
        let long_window = ModelTraits {
            streaming: false,
            long_form: true,
        };
        assert_eq!(live_decode(short_window, true, false), LiveDecode::Chunked);
        assert_eq!(live_decode(short_window, false, false), LiveDecode::None);
        assert_eq!(live_decode(long_window, true, false), LiveDecode::None);
        assert_eq!(live_decode(long_window, false, false), LiveDecode::None);
    }

    #[test]
    fn batch_decode_chunks_only_short_window_non_streaming_models() {
        assert_eq!(
            batch_decode(
                ModelTraits {
                    streaming: false,
                    long_form: false,
                },
                true,
            ),
            BatchDecode::Chunked
        );
        assert_eq!(
            batch_decode(
                ModelTraits {
                    streaming: false,
                    long_form: true,
                },
                true,
            ),
            BatchDecode::Whole
        );
        assert_eq!(
            batch_decode(
                ModelTraits {
                    streaming: true,
                    long_form: false,
                },
                true,
            ),
            BatchDecode::Whole
        );
        assert_eq!(
            batch_decode(
                ModelTraits {
                    streaming: false,
                    long_form: false,
                },
                false,
            ),
            BatchDecode::Whole
        );
    }
}
