//! Smooth remaining-time (ETA) estimation for downloads and local game
//! installations/verifications/preparations.
//!
//! Lives in `Delivery` so both the game page (`GameStatus`) and the Downloads
//! screen (`SharingStatus`) read the same smooth estimate and tab switches
//! never reset rate history.

use dodged_core::game::PreparationProgress;
use std::time::{Duration, Instant};

/// Warm-up period for local stages so initial NTFS page-cache write bursts do
/// not flash an unrealistically short ETA.
const STAGE_WARMUP: Duration = Duration::from_secs(3);
/// Minimum time between rate buckets in local stages.
const SAMPLE_STEP: Duration = Duration::from_secs(1);
/// Exponential smoothing time constant (seconds) for local stage rate.
const STAGE_EMA_TAU_SECS: f64 = 10.0;
/// Hide local stage ETA after this much time without counter progress
/// (wide enough for large multi-gigabyte single-file copies during updates).
const STAGE_STALL_AFTER: Duration = Duration::from_secs(60);

/// Exponential smoothing time constant (seconds) for network download rate.
const DOWNLOAD_EMA_TAU_SECS: f64 = 15.0;
/// Minimum interval between distinct `RateMeter` 1 s buckets; ignores rapid
/// duplicate `Event::Status` replies emitted for control commands.
const DOWNLOAD_SAMPLE_STEP: Duration = Duration::from_millis(900);
/// Minimum non-zero 1 s rate samples before showing download ETA.
const DOWNLOAD_MIN_SAMPLES: u8 = 2;
/// Clear download rate estimate after this long without non-zero speed.
const DOWNLOAD_STALL_AFTER: Duration = Duration::from_secs(5);

/// Cap displayed ETA at 30 days so tiny rates never render absurd durations.
const MAX_ETA_SECS: u64 = 30 * 86_400;

/// Converts `remaining` units at `rate` units/sec into bounded whole seconds.
fn estimate_seconds(remaining: u64, rate: f64) -> Option<u64> {
    if remaining == 0 || !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let secs = (remaining as f64 / rate).ceil();
    if !secs.is_finite() || secs > MAX_ETA_SECS as f64 {
        return None;
    }
    Some((secs as u64).max(1))
}

/// Adaptive EWMA blending weight: uses expanding-mean weight (`1 / samples`)
/// during initial ramp-up so early slow-start or cache bursts converge fast,
/// then settles smoothly into time-weighted EWMA (`1 - exp(-dt / tau)`).
fn adaptive_alpha(samples: u32, dt_secs: f64, tau_secs: f64) -> f64 {
    let ewma = 1.0 - (-dt_secs / tau_secs).exp();
    let warmup = 1.0 / f64::from(samples.max(1));
    ewma.max(warmup).clamp(0.0, 1.0)
}

/// Per-stage ETA estimator for `GameOperation` (`verifying`, `installing`,
/// `preparing`). Resets automatically on phase/total/source changes and
/// anchors its baseline at the stage's initial `completed` value so reused
/// files during updates never inflate the estimated speed.
#[derive(Clone, Debug)]
pub(crate) struct ProgressEta {
    phase: String,
    total: u64,
    from_game: bool,
    started_at: Instant,
    start_value: u64,
    sample_at: Instant,
    sample_value: u64,
    latest_value: u64,
    last_progress_at: Instant,
    ema_rate: Option<f64>,
    samples: u32,
}

impl ProgressEta {
    pub(crate) fn update(
        slot: &mut Option<Self>,
        progress: &PreparationProgress,
        now: Instant,
    ) {
        let Some(total) = progress.total.filter(|&total| total > 0) else {
            *slot = None;
            return;
        };
        let completed = progress.completed.min(total);
        let same_stage = slot.as_ref().is_some_and(|state| {
            state.phase == progress.phase
                && state.total == total
                && state.from_game == progress.from_game
                && completed >= state.latest_value
        });
        if !same_stage {
            *slot = Some(Self {
                phase: progress.phase.clone(),
                total,
                from_game: progress.from_game,
                started_at: now,
                start_value: completed,
                sample_at: now,
                sample_value: completed,
                latest_value: completed,
                last_progress_at: now,
                ema_rate: None,
                samples: 0,
            });
            return;
        }
        let state = slot.as_mut().expect("matched stage");
        if completed > state.latest_value {
            state.latest_value = completed;
            state.last_progress_at = now;
        }
        let done_since_start = state.latest_value.saturating_sub(state.start_value);
        if done_since_start == 0 {
            // Re-anchor start on repeated zero-progress heartbeats before work begins.
            state.started_at = now;
            state.sample_at = now;
            return;
        }
        if state.ema_rate.is_none() {
            let elapsed = now.duration_since(state.started_at);
            if elapsed >= STAGE_WARMUP {
                state.ema_rate = Some(done_since_start as f64 / elapsed.as_secs_f64());
                state.samples = 1;
                state.sample_at = now;
                state.sample_value = state.latest_value;
            }
            return;
        }
        let dt = now.duration_since(state.sample_at);
        if dt >= SAMPLE_STEP && state.latest_value > state.sample_value {
            let dt_secs = dt.as_secs_f64();
            let inst = (state.latest_value - state.sample_value) as f64 / dt_secs;
            state.samples = state.samples.saturating_add(1);
            let alpha = adaptive_alpha(state.samples, dt_secs, STAGE_EMA_TAU_SECS);
            let prev = state.ema_rate.expect("initialized rate");
            state.ema_rate = Some(prev + alpha * (inst - prev));
            state.sample_at = now;
            state.sample_value = state.latest_value;
        }
    }

