//! HKM AFS PRO — 24-Filter Fixed + Live Acoustic Feedback Suppressor (0.00 ms Latency).
//!
//! Combines proven live-sound feedback elimination techniques:
//! - Sub-Hz parabolic FFT frequency estimation (4096-pt Blackman post spectrum)
//! - Ultra-narrow surgical notches from 1/10 oct (Speech) down to 1/80 oct (Music High)
//! - Harmonic series discrimination so sustained instruments/vocals are never carved out
//! - Progressive depth (-3 dB steps up to user ceiling, avoiding thin/hollow mix)
//! - Fixed soundcheck "Ring-Out" bank + dynamic Live protection bank with configurable Filter Lift.

use super::params::{AfsConfig, AfsFilterKind, AfsFilterMode, AfsFilterSpec};
use serde::Serialize;

pub const AFS_MAX_FILTERS: usize = 24;

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AfsLiveSlot {
    pub index: usize,
    pub freq_hz: f32,
    pub cut_db: f32,
    pub q: f32,
    pub kind: AfsFilterKind,
    pub locked: bool,
    pub bypassed: bool,
    pub age_sec: f32,
    pub lift_remaining_sec: f32,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AfsTelemetry {
    pub enabled: bool,
    pub bypassed: bool,
    pub ring_out_active: bool,
    pub freeze_active: bool,
    pub active_fixed: usize,
    pub active_live: usize,
    pub fixed_capacity: usize,
    pub live_capacity: usize,
    pub estimated_gbf_db: f32,
    pub last_caught_hz: Option<f32>,
    pub last_caught_cut_db: f32,
    pub status_label: String,
    pub filters: Vec<AfsLiveSlot>,
}

#[derive(Clone, Copy, Debug)]
struct SlotInternal {
    freq_hz: f32,
    cut_db: f32,
    q: f32,
    kind: AfsFilterKind,
    locked: bool,
    bypassed: bool,
    age_sec: f32,
    quiet_sec: f32,
    retrigger_cooldown_sec: f32,
}

impl Default for SlotInternal {
    fn default() -> Self {
        SlotInternal {
            freq_hz: 1000.0,
            cut_db: 0.0,
            q: 28.8,
            kind: AfsFilterKind::Empty,
            locked: false,
            bypassed: false,
            age_sec: 0.0,
            quiet_sec: 0.0,
            retrigger_cooldown_sec: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RingCandidate {
    freq_hz: f32,
    prominence_db: f32,
    persistence_sec: f32,
    is_harmonic: bool,
    missed_ticks: u8,
}

pub struct AfsEngine {
    slots: [SlotInternal; AFS_MAX_FILTERS],
    candidates: Vec<RingCandidate>,
    last_clear_live_seq: u64,
    last_clear_all_seq: u64,
    last_lock_seq: u64,
    last_fixed_sig: u64,
    has_synced_fixed: bool,
    last_caught_hz: Option<f32>,
    last_caught_cut_db: f32,
    last_caught_hold_sec: f32,
}

impl Default for AfsEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AfsEngine {
    pub fn new() -> Self {
        AfsEngine {
            slots: [SlotInternal::default(); AFS_MAX_FILTERS],
            candidates: Vec::with_capacity(16),
            last_clear_live_seq: 0,
            last_clear_all_seq: 0,
            last_lock_seq: 0,
            last_fixed_sig: 0,
            has_synced_fixed: false,
            last_caught_hz: None,
            last_caught_cut_db: 0.0,
            last_caught_hold_sec: 0.0,
        }
    }

    fn fixed_signature(fixed_filters: &[AfsFilterSpec], fixed_cap: usize) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325 ^ (fixed_cap as u64);
        let mix = |h: &mut u64, v: u64| {
            *h ^= v;
            *h = h.wrapping_mul(0x100000001b3);
        };
        mix(&mut h, fixed_filters.len() as u64);
        for f in fixed_filters.iter().take(AFS_MAX_FILTERS) {
            mix(&mut h, f.freq_hz.to_bits() as u64);
            mix(&mut h, f.cut_db.to_bits() as u64);
            mix(&mut h, f.q.to_bits() as u64);
            mix(&mut h, f.kind as u64);
            mix(&mut h, f.locked as u64);
            mix(&mut h, f.bypassed as u64);
        }
        h
    }

    fn sync_fixed_from_config(&mut self, cfg: &AfsConfig, fixed_cap: usize) {
        let mut wi = 0usize;
        for f in cfg.fixed_filters.iter() {
            if wi >= fixed_cap {
                break;
            }
            if f.kind == AfsFilterKind::Empty && f.cut_db >= -0.05 {
                continue;
            }
            self.slots[wi] = SlotInternal {
                freq_hz: f.freq_hz.clamp(60.0, 18_000.0),
                cut_db: f.cut_db.clamp(-24.0, 0.0),
                q: f.q.clamp(4.0, 140.0),
                kind: AfsFilterKind::Fixed,
                locked: true,
                bypassed: f.bypassed,
                age_sec: 0.0,
                quiet_sec: 0.0,
                retrigger_cooldown_sec: 0.0,
            };
            wi += 1;
        }
        for slot in self.slots.iter_mut().take(fixed_cap).skip(wi) {
            if slot.kind != AfsFilterKind::Live {
                *slot = SlotInternal::default();
            }
        }
        // Any Fixed slot outside fixed_cap clears cleanly
        for slot in self.slots.iter_mut().take(AFS_MAX_FILTERS).skip(fixed_cap) {
            if slot.kind == AfsFilterKind::Fixed {
                *slot = SlotInternal::default();
            }
        }
    }

    /// Compute trimmed local noise floor (dB) around bin `k`, excluding immediate sidelobes & outliers.
    fn local_floor_db(spec_db: &[f32], k: usize) -> f32 {
        let mut samples = [0.0f32; 14];
        let mut n = 0usize;
        let lo1 = k.saturating_sub(10);
        let hi1 = k.saturating_sub(4);
        for val in &spec_db[lo1..=hi1] {
            if n < 14 {
                samples[n] = *val;
                n += 1;
            }
        }
        let lo2 = (k + 4).min(spec_db.len());
        let hi2 = (k + 10).min(spec_db.len().saturating_sub(1));
        if lo2 <= hi2 {
            for val in &spec_db[lo2..=hi2] {
                if n < 14 {
                    samples[n] = *val;
                    n += 1;
                }
            }
        }
        if n == 0 {
            return -96.0;
        }
        let s = &mut samples[..n];
        s.sort_by(|a, b| a.total_cmp(b));
        // Trim highest bins so adjacent spectral peaks do not mask real feedback
        let keep = n.saturating_sub(4).max(1);
        s[..keep].iter().sum::<f32>() / keep as f32
    }

    /// Check integer & octave harmonic presence to distinguish musical tones from acoustic howl.
    fn is_harmonic_program(spec_db: &[f32], k: usize, exact_hz: f32, peak_val: f32, bin_hz: f32) -> bool {
        let max_bin = spec_db.len().saturating_sub(12);
        const RATIOS: [f32; 10] = [0.25, 1.0 / 3.0, 0.5, 2.0 / 3.0, 0.75, 4.0 / 3.0, 1.5, 2.0, 3.0, 4.0];
        let mut hits = 0u8;
        for &r in &RATIOS {
            let hf = exact_hz * r;
            if !(60.0..=16_000.0).contains(&hf) {
                continue;
            }
            let hk = (hf / bin_hz).round() as usize;
            if hk < 12 || hk > max_bin || hk.abs_diff(k) <= 4 {
                continue;
            }
            let mut hpeak = spec_db[hk];
            for dk in [hk - 2, hk - 1, hk + 1, hk + 2] {
                hpeak = hpeak.max(spec_db[dk]);
            }
            if peak_val - hpeak <= 18.0 {
                let hfloor = Self::local_floor_db(spec_db, hk);
                if hpeak - hfloor >= 8.0 {
                    hits += 1;
                    if hits >= 2 {
                        return true;
                    }
                }
            }
        }
        false
    }

    pub fn process_spectrum(
        &mut self,
        spec_db: &[f32],
        fs: u32,
        delta_sec: f32,
        cfg: &AfsConfig,
    ) -> (
        AfsTelemetry,
        [f32; AFS_MAX_FILTERS],
        [f32; AFS_MAX_FILTERS],
        [f32; AFS_MAX_FILTERS],
    ) {
        let dt = delta_sec.clamp(0.005, 1.0);
        let fixed_cap = (cfg.fixed_count as usize).min(AFS_MAX_FILTERS);
        let live_cap = AFS_MAX_FILTERS - fixed_cap;

        // 1. One-shot UI sequence commands
        if cfg.clear_all_seq != self.last_clear_all_seq {
            self.last_clear_all_seq = cfg.clear_all_seq;
            self.slots = [SlotInternal::default(); AFS_MAX_FILTERS];
            self.candidates.clear();
            self.last_caught_hz = None;
            self.last_caught_cut_db = 0.0;
            self.last_caught_hold_sec = 0.0;
        }
        if cfg.clear_live_seq != self.last_clear_live_seq {
            self.last_clear_live_seq = cfg.clear_live_seq;
            for s in self.slots.iter_mut() {
                if s.kind == AfsFilterKind::Live {
                    *s = SlotInternal::default();
                }
            }
            self.candidates.clear();
        }
        if cfg.lock_live_to_fixed_seq != self.last_lock_seq {
            self.last_lock_seq = cfg.lock_live_to_fixed_seq;
            let live_active: Vec<SlotInternal> = self
                .slots
                .iter()
                .filter(|s| s.kind == AfsFilterKind::Live && s.cut_db < -0.5)
                .copied()
                .collect();
            for s in self.slots.iter_mut() {
                if s.kind == AfsFilterKind::Live {
                    *s = SlotInternal::default();
                }
            }
            for ls in live_active {
                if let Some(slot) = self.slots[..fixed_cap]
                    .iter_mut()
                    .find(|s| s.kind == AfsFilterKind::Empty)
                {
                    *slot = SlotInternal {
                        kind: AfsFilterKind::Fixed,
                        locked: true,
                        quiet_sec: 0.0,
                        ..ls
                    };
                }
            }
        }

        // Sync manually edited or persisted Fixed filters when changed
        let sig = Self::fixed_signature(&cfg.fixed_filters, fixed_cap);
        if !self.has_synced_fixed || sig != self.last_fixed_sig {
            self.last_fixed_sig = sig;
            self.has_synced_fixed = true;
            self.sync_fixed_from_config(cfg, fixed_cap);
        }

        let sr = fs.max(8000);
        let fft_len = (spec_db.len() * 2).max(2);
        let bin_hz = sr as f32 / fft_len as f32;

        if cfg.enabled && !cfg.bypass {
            for s in self.slots.iter_mut() {
                if s.kind != AfsFilterKind::Empty {
                    s.age_sec += dt;
                    s.retrigger_cooldown_sec = (s.retrigger_cooldown_sec - dt).max(0.0);
                }
            }
            if self.last_caught_hold_sec > 0.0 {
                self.last_caught_hold_sec = (self.last_caught_hold_sec - dt).max(0.0);
            }

            let max_depth = cfg.max_depth_db.clamp(-24.0, -3.0);

            if !cfg.freeze_detect && spec_db.len() >= 64 {
                let min_bin = ((80.0 / bin_hz).ceil() as usize).max(12);
                let max_bin =
                    ((14_000.0 / bin_hz).floor() as usize).min(spec_db.len().saturating_sub(12));

                // Collect strongest isolated spectral peaks above threshold
                let mut raw_peaks: Vec<(f32, f32, bool)> = Vec::new();
                for k in min_bin..=max_bin {
                    let b = spec_db[k];
                    if b <= -50.0 {
                        continue;
                    }
                    let a = spec_db[k - 1];
                    let c = spec_db[k + 1];
                    if b <= a || b < c {
                        continue;
                    }
                    let shoulder = spec_db[k - 3].max(spec_db[k + 3]);
                    if b - shoulder < 6.0 {
                        continue;
                    }
                    let floor = Self::local_floor_db(spec_db, k);
                    let prom = b - floor;
                    if prom < 7.0 {
                        continue;
                    }
                    let denom = a - 2.0 * b + c;
                    let offset = if denom.abs() > 1e-6 {
                        (0.5 * (a - c) / denom).clamp(-0.5, 0.5)
                    } else {
                        0.0
                    };
                    let exact_hz = ((k as f32) + offset) * bin_hz;
                    let is_harmonic = if cfg.ring_out_mode || cfg.mode == AfsFilterMode::Speech {
                        false
                    } else {
                        Self::is_harmonic_program(spec_db, k, exact_hz, b, bin_hz)
                    };
                    raw_peaks.push((exact_hz, prom, is_harmonic));
                }
                raw_peaks.sort_by(|x, y| y.1.total_cmp(&x.1));
                raw_peaks.truncate(8);

                for cand in self.candidates.iter_mut() {
                    cand.missed_ticks = cand.missed_ticks.saturating_add(1);
                }

                for (hz, prom, is_harm) in raw_peaks {
                    let tol = (hz * 0.015).max(12.0);
                    if let Some(cand) = self
                        .candidates
                        .iter_mut()
                        .find(|c| (c.freq_hz - hz).abs() <= tol)
                    {
                        cand.freq_hz = cand.freq_hz * 0.6 + hz * 0.4;
                        cand.prominence_db = prom;
                        cand.is_harmonic = is_harm;
                        cand.persistence_sec += dt;
                        cand.missed_ticks = 0;
                    } else if self.candidates.len() < 16 {
                        self.candidates.push(RingCandidate {
                            freq_hz: hz,
                            prominence_db: prom,
                            persistence_sec: dt,
                            is_harmonic: is_harm,
                            missed_ticks: 0,
                        });
                    }
                }
                self.candidates.retain(|c| c.missed_ticks <= 2);

                let sens = cfg.sensitivity_pct.clamp(0.0, 100.0) / 100.0;
                let base_prom = 18.0 - sens * 10.0;
                let base_persist = match cfg.mode {
                    AfsFilterMode::Speech => 0.14,
                    AfsFilterMode::MusicLow => 0.20,
                    AfsFilterMode::MusicMed => 0.28,
                    AfsFilterMode::MusicHigh => 0.36,
                };

                let mut triggered_idx: Vec<usize> = Vec::new();
                for (ci, cand) in self.candidates.iter().enumerate() {
                    if cand.is_harmonic
                        && !cfg.ring_out_mode
                        && matches!(cfg.mode, AfsFilterMode::MusicMed | AfsFilterMode::MusicHigh)
                    {
                        continue;
                    }
                    let req_prom = if cfg.ring_out_mode {
                        (base_prom - 2.5).max(7.0)
                    } else {
                        base_prom + if cand.is_harmonic { 7.5 } else { 0.0 }
                    };
                    let req_persist = if cfg.ring_out_mode {
                        0.08
                    } else if cand.is_harmonic {
                        3.0
                    } else {
                        base_persist
                    };
                    if cand.prominence_db >= req_prom && cand.persistence_sec >= req_persist {
                        triggered_idx.push(ci);
                    }
                }

                for ci in triggered_idx {
                    let freq = self.candidates[ci].freq_hz.clamp(80.0, 16_000.0);
                    self.candidates[ci].persistence_sec = 0.0;
                    let match_tol = (freq * 0.018).max(14.0);

                    if let Some(existing) = self
                        .slots
                        .iter_mut()
                        .find(|s| s.kind != AfsFilterKind::Empty && (s.freq_hz - freq).abs() <= match_tol)
                    {
                        if existing.bypassed || existing.retrigger_cooldown_sec > 0.0 {
                            continue;
                        }
                        // Slew-limited deepening (was a hard -3 dB step per retrigger —
                        // audible "wa-wa" hollowing on held notes): 1.5 dB per retrigger
                        // event (>= 180 ms apart) still reaches full depth in ~2 s of
                        // persistent ring while staying imperceptible per step.
                        existing.cut_db = (existing.cut_db - 1.5).max(max_depth);
                        existing.quiet_sec = 0.0;
                        existing.retrigger_cooldown_sec = 0.18;
                        self.last_caught_hz = Some(existing.freq_hz);
                        self.last_caught_cut_db = existing.cut_db;
                        self.last_caught_hold_sec = 5.0;
                        continue;
                    }

                    // Allocate a new notch slot (Fixed bank in Ring-Out, Live bank otherwise)
                    let target_q = cfg.mode.default_q();
                    let new_slot = SlotInternal {
                        freq_hz: freq,
                        cut_db: (-3.0_f32).max(max_depth),
                        q: target_q,
                        kind: if cfg.ring_out_mode {
                            AfsFilterKind::Fixed
                        } else {
                            AfsFilterKind::Live
                        },
                        locked: cfg.ring_out_mode,
                        bypassed: false,
                        age_sec: 0.0,
                        quiet_sec: 0.0,
                        retrigger_cooldown_sec: 0.22,
                    };

                    if cfg.ring_out_mode {
                        if let Some(slot) = self.slots[..fixed_cap]
                            .iter_mut()
                            .find(|s| s.kind == AfsFilterKind::Empty)
                        {
                            *slot = new_slot;
                            self.last_caught_hz = Some(freq);
                            self.last_caught_cut_db = new_slot.cut_db;
                            self.last_caught_hold_sec = 5.0;
                        }
                    } else if live_cap > 0 {
                        let live_slice = &mut self.slots[fixed_cap..AFS_MAX_FILTERS];
                        if let Some(slot) = live_slice.iter_mut().find(|s| s.kind == AfsFilterKind::Empty)
                        {
                            *slot = new_slot;
                            self.last_caught_hz = Some(freq);
                            self.last_caught_cut_db = new_slot.cut_db;
                            self.last_caught_hold_sec = 5.0;
                        } else if let Some((best_i, _)) = live_slice
                            .iter()
                            .enumerate()
                            .filter(|(_, s)| !s.locked && !s.bypassed && s.quiet_sec > 4.0)
                            .max_by(|(_, a), (_, b)| {
                                a.quiet_sec
                                    .total_cmp(&b.quiet_sec)
                                    .then_with(|| a.cut_db.total_cmp(&b.cut_db))
                            })
                        {
                            live_slice[best_i] = new_slot;
                            self.last_caught_hz = Some(freq);
                            self.last_caught_cut_db = new_slot.cut_db;
                            self.last_caught_hold_sec = 5.0;
                        }
                    }
                }
            }

            // Live Filter Lift: gradually recover temporary live filters once room stabilizes
            if cfg.live_lift_enabled && !cfg.ring_out_mode && !cfg.freeze_detect {
                let lift_delay = cfg.live_lift_sec.clamp(5.0, 600.0);
                for s in self.slots.iter_mut() {
                    if s.kind != AfsFilterKind::Live || s.locked || s.bypassed || s.cut_db >= -0.05 {
                        continue;
                    }
                    let k = ((s.freq_hz / bin_hz).round() as usize)
                        .clamp(12, spec_db.len().saturating_sub(13));
                    let prom = if spec_db.len() >= 32 {
                        let local_pk = spec_db[k - 1].max(spec_db[k]).max(spec_db[k + 1]);
                        if local_pk <= -85.0 {
                            0.0
                        } else {
                            local_pk - Self::local_floor_db(spec_db, k)
                        }
                    } else {
                        0.0
                    };
                    if prom < 5.0 {
                        s.quiet_sec += dt;
                        if s.quiet_sec >= lift_delay {
                            s.cut_db = (s.cut_db + 3.0 * dt).min(0.0);
                            s.quiet_sec = lift_delay;
                            if s.cut_db >= -0.25 {
                                *s = SlotInternal::default();
                            }
                        }
                    } else {
                        s.quiet_sec = 0.0;
                    }
                }
            }
        }

        // Build output DSP arrays & rich UI telemetry
        let mut freqs = [1000.0f32; AFS_MAX_FILTERS];
        let mut cuts = [0.0f32; AFS_MAX_FILTERS];
        let mut qs = [cfg.mode.default_q(); AFS_MAX_FILTERS];
        let mut filters = Vec::with_capacity(AFS_MAX_FILTERS);
        let mut active_fixed = 0usize;
        let mut active_live = 0usize;
        let mut total_cut_db = 0.0f32;
        let lift_delay = cfg.live_lift_sec.clamp(5.0, 600.0);

        for (i, s) in self.slots.iter().enumerate() {
            let is_active = s.kind != AfsFilterKind::Empty && s.cut_db < -0.05;
            if is_active {
                match s.kind {
                    AfsFilterKind::Fixed => active_fixed += 1,
                    AfsFilterKind::Live => active_live += 1,
                    AfsFilterKind::Empty => {}
                }
                if !s.bypassed && cfg.enabled && !cfg.bypass {
                    freqs[i] = s.freq_hz;
                    cuts[i] = s.cut_db;
                    qs[i] = s.q;
                    total_cut_db += s.cut_db.abs();
                }
            }
            let lift_remaining = if s.kind == AfsFilterKind::Live && !s.locked && cfg.live_lift_enabled {
                (lift_delay - s.quiet_sec).max(0.0)
            } else {
                0.0
            };
            filters.push(AfsLiveSlot {
                index: i,
                freq_hz: s.freq_hz,
                cut_db: s.cut_db,
                q: s.q,
                kind: s.kind,
                locked: s.locked,
                bypassed: s.bypassed,
                age_sec: s.age_sec,
                lift_remaining_sec: lift_remaining,
            });
        }

        let estimated_gbf_db = (total_cut_db * 0.22).min(12.0);
        let status_label = if !cfg.enabled {
            "OFF".to_string()
        } else if cfg.bypass {
            "BYPASSED".to_string()
        } else if cfg.ring_out_mode {
            format!("RING-OUT ({active_fixed}/{fixed_cap} FIXED)")
        } else if cfg.freeze_detect {
            format!("FROZEN ({}/24 ACTIVE)", active_fixed + active_live)
        } else {
            format!(
                "ACTIVE ({active_fixed} FIX · {active_live} LIVE · +{estimated_gbf_db:.1}dB GBF)"
            )
        };

        let tel = AfsTelemetry {
            enabled: cfg.enabled,
            bypassed: cfg.bypass,
            ring_out_active: cfg.enabled && cfg.ring_out_mode && !cfg.bypass,
            freeze_active: cfg.freeze_detect,
            active_fixed,
            active_live,
            fixed_capacity: fixed_cap,
            live_capacity: live_cap,
            estimated_gbf_db,
            last_caught_hz: if self.last_caught_hold_sec > 0.0 {
                self.last_caught_hz
            } else {
                None
            },
            last_caught_cut_db: if self.last_caught_hold_sec > 0.0 {
                self.last_caught_cut_db
            } else {
                0.0
            },
            status_label,
            filters,
        };

        (tel, freqs, cuts, qs)
    }
}
