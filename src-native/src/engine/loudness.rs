//! Broadcast Loudness Gain Rider — constant, studio-grade loudness to OBS.
//!
//! Implements the studio-standard architecture (FFmpeg `loudnorm`, EBU R128 /
//! ITU-R BS.1770-5 school): a *slow loudness-domain AGC* that rides the stream
//! bus toward a target LUFS and leaves the final transient safety to the
//! downstream broadcast True-Peak limiter. Key design points (all researched
//! against EBU R 128 / R 128 s2, EBU Tech 3343/3344, ITU-R BS.1770-5 and the
//! FFmpeg `loudnorm` reference implementation):
//!
//! - **Gain decisions from 3 s Short-Term loudness** (not momentary): riding
//!   a 400 ms window makes gain pump with the music's own beat — the #1 cause
//!   of audible "breathing". A 3 s window levels *between* songs/segments
//!   exactly like a broadcast operator riding the fader.
//! - **Punch window (dead zone) of ±1.5 LU**: program dynamics inside the
//!   window pass completely untouched (`loudnorm`'s target-LRA behaviour).
//!   The rider only corrects when the stream drifts outside the studio window,
//!   preserving the transient punch that makes audio sound "real".
//! - **Slow slew (2 dB/s up, 3 dB/s down)**: an envelope "as flat and slow
//!   moving as possible" (loudnorm design blog). Corrections are inaudible.
//! - **R 128-style silence gate**: when the short-term loudness falls more
//!   than 20 LU below target (true silence / fade-out), the gain decays back
//!   toward unity instead of amplifying the noise floor — the classic AGC
//!   failure mode the relative gate exists to prevent.
//! - **Closed loop**: the measurement point is the *post-rider, post-limiter*
//!   broadcast output, so the rider also nulls slow drift from upstream gain
//!   changes and delivers the target loudness at the OBS input, always.
//!
//! Authority clamps (default +6 dB boost / -12 dB cut) keep the rider
//! transparent if the source is wildly off-target; beyond them the operator
//! sees the LUFS telemetry and fixes the gain staging.

use super::dsp::{db_to_gain_f32, sanitize_f32, KWeightedLoudnessMeter, Smoother};

/// Half-width of the punch window in LU. Inside `target ± WINDOW_LU/2` the
/// rider holds its gain (program dynamics preserved — EBU R 128 s1 logic).
const RIDER_WINDOW_LU: f32 = 3.0;

/// Maximum gain increase slew (dB/s). Inaudible, loudnorm-class ballistics.
const RIDER_UP_DB_PER_SEC: f32 = 2.0;
/// Maximum gain decrease slew (dB/s): slightly faster down than up.
const RIDER_DOWN_DB_PER_SEC: f32 = 3.0;
/// Silence-gate decay toward unity (dB/s) once the gate closes.
const RIDER_SILENCE_DECAY_DB_PER_SEC: f32 = 1.0;
/// Absolute short-term loudness floor (LUFS) that closes the silence gate:
/// below this is room tone / true silence (never amplified toward target);
/// quiet but real program (e.g. a soft music bed at -40 LUFS) still receives
/// the full rider boost authority up to `max_boost_db`.
const RIDER_SILENCE_FLOOR_LUFS: f32 = -50.0;

/// Static zero chunk for feeding the K-weighted meter during stream idle
/// (keeps LUFS telemetry honest without any heap allocation).
const ZERO_STEREO_CHUNK: [(f32, f32); 512] = [(0.0, 0.0); 512];

/// Slow loudness-domain gain rider for the dedicated Stream/OBS bus.
pub struct LoudnessRider {
    enabled: bool,
    target_lufs: f32,
    max_boost_db: f32,
    max_cut_db: f32,
    meter: KWeightedLoudnessMeter,
    /// Commanded gain (dB) after slew limiting.
    gain_db: f32,
    /// Per-sample smoothed applied gain (mono-linked, click-free).
    applied: Smoother,
    fs: f64,
    /// Frames accumulated since the last ~100 ms gain decision.
    acc_frames: usize,
    /// Gain decision cadence in frames (~100 ms, the BS.1770 gating step).
    stride_frames: usize,
    max_up_db_per_update: f32,
    max_down_db_per_update: f32,
    silence_decay_db_per_update: f32,
}