    pub(crate) fn remaining_seconds(&self, now: Instant) -> Option<u64> {
        let remaining = self.total.saturating_sub(self.latest_value);
        if remaining == 0 {
            return None;
        }
        if now.duration_since(self.last_progress_at) >= STAGE_STALL_AFTER {
            return None;
        }
        estimate_seconds(remaining, self.ema_rate?)
    }
}

/// Smoothed network download rate estimator driven by the role's 1 s
/// `Rates.download_bytes_per_second` (which counts only newly downloaded
/// network bytes, never resumed local packs).
#[derive(Clone, Debug, Default)]
pub(crate) struct DownloadEta {
    ema_rate: Option<f64>,
    samples: u32,
    last_sample_at: Option<Instant>,
    last_nonzero_at: Option<Instant>,
}

impl DownloadEta {
    pub(crate) fn record(&mut self, bytes_per_second: u64, now: Instant) {
        if bytes_per_second == 0 {
            if self
                .last_nonzero_at
                .is_none_or(|at| now.duration_since(at) >= DOWNLOAD_STALL_AFTER)
            {
                self.reset();
            }
            return;
        }
        let rate = bytes_per_second as f64;
        if let Some(prev_at) = self.last_sample_at {
            let since_last = now.duration_since(prev_at);
            if since_last < DOWNLOAD_SAMPLE_STEP {
                // Sub-second duplicate `Event::Status` reply reusing the same
                // `RateMeter` bucket: do not skew warm-up or EWMA weights.
                return;
            }
            if since_last >= DOWNLOAD_STALL_AFTER || self.ema_rate.is_none() {
                self.ema_rate = Some(rate);
                self.samples = 1;
            } else {
                let dt_secs = since_last.as_secs_f64().clamp(0.2, DOWNLOAD_EMA_TAU_SECS);
                self.samples = self.samples.saturating_add(1);
                let alpha = adaptive_alpha(self.samples, dt_secs, DOWNLOAD_EMA_TAU_SECS);
                let prev = self.ema_rate.expect("initialized download rate");
                self.ema_rate = Some(prev + alpha * (rate - prev));
            }
        } else {
            self.ema_rate = Some(rate);
            self.samples = 1;
        }
        self.last_sample_at = Some(now);
        self.last_nonzero_at = Some(now);
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn remaining_seconds(&self, remaining_bytes: u64, now: Instant) -> Option<u64> {
        if remaining_bytes == 0 || self.samples < u32::from(DOWNLOAD_MIN_SAMPLES) {
            return None;
        }
        if self
            .last_nonzero_at
            .is_none_or(|at| now.duration_since(at) >= DOWNLOAD_STALL_AFTER)
        {
            return None;
        }
        estimate_seconds(remaining_bytes, self.ema_rate?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(phase: &str, completed: u64, total: Option<u64>, from_game: bool) -> PreparationProgress {
        PreparationProgress {
            phase: phase.to_owned(),
            label: phase.to_owned(),
            completed,
            total,
            from_game,
        }
    }

    #[test]
    fn progress_eta_respects_warmup_reused_baseline_phase_switch_and_stall() {
        let t0 = Instant::now();
        let mut eta = None;
        let gib = 1024 * 1024 * 1024u64;

        // Starts with 180 GiB already reused out of 200 GiB: only 20 GiB remain.
        ProgressEta::update(&mut eta, &progress("installing", 180 * gib, Some(200 * gib), false), t0);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t0)), None);

        // Before 3 s warm-up finishes, no ETA is shown even if 1 GiB/s burst happens.
        let t1 = t0 + Duration::from_secs(1);
        ProgressEta::update(&mut eta, &progress("installing", 181 * gib, Some(200 * gib), false), t1);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t1)), None);

        // At t = 3 s, 3 GiB newly written (1 GiB/s) -> 17 GiB left -> 17 s.
        // Crucially, the 180 GiB reused baseline does NOT inflate the rate!
        let t3 = t0 + Duration::from_secs(3);
        ProgressEta::update(&mut eta, &progress("installing", 183 * gib, Some(200 * gib), false), t3);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t3)), Some(17));

        // Switching to a new phase resets the estimator cleanly.
        let t4 = t0 + Duration::from_secs(4);
        ProgressEta::update(&mut eta, &progress("preparing", 0, Some(100), true), t4);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t4)), None);

        // Step-based preparer: 10 steps in 5 s (2 steps/s) -> 90 steps left -> 45 s.
        let t9 = t4 + Duration::from_secs(5);
        ProgressEta::update(&mut eta, &progress("preparing", 10, Some(100), true), t9);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t9)), Some(45));

        // Stalling for 60 s hides the frozen ETA.
        let stalled = t9 + Duration::from_secs(60);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(stalled)), None);

        // Uncounted phase clears ETA completely.
        ProgressEta::update(&mut eta, &progress("verifying", 0, None, false), stalled);
        assert!(eta.is_none());
    }

    #[test]
    fn progress_eta_converges_after_initial_cache_burst_and_hides_at_completion() {
        let t0 = Instant::now();
        let mut eta = None;
        let mib = 1024 * 1024u64;
        let total = 20_000 * mib;

        ProgressEta::update(&mut eta, &progress("installing", 0, Some(total), false), t0);
        // Initial 3 s RAM-cache burst: 3000 MiB (1000 MiB/s).
        let mut done = 3000 * mib;
        let mut t = t0 + Duration::from_secs(3);
        ProgressEta::update(&mut eta, &progress("installing", done, Some(total), false), t);
        let initial = eta.as_ref().unwrap().remaining_seconds(t).unwrap();
        assert_eq!(initial, 17);

        // Real disk settles at 200 MiB/s for the next 15 seconds.
        for _ in 0..15 {
            t += Duration::from_secs(1);
            done += 200 * mib;
            ProgressEta::update(&mut eta, &progress("installing", done, Some(total), false), t);
        }
        // Remaining = 14,000 MiB; true remaining at 200 MiB/s is 70 s.
        // Adaptive EWMA should have converged well away from the initial 17 s burst.
        let settled = eta.as_ref().unwrap().remaining_seconds(t).unwrap();
        assert!(
            (45..=75).contains(&settled),
            "expected converged ETA near 70s, got {settled}s"
        );

        // At 100% completion, ETA returns None while final rename/checks finish.
        ProgressEta::update(&mut eta, &progress("installing", total, Some(total), false), t);
        assert_eq!(eta.as_ref().and_then(|e| e.remaining_seconds(t)), None);
    }

    #[test]
    fn download_eta_warms_up_tolerates_brief_gap_and_resets_on_stall() {
        let t0 = Instant::now();
        let mut eta = DownloadEta::default();
        let mib = 1024 * 1024u64;

        // First sample alone stays hidden until second tick confirms steady flow.
        eta.record(20 * mib, t0);
        assert_eq!(eta.remaining_seconds(1000 * mib, t0), None);

        // Rapid sub-second duplicate Event::Status echo does NOT bypass warm-up.
        eta.record(20 * mib, t0 + Duration::from_millis(50));
        assert_eq!(
            eta.remaining_seconds(1000 * mib, t0 + Duration::from_millis(50)),
            None
        );

        // Second real 1 s sample at 40 MiB/s -> adaptive mean 30 MiB/s -> 1000/30 = 34 s.
        let t1 = t0 + Duration::from_secs(1);
        eta.record(40 * mib, t1);
        assert_eq!(eta.remaining_seconds(1000 * mib, t1), Some(34));

        // Brief 2 s zero-speed dip during pack switch preserves ETA (no flicker).
        let t3 = t1 + Duration::from_secs(2);
        eta.record(0, t3);
        assert_eq!(eta.remaining_seconds(1000 * mib, t3), Some(34));

        // Prolonged 5 s stall resets ETA to None.
        let t6 = t1 + Duration::from_secs(5);
        eta.record(0, t6);
        assert_eq!(eta.remaining_seconds(1000 * mib, t6), None);

        // Absurdly slow rate (> 30 days) returns None.
        eta.record(1, t6 + Duration::from_secs(1));
        eta.record(1, t6 + Duration::from_secs(2));
        assert_eq!(eta.remaining_seconds(100 * 1024 * mib, t6 + Duration::from_secs(2)), None);
    }
}
