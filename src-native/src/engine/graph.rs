//! Engine graph — strips → bus → master → monitor/router → outputs.
//!
//! Runs strictly on the primary WASAPI render thread with:
//! - **ZERO blocking mutexes** during config updates or audio processing.
//! - **ZERO per-chunk heap allocations** (all scratch buffers pre-allocated).
//! - **Per-sample smoothing** on monitor gain and stream gain (zero zipper noise).
//! - **Single-limiter coordination** (defers master brickwall limiter to the
//!   downstream post-ampGain `OutputRail` when active so we never double-limit!).
//! - **True Wire Bypass** all the way from strips through master and output rails.

use super::control::ControlPlane;
use super::dsp::*;
use super::loudness::LoudnessRider;
use super::master::{AdaptiveTargets, MasterChain};
use super::params::{EngineConfig, SpeakerZone};
use super::rail::OutputRail;
use super::strip::ChannelStrip;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub const CHUNK: usize = 128;

#[derive(Clone, Copy, Debug)]
enum MonoFeed {
    Left,
    Right,
    Sum,
}

/// How one zone's rail feeds the physical world.
#[derive(Clone, Debug)]
enum ZoneRoute {
    /// Whole primary 2-channel device (the classic PA path).
    PrimaryStereo,
    /// Discrete jack pair (start_ch, start_ch+1) on the primary N-ch device.
    Jack { start_ch: usize },
    /// Single discrete hardware channel (e.g. 5.1/7.1 PCIe Front L/R/C/LFE/Rear/Side).
    MonoChannel { ch: usize, feed: MonoFeed },
    /// Center/LFE split on the orange jack: center zones -> FC, sub zones -> LFE.
    JackCenterLfe { is_sub: bool },
    /// Separate physical endpoint (aux zone sink).
    Aux { aux_idx: usize },
    /// Metering only (no hardware sink).
    Virtual,
}

#[derive(Clone, Debug, Default)]
pub struct RoutingCtx {
    pub primary_endpoint: Option<String>,
    pub primary_channels: usize,
    /// endpoint id -> friendly label (cached across adjustments!).
    pub endpoint_labels: HashMap<String, String>,
}

/// Virtual-cable heuristic (protects VB-Cable / VoiceMeeter from isolation mutes & aux loops).
pub fn is_virtual_cable_label(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    l.contains("vb-audio")
        || l.contains("vbaudio")
        || l.contains("cable in")
        || l.contains("cable input")
        || l.contains("cable out")
        || l.contains("virtual cable")
        || l.contains("voicemeeter")
}

#[derive(Default)]
pub struct GraphOutputs {
    /// Interleaved primary render buffer (channels * frames).
    pub primary: Vec<f32>,
    pub primary_channels: usize,
    /// One stereo buffer per aux endpoint (route order).
    pub aux: Vec<Vec<(f32, f32)>>,
    /// Stream/OBS bus.
    pub stream: Vec<(f32, f32)>,
    /// Dedicated pre-fader PFL / Cue monitor bus (`HKM-001`, never affects PA!).
    pub cue: Vec<(f32, f32)>,
    /// Populated ONLY when a studio WAV recording session is active (zero overhead when idle).
    pub record_tap_enabled: bool,
    pub pre_tap: Vec<(f32, f32)>,
    pub post_tap: Vec<(f32, f32)>,
}

/// Pre-allocated Stereo Mix Bus / Subgroup / Aux Bus node (`HKM-002`, zero runtime alloc!).
struct MixBusNode {
    active: bool,
    assign_main: bool,
    pfl_active: bool,
    sends: Vec<Smoother>,
    any_send_nonzero: bool,
    comp: Compressor,
    makeup: Smoother,
    panner: StereoPanner,
    fader: Smoother,
    pub meter: Meter,
    comp_gr: f32,
}

impl MixBusNode {
    fn new(fs: f32) -> Self {
        let mut comp = Compressor::new_with_sidechain_hpf(fs, Some(80.0));
        comp.set_auto_makeup(false);
        MixBusNode {
            active: false,
            assign_main: true,
            pfl_active: false,
            sends: (0..super::control::MAX_STRIPS)
                .map(|_| Smoother::new(0.0, 0.015))
                .collect(),
            any_send_nonzero: false,
            comp,
            makeup: Smoother::new(1.0, 0.015),
            panner: StereoPanner::new(),
            fader: Smoother::new(1.0, 0.015),
            meter: Meter::with_window(1024),
            comp_gr: 0.0,
        }
    }

    fn reset_state(&mut self) {
        self.comp.reset_state();
        self.meter.reset();
        self.comp_gr = 0.0;
    }

    fn apply(&mut self, cfg: &super::params::MixBusConfig, channels: &[super::params::InputChannel], bus_idx: usize, dsp_bypassed: bool) {
        self.active = true;
        self.assign_main = cfg.assign_main;
        self.pfl_active = cfg.solo;

        let mut any_nz = false;
        for (si, send) in self.sends.iter_mut().enumerate() {
            let db = channels
                .get(si)
                .and_then(|c| c.bus_sends_db.get(bus_idx).copied())
                .unwrap_or(-96.0);
            let lin = if !db.is_finite() || db <= -79.0 {
                0.0
            } else {
                any_nz = true;
                db_to_gain_f32(db.clamp(-78.0, 12.0) as f32)
            };
            send.set_target(lin);
            if !send.is_settled() || send.value_f64() > 1e-7 {
                any_nz = true;
            }
        }
        self.any_send_nonzero = any_nz;

        let pan = if cfg.pan.is_finite() { cfg.pan / 100.0 } else { 0.0 };
        self.panner.set_pan(pan as f32);

        let level_db = if cfg.level_db.is_finite() { cfg.level_db } else { 0.0 };
        let muted = cfg.mute || level_db <= -47.5;
        let fad_lin = if muted {
            0.0
        } else {
            db_to_gain_f32(level_db.clamp(-48.0, 10.0) as f32)
        };
        self.fader.set_target(fad_lin);

        let comp_on = !dsp_bypassed && cfg.comp_enabled && cfg.comp_ratio > 1.02;
        self.comp.set_enabled(comp_on);
        if comp_on {
            self.comp.set_params(
                cfg.comp_threshold_db.clamp(-60.0, 0.0) as f32,
                4.0,
                cfg.comp_ratio.clamp(1.0, 20.0) as f32,
                (cfg.comp_attack_ms / 1000.0).clamp(0.001, 0.5) as f32,
                (cfg.comp_release_ms / 1000.0).clamp(0.010, 2.0) as f32,
                0.020,
            );
            self.makeup
                .set_target(db_to_gain_f32(cfg.comp_makeup_db.clamp(-12.0, 18.0) as f32));
        } else {
            self.comp.set_params(0.0, 4.0, 1.0, 0.012, 0.14, 0.020);
            self.makeup.set_target(1.0);
        }
    }