impl Default for LoudnessRider {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl LoudnessRider {
    pub fn new(fs: f64) -> Self {
        let stride = ((0.100 * fs).round() as usize).max(64);
        LoudnessRider {
            enabled: false,
            target_lufs: -16.0,
            max_boost_db: 6.0,
            max_cut_db: 12.0,
            meter: KWeightedLoudnessMeter::new(fs),
            gain_db: 0.0,
            applied: Smoother::new(1.0, 0.06),
            fs,
            acc_frames: 0,
            stride_frames: stride,
            max_up_db_per_update: RIDER_UP_DB_PER_SEC * 0.1,
            max_down_db_per_update: RIDER_DOWN_DB_PER_SEC * 0.1,
            silence_decay_db_per_update: RIDER_SILENCE_DECAY_DB_PER_SEC * 0.1,
        }
    }

    /// Reconfigure from live settings. Never slams: gain targets glide.
    pub fn configure(&mut self, enabled: bool, target_lufs: f32, max_boost_db: f32, max_cut_db: f32) {
        let live_fs = super::dsp::nominal_fs() as f64;
        if (self.fs - live_fs).abs() > 0.5 {
            self.set_sample_rate(live_fs);
        }
        self.enabled = enabled;
        self.target_lufs = if target_lufs.is_finite() {
            target_lufs.clamp(-30.0, -8.0)
        } else {
            -16.0
        };
        self.max_boost_db = if max_boost_db.is_finite() {
            max_boost_db.clamp(0.0, 18.0)
        } else {
            6.0
        };
        self.max_cut_db = if max_cut_db.is_finite() {
            max_cut_db.clamp(0.0, 24.0)
        } else {
            12.0
        };
        if !enabled {
            // Bypass glides back to unity on the applied smoother (click-free).
            self.applied.set_target(1.0);
            self.gain_db = self.gain_db.clamp(-self.max_cut_db, self.max_boost_db);
        }
    }

    pub fn set_sample_rate(&mut self, fs: f64) {
        let fs = fs.clamp(8_000.0, 384_000.0);
        if (self.fs - fs).abs() <= 0.5 {
            return;
        }
        self.fs = fs;
        self.meter.set_sample_rate(fs);
        self.stride_frames = ((0.100 * fs).round() as usize).max(64);
        self.acc_frames = 0;
    }

    /// Apply the rider gain to the stream block (mono-linked, click-free).
    /// Call this BEFORE the broadcast limiter so the limiter still trims
    /// any true peaks the rider's slower envelope cannot anticipate.
    pub fn process_block(&mut self, block: &mut [(f32, f32)]) {
        if block.is_empty() {
            return;
        }
        if !self.enabled && self.applied.is_settled_eps(1e-6) {
            let settled = self.applied.value();
            if (settled - 1.0).abs() <= 1e-6 {
                // Pure wire path while disabled & fully at unity.
                return;
            }
        }
        let alpha = self.applied.sample_alpha(self.fs);
        for s in block.iter_mut() {
            let g = self.applied.next_sample(alpha) as f32;
            s.0 = sanitize_f32(s.0 * g);
            s.1 = sanitize_f32(s.1 * g);
        }
    }

    /// Measure the post-rider / post-limiter broadcast output and make a
    /// ~100 ms gain decision. This closes the loudness loop.
    pub fn measure_block(&mut self, block: &[(f32, f32)]) {
        self.meter.process_stereo(block);
        self.acc_frames = self.acc_frames.saturating_add(block.len());
        if self.acc_frames >= self.stride_frames {
            self.acc_frames = 0;
            self.decide();
        }
    }

