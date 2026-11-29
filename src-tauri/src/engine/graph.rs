//! Engine graph — strips → bus → master → monitor/router → outputs.
//!
//! The graph runs on the primary render thread (the WASAPI event pump): the
//! device clock IS the DSP clock, so there is no extra buffering stage on the
//! main output path. Processing is chunked at 128 frames (the WebAudio render
//! quantum) so every parameter smoother matches the old ramp granularity.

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
/// How one zone's rail feeds the physical world.
#[derive(Clone, Debug)]
enum ZoneRoute {
    /// Whole primary 2-channel device (the classic PA path).
    PrimaryStereo,
    /// Discrete jack pair (start_ch, start_ch+1) on the primary N-ch device.
    Jack { start_ch: usize },
    /// Center/LFE split on the orange jack: center zones → FC, sub zones → LFE.
    JackCenterLfe { is_sub: bool },
    /// Separate physical endpoint (aux zone sink).
    Aux { endpoint: String },
    /// Metering only (no hardware sink).
    Virtual,
}

#[derive(Clone, Debug, Default)]
pub struct RoutingCtx {
    pub primary_endpoint: Option<String>,
    pub primary_channels: usize,
    /// endpoint id → friendly label (for virtual-cable detection).
    pub endpoint_labels: HashMap<String, String>,
}

/// Virtual-cable heuristic (same regex family the web router used).
pub fn is_virtual_cable_label(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    l.contains("vb-audio")
        || l.contains("vbaudio")
        || l.contains("cable in")
        || l.contains("virtual cable")
        || l.contains("voicemeeter")
}

pub struct GraphOutputs {
    /// Interleaved primary render buffer (channels × frames).
    pub primary: Vec<f32>,
    pub primary_channels: usize,
    /// One stereo buffer per aux endpoint (route order).
    pub aux: Vec<Vec<(f32, f32)>>,
    /// Stream/OBS bus.
    pub stream: Vec<(f32, f32)>,
}