    fn apply_inactive(&mut self) {
        self.active = false;
        self.assign_main = false;
        self.pfl_active = false;
        self.any_send_nonzero = false;
        self.fader.set_target(0.0);
        self.comp.set_enabled(false);
        self.makeup.set_target(1.0);
        self.meter.reset();
        self.comp_gr = 0.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn process(
        &mut self,
        strip_outs: &[Vec<(f32, f32)>],
        strip_count: usize,
        n: usize,
        out_buf: &mut Vec<(f32, f32)>,
        cue_bus: &mut [(f32, f32)],
        dt: f32,
        fs: f64,
    ) {
        out_buf.clear();
        out_buf.resize(n, (0.0, 0.0));
        if !self.active || !self.any_send_nonzero {
            self.meter.feed_silence(n);
            self.comp_gr = 0.0;
            return;
        }
        let count = strip_count.min(strip_outs.len()).min(self.sends.len());
        for (si, send) in self.sends.iter_mut().enumerate().take(count) {
            if send.is_settled() && send.value_f64() <= 1e-7 {
                continue;
            }
            let src = &strip_outs[si];
            if src.len() < n {
                continue;
            }
            let alpha = send.sample_alpha(fs);
            for (d, &(sl, sr)) in out_buf.iter_mut().zip(src.iter().take(n)) {
                let g = send.next_sample(alpha) as f32;
                d.0 += sl * g;
                d.1 += sr * g;
            }
        }
        if self.pfl_active {
            for (dst, &(bl, br)) in cue_bus.iter_mut().zip(out_buf.iter()) {
                dst.0 += bl;
                dst.1 += br;
            }
        }
        self.comp.tick(dt);
        self.comp.process_block(out_buf);
        self.comp_gr = -self.comp.reduction_db();
        if !self.makeup.is_settled() || (self.makeup.value_f64() - 1.0).abs() > 1e-6 {
            let a_mk = self.makeup.sample_alpha(fs);
            for (l, r) in out_buf.iter_mut() {
                let mk = self.makeup.next_sample(a_mk) as f32;
                *l *= mk;
                *r *= mk;
            }
        }
        self.panner.process_block(out_buf);
        let a_fad = self.fader.sample_alpha(fs);
        for (l, r) in out_buf.iter_mut() {
            let fg = self.fader.next_sample(a_fad) as f32;
            *l *= fg;
            *r *= fg;
        }
        if block_peak_abs(out_buf) < SILENCE_THRESH {
            self.meter.feed_silence(n);
        } else {
            self.meter.feed(out_buf);
        }
    }
}

pub struct EngineGraph {
    pub control: Arc<ControlPlane>,
    pub strips: Vec<ChannelStrip>,
    /// Heap-allocated Mix Buses / Subgroups (up to `MAX_BUSES = 4`).
    mix_buses: Vec<MixBusNode>,
    bus_outs: Vec<Vec<(f32, f32)>>,
    any_mix_bus_active: bool,
    /// Heap-boxed so moving `EngineGraph` onto the render thread never blows a stack frame!
    pub master: Box<MasterChain>,
    rails: Vec<OutputRail>,
    active_rail_count: usize,
    routes: Vec<ZoneRoute>,
    aux_endpoints: Vec<String>,
    aux_endpoint_count: usize,
    primary_rail_idx: Option<usize>,
    pink: PinkNoise,
    tone_phase: f64,
    tone_gain: Smoother,
    monitor_gain: Smoother,
    /// Dedicated fast linear gate for Emergency Mute (3.0 ms ramp, <=5 ms to -60 dB, HKM-005).
    emergency_gate: f64,
    emrg_buf: Vec<f32>,
    stream_gain: Smoother,
    cue_gain: Smoother,
    /// Dedicated broadcast True-Peak Limiter for the pre-rail OBS/Stream bus (M-1).
    stream_limiter: TruePeakLimiter,
    /// Broadcast Loudness Gain Rider (constant-LUFS AGC) ahead of the limiter.
    stream_rider: LoudnessRider,
    stream_meter: Meter,
    cue_meter: Meter,
    // routing state
    primary_channels: usize,
    source_mode: String,
    self_loopback_blocked: bool,
    // pre-allocated scratch buffers (zero alloc on hot path)
    bus: Vec<(f32, f32)>,
    master_out: Vec<(f32, f32)>,
    monitor_feed: Vec<(f32, f32)>,
    cue_scratch: Vec<(f32, f32)>,
    rail_scratch: Vec<(f32, f32)>,
    /// Per-strip post-fader taps for `N x M` Matrix Routing & Mix Bus sends (zero alloc!).
    strip_outs: Vec<Vec<(f32, f32)>>,
    /// Per-strip input latency-alignment delay lines (dual-tap crossfading, preallocated
    /// so `inputDelayMs` adjustments NEVER allocate on the render thread).
    strip_input_delays: Vec<DelayLine>,
    /// Scratch for the per-strip input delay pass (zero alloc on hot path).
    strip_delay_scratch: Vec<(f32, f32)>,
    /// Automatic input alignment (ADC) state: EMA-smoothed live input latency per
    /// strip (~1.5 s time constant) and the compensation delay currently applied.
    /// Smoothed so the adaptive glitch-guard cushion (+4 ms steps) and ring
    /// occupancy jitter never zipper the alignment; the dual-tap delay lines
    /// glide the actual audio with their own 25 ms crossfade.
    align_ema_ms: [f32; super::control::MAX_STRIPS],
    align_delay_ms: [f32; super::control::MAX_STRIPS],
    align_anchor_ms: f32,
    any_matrix_rail: bool,
    any_pfl_active: bool,
    fc_lpf: Biquad,
    fc_hpf: Biquad,
    fc_fs: f32,
    fc_hz: f32,
    strip_count: usize,
    // analysis waveform feeds (bus = pre, master_out = post)
    pre_prod: Option<rtrb::Producer<(f32, f32)>>,
    post_prod: Option<rtrb::Producer<(f32, f32)>>,
}

impl EngineGraph {
    pub fn new(control: Arc<ControlPlane>) -> Self {
        Self::with_analysis_rings(control, None, None)
    }

    pub fn with_analysis_rings(
        control: Arc<ControlPlane>,
        pre_prod: Option<rtrb::Producer<(f32, f32)>>,
        post_prod: Option<rtrb::Producer<(f32, f32)>>,
    ) -> Self {
        let fs = nominal_fs();
        let mut source_mode = String::with_capacity(32);
        source_mode.push_str("live-mic");
        EngineGraph {
            control,
            // Pre-allocate full 64-strip / 32-rail capacity upfront so `apply_config`
            // NEVER allocates or drops DSP nodes on the real-time render thread!
            strips: (0..super::control::MAX_STRIPS)
                .map(|i| ChannelStrip::new(format!("strip-{i}")))
                .collect(),
            mix_buses: (0..super::control::MAX_BUSES)
                .map(|_| MixBusNode::new(fs))
                .collect(),
            bus_outs: (0..super::control::MAX_BUSES)
                .map(|_| Vec::with_capacity(CHUNK))
                .collect(),
            any_mix_bus_active: false,
            master: Box::new(MasterChain::new()),
            rails: (0..super::control::MAX_RAILS)
                .map(|i| OutputRail::new(format!("rail-{i}")))
                .collect(),
            active_rail_count: 0,
            routes: Vec::with_capacity(super::control::MAX_RAILS),
            aux_endpoints: (0..super::control::MAX_RAILS)
                .map(|_| String::with_capacity(128))
                .collect(),
            aux_endpoint_count: 0,
            primary_rail_idx: None,
            pink: PinkNoise::new(),
            tone_phase: 0.0,
            tone_gain: Smoother::new(0.0, 0.015),
            monitor_gain: Smoother::new(0.0, 0.015),
            emergency_gate: 1.0,
            emrg_buf: Vec::with_capacity(CHUNK),
            stream_gain: Smoother::new(0.0, 0.015),
            cue_gain: Smoother::new(0.0, 0.010),
            stream_limiter: TruePeakLimiter::new(fs),
            stream_rider: LoudnessRider::new(fs as f64),
            stream_meter: Meter::new(),
            cue_meter: Meter::with_window(1024),
            primary_channels: 2,
            source_mode,
            self_loopback_blocked: false,
            bus: Vec::with_capacity(CHUNK),
            master_out: Vec::with_capacity(CHUNK),
            monitor_feed: Vec::with_capacity(CHUNK),
            cue_scratch: Vec::with_capacity(CHUNK),
            rail_scratch: Vec::with_capacity(CHUNK),
            strip_outs: (0..super::control::MAX_STRIPS)
                .map(|_| Vec::with_capacity(CHUNK))
                .collect(),
            strip_input_delays: (0..super::control::MAX_STRIPS)
                .map(|_| DelayLine::new_preallocated(fs, 0.25))
                .collect(),
            strip_delay_scratch: Vec::with_capacity(CHUNK),
            align_ema_ms: [0.0; super::control::MAX_STRIPS],
            align_delay_ms: [0.0; super::control::MAX_STRIPS],
            align_anchor_ms: 0.0,
            any_matrix_rail: false,
            any_pfl_active: false,
            fc_lpf: Biquad::new(BiquadCoeffs::design(
                BiquadKind::Lowpass,
                fs,
                120.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            )),
            fc_hpf: Biquad::new(BiquadCoeffs::design(
                BiquadKind::Highpass,
                fs,
                120.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            )),
            fc_fs: fs,
            fc_hz: 120.0,
            strip_count: 0,
            pre_prod,
            post_prod,
        }
    }

    pub fn set_primary_channels(&mut self, channels: usize) {
        self.primary_channels = channels.clamp(1, 32);
    }

    /// Flush all internal filter, compressor, delay, and limiter states across the
    /// entire graph cleanly after an audio-thread panic unwind (`N-1`).
    pub fn reset_dsp_state(&mut self) {
        for s in self.strips.iter_mut() {
            s.reset_state();
        }
        for b in self.mix_buses.iter_mut() {
            b.reset_state();
        }
        self.master.reset_state();
        for r in self.rails.iter_mut() {
            r.reset_state();
        }
        for d in self.strip_input_delays.iter_mut() {
            d.reset();
        }
        self.stream_limiter.reset();
        self.stream_rider.reset();
        self.stream_meter.reset();
        self.cue_meter.reset();
        self.fc_lpf.reset();
        self.fc_hpf.reset();
        self.emergency_gate = 0.0;
        self.emrg_buf.clear();
    }