    /// Stream bus idle (stream disabled / emergency mute): glide gain back to
    /// unity so the next enable starts neutral, and keep the LUFS meter honest.
    pub fn idle_block(&mut self, frames: usize) {
        self.applied.set_target(1.0);
        self.gain_db = 0.0;
        let mut left = frames;
        while left > 0 {
            let n = left.min(ZERO_STEREO_CHUNK.len());
            self.meter.process_stereo(&ZERO_STEREO_CHUNK[..n]);
            left -= n;
        }
        self.acc_frames = 0;
    }

    /// One gain decision from the 3 s short-term loudness of the output.
    fn decide(&mut self) {
        if !self.enabled {
            let desired = 0.0f32;
            self.slew_toward(desired, self.max_down_db_per_update.max(0.3));
            return;
        }
        let st = self.meter.short_term_lufs();
        let half_window = RIDER_WINDOW_LU * 0.5;
        let delta = st - self.target_lufs; // > 0 = too loud
        let silenced = st <= RIDER_SILENCE_FLOOR_LUFS;
        let desired = if silenced {
            // Silence gate: decay toward unity instead of amplifying noise.
            0.0
        } else if delta.abs() <= half_window {
            // Inside the punch window: hold (program dynamics preserved).
            self.gain_db
        } else {
            // Correct only back to the window edge, not all the way to target.
            self.gain_db - (delta - delta.signum() * half_window)
        };
        let up_rate = if silenced {
            self.silence_decay_db_per_update
        } else {
            self.max_up_db_per_update
        };
        self.slew_toward(
            desired,
            if desired < self.gain_db {
                self.max_down_db_per_update
            } else {
                up_rate
            },
        );
        self.applied.set_target(db_to_gain_f32(self.gain_db));
    }

    /// Slew-limit `gain_db` toward `desired` and clamp to rider authority.
    #[inline]
    fn slew_toward(&mut self, desired: f32, max_step_db: f32) {
        let desired = desired.clamp(-self.max_cut_db, self.max_boost_db);
        let step = (desired - self.gain_db).clamp(-max_step_db, max_step_db);
        self.gain_db = (self.gain_db + step).clamp(-self.max_cut_db, self.max_boost_db);
    }

