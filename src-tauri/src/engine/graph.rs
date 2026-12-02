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
    /// Populated ONLY when a studio WAV recording session is active (zero overhead when idle).
    pub record_tap_enabled: bool,
    pub pre_tap: Vec<(f32, f32)>,
    pub post_tap: Vec<(f32, f32)>,
}

pub struct EngineGraph {
    pub control: Arc<ControlPlane>,
    pub strips: Vec<ChannelStrip>,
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
    stream_gain: Smoother,
    /// Dedicated broadcast True-Peak Limiter for the pre-rail OBS/Stream bus (M-1).
    stream_limiter: TruePeakLimiter,
    stream_meter: Meter,
    // routing state
    primary_channels: usize,
    source_mode: String,
    self_loopback_blocked: bool,
    // pre-allocated scratch buffers (zero alloc on hot path)
    bus: Vec<(f32, f32)>,
    master_out: Vec<(f32, f32)>,
    monitor_feed: Vec<(f32, f32)>,
    rail_scratch: Vec<(f32, f32)>,
    /// Per-strip post-fader taps for independent `N x M` Matrix Routing (zero alloc!).
    strip_outs: Vec<Vec<(f32, f32)>>,
    any_matrix_rail: bool,
    fc_lpf: Biquad,
    fc_hpf: Biquad,
    fc_fs: f32,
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
            stream_gain: Smoother::new(0.0, 0.015),
            stream_limiter: TruePeakLimiter::new(fs),
            stream_meter: Meter::new(),
            primary_channels: 2,
            source_mode,
            self_loopback_blocked: false,
            bus: Vec::with_capacity(CHUNK),
            master_out: Vec::with_capacity(CHUNK),
            monitor_feed: Vec::with_capacity(CHUNK),
            rail_scratch: Vec::with_capacity(CHUNK),
            strip_outs: (0..super::control::MAX_STRIPS)
                .map(|_| Vec::with_capacity(CHUNK))
                .collect(),
            any_matrix_rail: false,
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
            strip_count: 0,
            pre_prod,
            post_prod,
        }
    }

    pub fn set_primary_channels(&mut self, channels: usize) {
        self.primary_channels = channels.clamp(1, 32);
    }

    /// Apply a new configuration snapshot lock-free & allocation-free on the render thread.
    /// NOTE: NEVER acquires any Mutex and NEVER allocates/drops ChannelStrips or OutputRails.
    pub fn apply_config(&mut self, cfg: &EngineConfig, ctx: &RoutingCtx) {
        self.source_mode.clear();
        self.source_mode.push_str(&cfg.source_mode);
        self.primary_channels = ctx.primary_channels.clamp(1, 32);

        let live_fs = nominal_fs();
        if (self.fc_fs - live_fs).abs() > 0.5 {
            self.fc_fs = live_fs;
            self.fc_lpf.coeffs = BiquadCoeffs::design(
                BiquadKind::Lowpass,
                live_fs,
                120.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            );
            self.fc_hpf.coeffs = BiquadCoeffs::design(
                BiquadKind::Highpass,
                live_fs,
                120.0,
                BUTTERWORTH_Q_DB,
                0.0,
                true,
            );
        }

        // All MAX_STRIPS (64) strips are pre-allocated; inactive ones skip in 1 branch!
        self.strip_count = cfg.channels.len().min(super::control::MAX_STRIPS);

        let any_solo = cfg.channels.iter().any(|c| c.solo);
        let desktop_bridge = cfg.source_mode == "desktop-audio" || cfg.source_mode == "pink-noise";
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if let Some(ch) = cfg.channels.get(i) {
                strip.apply(ch, any_solo, desktop_bridge && i == 0, cfg.dsp.bypassed);
                strip.set_active(true);
            } else {
                strip.set_active(false);
                strip.set_dsp_bypass(cfg.dsp.bypassed);
            }
        }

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

        // All MAX_RAILS (32) rails are pre-allocated; rebind zone IDs in place (ZERO heap alloc!)
        let zone_n = cfg.zones.len().min(super::control::MAX_RAILS);
        self.active_rail_count = zone_n;
        self.any_matrix_rail = false;
        for (rail, zone) in self.rails.iter_mut().zip(cfg.zones.iter().take(zone_n)) {
            rail.rebind_zone_id(&zone.id);
            rail.set_limiter_zero_latency(cfg.dsp.limiter.zero_latency);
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

        for (i, zone) in zone_slice.iter().enumerate() {
            let route = if let Some(jack) = zone.output_jack_id.as_deref() {
                let duplicate_jack = zone_slice[..i]
                    .iter()
                    .any(|prior| prior.output_jack_id.as_deref() == Some(jack));
                let jack_is_verified = cfg.verified_output_jack_ids.iter().any(|id| id == jack);
                if !duplicate_jack && jack_is_verified && jack_belongs_to(jack, active_sink) {
                    match jack_slot_name(jack) {
                        "front-lr" if ch_n >= 2 => {
                            if self.primary_rail_idx.is_none() {
                                self.primary_rail_idx = Some(i);
                            }
                            ZoneRoute::Jack { start_ch: 0 }
                        }
                        "center-lfe" if ch_n >= 4 => ZoneRoute::JackCenterLfe {
                            is_sub: zone.role == "sub",
                        },
                        "rear-lr" if ch_n >= 6 => ZoneRoute::Jack { start_ch: 4 },
                        "side-lr" if ch_n >= 8 => ZoneRoute::Jack { start_ch: 6 },
                        s if s.starts_with("aux-") => {
                            let n = s[4..].parse::<usize>().ok();
                            match n
                                .and_then(|n| n.checked_mul(2).and_then(|v| v.checked_add(6)))
                            {
                                Some(start_ch) if start_ch + 1 < ch_n => ZoneRoute::Jack { start_ch },
                                _ => ZoneRoute::Virtual,
                            }
                        }
                        s if discrete_channel_slot(s).is_some() => {
                            if let Some((ch, feed)) = discrete_channel_slot(s) {
                                if ch < ch_n {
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
                            if start_ch + 1 < ch_n {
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
                    if i == main_zone_idx && ch_n >= 1 {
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
        // 1. Strips -> Stereo Bus
        self.bus.clear();
        self.bus.resize(n, (0.0, 0.0));
        let pink_mode = cfg.source_mode == "pink-noise";
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if !strip.is_active() {
                continue;
            }
            let input: &[(f32, f32)] = if pink_mode && i == 0 {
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
            if input.is_empty() {
                continue;
            }
            if self.any_matrix_rail {
                strip.process_into_bus_with_tap(
                    input,
                    &mut self.bus,
                    self.strip_outs.get_mut(i),
                    dt,
                );
            } else {
                strip.process_into_bus(input, &mut self.bus, dt);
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

        // 2. Master DSP Chain (defer brickwall limiter ONLY when >=1 active physical rail exists
        //    AND every active physical rail has its own true-peak limiter enabled — M-1!).
        let dsp_bypassed = self.master.is_bypassed();
        let mut any_physical_rail = false;
        let mut all_physical_rails_limited = true;
        for rail_idx in 0..self.active_rail_count {
            let route = self
                .routes
                .get(rail_idx)
                .unwrap_or(&ZoneRoute::Virtual);
            if !matches!(route, ZoneRoute::Virtual) {
                any_physical_rail = true;
                if !self.rails[rail_idx].limiter_enabled() {
                    all_physical_rails_limited = false;
                    break;
                }
            }
        }
        let defer_limiter_to_zone = any_physical_rail && all_physical_rails_limited;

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

        // 3. Per-sample smoothed Monitor Gain (ZERO zipper noise on volume drag!)
        // In Wire Bypass mode, clamp monitor gain to <= 1.0 (unity) so bypass never clips!
        let mon_target = if cfg.monitor.audible
            && !cfg.monitor.emergency_mute
            && !self.self_loopback_blocked
        {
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
        for &(ml, mr) in self.master_out.iter() {
            let mg = self.monitor_gain.next_sample(a_mon) as f32;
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
                // Independent N x M Matrix sub-mix from individual input strips,
                // honoring per-sample smoothed Control Room Mute / Dim / Monitor Level (zero zipper!)
                self.rails[rail_idx].mix_matrix_strips(
                    &self.strip_outs,
                    self.strip_count,
                    n,
                    &mut self.rail_scratch,
                    fs,
                );
                let inv_denom = if n > 1 { 1.0 / (n - 1) as f32 } else { 1.0 };
                for (i, s) in self.rail_scratch.iter_mut().enumerate() {
                    let t = if n > 1 { i as f32 * inv_denom } else { 1.0 };
                    let mg = mon_start + (mon_end - mon_start) * t;
                    s.0 *= mg;
                    s.1 *= mg;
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
        let stream_target = if stream_on {
            db_to_gain_f32(cfg.monitor.stream_gain_db.clamp(-36.0, 12.0) as f32)
        } else {
            0.0
        };
        self.stream_gain.set_target(stream_target);
        let a_str = self.stream_gain.sample_alpha(fs);
        let s_start = out.stream.len();
        for &(ml, mr) in self.master_out.iter() {
            let sg = self.stream_gain.next_sample(a_str) as f32;
            out.stream.push((ml * sg, mr * sg));
        }
        let stream_slice = &mut out.stream[s_start..];
        if !stream_on && self.stream_gain.is_settled() && block_peak_abs(stream_slice) < SILENCE_THRESH {
            self.stream_limiter.warm_bypass_block(stream_slice);
            self.stream_meter.feed_silence(n);
        } else {
            self.stream_limiter.process_block(stream_slice);
            self.stream_meter.feed(stream_slice);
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

        // Exact algorithmic latency budget (0 samples when zero_latency = true!)
        let lookahead_samples = if cfg.dsp.limiter.zero_latency {
            0
        } else {
            ((0.005 * fs as f64).round() as u32).clamp(32, 1023)
        };
        let primary_rail_has_limiter = cfg
            .zones
            .first()
            .and_then(|z| z.amp.as_ref())
            .map(|a| a.limiter_enabled)
            .unwrap_or(true);
        let (master_lim, rail_lim) = if cfg.dsp.bypassed {
            (0, 0)
        } else if primary_rail_has_limiter {
            (0, lookahead_samples)
        } else if cfg.dsp.limiter.enabled {
            (lookahead_samples, 0)
        } else {
            (0, 0)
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