pub struct EngineGraph {
    pub control: Arc<ControlPlane>,
    pub strips: Vec<ChannelStrip>,
    pub master: MasterChain,
    rails: Vec<OutputRail>,
    routes: Vec<ZoneRoute>,
    aux_endpoints: Vec<String>,
    pink: PinkNoise,
    monitor_gain: Smoother,
    stream_gain: Smoother,
    // routing state
    primary_channels: usize,
    source_mode: String,
    self_loopback_blocked: bool,
    // scratch
    bus: Vec<(f32, f32)>,
    master_out: Vec<(f32, f32)>,
    monitor_feed: Vec<(f32, f32)>,
    rail_scratch: Vec<(f32, f32)>,
    fc_lpf: Biquad,
    fc_hpf: Biquad,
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
        EngineGraph {
            control,
            strips: Vec::new(),
            master: MasterChain::new(),
            rails: Vec::new(),
            routes: Vec::new(),
            aux_endpoints: Vec::new(),
            pink: PinkNoise::new(),
            monitor_gain: Smoother::new(0.0, 0.02),
            stream_gain: Smoother::new(0.0, 0.02),
            primary_channels: 2,
            source_mode: "live-mic".to_string(),
            self_loopback_blocked: false,
            bus: Vec::new(),
            master_out: Vec::new(),
            monitor_feed: Vec::new(),
            rail_scratch: Vec::new(),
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
            strip_count: 0,
            pre_prod,
            post_prod,
        }
    }

    pub fn set_primary_channels(&mut self, channels: usize) {
        self.primary_channels = channels.clamp(2, 32);
    }

    /// Apply a new configuration snapshot (control thread; cheap).
    pub fn apply_config(&mut self, cfg: &EngineConfig, ctx: &RoutingCtx) {
        self.source_mode = cfg.source_mode.clone();
        self.primary_channels = ctx.primary_channels.max(2).min(32);

        // strip bank: only grows (min 8), like the JS bank
        let wanted = cfg.channels.len().max(8).min(super::control::MAX_STRIPS);
        while self.strips.len() < wanted {
            self.strips
                .push(ChannelStrip::new(format!("strip-{}", self.strips.len())));
        }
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

        // rails: rebuild list when the zone set changes; else apply in place
        if self.rails.len() != cfg.zones.len()
            || self
                .rails
                .iter()
                .zip(cfg.zones.iter())
                .any(|(r, z)| r.zone_id != z.id)
        {
            self.rails = cfg
                .zones
                .iter()
                .map(|z| OutputRail::new(z.id.clone()))
                .collect();
        }
        for (rail, zone) in self.rails.iter_mut().zip(cfg.zones.iter()) {
            rail.apply(zone);
        }

        self.compute_routes(cfg, ctx);

        // self-loopback guard: a capture binding pointing at the primary
        // render endpoint would feed the output back into itself.
        let primary = ctx.primary_endpoint.clone();
        self.self_loopback_blocked = cfg
            .channels
            .iter()
            .any(|c| c.hardware_input_id.as_deref() == primary.as_deref())
            && primary.is_some();

        // publish strip/zone ids for meter indexing
        {
            let mut ids = self.control.meters.strips.strip_ids.lock().unwrap();
            ids.clear();
            ids.extend(cfg.channels.iter().map(|c| c.id.clone()));
            self.control
                .meters
                .strips
                .count
                .store(cfg.channels.len() as u32, Ordering::Relaxed);
        }
        {
            let mut ids = self.control.meters.rails.zone_ids.lock().unwrap();
            ids.clear();
            ids.extend(cfg.zones.iter().map(|z| z.id.clone()));
            self.control
                .meters
                .rails
                .count
                .store(cfg.zones.len() as u32, Ordering::Relaxed);
        }
    }

    fn compute_routes(&mut self, cfg: &EngineConfig, ctx: &RoutingCtx) {
        self.routes.clear();
        self.aux_endpoints.clear();
        let primary = ctx.primary_endpoint.clone();
        let ch_n = self.primary_channels;

        // the active sink under raw/single-speaker override
        let active_sink = if cfg.monitor.raw_output.enabled {
            cfg.monitor
                .raw_output
                .endpoint_id
                .clone()
                .or(primary.clone())
        } else {
            cfg.monitor
                .output_endpoint_id
                .clone()
                .or(primary.clone())
        };

        // main zone for the 2-channel PA path
        let main_zone_idx = cfg
            .zones
            .iter()
            .position(|z| z.role == "main-lr" && zone_sink(z) == active_sink.as_deref())
            .or_else(|| {
                cfg.zones
                    .iter()
                    .position(|z| zone_sink(z) == active_sink.as_deref())
            })
            .or(Some(0))
            .unwrap_or(0);

        for (i, zone) in cfg.zones.iter().enumerate() {
            let route = if let Some(jack) = zone.output_jack_id.as_deref() {
                if jack_belongs_to(jack, active_sink.as_deref()) && ch_n >= 4 {
                    match jack_slot_name(jack) {
                        "front-lr" => ZoneRoute::Jack { start_ch: 0 },
                        "center-lfe" => ZoneRoute::JackCenterLfe {
                            is_sub: zone.role == "sub",
                        },
                        "rear-lr" => ZoneRoute::Jack { start_ch: 4 },
                        "side-lr" => ZoneRoute::Jack { start_ch: 6 },
                        s if s.starts_with("aux-") => {
                            let n: usize = s[4..].parse().unwrap_or(0);
                            ZoneRoute::Jack {
                                start_ch: (2 * n + 6).min(ch_n.saturating_sub(2)),
                            }
                        }
                        _ => ZoneRoute::PrimaryStereo,
                    }
                } else {
                    ZoneRoute::Virtual
                }
            } else if i == main_zone_idx && ch_n < 4 {
                ZoneRoute::PrimaryStereo
            } else if let Some(sink) = zone_sink(zone) {
                if active_sink.as_deref() == Some(sink) {
                    if ch_n >= 4 {
                        // auto-map unpatched zones on multichannel sinks
                        match zone.role.as_str() {
                            "main-lr" => ZoneRoute::Jack { start_ch: 0 },
                            "sub" | "center" => ZoneRoute::JackCenterLfe {
                                is_sub: zone.role == "sub",
                            },
                            "rear-fill" | "overflow" => ZoneRoute::Jack { start_ch: 4 },
                            "stage-monitor" if ch_n >= 8 => ZoneRoute::Jack { start_ch: 6 },
                            _ => ZoneRoute::Virtual,
                        }
                    } else if i == main_zone_idx {
                        ZoneRoute::PrimaryStereo
                    } else {
                        ZoneRoute::Virtual
                    }
                } else if sink == "default"
                    || ctx.endpoint_labels.contains_key(&sink.to_string())
                {
                    let label = ctx
                        .endpoint_labels
                        .get(&sink.to_string())
                        .cloned()
                        .unwrap_or_default();
                    if is_virtual_cable_label(&label) || zone.mute {
                        ZoneRoute::Virtual
                    } else {
                        self.aux_endpoints.push(sink.to_string());
                        ZoneRoute::Aux {
                            endpoint: sink.to_string(),
                        }
                    }
                } else {
                    ZoneRoute::Virtual
                }
            } else {
                ZoneRoute::Virtual
            };
            self.routes.push(route);
        }
    }

    /// Process one render period. `inputs[i]` is strip i's captured stereo
    /// buffer (valid when `filled[i]`), `silence` covers the rest. `frames`
    /// is the period size; internally processed in 128-frame chunks.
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
        let mut offset = 0;
        while offset < frames {
            let n = CHUNK.min(frames - offset);
            let dt = n as f32 / nominal_fs();
            self.process_chunk(n, offset, dt, inputs, silence, filled, &cfg, &adaptive, out);
            offset += n;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_chunk(
        &mut self,
        n: usize,
        offset: usize,
        dt: f32,
        inputs: &[Vec<(f32, f32)>],
        silence: &[(f32, f32)],
        filled: &[bool; super::control::MAX_STRIPS],
        cfg: &EngineConfig,
        adaptive: &AdaptiveTargets,
        out: &mut GraphOutputs,
    ) {
        // 1. strips → bus
        self.bus.clear();
        self.bus.resize(n, (0.0, 0.0));
        let pink_mode = cfg.source_mode == "pink-noise";
        for (i, strip) in self.strips.iter_mut().enumerate() {
            if !strip.is_active() {
                continue;
            }
            let input: &[(f32, f32)] = if pink_mode && i == 0 {
                // generate pink noise into the strip input
                self.rail_scratch.clear();
                self.rail_scratch.resize(n, (0.0, 0.0));
                for s in self.rail_scratch.iter_mut() {
                    let v = self.pink.next_sample();
                    *s = (v, v);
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
            strip.process_into_bus(input, &mut self.bus, dt);
        }

        // 2. master chain
        self.master_out.clear();
        self.master_out.resize(n, (0.0, 0.0));
        self.master.pre_meter_feed(&self.bus);
        self.master
            .process(&self.bus, &mut self.master_out, dt, adaptive);

        // analysis waveform feeds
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

        // 3. monitor gain (talkback dim, emergency, loopback guard)
        self.monitor_gain.set_target(
            if cfg.monitor.audible
                && !cfg.monitor.emergency_mute
                && !self.self_loopback_blocked
            {
                db_to_gain_f32(cfg.monitor.level_db.clamp(-48.0, 6.0) as f32)
                    * if cfg.monitor.talkback_active { 0.2 } else { 1.0 }
            } else {
                0.0
            },
        );
        self.monitor_gain.tick(dt);
        let mon = self.monitor_gain.value();
        self.monitor_feed.clear();
        self.monitor_feed.reserve(n);
        for s in self.master_out.iter() {
            self.monitor_feed.push((s.0 * mon, s.1 * mon));
        }

        // 4. zone rails
        for (rail_idx, rail) in self.rails.iter_mut().enumerate() {
            self.rail_scratch.clear();
            self.rail_scratch.extend_from_slice(&self.monitor_feed);
            rail.process(&mut self.rail_scratch, dt);
            let route = self
                .routes
                .get(rail_idx)
                .cloned()
                .unwrap_or(ZoneRoute::Virtual);
            match route {
                ZoneRoute::PrimaryStereo => {
                    // 2-channel primary: rail is the whole device output
                    if out.primary_channels == 2 {
                        for (i, s) in self.rail_scratch.iter().enumerate() {
                            out.primary[offset * 2 + i * 2] = s.0;
                            out.primary[offset * 2 + i * 2 + 1] = s.1;
                        }
                    } else {
                        for (i, s) in self.rail_scratch.iter().enumerate() {
                            out.primary[offset * out.primary_channels + i * out.primary_channels] = s.0;
                            out.primary[offset * out.primary_channels + i * out.primary_channels + 1] =
                                s.1;
                        }
                    }
                }
                ZoneRoute::Jack { start_ch } => {
                    let ch = out.primary_channels.max(start_ch + 2);
                    for (i, s) in self.rail_scratch.iter().enumerate() {
                        let base = offset * ch + i * ch;
                        if base + start_ch + 1 < out.primary.len() {
                            out.primary[base + start_ch] = s.0;
                            out.primary[base + start_ch + 1] = s.1;
                        }
                    }
                }
                ZoneRoute::JackCenterLfe { is_sub } => {
                    // FC = center-zone L (HP @120), LFE = sub-zone L (LP @120)
                    let ch = out.primary_channels.max(4);
                    for (i, s) in self.rail_scratch.iter().enumerate() {
                        let base = offset * ch + i * ch;
                        if base + 3 < out.primary.len() {
                            let mut l = s.0;
                            let mut r = s.0;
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
                ZoneRoute::Aux { endpoint } => {
                    if let Some(pos) = self.aux_endpoints.iter().position(|e| *e == endpoint) {
                        if let Some(buf) = out.aux.get_mut(pos) {
                            buf.extend_from_slice(&self.rail_scratch);
                        }
                    }
                }
                ZoneRoute::Virtual => {
                    // metering only — rail already fed its meter
                }
            }
        }

        // 5. stream bus (master feed, 0/1 gate)
        let stream_on = cfg
            .monitor
            .stream_endpoint_id
            .as_deref()
            .map(|e| !e.is_empty() && e != "none" && e != "default")
            .unwrap_or(false)
            && !cfg.monitor.emergency_mute;
        self.stream_gain.set_target(if stream_on { 1.0 } else { 0.0 });
        self.stream_gain.tick(dt);
        let sg = self.stream_gain.value();
        for s in self.master_out.iter() {
            out.stream.push((s.0 * sg, s.1 * sg));
        }

        // 6. publish meters + analysis rings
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
        m.limiter_gr_db
            .store(self.master.limiter_reduction_db().to_bits(), Ordering::Relaxed);
        for (i, strip) in self.strips.iter().enumerate().take(self.strip_count) {
            m.strips.rms_db[i].store(strip.meter.read_rms_db().to_bits(), Ordering::Relaxed);
            m.strips.peak_db[i].store(strip.meter.read_peak_db().to_bits(), Ordering::Relaxed);
            m.strips.comp_gr_db[i].store(strip.comp_gr_db().to_bits(), Ordering::Relaxed);
            m.strips.active[i].store(strip.is_active(), Ordering::Relaxed);
        }
        for (i, rail) in self.rails.iter().enumerate() {
            let t = rail.telemetry();
            m.rails.rms_db[i].store(t.rms_db.to_bits(), Ordering::Relaxed);
            m.rails.peak_db[i].store(t.peak_db.to_bits(), Ordering::Relaxed);
            m.rails.limiter_db[i].store(t.limiter_reduction_db.to_bits(), Ordering::Relaxed);
            m.rails.clipping[i].store(t.clipping, Ordering::Relaxed);
        }
    }

    pub fn aux_endpoint_count(&self) -> usize {
        self.aux_endpoints.len()
    }

    pub fn aux_endpoints(&self) -> &[String] {
        &self.aux_endpoints
    }
}

fn zone_sink(zone: &SpeakerZone) -> Option<&str> {
    zone.hardware_output_id.as_deref()
}

fn jack_belongs_to(jack_id: &str, endpoint: Option<&str>) -> bool {
    match jack_id.split_once("::jack::") {
        Some((dev, _)) => endpoint.map(|e| e == dev).unwrap_or(false),
        None => false,
    }
}

fn jack_slot_name(jack_id: &str) -> &str {
    jack_id
        .split_once("::jack::")
        .map(|(_, slot)| slot)
        .unwrap_or("")
}