    /// Apply a new configuration snapshot lock-free & allocation-free on the render thread.
    /// NOTE: NEVER acquires any Mutex and NEVER allocates/drops ChannelStrips or OutputRails.
    pub fn apply_config(&mut self, cfg: &EngineConfig, ctx: &RoutingCtx) {
        self.source_mode.clear();
        self.source_mode.push_str(&cfg.source_mode);
        self.primary_channels = ctx.primary_channels.clamp(1, 32);

        let live_fs = nominal_fs();
        let want_fc_hz = if cfg.monitor.center_lfe_xover_hz.is_finite() {
            cfg.monitor.center_lfe_xover_hz.clamp(40.0, 300.0) as f32
        } else {
            120.0
        };
        if (self.fc_fs - live_fs).abs() > 0.5 || (self.fc_hz - want_fc_hz).abs() > 0.5 {
            self.fc_fs = live_fs;
            self.fc_hz = want_fc_hz;
            self.fc_lpf.coeffs = BiquadCoeffs::design(
                BiquadKind::Lowpass,
                live_fs,
                want_fc_hz,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            );
            self.fc_hpf.coeffs = BiquadCoeffs::design(
                BiquadKind::Highpass,
                live_fs,
                want_fc_hz,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            );
        }

        // All MAX_STRIPS (64) strips are pre-allocated; inactive ones skip in 1 branch!
        self.strip_count = cfg.channels.len().min(super::control::MAX_STRIPS);

        // `HKM-001`: Solo is strictly non-destructive PFL/Cue by default!
        // Only when `sip_mode_armed == true` does solo suppress unsoloed PA channels.
        let any_sip_solo = cfg.monitor.sip_mode_armed && cfg.channels.iter().any(|c| c.solo);
        let mut any_pfl = cfg.channels.iter().any(|c| c.solo);
        let desktop_bridge = cfg.source_mode == "desktop-audio" || cfg.source_mode == "pink-noise";
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if let Some(ch) = cfg.channels.get(i) {
                let mg_muted = ch
                    .mute_group
                    .and_then(|g| cfg.mute_groups.get(g as usize).copied())
                    .unwrap_or(false);
                strip.apply_with_groups(
                    ch,
                    any_sip_solo,
                    mg_muted,
                    desktop_bridge && i == 0,
                    cfg.dsp.bypassed,
                );
                strip.set_active(true);
            } else {
                strip.set_active(false);
                strip.set_dsp_bypass(cfg.dsp.bypassed);
            }
        }

        // Configure up to MAX_BUSES (4) Mix Buses / Subgroups (`HKM-002`)
        self.any_mix_bus_active = false;
        for (bi, bus_node) in self.mix_buses.iter_mut().enumerate() {
            if let Some(bcfg) = cfg.mix_buses.get(bi) {
                bus_node.apply(bcfg, &cfg.channels, bi, cfg.dsp.bypassed);
                if bus_node.any_send_nonzero {
                    self.any_mix_bus_active = true;
                }
                if bus_node.pfl_active {
                    any_pfl = true;
                }
            } else {
                bus_node.apply_inactive();
            }
        }
        self.any_pfl_active = any_pfl;

        self.master.apply(&cfg.dsp);

        // Configure dedicated Stream/OBS True-Peak Limiter (always active even if PA defers!).
        self.stream_limiter.set_zero_latency(cfg.dsp.limiter.zero_latency);
        self.stream_limiter.configure(
            true,
            cfg.monitor
                .stream_limiter_ceiling_db
                .clamp(-12.0, -0.1) as f32,
            cfg.dsp.limiter.release_ms.clamp(40.0, 500.0) as f32,
        );

        // Configure the Broadcast Loudness Ride (constant-LUFS AGC ahead of the limiter).
        // Rider authority clamps mirror the UI encoders (-30..-8 LUFS target, +0..18 boost, 0..24 cut).
        self.stream_rider.configure(
            cfg.monitor.stream_loudness_rider,
            cfg.monitor.stream_loudness_target_lufs.clamp(-30.0, -8.0) as f32,
            cfg.monitor.stream_rider_max_boost_db.clamp(0.0, 18.0) as f32,
            cfg.monitor.stream_rider_max_cut_db.clamp(0.0, 24.0) as f32,
        );

        // All MAX_RAILS (32) rails are pre-allocated; rebind zone IDs in place (ZERO heap alloc!)
        let zone_n = cfg.zones.len().min(super::control::MAX_RAILS);
        self.active_rail_count = zone_n;
        self.any_matrix_rail = false;
        for (rail, zone) in self.rails.iter_mut().zip(cfg.zones.iter().take(zone_n)) {
            rail.rebind_zone_id(&zone.id);
            // PA rails ALWAYS use the 5 ms lookahead + moving-average mastering curve:
            // it pre-ducks transients instead of shaving the first half-cycle of every
            // kick/snare attack (zero-latency mode reacts AFTER the damage is done).
            // 5 ms of feed-forward latency is inaudible on a PA; punch is not optional.
            rail.set_limiter_zero_latency(false);
            rail.apply(zone);
            if rail.is_matrix_enabled() {
                self.any_matrix_rail = true;
            }
        }

        self.compute_routes(cfg, ctx);

        // self-loopback guard: a direct render-endpoint loopback capture pointing at the
        // primary render endpoint would feed output straight back into itself.
        let primary = ctx.primary_endpoint.as_deref();
        self.self_loopback_blocked = primary.is_some()
            && cfg
                .channels
                .iter()
                .any(|c| c.hardware_input_id.as_deref() == primary);
    }

    fn compute_routes(&mut self, cfg: &EngineConfig, ctx: &RoutingCtx) {
        self.routes.clear();
        self.aux_endpoint_count = 0;
        self.primary_rail_idx = None;
        let primary = ctx.primary_endpoint.as_deref();
        let ch_n = self.primary_channels;

        let active_sink = if cfg.monitor.raw_output.enabled {
            cfg.monitor
                .raw_output
                .endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(primary)
        } else {
            cfg.monitor
                .output_endpoint_id
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "default")
                .or(primary)
        };

        let zone_slice = &cfg.zones[..cfg.zones.len().min(super::control::MAX_RAILS)];
        let main_zone_idx = zone_slice
            .iter()
            .position(|z| zone_sink(z) == active_sink && z.role == "main-lr")
            .or_else(|| zone_slice.iter().position(|z| zone_sink(z) == active_sink))
            .or_else(|| zone_slice.iter().position(|z| z.role == "main-lr"))
            .unwrap_or(0);

        let mut claimed_hw_mask: u32 = 0;
        let claim_mask = |mask: &mut u32, bits: u32| -> bool {
            if (*mask & bits) != 0 {
                false
            } else {
                *mask |= bits;
                true
            }
        };

