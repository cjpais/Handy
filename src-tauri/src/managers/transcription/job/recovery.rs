use std::ops::Range;

const RATE: usize = 16_000;
const MIN_CHILD: usize = 5 * RATE;
const MAX_DEPTH: usize = 3;

// The worker currently sends remote errors as strings. Match only the two
// incomplete-output errors, never backend failures or worker crashes.
pub(super) fn incomplete(message: &str) -> bool {
    message.starts_with("output began repeating before end-of-stream")
        || message.starts_with("output truncated before end-of-stream")
}

pub(super) enum Attempt<T> {
    Complete(T),
    Split,
    Cancelled,
}

// Prefer a quiet 100 ms window near the midpoint, keeping both children
// large enough for recognition. Break energy ties towards the midpoint.
fn cut(audio: &[f32]) -> usize {
    let mid = audio.len() / 2;
    let radius = (mid - MIN_CHILD).min(audio.len() / 10);
    let half = RATE / 20;
    let energy = |i: usize| audio[i - half..i + half].iter().map(|s| s * s).sum::<f32>();
    (0..=radius)
        .step_by(half)
        .flat_map(|d| [mid - d, mid + d])
        .min_by(|a, b| energy(*a).total_cmp(&energy(*b)))
        .unwrap_or(mid)
}

/// Return successful pieces in order and record gaps at their insertion
/// positions. A cancelled attempt stops before visiting any more children.
pub(super) fn recover<T, E>(
    audio: &[f32],
    start: usize,
    output: &mut Vec<T>,
    gaps: &mut Vec<(usize, Range<usize>)>,
    mut run: impl FnMut(&[f32], usize, usize) -> Result<Attempt<T>, E>,
) -> Result<bool, E> {
    let mut pending = vec![(audio, start, 0)];
    while let Some((part, offset, depth)) = pending.pop() {
        match run(part, offset, depth)? {
            Attempt::Complete(value) => output.push(value),
            Attempt::Cancelled => return Ok(false),
            Attempt::Split if depth < MAX_DEPTH && part.len() >= 2 * MIN_CHILD => {
                let (left, right) = part.split_at(cut(part));
                pending.push((right, offset + left.len(), depth + 1));
                pending.push((left, offset, depth + 1));
            }
            Attempt::Split => {
                let end = offset + part.len();
                match gaps.last_mut() {
                    Some((_, prev)) if prev.end == offset => prev.end = end,
                    _ => gaps.push((output.len(), offset..end)),
                }
            }
        }
    }
    Ok(true)
}

pub(super) fn timestamp(sample: usize) -> String {
    let ms = sample / (RATE / 1000);
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Positions refer to the original pieces, including silent ones. Never
/// save a transcript consisting only of failure markers.
pub(super) fn mark_gaps(
    paragraphs: &mut Vec<String>,
    gaps: Vec<(usize, Range<usize>)>,
    label: &str,
) -> bool {
    if !paragraphs.iter().any(|p| !p.trim().is_empty()) {
        return false;
    }
    for (index, range) in gaps.into_iter().rev() {
        paragraphs.insert(
            index,
            format!(
                "[{}–{} · {label}]",
                timestamp(range.start),
                timestamp(range.end)
            ),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_marks_gaps_before_filtering_silence() {
        let mut text = vec!["".into(), "speech".into()];
        assert!(mark_gaps(
            &mut text,
            vec![(1, RATE..2 * RATE), (2, 3 * RATE..4 * RATE)],
            "缺失"
        ));
        assert_eq!(
            text,
            [
                "",
                "[00:00:01.000–00:00:02.000 · 缺失]",
                "speech",
                "[00:00:03.000–00:00:04.000 · 缺失]"
            ]
        );
    }

    #[test]
    fn recovery_bounds_retries_and_rejects_only_gaps() {
        let mut calls = 0;
        let mut text: Vec<String> = vec![];
        let mut gaps = vec![];
        recover(
            &vec![0.; 40 * RATE],
            0,
            &mut text,
            &mut gaps,
            |_, _, depth| {
                calls += 1;
                assert!(depth <= MAX_DEPTH);
                Ok::<_, ()>(Attempt::Split)
            },
        )
        .unwrap();
        assert_eq!(calls, 15);
        assert_eq!(gaps, [(0, 0..40 * RATE)]);
        assert!(!mark_gaps(&mut text, gaps, "missing"));
        assert!(text.is_empty());
    }

    #[test]
    fn recovery_keeps_order_and_merges_adjacent_gaps() {
        let mut out = vec![];
        let mut gaps = vec![];
        let mut calls = 0;
        assert!(recover(
            &vec![0.; 20 * RATE],
            RATE,
            &mut out,
            &mut gaps,
            |part, start, _| {
                calls += 1;
                Ok::<_, ()>(
                    if part.len() == MIN_CHILD && (start == RATE || start == 16 * RATE) {
                        Attempt::Complete(start)
                    } else {
                        Attempt::Split
                    },
                )
            }
        )
        .unwrap());
        assert_eq!(calls, 7);
        assert_eq!(out, [RATE, 16 * RATE]);
        assert_eq!(gaps, [(1, 6 * RATE..16 * RATE)]);
        assert_eq!(timestamp(3661 * RATE + 8000), "01:01:01.500");
    }

    #[test]
    fn recovery_finds_pause_and_preserves_every_sample() {
        let mut audio = vec![1.; 30 * RATE + 1];
        audio[14 * RATE..14 * RATE + RATE / 5].fill(0.);
        let mut out = vec![];
        let mut gaps = vec![];
        recover(&audio, 0, &mut out, &mut gaps, |p, _, depth| {
            Ok::<_, ()>(if depth == 0 {
                Attempt::Split
            } else {
                Attempt::Complete(p.len())
            })
        })
        .unwrap();
        assert!(gaps.is_empty());
        assert!((14 * RATE..14 * RATE + RATE / 5).contains(&out[0]));
        assert_eq!(out.iter().sum::<usize>(), audio.len());
    }

    #[test]
    fn recovery_stops_on_cancel_or_fatal_error() {
        let mut out: Vec<()> = vec![];
        let mut gaps = vec![];
        let mut calls = 0;
        assert_eq!(
            recover(
                &vec![0.; 30 * RATE],
                0,
                &mut out,
                &mut gaps,
                |_, _, depth| {
                    calls += 1;
                    Ok::<_, ()>(if depth == 0 {
                        Attempt::Split
                    } else {
                        Attempt::Cancelled
                    })
                }
            ),
            Ok(false)
        );
        assert_eq!(calls, 2);
        assert_eq!(
            recover(&[0.], 0, &mut out, &mut gaps, |_, _, _| Err("backend")),
            Err("backend")
        );
        assert!(gaps.is_empty());
        assert!(!incomplete(
            "transcription worker crashed (output truncated before end-of-stream)"
        ));
        assert!(incomplete("output truncated before end-of-stream: run"));
        assert!(incomplete(
            "output began repeating before end-of-stream: run"
        ));
    }
}
