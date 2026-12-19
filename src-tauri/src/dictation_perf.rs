//! Local debug diagnostics. Durations only, never audio or transcript content.
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const WINDOW: usize = 256;
type Timings = HashMap<&'static str, VecDeque<u64>>;
static TIMINGS: LazyLock<Mutex<Timings>> = LazyLock::new(Mutex::default);

pub(crate) fn record(stage: &'static str, elapsed: Duration) {
    if !log::log_enabled!(log::Level::Debug) {
        return;
    }
    let us = elapsed.as_micros() as u64;
    let mut timings = TIMINGS.lock().unwrap_or_else(|e| e.into_inner());
    let samples = timings.entry(stage).or_default();
    if samples.len() == WINDOW {
        samples.pop_front();
    }
    samples.push_back(us);
    let n = samples.len();
    let mut sorted = [0; WINDOW];
    for (out, sample) in sorted.iter_mut().zip(samples) {
        *out = *sample;
    }
    drop(timings);
    let [p50, p95, p99] = percentiles(&mut sorted[..n]);
    log::debug!("dictation stage={stage} us={us} n={n} p50_us={p50} p95_us={p95} p99_us={p99}");
}

fn percentiles(samples: &mut [u64]) -> [u64; 3] {
    samples.sort_unstable();
    [50, 95, 99].map(|p| samples[(samples.len() * p).div_ceil(100) - 1])
}

#[cfg(unix)]
pub(crate) fn peak_rss_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage fills the entire rusage on success.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    let scale = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Some(usage.ru_maxrss as u64 * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_includes_slow_tail() {
        assert_eq!(percentiles(&mut [15]), [15; 3]);
        let mut samples = (1..=100).rev().collect::<Vec<_>>();
        assert_eq!(percentiles(&mut samples), [50, 95, 99]);
    }
}