        for (i, zone) in zone_slice.iter().enumerate() {
            let route = if let Some(jack) = zone.output_jack_id.as_deref() {
                let duplicate_jack = zone_slice[..i]
                    .iter()
                    .any(|prior| prior.output_jack_id.as_deref() == Some(jack));
                let jack_is_verified = cfg.verified_output_jack_ids.iter().any(|id| id == jack);
                if !duplicate_jack && jack_is_verified && jack_belongs_to(jack, active_sink) {
                    match jack_slot_name(jack) {
                        "front-lr" if ch_n >= 2 && claim_mask(&mut claimed_hw_mask, 0b11) => {
                            if self.primary_rail_idx.is_none() {
                                self.primary_rail_idx = Some(i);
                            }
                            ZoneRoute::Jack { start_ch: 0 }
                        }
                        "center-lfe" if ch_n >= 4 => {
                            let is_sub = zone.role == "sub";
                            let bit = if is_sub { 1 << 3 } else { 1 << 2 };
                            if claim_mask(&mut claimed_hw_mask, bit) {
                                ZoneRoute::JackCenterLfe { is_sub }
                            } else {
                                ZoneRoute::Virtual
                            }
                        }
                        "rear-lr" if ch_n >= 6 && claim_mask(&mut claimed_hw_mask, 0b11 << 4) => {
                            ZoneRoute::Jack { start_ch: 4 }
                        }
                        "side-lr" if ch_n >= 8 && claim_mask(&mut claimed_hw_mask, 0b11 << 6) => {
                            ZoneRoute::Jack { start_ch: 6 }
                        }
                        s if s.starts_with("aux-") => {
                            let n = s[4..].parse::<usize>().ok();
                            match n
                                .and_then(|n| n.checked_mul(2).and_then(|v| v.checked_add(6)))
                            {
                                Some(start_ch)
                                    if start_ch + 1 < ch_n
                                        && claim_mask(&mut claimed_hw_mask, 0b11u32 << start_ch) =>
                                {
                                    ZoneRoute::Jack { start_ch }
                                }
                                _ => ZoneRoute::Virtual,
                            }
                        }
                        s if discrete_channel_slot(s).is_some() => {
                            if let Some((ch, feed)) = discrete_channel_slot(s) {
                                if ch < ch_n && claim_mask(&mut claimed_hw_mask, 1u32 << ch) {
                                    if ch == 0 && self.primary_rail_idx.is_none() {
                                        self.primary_rail_idx = Some(i);
                                    }
                                    ZoneRoute::MonoChannel { ch, feed }
                                } else {
                                    ZoneRoute::Virtual
                                }
                            } else {
                                ZoneRoute::Virtual
                            }
                        }
                        s if channel_pair_start(s).is_some() => {
                            let start_ch = channel_pair_start(s).unwrap_or(usize::MAX);
                            if start_ch + 1 < ch_n
                                && claim_mask(&mut claimed_hw_mask, 0b11u32 << start_ch)
                            {
                                ZoneRoute::Jack { start_ch }
                            } else {
                                ZoneRoute::Virtual
                            }
                        }
                        _ => ZoneRoute::Virtual,
                    }
                } else {
                    ZoneRoute::Virtual
                }
            } else if let Some(sink) = zone_sink(zone) {
                if active_sink == Some(sink) {
                    // The primary Main PA rail defaults to the first stereo
                    // pair. Other zones need a verified jack ID for discrete
                    // channel routing; role names never imply connector maps.
                    let need_bits = if ch_n == 1 { 0b01 } else { 0b11 };
                    if i == main_zone_idx && ch_n >= 1 && claim_mask(&mut claimed_hw_mask, need_bits) {
                        self.primary_rail_idx = Some(i);
                        ZoneRoute::PrimaryStereo
                    } else {
                        ZoneRoute::Virtual
                    }
                } else if sink == "default" || ctx.endpoint_labels.contains_key(sink) {
                    let label = ctx
                        .endpoint_labels
                        .get(sink)
                        .map(|s| s.as_str())
                        .unwrap_or("");
                    // Keep muted aux zones routed to their sink so the rail's 15 ms
                    // click-free mute feeds clean digital silence, keeping aux DAC clocks
                    // locked with ZERO underruns and ZERO aux-index shifting on mute/unmute!
                    if is_virtual_cable_label(label) {
                        ZoneRoute::Virtual
                    } else {
                        let aux_idx = if self.aux_endpoints
                            [..self.aux_endpoint_count]
                            .iter()
                            .position(|e| e == sink)
                            .is_some()
                        {
                            // One stereo zone per physical endpoint. Multiple
                            // rails must not be concatenated into an invalid
                            // oversized WASAPI block or silently sum post-limiter.
                            self.routes.push(ZoneRoute::Virtual);
                            continue;
                        } else if self.aux_endpoint_count < self.aux_endpoints.len() {
                            let idx = self.aux_endpoint_count;
                            self.aux_endpoints[idx].clear();
                            self.aux_endpoints[idx].push_str(sink);
                            self.aux_endpoint_count += 1;
                            idx
                        } else {
                            self.aux_endpoints.len().saturating_sub(1)
                        };
                        ZoneRoute::Aux { aux_idx }
                    }
                } else {
                    ZoneRoute::Virtual
                }
            } else if i == main_zone_idx && ch_n >= 1 {
                // The Main PA follows the selected endpoint or OS default.
                // On multichannel endpoints it still occupies channels 0/1;
                // no additional connector pair is inferred for other zones.
                self.primary_rail_idx = Some(i);
                ZoneRoute::PrimaryStereo
            } else {
                ZoneRoute::Virtual
            };
            self.routes.push(route);
        }
    }

    /// Fault-latched, panic-fenced wrapper around `process_period` (`N-1`).
    /// Returns `true` if audio executed cleanly, `false` if a fault occurred or is latched.
    pub fn process_period_guarded(
        &mut self,
        frames: usize,
        inputs: &[Vec<(f32, f32)>],
        silence: &[(f32, f32)],
        filled: &[bool; super::control::MAX_STRIPS],
        out: &mut GraphOutputs,
    ) -> bool {
        if self.control.fault_latched.load(Ordering::Acquire) {
            let used = frames * out.primary_channels.max(1);
            if used <= out.primary.len() {
                out.primary[..used].fill(0.0);
            } else {
                out.primary.fill(0.0);
            }
            for a in out.aux.iter_mut() {
                a.clear();
            }
            out.stream.clear();
            out.cue.clear();
            return false;
        }
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            #[cfg(test)]
            if self.control.inject_fault_once.swap(false, Ordering::AcqRel) {
                panic!("injected EngineGraph::process_period fault");
            }
            self.process_period(frames, inputs, silence, filled, out);
        }))
        .is_ok();
        if !ok {
            let used = frames * out.primary_channels.max(1);
            if used <= out.primary.len() {
                out.primary[..used].fill(0.0);
            } else {
                out.primary.fill(0.0);
            }
            for a in out.aux.iter_mut() {
                a.clear();
            }
            out.stream.clear();
            out.cue.clear();
            self.reset_dsp_state();
            self.control.fault_latched.store(true, Ordering::Release);
            self.control
                .diagnostics
                .panic_recoveries
                .fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    /// Process one render period in <=128-frame chunks (zero alloc, zero locks).
    pub fn process_period(
        &mut self,
        frames: usize,
        inputs: &[Vec<(f32, f32)>],
        silence: &[(f32, f32)],
        filled: &[bool; super::control::MAX_STRIPS],
        out: &mut GraphOutputs,
    ) {
        let cfg = self.control.load_config();
        let adaptive = self.control.adaptive.snapshot();
        let fs = nominal_fs().max(8000.0);
        let mut offset = 0;
        while offset < frames {
            let n = CHUNK.min(frames - offset);
            let dt = n as f32 / fs;
            self.process_chunk(n, offset, dt, fs as f64, inputs, silence, filled, &cfg, &adaptive, out);
            offset += n;
        }
    }

    /// Automatic input alignment (ADC/PDC) refresh — runs once per processing
    /// chunk before the strip loop. Reads each BOUND strip's live published
    /// input latency (ring occupancy + device estimate incl. resampler group
    /// delay), EMA-smooths it (~1.5 s time constant — long enough to ride out
    /// ring-occupancy jitter and glitch-guard cushion steps, short enough to
    /// follow genuine device swaps), anchors on the slowest bound input, and
    /// derives every faster strip's compensation delay with a 0.25 ms hysteresis
    /// deadband. Zero alloc, zero locks; single input or uniform-latency inputs
    /// produce exactly 0 ms (no behavior change out of the box).
    fn update_input_alignment(
        &mut self,
        _n: usize,
        dt: f32,
        cfg: &EngineConfig,
    ) {
        if !cfg.dsp.align.auto_input_align {
            if self.align_anchor_ms != 0.0 || self.align_delay_ms.iter().any(|&d| d != 0.0) {
                self.align_anchor_ms = 0.0;
                self.align_delay_ms = [0.0; super::control::MAX_STRIPS];
                for a in self.control.meters.strips.align_ms.iter() {
                    a.store(0, Ordering::Relaxed);
                }
                self.control
                    .meters
                    .align_anchor_ms
                    .store(0, Ordering::Relaxed);
            }
            return;
        }
        let alpha = (dt / 1.5).clamp(0.0, 1.0);
        let desktop_bridge = cfg.source_mode == "desktop-audio";
        let mut anchor = 0.0_f32;
        for i in 0..super::control::MAX_STRIPS {
            let raw = cfg
                .channels
                .get(i)
                .and_then(|c| c.hardware_input_id.as_deref())
                .unwrap_or("");
            // Mirror the render pump's binding logic (incl. the desktop-audio
            // bridge on strip 0) so the anchor covers exactly the strips that
            // receive live input audio.
            let bound = !raw.trim().is_empty() || (desktop_bridge && i == 0);
            if !bound {
                self.align_ema_ms[i] = 0.0;
                continue;
            }
            let live = f32::from_bits(
                self.control.meters.strips.latency_ms[i].load(Ordering::Relaxed),
            );
            let live = if live.is_finite() && live > 0.0 { live.min(500.0) } else { 0.0 };
            let ema = &mut self.align_ema_ms[i];
            *ema += (live - *ema) * alpha;
            anchor = anchor.max(*ema);
        }
        self.align_anchor_ms = anchor;
        for i in 0..super::control::MAX_STRIPS {
            let target = (anchor - self.align_ema_ms[i]).clamp(0.0, 250.0);
            let cur = self.align_delay_ms[i];
            if (target - cur).abs() > 0.25 {
                self.align_delay_ms[i] = target;
            }
            self.control.meters.strips.align_ms[i].store(
                f32::to_bits(self.align_delay_ms[i]),
                Ordering::Relaxed,
            );
        }
        self.control
            .meters
            .align_anchor_ms
            .store(f32::to_bits(anchor), Ordering::Relaxed);
    }

    #[allow(clippy::too_many_arguments)]
    fn process_chunk(
        &mut self,
        n: usize,
        offset: usize,
        dt: f32,
        fs: f64,
        inputs: &[Vec<(f32, f32)>],
        silence: &[(f32, f32)],
        filled: &[bool; super::control::MAX_STRIPS],
        cfg: &EngineConfig,
        adaptive: &AdaptiveTargets,
        out: &mut GraphOutputs,
    ) {
        // 1. Strips -> Main Stereo Bus + Strip Taps + Pre-Fader PFL/Cue Bus
        self.bus.clear();
        self.bus.resize(n, (0.0, 0.0));
        self.cue_scratch.clear();
        self.cue_scratch.resize(n, (0.0, 0.0));
        let pink_mode = cfg.source_mode == "pink-noise";
        let need_taps = self.any_matrix_rail || self.any_mix_bus_active;
        // Automatic input alignment (ADC / PDC): refresh the per-strip EMA of the
        // live published input latency (ring occupancy + device estimate, incl.
        // resampler group delay), anchor on the slowest bound input, and derive
        // each faster strip's compensation delay. Applied ADDITIVE with the manual
        // `inputDelayMs` knob, clamped to the 250 ms delay-line ceiling. Disabled
        // strips / no misalignment => exactly 0 ms (no behavior change).
        self.update_input_alignment(n, dt, cfg);
        let auto_align_on = cfg.dsp.align.auto_input_align;
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if !strip.is_active() {
                continue;
            }
            // Per-strip input latency alignment (delay fast sources to match the slowest
            // feed so every input lands on the same timeline — `inputDelayMs` knob +
            // automatic ADC compensation when `dsp.align.autoInputAlign` is on).
            let (manual_ms, auto_ms) = if pink_mode && i == 0 {
                (0.0, 0.0)
            } else {
                (
                    cfg.channels
                        .get(i)
                        .map(|c| c.input_delay_ms.clamp(0.0, 250.0))
                        .unwrap_or(0.0),
                    if auto_align_on {
                        self.align_delay_ms[i].clamp(0.0, 250.0)
                    } else {
                        0.0
                    },
                )
            };
            let delay_ms = (manual_ms + auto_ms as f64).clamp(0.0, 250.0);
            let base_input: &[(f32, f32)] = if pink_mode && i == 0 {
                self.rail_scratch.clear();
                for _ in 0..n {
                    let v = self.pink.next_sample();
                    self.rail_scratch.push((v, v));
                }
                &self.rail_scratch
            } else if filled.get(i).copied().unwrap_or(false) {
                match inputs.get(i) {
                    Some(inp) if inp.len() >= offset + n => &inp[offset..offset + n],
                    _ => &silence[..n.min(silence.len())],
                }
            } else {
                &silence[..n.min(silence.len())]
            };
            let input: &[(f32, f32)] = if delay_ms > 0.01 {
                let dl = &mut self.strip_input_delays[i];
                dl.set_delay_sec((delay_ms / 1000.0) as f32, 0.025);
                self.strip_delay_scratch.clear();
                self.strip_delay_scratch.extend_from_slice(base_input);
                dl.process_block(&mut self.strip_delay_scratch);
                &self.strip_delay_scratch
            } else {
                base_input
            };
            if input.is_empty() {
                continue;
            }
            let tap_opt = if need_taps {
                self.strip_outs.get_mut(i)
            } else {
                None
            };
            let cue_opt = if self.any_pfl_active {
                Some(&mut self.cue_scratch[..])
            } else {
                None
            };
            strip.process_into_bus_with_taps(input, &mut self.bus, tap_opt, cue_opt, dt);
        }

        // 1a. Mix Buses / Subgroups / Aux Buses (`HKM-002` / `F-1`)
        for bi in 0..super::control::MAX_BUSES {
            let (bus_nodes_left, _) = self.mix_buses.split_at_mut(bi + 1);
            let bus_node = &mut bus_nodes_left[bi];
            let out_buf = &mut self.bus_outs[bi];
            bus_node.process(
                &self.strip_outs,
                self.strip_count,
                n,
                out_buf,
                &mut self.cue_scratch,
                dt,
                fs,
            );
            if bus_node.assign_main && bus_node.any_send_nonzero {
                for (dst, &(bl, br)) in self.bus.iter_mut().zip(out_buf.iter()) {
                    dst.0 += bl;
                    dst.1 += br;
                }
            }
        }

        // 1b. Broadcast Alignment Test Tone Oscillator (phase-continuous, smoothed)
        let tone_target = if cfg.monitor.test_tone_enabled {
            db_to_gain_f32(cfg.monitor.test_tone_db.clamp(-48.0, -3.0) as f32)
        } else {
            0.0
        };
        self.tone_gain.set_target(tone_target);
        if tone_target > 0.0 || !self.tone_gain.is_settled() {
            let a_tone = self.tone_gain.sample_alpha(fs);
            let hz = if cfg.monitor.test_tone_hz.is_finite() {
                cfg.monitor.test_tone_hz.clamp(20.0, 20_000.0)
            } else {
                1000.0
            };
            let dphi = std::f64::consts::TAU * hz / fs;
            for dst in self.bus.iter_mut() {
                let g = self.tone_gain.next_sample(a_tone) as f32;
                let s = (self.tone_phase.sin() as f32) * g;
                dst.0 += s;
                dst.1 += s;
                self.tone_phase += dphi;
                if self.tone_phase >= std::f64::consts::TAU {
                    self.tone_phase -= std::f64::consts::TAU;
                }
            }
        }

        // 2. Master DSP Chain — SINGLE-LIMIT GUARANTEE (`M-1`, pumping fix):
        //    Whenever ANY physical rail exists, the master limiter ALWAYS defers to the
        //    per-rail true-peak limiters (every rail limiter instance — enabled or not —
        //    also applies the non-defeatable memoryless DAC safety ceiling, so an
        //    un-limited rail can never clip the DAC). The old all-or-nothing rule silently
        //    re-engaged the master limiter whenever ONE zone had its limiter off, stacking
        //    two identical 80 ms limiters in series = audible double-duck pumping.
        let dsp_bypassed = self.master.is_bypassed();
        let mut any_physical_rail = false;
        for rail_idx in 0..self.active_rail_count {
            let route = self
                .routes
                .get(rail_idx)
                .unwrap_or(&ZoneRoute::Virtual);
            if !matches!(route, ZoneRoute::Virtual) {
                any_physical_rail = true;
                break;
            }
        }
        let defer_limiter_to_zone = any_physical_rail;

        self.master_out.clear();
        self.master_out.resize(n, (0.0, 0.0));
        self.master.pre_meter_feed(&self.bus);
        self.master.process(
            &self.bus,
            &mut self.master_out,
            dt,
            adaptive,
            defer_limiter_to_zone,
        );

        // Push Pre/Post waveform taps to lock-free analysis rings & active studio recorder
        if out.record_tap_enabled {
            out.pre_tap.extend_from_slice(&self.bus);
            out.post_tap.extend_from_slice(&self.master_out);
        }
        if let Some(prod) = self.pre_prod.as_mut() {
            for s in self.bus.iter() {
                if prod.push(*s).is_err() {
                    break;
                }
            }
        }
        if let Some(prod) = self.post_prod.as_mut() {
            for s in self.master_out.iter() {
                if prod.push(*s).is_err() {
                    break;
                }
            }
        }

        // 3. Per-sample smoothed Monitor Gain + 3.0 ms hard-ramp Emergency Mute Gate (`HKM-005`)
        // Reaches < -60 dB in <= 3.0 ms (0.003 s linear ramp), independent of normal volume smoothing!
        let emrg_step = 1.0 / (0.003 * fs).max(1.0);
        let emrg_target = if cfg.monitor.emergency_mute { 0.0 } else { 1.0 };
        self.emrg_buf.clear();
        for _ in 0..n {
            if cfg.monitor.emergency_mute {
                self.emergency_gate = (self.emergency_gate - emrg_step).max(0.0);
            } else {
                self.emergency_gate = (self.emergency_gate + emrg_step).min(emrg_target);
            }
            self.emrg_buf.push(self.emergency_gate as f32);
        }

        // In Wire Bypass mode, clamp monitor gain to <= 1.0 (unity) so bypass never clips!
        let mon_target = if cfg.monitor.audible && !self.self_loopback_blocked {
            let raw_g = db_to_gain_f32(cfg.monitor.level_db.clamp(-48.0, 6.0) as f32)
                * if cfg.monitor.talkback_active { 0.2 } else { 1.0 };
            if dsp_bypassed { raw_g.min(1.0) } else { raw_g }
        } else {
            0.0
        };
        self.monitor_gain.set_target(mon_target);
        let mon_start = self.monitor_gain.value();
        let a_mon = self.monitor_gain.sample_alpha(fs);
        self.monitor_feed.clear();
        for (i, &(ml, mr)) in self.master_out.iter().enumerate() {
            let mg = (self.monitor_gain.next_sample(a_mon) as f32) * self.emrg_buf[i];
            self.monitor_feed.push((ml * mg, mr * mg));
        }
        let mon_end = self.monitor_gain.value();

        // 4. Zone Output Rails (process ONLY physically routed rails; O(1) silence meter for virtual!)
        let monitor_silent = block_peak_abs(&self.monitor_feed) < SILENCE_THRESH;
        let mut wrote_primary = false;
        for rail_idx in 0..self.active_rail_count {
            let route = self
                .routes
                .get(rail_idx)
                .cloned()
                .unwrap_or(ZoneRoute::Virtual);
            if matches!(route, ZoneRoute::Virtual) {
                // Virtual zones do not drive hardware — keep meter alive without wasting FIR CPU!
                if monitor_silent {
                    self.rails[rail_idx].meter.feed_silence(n);
                } else {
                    self.rails[rail_idx].meter.feed(&self.monitor_feed);
                }
                continue;
            }

            if self.rails[rail_idx].is_matrix_enabled() {
                // Independent N x M Matrix sub-mix from individual input strips & Mix Buses,
                // honoring per-sample smoothed Control Room Mute / Dim / Monitor Level & Emergency Mute!
                self.rails[rail_idx].mix_matrix_inputs(
                    &self.strip_outs,
                    self.strip_count,
                    &self.bus_outs,
                    n,
                    &mut self.rail_scratch,
                    fs,
                );
                let inv_denom = if n > 1 { 1.0 / (n - 1) as f32 } else { 1.0 };
                for (i, s) in self.rail_scratch.iter_mut().enumerate() {
                    let t = if n > 1 { i as f32 * inv_denom } else { 1.0 };
                    let mg = (mon_start + (mon_end - mon_start) * t) * self.emrg_buf[i];
                    s.0 *= mg;
                    s.1 *= mg;
                }
            } else if let Some(b_idx) = self.rails[rail_idx].bus_source() {
                self.rail_scratch.clear();
                if let Some(bus_buf) = self.bus_outs.get(b_idx as usize) {
                    let allow = if !self.self_loopback_blocked { 1.0_f32 } else { 0.0_f32 };
                    for (i, &(bl, br)) in bus_buf.iter().take(n).enumerate() {
                        let eg = self.emrg_buf[i] * allow;
                        self.rail_scratch.push((bl * eg, br * eg));
                    }
                }
                if self.rail_scratch.len() < n {
                    self.rail_scratch.resize(n, (0.0, 0.0));
                }
            } else {
                self.rail_scratch.clear();
                self.rail_scratch.extend_from_slice(&self.monitor_feed);
            }
            self.rails[rail_idx].process(&mut self.rail_scratch, dt, dsp_bypassed);

            match route {
                ZoneRoute::PrimaryStereo => {
                    wrote_primary = true;
                    let ch = out.primary_channels.max(1);
                    if ch == 1 {
                        // Mono hardware endpoint (e.g. Bluetooth Hands-Free / speakerphone):
                        // sum L+R cleanly instead of overwriting adjacent frames!
                        for (i, s) in self.rail_scratch.iter().enumerate() {
                            let idx = offset + i;
                            if idx < out.primary.len() {
                                out.primary[idx] = 0.5 * (s.0 + s.1);
                            }
                        }
                    } else {
                        for (i, s) in self.rail_scratch.iter().enumerate() {
                            let base = (offset + i) * ch;
                            if base + 1 < out.primary.len() {
                                out.primary[base] = s.0;
                                out.primary[base + 1] = s.1;
                            }
                        }
                    }
                }
                ZoneRoute::Jack { start_ch } => {
                    let ch = out.primary_channels.max(1);
                    if start_ch + 1 >= ch {
                        continue;
                    }
                    wrote_primary = true;
                    for (i, s) in self.rail_scratch.iter().enumerate() {
                        let base = (offset + i) * ch;
                        if base + start_ch + 1 < out.primary.len() {
                            out.primary[base + start_ch] = s.0;
                            out.primary[base + start_ch + 1] = s.1;
                        }
                    }
                }
                ZoneRoute::MonoChannel { ch: hw_ch, feed } => {
                    let ch_n = out.primary_channels.max(1);
                    if hw_ch >= ch_n {
                        continue;
                    }
                    wrote_primary = true;
                    for (i, s) in self.rail_scratch.iter().enumerate() {
                        let base = (offset + i) * ch_n;
                        if base + hw_ch < out.primary.len() {
                            out.primary[base + hw_ch] = match feed {
                                MonoFeed::Left => s.0,
                                MonoFeed::Right => s.1,
                                MonoFeed::Sum => 0.5 * (s.0 + s.1),
                            };
                        }
                    }
                }
                ZoneRoute::JackCenterLfe { is_sub } => {
                    let ch = out.primary_channels;
                    if ch < 4 {
                        continue;
                    }
                    wrote_primary = true;
                    for (i, s) in self.rail_scratch.iter().enumerate() {
                        let base = (offset + i) * ch;
                        if base + 3 < out.primary.len() {
                            // Equal-amplitude L+R mono sum before LPF/HPF so hard-panned right
                            // content reaches Center & LFE jacks accurately (M-2).
                            let mono = 0.5 * (s.0 + s.1);
                            let mut l = mono;
                            let mut r = mono;
                            if is_sub {
                                self.fc_lpf.process(&mut l, &mut r);
                                out.primary[base + 3] = l;
                            } else {
                                self.fc_hpf.process(&mut l, &mut r);
                                out.primary[base + 2] = l;
                            }
                        }
                    }
                }
                ZoneRoute::Aux { aux_idx } => {
                    if let Some(buf) = out.aux.get_mut(aux_idx) {
                        buf.extend_from_slice(&self.rail_scratch);
                    }
                }
                ZoneRoute::Virtual => {}
            }
        }

        // Fallback if no zone was configured yet: feed monitor_feed directly to primary output
        if !wrote_primary && cfg.zones.is_empty() {
            let ch = out.primary_channels.max(1);
            if ch == 1 {
                for (i, s) in self.monitor_feed.iter().enumerate() {
                    let idx = offset + i;
                    if idx < out.primary.len() {
                        out.primary[idx] = 0.5 * (s.0 + s.1);
                    }
                }
            } else {
                for (i, s) in self.monitor_feed.iter().enumerate() {
                    let base = (offset + i) * ch;
                    if base + 1 < out.primary.len() {
                        out.primary[base] = s.0;
                        out.primary[base + 1] = s.1;
                    }
                }
            }
        }

        // 5. Per-sample smoothed Stream/OBS Bus + Dedicated Broadcast True-Peak Limiter (M-1)
        // Independent of PA monitor level/mute (MUTE SAFE for OBS!) unless emergency_mute is engaged.
        let stream_on = cfg.monitor.stream_enabled && !cfg.monitor.emergency_mute;
        let stream_target = if cfg.monitor.stream_enabled {
            db_to_gain_f32(cfg.monitor.stream_gain_db.clamp(-36.0, 12.0) as f32)
        } else {
            0.0
        };
        self.stream_gain.set_target(stream_target);
        let a_str = self.stream_gain.sample_alpha(fs);
        let s_start = out.stream.len();
        for (i, &(ml, mr)) in self.master_out.iter().enumerate() {
            let sg = (self.stream_gain.next_sample(a_str) as f32) * self.emrg_buf[i];
            out.stream.push((ml * sg, mr * sg));
        }
        let stream_slice = &mut out.stream[s_start..];
        if !stream_on && self.stream_gain.is_settled() && block_peak_abs(stream_slice) < SILENCE_THRESH {
            self.stream_limiter.warm_bypass_block(stream_slice);
            self.stream_meter.feed_silence(n);
            self.stream_rider.idle_block(n);
        } else {
            // Broadcast Loudness Ride: slow constant-LUFS AGC AHEAD of the broadcast
            // limiter (studio order: loudness rider -> true-peak limiter -> encoder).
            // The rider internally bypasses to a pure wire when disabled & settled.
            self.stream_rider.process_block(stream_slice);
            self.stream_limiter.process_block(stream_slice);
            self.stream_meter.feed(stream_slice);
            // Closed-loop loudness measurement of the true broadcast output
            // (post-rider + post-limiter) drives the next gain decisions.
            self.stream_rider.measure_block(stream_slice);
        }

        // 5b. Dedicated Pre-Fader PFL / Cue Monitor Bus (`HKM-001`, 100% isolated from PA!)
        let cue_target = if self.any_pfl_active {
            db_to_gain_f32(cfg.monitor.cue_gain_db.clamp(-48.0, 12.0) as f32)
        } else {
            0.0
        };
        self.cue_gain.set_target(cue_target);
        let c_start = out.cue.len();
        if !self.any_pfl_active && self.cue_gain.is_settled() {
            out.cue.resize(c_start + n, (0.0, 0.0));
            self.cue_meter.feed_silence(n);
        } else {
            let a_cue = self.cue_gain.sample_alpha(fs);
            for &(cl, cr) in self.cue_scratch.iter().take(n) {
                let cg = self.cue_gain.next_sample(a_cue) as f32;
                let sl = (cl * cg).clamp(-0.992, 0.992);
                let sr = (cr * cg).clamp(-0.992, 0.992);
                out.cue.push((sl, sr));
            }
            self.cue_meter.feed(&out.cue[c_start..]);
        }

        // 6. Publish lock-free atomic meters
        let m = &self.control.meters;
        m.pre_rms_db
            .store(self.master.pre_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.pre_peak_db
            .store(self.master.pre_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.post_rms_db
            .store(self.master.post_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.post_peak_db
            .store(self.master.post_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.post_l_rms_db
            .store(self.master.post_l_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.post_l_peak_db
            .store(self.master.post_l_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.post_r_rms_db
            .store(self.master.post_r_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.post_r_peak_db
            .store(self.master.post_r_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.master_gr_db
            .store(self.master.comp_reduction_db().to_bits(), Ordering::Relaxed);
        m.stream_rms_db
            .store(self.stream_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.stream_peak_db
            .store(self.stream_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.stream_gr_db
            .store(self.stream_limiter.reduction_db().to_bits(), Ordering::Relaxed);
        m.stream_lufs_m
            .store(self.stream_rider.momentary_lufs().to_bits(), Ordering::Relaxed);
        m.stream_lufs_s
            .store(self.stream_rider.short_term_lufs().to_bits(), Ordering::Relaxed);
        m.stream_lufs_i
            .store(self.stream_rider.integrated_lufs().to_bits(), Ordering::Relaxed);
        m.stream_rider_db
            .store(self.stream_rider.gain_db().to_bits(), Ordering::Relaxed);
        m.cue_rms_db
            .store(self.cue_meter.read_rms_db().to_bits(), Ordering::Relaxed);
        m.cue_peak_db
            .store(self.cue_meter.read_peak_db().to_bits(), Ordering::Relaxed);
        m.cue_active.store(self.any_pfl_active, Ordering::Relaxed);
        for (bi, bus_node) in self.mix_buses.iter().enumerate() {
            m.buses.rms_db[bi].store(bus_node.meter.read_rms_db().to_bits(), Ordering::Relaxed);
            m.buses.peak_db[bi].store(bus_node.meter.read_peak_db().to_bits(), Ordering::Relaxed);
            m.buses.comp_gr_db[bi].store(bus_node.comp_gr.to_bits(), Ordering::Relaxed);
            m.buses.active[bi].store(bus_node.active, Ordering::Relaxed);
        }
        let lim_gr = if defer_limiter_to_zone {
            self.primary_rail_idx
                .and_then(|idx| self.rails.get(idx))
                .map(|r| r.telemetry().limiter_reduction_db)
                .unwrap_or(0.0)
        } else {
            self.master.limiter_reduction_db()
        };
        m.limiter_gr_db.store(lim_gr.to_bits(), Ordering::Relaxed);

        for (i, strip) in self.strips.iter().enumerate().take(self.strip_count) {
            m.strips.rms_db[i].store(strip.meter.read_rms_db().to_bits(), Ordering::Relaxed);
            m.strips.peak_db[i].store(strip.meter.read_peak_db().to_bits(), Ordering::Relaxed);
            m.strips.comp_gr_db[i].store(strip.comp_gr_db().to_bits(), Ordering::Relaxed);
            m.strips.active[i].store(strip.is_active(), Ordering::Relaxed);
        }
        for (i, rail) in self
            .rails
            .iter()
            .enumerate()
            .take(self.active_rail_count.min(super::control::MAX_RAILS))
        {
            let t = rail.telemetry();
            m.rails.rms_db[i].store(t.rms_db.to_bits(), Ordering::Relaxed);
            m.rails.peak_db[i].store(t.peak_db.to_bits(), Ordering::Relaxed);
            m.rails.limiter_db[i].store(t.limiter_reduction_db.to_bits(), Ordering::Relaxed);
            m.rails.clipping[i].store(t.clipping, Ordering::Relaxed);
        }
    }

    pub fn aux_endpoint_count(&self) -> usize {
        self.aux_endpoint_count
    }

    pub fn aux_endpoints(&self) -> &[String] {
        &self.aux_endpoints[..self.aux_endpoint_count]
    }
}

// ---------------------------------------------------------------------------
// Graph Validator & Latency Budget Calculator (Control-Plane Verification)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphLatencyBudget {
    pub sample_rate: u32,
    pub master_limiter_samples: u32,
    pub rail_limiter_samples: u32,
    pub master_delay_samples: u32,
    pub max_zone_delay_samples: u32,
    pub total_algorithmic_samples: u32,
    pub total_algorithmic_ms: f32,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphValidationReport {
    pub valid: bool,
    pub active_strips: usize,
    pub active_zones: usize,
    pub self_loopback_detected: bool,
    pub latency_budget: GraphLatencyBudget,
    pub diagnostics: Vec<GraphDiagnostic>,
}

pub struct GraphValidator;

impl GraphValidator {
    /// Validate an `EngineConfig` + `RoutingCtx` before deployment (or offline).
    /// Catches feedback cycles (self-loopback), capacity overflows, non-finite /
    /// out-of-range parameters, and computes the exact per-stage algorithmic latency.
    pub fn validate(cfg: &EngineConfig, ctx: &RoutingCtx, sample_rate: u32) -> GraphValidationReport {
        let fs = sample_rate.max(8_000);
        let mut diagnostics = Vec::new();
        let mut valid = true;

        if cfg.schema_version == 0 {
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Warning,
                code: "schema-unversioned",
                message: "EngineConfig schemaVersion=0; treated as v1.".into(),
            });
        }

        if cfg.channels.len() > super::control::MAX_STRIPS {
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Warning,
                code: "strip-capacity-exceeded",
                message: format!(
                    "Configured {} input strips exceeds MAX_STRIPS ({}); excess channels will be ignored.",
                    cfg.channels.len(),
                    super::control::MAX_STRIPS
                ),
            });
        }
        if cfg.zones.len() > super::control::MAX_RAILS {
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Warning,
                code: "rail-capacity-exceeded",
                message: format!(
                    "Configured {} speaker zones exceeds MAX_RAILS ({}); excess zones will be ignored.",
                    cfg.zones.len(),
                    super::control::MAX_RAILS
                ),
            });
        }

        // Cycle / self-loopback detection
        let primary = ctx.primary_endpoint.as_deref();
        let self_loopback_detected = primary.is_some()
            && cfg
                .channels
                .iter()
                .any(|c| c.hardware_input_id.as_deref() == primary);
        if self_loopback_detected {
            valid = false;
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "cycle-self-loopback",
                message: "Capture channel is bound directly to the primary render endpoint (acoustic/digital feedback loop).".into(),
            });
        }

        // Parameter finiteness & safety bounds checks
        for (idx, ch) in cfg.channels.iter().enumerate() {
            if !ch.gain_db.is_finite()
                || !ch.fader_db.is_finite()
                || !ch.hpf_hz.is_finite()
                || !ch.pan.is_finite()
            {
                valid = false;
                diagnostics.push(GraphDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    code: "non-finite-strip-param",
                    message: format!("Strip #{} ('{}') contains NaN/Inf parameter.", idx + 1, ch.id),
                });
            }
        }
        for (idx, band) in cfg.dsp.eq_bands.iter().enumerate() {
            if !band.frequency.is_finite()
                || !band.gain_db.is_finite()
                || !band.q.is_finite()
                || band.frequency < 10.0
                || band.frequency > (fs as f64 * 0.49)
            {
                diagnostics.push(GraphDiagnostic {
                    severity: DiagnosticSeverity::Warning,
                    code: "eq-band-out-of-range",
                    message: format!(
                        "Master EQ band #{} frequency/gain/Q ({:.1} Hz, {:.1} dB, Q={:.2}) will be clamped.",
                        idx + 1,
                        band.frequency,
                        band.gain_db,
                        band.q
                    ),
                });
            }
        }
        if !cfg.dsp.bypassed && cfg.dsp.stereo_width.is_finite() && cfg.dsp.stereo_width < 0.05 {
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Info,
                code: "mono-sum-active",
                message: "Master stereo width is collapsed to MONO (< 0.05).".into(),
            });
        }
        if cfg.dsp.limiter.enabled && cfg.dsp.limiter.ceiling_db > -0.1 {
            diagnostics.push(GraphDiagnostic {
                severity: DiagnosticSeverity::Warning,
                code: "hot-limiter-ceiling",
                message: format!(
                    "Master limiter ceiling {:.2} dBFS exceeds -0.2 dBTP broadcast headroom; clamped to -0.2 dBFS.",
                    cfg.dsp.limiter.ceiling_db
                ),
            });
        }

        // Duplicate physical hardware-channel collision detection on the primary endpoint (`M-2` residual)
        let mut seen_hw_mask: u32 = 0;
        let primary_slots = ctx.primary_channels.max(2);
        for (zi, zone) in cfg.zones.iter().take(super::control::MAX_RAILS).enumerate() {
            if let Some(jack) = zone.output_jack_id.as_deref() {
                if cfg.verified_output_jack_ids.iter().any(|id| id == jack)
                    && jack_belongs_to(jack, primary)
                {
                    let slot = jack_slot_name(jack);
                    let mask_bits: u32 = match slot {
                        "front-lr" => 0b11,
                        "center-lfe" => if zone.role == "sub" { 1 << 3 } else { 1 << 2 },
                        "rear-lr" => 0b11 << 4,
                        "side-lr" => 0b11 << 6,
                        s if s.starts_with("aux-") => s[4..]
                            .parse::<usize>()
                            .ok()
                            .and_then(|n| n.checked_mul(2).and_then(|v| v.checked_add(6)))
                            .filter(|&sc| sc + 1 < primary_slots)
                            .map(|sc| 0b11u32 << sc)
                            .unwrap_or(0),
                        s if discrete_channel_slot(s).is_some() => discrete_channel_slot(s)
                            .filter(|&(ch, _)| ch < primary_slots)
                            .map(|(ch, _)| 1u32 << ch)
                            .unwrap_or(0),
                        s if channel_pair_start(s).is_some() => channel_pair_start(s)
                            .filter(|&sc| sc + 1 < primary_slots)
                            .map(|sc| 0b11u32 << sc)
                            .unwrap_or(0),
                        _ => 0,
                    };
                    if mask_bits != 0 {
                        if (seen_hw_mask & mask_bits) != 0 {
                            diagnostics.push(GraphDiagnostic {
                                severity: DiagnosticSeverity::Warning,
                                code: "duplicate-hw-channel",
                                message: format!(
                                    "Zone #{} ('{}', jack '{}') collides with an earlier hardware channel assignment; extra route isolated to Virtual.",
                                    zi + 1,
                                    zone.name,
                                    slot
                                ),
                            });
                        } else {
                            seen_hw_mask |= mask_bits;
                        }
                    }
                }
            }
            if let Some(prof) = zone.protection.as_ref().filter(|p| p.enabled && !p.commissioning_override) {
                let amp_lim_off = zone.amp.as_ref().map(|a| !a.limiter_enabled).unwrap_or(false);
                if prof.limiter_mandatory && amp_lim_off {
                    diagnostics.push(GraphDiagnostic {
                        severity: DiagnosticSeverity::Info,
                        code: "protection-profile-enforced",
                        message: format!(
                            "Zone '{}' ProtectionProfile ('{}') overrode disabled limiter -> forced ON.",
                            zone.name, prof.driver_class
                        ),
                    });
                }
            }
        }

        // Exact algorithmic latency budget:
        // - PA rail limiters ALWAYS run the 5 ms lookahead mastering curve (punch-
        //   preserving; rail feeds only — 5 ms is inaudible on a PA feed).
        // - The master limiter is deferred to rails whenever zone rails exist, so
        //   it only runs (and only pays its own lookahead) in no-rail setups,
        //   governed by `cfg.dsp.limiter.zero_latency`.
        let lookahead_samples = ((0.005 * fs as f64).round() as u32).clamp(32, 1023);
        let rail_lim = if cfg.dsp.bypassed || cfg.zones.is_empty() {
            0
        } else {
            lookahead_samples
        };
        let master_lim = if cfg.dsp.bypassed
            || cfg.dsp.limiter.zero_latency
            || !cfg.zones.is_empty()
        {
            0
        } else {
            lookahead_samples
        };
        let master_delay_samples = if cfg.dsp.bypassed {
            0
        } else {
            ((cfg.dsp.master_delay_ms.clamp(0.0, 500.0) * 0.001) * fs as f64).round() as u32
        };
        let max_zone_delay_samples = if cfg.dsp.bypassed {
            0
        } else {
            cfg.zones
                .iter()
                .map(|z| ((z.delay_ms.clamp(0.0, 500.0) * 0.001) * fs as f64).round() as u32)
                .max()
                .unwrap_or(0)
        };
        let total_samples = master_lim + rail_lim + master_delay_samples + max_zone_delay_samples;
        let latency_budget = GraphLatencyBudget {
            sample_rate: fs,
            master_limiter_samples: master_lim,
            rail_limiter_samples: rail_lim,
            master_delay_samples,
            max_zone_delay_samples,
            total_algorithmic_samples: total_samples,
            total_algorithmic_ms: (total_samples as f32 / fs as f32) * 1000.0,
        };

        GraphValidationReport {
            valid,
            active_strips: cfg.channels.len().min(super::control::MAX_STRIPS),
            active_zones: cfg.zones.len().min(super::control::MAX_RAILS),
            self_loopback_detected,
            latency_budget,
            diagnostics,
        }
    }
}