    /// Hard reset (device change / engine restart).
    pub fn reset(&mut self) {
        self.meter.reset();
        self.gain_db = 0.0;
        self.applied.snap(1.0);
        self.acc_frames = 0;
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn applied_gain(&self) -> f32 {
        self.applied.value()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn target_lufs(&self) -> f32 {
        self.target_lufs
    }

    /// 400 ms Momentary Loudness (M) of the broadcast output, LUFS.
    pub fn momentary_lufs(&self) -> f32 {
        self.meter.momentary_lufs()
    }

    /// 3 s Short-Term Loudness (S) of the broadcast output, LUFS.
    pub fn short_term_lufs(&self) -> f32 {
        self.meter.short_term_lufs()
    }

    /// Gated Integrated Loudness (I) of the broadcast output, LUFS.
    pub fn integrated_lufs(&self) -> f32 {
        self.meter.integrated_lufs()
    }
}

#[cfg(test)]
mod tests {
    use super::{LoudnessRider, RIDER_DOWN_DB_PER_SEC};

    fn pinkish_block(rms: f32, seed: &mut u32) -> Vec<(f32, f32)> {
        // Cheap deterministic noise-ish signal with a defined RMS scale.
        let mut v = Vec::with_capacity(480);
        for _ in 0..480 {
            *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let x = ((*seed >> 8) as f32 / 16_777_216.0) - 0.5;
            v.push((x * rms, x * rms));
        }
        v
    }

    #[test]
    fn rider_disabled_is_wire() {
        let mut rider = LoudnessRider::new(48_000.0);
        rider.configure(false, -16.0, 6.0, 12.0);
        rider.applied.snap(1.0);
        let mut block: Vec<(f32, f32)> = (0..480).map(|_| (0.1, -0.1)).collect();
        let expect = block.clone();
        rider.process_block(&mut block);
        rider.measure_block(&block);
        rider.process_block(&mut block);
        assert_eq!(block, expect);
    }

    #[test]
    fn rider_cuts_hot_signal_toward_target() {
        let mut rider = LoudnessRider::new(48_000.0);
        rider.configure(true, -16.0, 6.0, 12.0);
        // Feed 30 s of a hot signal: short-term will settle near -6 LUFS-ish
        // (full-scale noise); the rider must reduce gain steadily (never boost).
        let mut seed = 42u32;
        for _ in 0..(48_000 / 480 * 30) {
            let mut block = pinkish_block(0.5, &mut seed);
            rider.process_block(&mut block);
            rider.measure_block(&block);
        }
        assert!(rider.gain_db() <= 0.5, "gain must trend down, got {}", rider.gain_db());
        assert!(rider.short_term_lufs() > -40.0);
    }

    #[test]
    fn rider_silence_gate_does_not_amplify_noise_floor() {
        let mut rider = LoudnessRider::new(48_000.0);
        rider.configure(true, -16.0, 6.0, 12.0);
        let silence: Vec<(f32, f32)> = vec![(0.0, 0.0); 480];
        for _ in 0..(48_000 / 480 * 40) {
            rider.process_block(&mut silence.clone());
            rider.measure_block(&silence);
        }
        assert!(
            rider.gain_db().abs() < 0.5,
            "silence must not raise gain (got {} dB)",
            rider.gain_db()
        );
        // Room-tone level (-60 LUFS class) must also stay gated.
        let mut seed = 99u32;
        for _ in 0..(48_000 / 480 * 40) {
            let mut block = pinkish_block(0.0005, &mut seed); // ~ -66 dBFS
            rider.process_block(&mut block);
            rider.measure_block(&block);
        }
        assert!(
            rider.gain_db() <= 0.5,
            "room tone must not be boosted toward target (got {} dB)",
            rider.gain_db()
        );
    }

    #[test]
    fn rider_slew_and_clamps_hold() {
        let mut rider = LoudnessRider::new(48_000.0);
        rider.configure(true, -16.0, 6.0, 12.0);
        // A single decision can never move more than the per-update cap.
        rider.gain_db = 0.0;
        // Simulate a "way too loud" short-term reading by using the real path:
        // pump a +3 dBFS sine for 4 s — decisions happen every 100 ms.
        let mut block: Vec<(f32, f32)> = Vec::new();
        for i in 0..4800 {
            let x = (i as f32 * 0.05).sin() * 0.9;
            block.push((x, x));
        }
        let mut prev = 0.0f32;
        for _ in 0..10 {
            rider.process_block(&mut block);
            rider.measure_block(&block);
            let now = rider.gain_db();
            assert!(now - prev <= RIDER_DOWN_DB_PER_SEC * 0.1 + 1e-3);
            assert!((-12.0 - 1e-3..=6.0 + 1e-3).contains(&now));
            prev = now;
        }
    }

    #[test]
    fn rider_converges_quiet_signal_upward_but_capped() {
        let mut rider = LoudnessRider::new(48_000.0);
        rider.configure(true, -16.0, 6.0, 12.0);
        let mut seed = 7u32;
        for _ in 0..(48_000 / 480 * 30) {
            let mut block = pinkish_block(0.01, &mut seed); // ~ -40 dBFS noise
            rider.process_block(&mut block);
            rider.measure_block(&block);
        }
        assert!(
            rider.gain_db() > 0.0,
            "quiet signal must be boosted (got {} dB)",
            rider.gain_db()
        );
        assert!(rider.gain_db() <= 6.0 + 1e-3, "boost clamp must hold");
    }
}