// ---------------------------------------------------------------------------
// Deterministic Device-Independent Offline Renderer
// ---------------------------------------------------------------------------

/// Runs [`EngineGraph`] deterministically offline at any sample rate and any
/// variable block size (`32, 64, 128, 256, 512, 1024, ...`), recording exact
/// per-callback timing telemetry into [`ControlPlane::diagnostics`].
pub struct OfflineRenderer {
    pub sample_rate: f32,
    pub control: Arc<ControlPlane>,
    pub graph: EngineGraph,
    pub ctx: RoutingCtx,
}

impl OfflineRenderer {
    pub fn new(sample_rate: f32, cfg: EngineConfig, ctx: RoutingCtx) -> Self {
        set_nominal_fs(sample_rate);
        let control = Arc::new(ControlPlane::new());
        control.store_config(cfg.clone());
        let mut graph = EngineGraph::new(control.clone());
        graph.apply_config(&cfg, &ctx);
        OfflineRenderer {
            sample_rate,
            control,
            graph,
            ctx,
        }
    }

    pub fn update_config(&mut self, cfg: EngineConfig) {
        self.control.store_config(cfg.clone());
        self.graph.apply_config(&cfg, &self.ctx);
        self.control
            .diagnostics
            .graph_swaps
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Render `total_frames` through the live DSP graph in `block_size` chunks,
    /// returning the interleaved primary output buffer (`primary_channels * total_frames`).
    pub fn render_interleaved(
        &mut self,
        inputs: &[Vec<(f32, f32)>],
        total_frames: usize,
        block_size: usize,
    ) -> Vec<f32> {
        set_nominal_fs(self.sample_rate);
        let blk = block_size.max(1);
        let ch = self.ctx.primary_channels.clamp(1, 32);
        let mut rendered = Vec::with_capacity(total_frames * ch);
        let silence = vec![(0.0_f32, 0.0_f32); blk];
        let mut period_inputs: Vec<Vec<(f32, f32)>> = (0..super::control::MAX_STRIPS)
            .map(|_| Vec::with_capacity(blk))
            .collect();
        let mut out = GraphOutputs {
            primary: vec![0.0_f32; blk * ch],
            primary_channels: ch,
            aux: vec![Vec::with_capacity(blk); self.graph.aux_endpoint_count().max(1)],
            stream: Vec::with_capacity(blk),
            ..Default::default()
        };
        let mut filled = [false; super::control::MAX_STRIPS];

        let mut pos = 0usize;
        while pos < total_frames {
            let n = blk.min(total_frames - pos);
            filled.fill(false);
            for (si, src) in inputs.iter().enumerate().take(super::control::MAX_STRIPS) {
                let dst = &mut period_inputs[si];
                dst.clear();
                if pos < src.len() {
                    let avail = (src.len() - pos).min(n);
                    dst.extend_from_slice(&src[pos..pos + avail]);
                    if avail < n {
                        dst.resize(n, (0.0, 0.0));
                    }
                    filled[si] = true;
                }
            }

            let used = n * ch;
            out.primary[..used].fill(0.0);
            for a in out.aux.iter_mut() {
                a.clear();
            }
            out.stream.clear();
            out.cue.clear();

            let t0 = std::time::Instant::now();
            self.graph
                .process_period(n, &period_inputs, &silence[..n], &filled, &mut out);
            let exec_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
            let deadline_us =
                ((n as u64 * 1_000_000) / self.sample_rate.max(8_000.0) as u64).max(1) as u32;
            let mut clipped = 0u64;
            for &s in &out.primary[..used] {
                if !s.is_finite() || s.abs() > 1.0 {
                    clipped += 1;
                }
            }
            self.control
                .diagnostics
                .record(exec_us, deadline_us, n as u64, clipped);

            rendered.extend_from_slice(&out.primary[..used]);
            pos += n;
        }
        rendered
    }
}

fn zone_sink(zone: &SpeakerZone) -> Option<&str> {
    zone.hardware_output_id
        .as_deref()
        .filter(|s| !s.is_empty())
}

fn jack_belongs_to(jack_id: &str, endpoint: Option<&str>) -> bool {
    match jack_id.split_once("::jack::") {
        Some((dev, _)) => {
            if dev == "default" {
                true
            } else {
                endpoint.map(|e| e == dev).unwrap_or(false)
            }
        }
        None => false,
    }
}

fn jack_slot_name(jack_id: &str) -> &str {
    jack_id
        .split_once("::jack::")
        .map(|(_, slot)| slot)
        .unwrap_or("")
}

fn channel_pair_start(slot: &str) -> Option<usize> {
    let pair = slot.strip_prefix("channels-")?;
    let (start, end) = pair.split_once('-')?;
    let start = start.parse::<usize>().ok()?;
    let end = end.parse::<usize>().ok()?;
    (start.checked_add(1) == Some(end) && end < 32).then_some(start)
}

fn discrete_channel_slot(slot: &str) -> Option<(usize, MonoFeed)> {
    let rest = slot.strip_prefix("ch-")?;
    if let Some((num_s, feed_s)) = rest.split_once('-') {
        let ch = num_s.parse::<usize>().ok()?;
        let hw_idx = ch.checked_sub(1)?;
        if hw_idx >= 32 {
            return None;
        }
        let feed = match feed_s {
            "l" => MonoFeed::Left,
            "r" => MonoFeed::Right,
            _ => MonoFeed::Sum,
        };
        Some((hw_idx, feed))
    } else {
        let ch = rest.parse::<usize>().ok()?;
        let hw_idx = ch.checked_sub(1)?;
        if hw_idx >= 32 {
            return None;
        }
        let feed = match hw_idx {
            2 | 3 => MonoFeed::Sum,
            c if c % 2 == 0 => MonoFeed::Left,
            _ => MonoFeed::Right,
        };
        Some((hw_idx, feed))
    }
}
