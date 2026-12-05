//! Persistent console session state for HKM Audio System v2.0.
//!
//! Serializes cleanly to `%APPDATA%\HKM Audio System\console-v2.json` and maps
//! 1:1 into `crate::engine::params::EngineConfig` with ZERO HTTP / ZERO IPC!

use crate::engine::afs::AfsTelemetry;
use crate::engine::fir::FirKernel;
use crate::engine::params::{
    ActiveCrossoverConfig, AfsConfig, AfsFilterKind, AfsFilterMode, AfsFilterSpec,
    AllPassPhaseBand, ClarityConfig, CleanStandbyConfig, CompressorConfig, CrossoverBandConfig,
    DeEsserConfig, DspConfig, EngineConfig, EngineDeviceInfo, EqBand, EqFilterType, FxRackState,
    FxSlotState, GateConfig, GraphicEq31Band, GraphicEq31Config, InputChannel, LimiterConfig,
    MixBusConfig, MonitorParams, OutputAmpConfig, OutputCrossoverConfig, OutputCrossoverSlope,
    ProtectionProfile, QualityGateConfig, RailDspConfig, RailFirConfig, RawOutputConfig,
    SmartAgcConfig, AlignConfig,
    SpeakerZone, SuperBassConfig, ENGINE_CONFIG_SCHEMA_VERSION,
};
use crate::engine::recorder::{AudioRecorder, RecordFormat, RecordSource};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_FIR_KERNEL_ID: AtomicU64 = AtomicU64::new(1);

pub const ISO_31_HZ: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

pub const ZONE_EQ_20_HZ: [f64; 20] = [
    32.0, 50.0, 80.0, 125.0, 200.0, 315.0, 500.0, 750.0, 1000.0, 1400.0, 2000.0, 2800.0, 4000.0,
    5500.0, 7500.0, 10000.0, 12500.0, 15000.0, 17500.0, 19500.0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleTab {
    #[serde(alias = "Home")]
    Overview = 0,
    Meters = 1,
    #[serde(alias = "Mixer")]
    Inputs = 2,
    Dsp = 3,
    OutputEq = 4,
    Crossover = 5,
    #[serde(alias = "Amplifiers", alias = "Speakers")]
    Outputs = 6,
    #[serde(alias = "Patchbay")]
    Routing = 7,
    Shows = 8,
    Broadcast = 9,
}

impl ConsoleTab {
    pub const ALL: [ConsoleTab; 10] = [
        ConsoleTab::Overview,
        ConsoleTab::Meters,
        ConsoleTab::Inputs,
        ConsoleTab::Dsp,
        ConsoleTab::OutputEq,
        ConsoleTab::Crossover,
        ConsoleTab::Outputs,
        ConsoleTab::Routing,
        ConsoleTab::Broadcast,
        ConsoleTab::Shows,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConsoleTab::Overview => "Overview",
            ConsoleTab::Meters => "Meters",
            ConsoleTab::Inputs => "Inputs",
            ConsoleTab::Dsp => "DSP",
            ConsoleTab::OutputEq => "Output EQ",
            ConsoleTab::Crossover => "Crossover",
            ConsoleTab::Outputs => "Speakers",
            ConsoleTab::Routing => "Routing",
            ConsoleTab::Broadcast => "Broadcast",
            ConsoleTab::Shows => "Shows",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FxPedalModel {
    pub engaged: bool,
    pub params: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelModel {
    pub id: String,
    pub name: String,
    pub gain_db: f64,
    pub fader_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub pad_db: bool,
    pub polarity_inverted: bool,
    pub hpf_hz: f64,
    pub pan: f64,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub eq_low_db: f64,
    pub eq_mid_db: f64,
    pub eq_mid_freq_hz: f64,
    pub eq_high_db: f64,
    pub hardware_input_id: String,
    pub fx_enabled: bool,
    pub fx_slots: BTreeMap<String, FxPedalModel>,
    /// Path color tag (`"teal"`, `"blue"`, `"emerald"`, `"yellow"`, `"amber"`, `"orange"`, `"crimson"`, `"magenta"`).
    #[serde(default = "default_teal_tag")]
    pub color_tag: String,
    /// Optional VCA Master group assignment (`Some(0..=3)` for VCA 1..4).
    #[serde(default)]
    pub vca_group: Option<u8>,
    /// Per-path DSP processing order (`false` = EQ/FX -> Dynamics, `true` = Dynamics -> EQ/FX).
    #[serde(default)]
    pub dyn_pre_eq: bool,
    /// Route strip into Main L/R bus (`true` default).
    #[serde(default = "default_true")]
    pub assign_main: bool,
    /// Optional Mute Group assignment (`Some(0..=3)`).
    #[serde(default)]
    pub mute_group: Option<u8>,
    /// Per-Mix-Bus send levels in dB (`<= -79.0` = off) for Bus 1..4.
    #[serde(default)]
    pub bus_sends_db: Vec<f64>,
    #[serde(default = "default_comp_attack_ms")]
    pub comp_attack_ms: f64,
    #[serde(default = "default_comp_release_ms")]
    pub comp_release_ms: f64,
    #[serde(default)]
    pub comp_makeup_db: f64,
    /// Input latency alignment delay (ms, 0..=250). Delays THIS strip so faster
    /// sources (ASIO direct / low-latency mics) can be time-aligned with slower
    /// feeds (loopback / process-loopback / virtual-cable) for zero-offset mixing.
    /// Applied by the engine with a dual-tap crossfading DelayLine before the preamp.
    #[serde(default)]
    pub input_delay_ms: f64,
}

fn default_comp_attack_ms() -> f64 {
    12.0
}

fn default_comp_release_ms() -> f64 {
    140.0
}

fn default_teal_tag() -> String {
    "teal".into()
}

impl ChannelModel {
    pub fn from_hardware(idx: usize, id: String, label: String, unmuted: bool) -> Self {
        let mut fx_slots = BTreeMap::new();
        let insert_slot =
            |map: &mut BTreeMap<String, FxPedalModel>, id: &str, pairs: &[(&str, f64)]| {
                let mut params = BTreeMap::new();
                for &(k, v) in pairs {
                    params.insert(k.to_string(), v);
                }
                map.insert(
                    id.to_string(),
                    FxPedalModel {
                        engaged: false,
                        params,
                    },
                );
            };
        insert_slot(&mut fx_slots, "noiseGate", &[("threshold", -48.0), ("release", 120.0), ("range", -40.0)]);
        insert_slot(&mut fx_slots, "wah", &[("frequency", 1100.0), ("q", 4.0), ("autoDepth", 0.0), ("rate", 1.8)]);
        insert_slot(&mut fx_slots, "octaver", &[("sub1", 0.5), ("sub2", 0.2), ("direct", 0.8), ("tone", 800.0)]);
        insert_slot(&mut fx_slots, "compressor", &[("threshold", -18.0), ("ratio", 4.0), ("attack", 8.0), ("release", 120.0), ("makeup", 2.0), ("blend", 0.7)]);
        insert_slot(&mut fx_slots, "overdrive", &[("drive", 4.0), ("tone", 0.55), ("level", 0.7)]);
        insert_slot(&mut fx_slots, "distortion", &[("drive", 8.0), ("tone", 0.5), ("level", 0.65)]);
        insert_slot(&mut fx_slots, "phaser", &[("rate", 0.6), ("depth", 0.6), ("feedback", 0.4), ("mix", 0.4)]);
        insert_slot(&mut fx_slots, "chorus", &[("rate", 0.8), ("depth", 0.45), ("delayMs", 16.0), ("mix", 0.35), ("tone", 4500.0)]);
        insert_slot(&mut fx_slots, "flanger", &[("rate", 0.35), ("depth", 0.5), ("feedback", 0.45), ("mix", 0.4)]);
        insert_slot(&mut fx_slots, "tremolo", &[("rate", 4.0), ("depth", 0.5), ("waveform", 0.0)]);
        insert_slot(&mut fx_slots, "delay", &[("mode", 0.0), ("subdivision", 2.0), ("bpm", 100.0), ("feedback", 0.35), ("mix", 0.35), ("tone", 3500.0)]);
        insert_slot(&mut fx_slots, "reverb", &[("type", 1.0), ("decay", 2.4), ("predelay", 20.0), ("mix", 0.3), ("lowCut", 140.0), ("highCut", 8000.0)]);

        let is_loopback = id == crate::engine::io::DESKTOP_LOOPBACK_ID;
        ChannelModel {
            id: format!("ch-{}", idx + 1),
            name: label,
            gain_db: if is_loopback { 0.0 } else { 24.0 },
            fader_db: 0.0,
            mute: !unmuted,
            solo: false,
            pad_db: false,
            polarity_inverted: false,
            hpf_hz: 20.0,
            pan: 0.0,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            eq_low_db: 0.0,
            eq_mid_db: 0.0,
            eq_mid_freq_hz: 1200.0,
            eq_high_db: 0.0,
            hardware_input_id: id,
            fx_enabled: false,
            fx_slots,
            color_tag: "teal".into(),
            vca_group: None,
            dyn_pre_eq: false,
            assign_main: true,
            mute_group: None,
            bus_sends_db: vec![-96.0; 8],
            comp_attack_ms: 12.0,
            comp_release_ms: 140.0,
            comp_makeup_db: 0.0,
            input_delay_ms: 0.0,
        }
    }

    /// Best-tuned 1-click channel strip presets (Preamp trim preserved!).
    pub fn apply_strip_preset(&mut self, preset_id: &str, is_loopback: bool) {
        match preset_id {
            "vocal" => {
                self.hpf_hz = 100.0;
                self.eq_low_db = -1.5;
                self.eq_mid_freq_hz = 2800.0;
                self.eq_mid_db = 2.5;
                self.eq_high_db = 2.0;
                self.comp_enabled = true;
                self.comp_threshold_db = -20.0;
                self.comp_ratio = 3.2;
                self.dyn_pre_eq = true;
            }
            "speech" => {
                self.hpf_hz = 115.0;
                self.eq_low_db = -2.5;
                self.eq_mid_freq_hz = 2400.0;
                self.eq_mid_db = 3.0;
                self.eq_high_db = 1.5;
                self.comp_enabled = true;
                self.comp_threshold_db = -22.0;
                self.comp_ratio = 4.0;
                self.dyn_pre_eq = true;
            }
            "kick-bass" => {
                self.hpf_hz = 30.0;
                self.eq_low_db = 4.0;
                self.eq_mid_freq_hz = 320.0;
                self.eq_mid_db = -3.0;
                self.eq_high_db = 2.5;
                self.comp_enabled = true;
                self.comp_threshold_db = -16.0;
                self.comp_ratio = 4.0;
                self.dyn_pre_eq = false;
            }
            "acoustic" => {
                self.hpf_hz = 85.0;
                self.eq_low_db = -1.0;
                self.eq_mid_freq_hz = 400.0;
                self.eq_mid_db = -1.5;
                self.eq_high_db = 2.5;
                self.comp_enabled = true;
                self.comp_threshold_db = -19.0;
                self.comp_ratio = 2.2;
                self.dyn_pre_eq = false;
            }
            "media" => {
                self.hpf_hz = 20.0;
                self.eq_low_db = 1.5;
                self.eq_mid_freq_hz = 1000.0;
                self.eq_mid_db = 0.0;
                self.eq_high_db = 1.5;
                self.comp_enabled = false;
                self.dyn_pre_eq = false;
            }
            _ => {
                self.hpf_hz = if is_loopback { 20.0 } else { 60.0 };
                self.eq_low_db = 0.0;
                self.eq_mid_db = 0.0;
                self.eq_mid_freq_hz = 1200.0;
                self.eq_high_db = 0.0;
                self.comp_enabled = false;
                self.comp_threshold_db = -18.0;
                self.comp_ratio = 3.0;
                self.dyn_pre_eq = false;
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EqBandModel {
    pub enabled: bool,
    pub filter_type: String,
    pub frequency: f64,
    pub gain_db: f64,
    pub q: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClarityModel {
    pub enabled: bool,
    pub profile: String,
    pub de_mud_pct: f64,
    pub focus_pct: f64,
    pub air_silk_pct: f64,
    pub deep_bass_pct: f64,
    pub glue_pct: f64,
    pub space_pct: f64,
    pub small_speaker_guard: bool,
    pub auto_loudness_match: bool,
}

impl Default for ClarityModel {
    fn default() -> Self {
        // External audit Q-1: the console boots reference-pure (bit-transparent).
        // "CLEAN PUNCH" remains a one-click preset — punch comes from the v2.2.0
        // limiter/PA curve, not from colouring the default session.
        Self::preset("reference-pure")
    }
}

impl ClarityModel {
    pub fn preset(id: &str) -> Self {
        match id {
            "clean-punch" => ClarityModel {
                enabled: true,
                profile: "clean-punch".into(),
                de_mud_pct: 0.0,
                focus_pct: 38.0,
                air_silk_pct: 22.0,
                deep_bass_pct: 32.0,
                glue_pct: 0.0,
                space_pct: 0.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
            "reference-pure" => ClarityModel {
                enabled: false,
                profile: "reference-pure".into(),
                de_mud_pct: 0.0,
                focus_pct: 0.0,
                air_silk_pct: 0.0,
                deep_bass_pct: 0.0,
                glue_pct: 0.0,
                space_pct: 0.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
            "pc-speaker-pro" => ClarityModel {
                enabled: true,
                profile: "pc-speaker-pro".into(),
                de_mud_pct: 55.0,
                focus_pct: 48.0,
                air_silk_pct: 42.0,
                deep_bass_pct: 58.0,
                glue_pct: 42.0,
                space_pct: 45.0,
                small_speaker_guard: true,
                auto_loudness_match: true,
            },
            "broadcast-voice" => ClarityModel {
                enabled: true,
                profile: "broadcast-voice".into(),
                de_mud_pct: 60.0,
                focus_pct: 52.0,
                air_silk_pct: 36.0,
                deep_bass_pct: 18.0,
                glue_pct: 48.0,
                space_pct: 18.0,
                small_speaker_guard: false,
                auto_loudness_match: true,
            },
            "live-worship" => ClarityModel {
                enabled: true,
                profile: "live-worship".into(),
                de_mud_pct: 48.0,
                focus_pct: 42.0,
                air_silk_pct: 40.0,
                deep_bass_pct: 32.0,
                glue_pct: 44.0,
                space_pct: 35.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
            "club-bass" => ClarityModel {
                enabled: true,
                profile: "club-bass".into(),
                de_mud_pct: 42.0,
                focus_pct: 45.0,
                air_silk_pct: 38.0,
                deep_bass_pct: 82.0,
                glue_pct: 55.0,
                space_pct: 48.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
            "live-pa" => ClarityModel {
                enabled: true,
                profile: "live-pa".into(),
                de_mud_pct: 52.0,
                focus_pct: 50.0,
                air_silk_pct: 36.0,
                deep_bass_pct: 48.0,
                glue_pct: 42.0,
                space_pct: 30.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
            _ => ClarityModel {
                enabled: true,
                profile: "studio-clarity".into(),
                de_mud_pct: 45.0,
                focus_pct: 38.0,
                air_silk_pct: 35.0,
                deep_bass_pct: 30.0,
                glue_pct: 35.0,
                space_pct: 35.0,
                small_speaker_guard: false,
                auto_loudness_match: false,
            },
        }
    }
}

fn default_sub_mid_hz() -> f64 {
    85.0
}

fn default_mid_high_hz() -> f64 {
    2500.0
}

fn default_sub_hpf_hz() -> f64 {
    28.0
}

/// Per-speaker dedicated DSP model matching `Inputs -> Mixer -> Output Bus -> DSP -> EQ -> Crossover -> Amp -> Speaker`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RailDspModel {
    pub enabled: bool,
    pub input_trim_db: f64,
    pub stereo_width: f64,
    pub mono_sum: bool,
    pub gate_enabled: bool,
    pub gate_threshold_db: f64,
    pub gate_range_db: f64,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
    pub clarity: ClarityModel,
}

impl Default for RailDspModel {
    fn default() -> Self {
        RailDspModel {
            enabled: false,
            input_trim_db: 0.0,
            stereo_width: 1.0,
            mono_sum: false,
            gate_enabled: false,
            gate_threshold_db: -50.0,
            gate_range_db: -30.0,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 2.5,
            comp_attack_ms: 12.0,
            comp_release_ms: 140.0,
            comp_makeup_db: 0.0,
            clarity: ClarityModel::preset("reference-pure"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ZoneModel {
    pub id: String,
    pub name: String,
    pub role: String,
    pub level_db: f64,
    pub delay_ms: f64,
    #[serde(default)]
    pub delay_locked: bool,
    pub mute: bool,
    pub polarity_inverted: bool,
    pub eq_enabled: bool,
    pub eq_bands: Vec<EqBandModel>,
    pub xover_enabled: bool,
    pub hpf_enabled: bool,
    pub hpf_hz: f64,
    pub hpf_lr24: bool,
    #[serde(default)]
    pub hpf_slope: String,
    pub lpf_enabled: bool,
    pub lpf_hz: f64,
    pub lpf_lr24: bool,
    #[serde(default)]
    pub lpf_slope: String,
    /// Per-rail All-Pass Phase Alignment (up to 2 independent 1st/2nd-order stages)
    #[serde(default)]
    pub phase_ap: [AllPassPhaseBand; 2],
    /// Per-rail Linear-Phase Partitioned FIR Convolution (compiled OFF audio thread!)
    #[serde(default)]
    pub fir_enabled: bool,
    #[serde(default)]
    pub fir_label: String,
    #[serde(default)]
    pub fir_taps: Vec<f32>,
    #[serde(skip)]
    pub fir_kernel: Option<Arc<FirKernel>>,
    /// Per-rail 3-Way LR24 Crossover & Super Bass (strictly isolated to this channel/rail!)
    #[serde(default)]
    pub three_way_enabled: bool,
    #[serde(default = "default_sub_mid_hz")]
    pub three_way_sub_mid_hz: f64,
    #[serde(default = "default_mid_high_hz")]
    pub three_way_mid_high_hz: f64,
    #[serde(default)]
    pub three_way_sub_gain_db: f64,
    #[serde(default)]
    pub three_way_mid_gain_db: f64,
    #[serde(default)]
    pub three_way_high_gain_db: f64,
    #[serde(default)]
    pub three_way_sub_delay_ms: f64,
    #[serde(default)]
    pub three_way_mid_delay_ms: f64,
    #[serde(default)]
    pub three_way_high_delay_ms: f64,
    #[serde(default)]
    pub three_way_sub_mute: bool,
    #[serde(default)]
    pub three_way_mid_mute: bool,
    #[serde(default)]
    pub three_way_high_mute: bool,
    #[serde(default)]
    pub three_way_sub_solo: bool,
    #[serde(default)]
    pub three_way_mid_solo: bool,
    #[serde(default)]
    pub three_way_high_solo: bool,
    #[serde(default)]
    pub super_bass_enabled: bool,
    #[serde(default)]
    pub super_bass_boost_db: f64,
    /// `0` = Punch 808 (62 Hz), `1` = Subharmonic (46 Hz + warm harmonics), `2` = Deep Sub (40 Hz)
    #[serde(default)]
    pub super_bass_mode: u8,
    #[serde(default = "default_sub_hpf_hz")]
    pub super_bass_hpf_hz: f64,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    pub standby: bool,
    pub hardware_output_id: String,
    /// Whether this real hardware speaker output is actively routed ON (Primary is always routed).
    #[serde(default = "default_true")]
    pub routed_enabled: bool,
    /// Detected physical channel count of this hardware speaker endpoint.
    #[serde(skip)]
    pub hw_channels: u32,
    /// Detected native sample rate of this hardware speaker endpoint.
    #[serde(skip)]
    pub hw_sample_rate: u32,
    /// Discrete multichannel channel-pair patch (`""` = Auto, `"channels-0-1"`, `"channels-2-3"`, ...).
    #[serde(default)]
    pub output_channel_pair: String,
    /// Independent `N x M` Matrix Mixer mode for this output rail.
    #[serde(default)]
    pub matrix_enabled: bool,
    /// Per-input-channel send levels in dB (`<= -79.0` = OFF) when `matrix_enabled == true`.
    #[serde(default)]
    pub matrix_sends_db: Vec<f64>,
    /// Optional Mix-Bus-to-Matrix send levels in dB (`<= -79.0` = OFF).
    #[serde(default)]
    pub matrix_bus_sends_db: Vec<f64>,
    /// Output zone source (`None` = Main L/R or Matrix; `Some(0..8)` = Output Bus 1..8).
    #[serde(default)]
    pub bus_source: Option<u8>,
    /// Per-speaker dedicated DSP chain running before EQ & Crossover.
    #[serde(default)]
    pub dsp: RailDspModel,
    /// Hardware ProtectionProfile (`R-1`).
    #[serde(default)]
    pub protection: ProtectionProfile,
}

fn default_zone_eq_bands() -> Vec<EqBandModel> {
    ZONE_EQ_20_HZ
        .iter()
        .enumerate()
        .map(|(i, &hz)| EqBandModel {
            enabled: true,
            filter_type: if i == 0 {
                "lowshelf".into()
            } else if i == 19 {
                "highshelf".into()
            } else {
                "peaking".into()
            },
            frequency: hz,
            gain_db: 0.0,
            q: if i == 0 || i == 19 { 0.71 } else { 2.2 },
        })
        .collect()
}

pub(crate) fn discrete_channel_prefix(pair: &str) -> Option<String> {
    let rest = pair.strip_prefix("ch-")?;
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if num.is_empty() {
        None
    } else {
        Some(format!("ch-{num}-"))
    }
}

impl ZoneModel {
    pub fn from_hardware_device(
        idx: usize,
        dev: &EngineDeviceInfo,
        is_primary: bool,
        in_count: usize,
    ) -> Self {
        let eq_bands = default_zone_eq_bands();
        let mut matrix_sends_db = vec![-96.0; in_count.max(1)];
        matrix_sends_db[0] = 0.0;
        ZoneModel {
            id: format!("out-{}", idx + 1),
            name: dev.label.clone(),
            role: if is_primary { "main-lr".into() } else { "aux".into() },
            level_db: 0.0,
            delay_ms: 0.0,
            delay_locked: false,
            mute: false,
            polarity_inverted: false,
            eq_enabled: true,
            eq_bands,
            xover_enabled: false,
            hpf_enabled: false,
            hpf_hz: 30.0,
            hpf_lr24: true,
            hpf_slope: "LR24".into(),
            lpf_enabled: false,
            lpf_hz: 20000.0,
            lpf_lr24: true,
            lpf_slope: "LR24".into(),
            phase_ap: [AllPassPhaseBand::default(), AllPassPhaseBand::default()],
            fir_enabled: false,
            fir_label: String::new(),
            fir_taps: Vec::new(),
            fir_kernel: None,
            three_way_enabled: false,
            three_way_sub_mid_hz: 85.0,
            three_way_mid_high_hz: 2500.0,
            three_way_sub_gain_db: 0.0,
            three_way_mid_gain_db: 0.0,
            three_way_high_gain_db: 0.0,
            three_way_sub_delay_ms: 0.0,
            three_way_mid_delay_ms: 0.0,
            three_way_high_delay_ms: 0.0,
            three_way_sub_mute: false,
            three_way_mid_mute: false,
            three_way_high_mute: false,
            three_way_sub_solo: false,
            three_way_mid_solo: false,
            three_way_high_solo: false,
            super_bass_enabled: false,
            super_bass_boost_db: 0.0,
            super_bass_mode: 2,
            super_bass_hpf_hz: 28.0,
            limiter_enabled: true,
            limiter_ceiling_db: -0.3,
            standby: false,
            hardware_output_id: dev.id.clone(),
            routed_enabled: is_primary,
            hw_channels: dev.channels.max(2),
            hw_sample_rate: dev.sample_rate.max(44_100),
            output_channel_pair: String::new(),
            matrix_enabled: false,
            matrix_sends_db,
            matrix_bus_sends_db: vec![-96.0; 8],
            bus_source: None,
            dsp: RailDspModel::default(),
            protection: ProtectionProfile::default(),
        }
    }

    pub fn from_discrete_channel(
        idx: usize,
        dev: &EngineDeviceInfo,
        ch_idx: usize,
        is_primary: bool,
        in_count: usize,
    ) -> Self {
        let mut z = Self::from_hardware_device(idx, dev, is_primary, in_count);
        let (ch_label, slot, role) = match ch_idx {
            0 => ("Ch 1 Front L".to_string(), "ch-1-l".to_string(), "main-lr"),
            1 => ("Ch 2 Front R".to_string(), "ch-2-r".to_string(), "main-lr"),
            2 => ("Ch 3 Center".to_string(), "ch-3-sum".to_string(), "center"),
            3 => ("Ch 4 Sub / LFE".to_string(), "ch-4-sum".to_string(), "sub"),
            4 => ("Ch 5 Rear L".to_string(), "ch-5-l".to_string(), "aux"),
            5 => ("Ch 6 Rear R".to_string(), "ch-6-r".to_string(), "aux"),
            6 => ("Ch 7 Side L".to_string(), "ch-7-l".to_string(), "aux"),
            7 => ("Ch 8 Side R".to_string(), "ch-8-r".to_string(), "aux"),
            n => (format!("Ch {}", n + 1), format!("ch-{}-sum", n + 1), "aux"),
        };
        z.name = format!("{} · {}", dev.label, ch_label);
        z.output_channel_pair = slot;
        z.role = if is_primary {
            role.to_string()
        } else if role == "main-lr" {
            "aux".to_string()
        } else {
            role.to_string()
        };
        if ch_idx == 3 {
            // Sub / LFE protective band-pass by default (4th-order LR24: 28 Hz .. 100 Hz)
            z.xover_enabled = true;
            z.hpf_enabled = true;
            z.hpf_hz = 28.0;
            z.lpf_enabled = true;
            z.lpf_hz = 100.0;
        }
        z
    }

    pub fn resolved_hpf_slope(&self) -> OutputCrossoverSlope {
        if !self.hpf_slope.is_empty() {
            OutputCrossoverSlope::from_code(&self.hpf_slope)
        } else if self.hpf_lr24 {
            OutputCrossoverSlope::LR24
        } else {
            OutputCrossoverSlope::LR12
        }
    }

    pub fn resolved_lpf_slope(&self) -> OutputCrossoverSlope {
        if !self.lpf_slope.is_empty() {
            OutputCrossoverSlope::from_code(&self.lpf_slope)
        } else if self.lpf_lr24 {
            OutputCrossoverSlope::LR24
        } else {
            OutputCrossoverSlope::LR12
        }
    }

    /// Compile `self.fir_taps` into an immutable lock-free `Arc<FirKernel>` OFF the render thread!
    pub fn compile_fir_kernel(&mut self, sample_rate: u32) {
        if self.fir_taps.is_empty() {
            self.fir_kernel = None;
            self.fir_enabled = false;
            return;
        }
        let id = NEXT_FIR_KERNEL_ID.fetch_add(1, Ordering::Relaxed);
        let label = if self.fir_label.is_empty() {
            format!("{} taps", self.fir_taps.len())
        } else {
            self.fir_label.clone()
        };
        self.fir_kernel = Some(FirKernel::from_taps(id, &self.fir_taps, sample_rate, label));
    }

    /// Compact frequency passband badge shown in multi-output selector pills & headers.
    pub fn passband_summary(&self) -> String {
        if !self.xover_enabled || (!self.hpf_enabled && !self.lpf_enabled) {
            if self.three_way_enabled || self.super_bass_enabled {
                return "3WAY+SB".into();
            }
            return "FULL".into();
        }
        let fmt_f = |hz: f64| -> String {
            if hz >= 1000.0 {
                format!("{:.1}k", hz / 1000.0)
            } else {
                format!("{:.0}", hz)
            }
        };
        match (self.hpf_enabled, self.lpf_enabled) {
            (true, true) => format!("{}-{}", fmt_f(self.hpf_hz), fmt_f(self.lpf_hz)),
            (true, false) => format!("{}+", fmt_f(self.hpf_hz)),
            (false, true) => format!("<{}", fmt_f(self.lpf_hz)),
            (false, false) => "FULL".into(),
        }
    }

    /// 1-click real-world driver bandpass & speaker crossover presets per output.
    pub fn apply_xover_driver_preset(&mut self, preset_id: &str) {
        match preset_id {
            "sub-18" => {
                self.role = "sub".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 30.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = true;
                self.lpf_hz = 80.0;
                self.lpf_slope = "LR24".into();
            }
            "sub-15" => {
                self.role = "sub".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 35.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = true;
                self.lpf_hz = 100.0;
                self.lpf_slope = "LR24".into();
            }
            "tops-80" => {
                self.role = "main-lr".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 80.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = false;
                self.lpf_hz = 20_000.0;
                self.lpf_slope = "LR24".into();
            }
            "full-pa" => {
                self.role = "main-lr".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 45.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = false;
                self.lpf_hz = 20_000.0;
                self.lpf_slope = "LR24".into();
            }
            "mid-band" => {
                self.role = "aux".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 80.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = true;
                self.lpf_hz = 2200.0;
                self.lpf_slope = "LR24".into();
            }
            "hf-horn" => {
                self.role = "monitor".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 2200.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = false;
                self.lpf_hz = 20_000.0;
                self.lpf_slope = "LR24".into();
            }
            "wedge" => {
                self.role = "monitor".into();
                self.xover_enabled = true;
                self.hpf_enabled = true;
                self.hpf_hz = 100.0;
                self.hpf_slope = "LR24".into();
                self.lpf_enabled = false;
                self.lpf_hz = 20_000.0;
                self.lpf_slope = "LR24".into();
            }
            _ => {
                self.xover_enabled = false;
                self.hpf_enabled = false;
                self.lpf_enabled = false;
                self.hpf_hz = 30.0;
                self.lpf_hz = 20_000.0;
            }
        }
    }

    /// 1-click Deep SuperBass & 3-Way LR24 tuning presets (with safe infrasonic protection!).
    pub fn apply_super_bass_preset(&mut self, preset_id: &str) {
        self.three_way_sub_mute = false;
        self.three_way_mid_mute = false;
        self.three_way_high_mute = false;
        self.three_way_sub_solo = false;
        self.three_way_mid_solo = false;
        self.three_way_high_solo = false;
        match preset_id {
            "earthquake" => {
                self.three_way_enabled = true;
                self.three_way_sub_mid_hz = 85.0;
                self.three_way_mid_high_hz = 2500.0;
                self.three_way_sub_gain_db = 2.5;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.5;
                self.super_bass_enabled = true;
                self.super_bass_mode = 2;
                self.super_bass_boost_db = 7.5;
                self.super_bass_hpf_hz = 26.0;
            }
            "club-808" => {
                self.three_way_enabled = true;
                self.three_way_sub_mid_hz = 95.0;
                self.three_way_mid_high_hz = 2600.0;
                self.three_way_sub_gain_db = 2.0;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.5;
                self.super_bass_enabled = true;
                self.super_bass_mode = 0;
                self.super_bass_boost_db = 6.5;
                self.super_bass_hpf_hz = 30.0;
            }
            "subharmonic" => {
                self.three_way_enabled = true;
                self.three_way_sub_mid_hz = 80.0;
                self.three_way_mid_high_hz = 2400.0;
                self.three_way_sub_gain_db = 2.0;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.0;
                self.super_bass_enabled = true;
                self.super_bass_mode = 1;
                self.super_bass_boost_db = 6.0;
                self.super_bass_hpf_hz = 28.0;
            }
            "worship-sub" => {
                self.three_way_enabled = true;
                self.three_way_sub_mid_hz = 85.0;
                self.three_way_mid_high_hz = 2500.0;
                self.three_way_sub_gain_db = 1.5;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.5;
                self.super_bass_enabled = true;
                self.super_bass_mode = 2;
                self.super_bass_boost_db = 4.5;
                self.super_bass_hpf_hz = 30.0;
            }
            "cinema-lfe" => {
                self.three_way_enabled = true;
                self.three_way_sub_mid_hz = 100.0;
                self.three_way_mid_high_hz = 2500.0;
                self.three_way_sub_gain_db = 2.5;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.0;
                self.super_bass_enabled = true;
                self.super_bass_mode = 1;
                self.super_bass_boost_db = 8.0;
                self.super_bass_hpf_hz = 22.0;
            }
            _ => {
                self.super_bass_enabled = false;
                self.super_bass_boost_db = 0.0;
                self.three_way_sub_gain_db = 0.0;
                self.three_way_mid_gain_db = 0.0;
                self.three_way_high_gain_db = 0.0;
            }
        }
    }

    /// 1-click 20-band Parametric Output EQ voicing presets.
    pub fn apply_eq_voicing_preset(&mut self, preset_id: &str) {
        self.eq_enabled = true;
        for (i, b) in self.eq_bands.iter_mut().enumerate() {
            b.enabled = true;
            b.filter_type = if i == 0 {
                "lowshelf".into()
            } else if i == 19 {
                "highshelf".into()
            } else {
                "peaking".into()
            };
            if i < ZONE_EQ_20_HZ.len() {
                b.frequency = ZONE_EQ_20_HZ[i];
            }
            b.q = if i == 0 || i == 19 { 0.71 } else { 2.0 };
            b.gain_db = 0.0;
        }
        let set = |bands: &mut Vec<EqBandModel>, idx: usize, g: f64, q: f64| {
            if let Some(b) = bands.get_mut(idx) {
                b.gain_db = g;
                b.q = q;
            }
        };
        match preset_id {
            "harman-live" => {
                set(&mut self.eq_bands, 1, 2.5, 1.1);
                set(&mut self.eq_bands, 2, 1.5, 1.4);
                set(&mut self.eq_bands, 4, -1.8, 1.8);
                set(&mut self.eq_bands, 11, 1.2, 1.5);
                set(&mut self.eq_bands, 14, 1.5, 1.4);
                set(&mut self.eq_bands, 17, 1.0, 0.9);
            }
            "deep-sub-lift" => {
                set(&mut self.eq_bands, 0, 4.5, 0.71);
                set(&mut self.eq_bands, 1, 4.0, 1.2);
                set(&mut self.eq_bands, 2, 2.0, 1.4);
                set(&mut self.eq_bands, 4, -2.0, 1.8);
                set(&mut self.eq_bands, 15, 1.5, 1.2);
            }
            "warm-pa" => {
                set(&mut self.eq_bands, 1, 2.5, 1.1);
                set(&mut self.eq_bands, 3, 1.5, 1.4);
                set(&mut self.eq_bands, 12, -1.5, 2.0);
                set(&mut self.eq_bands, 13, -1.0, 2.0);
                set(&mut self.eq_bands, 16, 1.5, 1.2);
            }
            "vocal-presence" => {
                set(&mut self.eq_bands, 4, -2.5, 1.6);
                set(&mut self.eq_bands, 6, -1.5, 1.8);
                set(&mut self.eq_bands, 11, 2.5, 1.5);
                set(&mut self.eq_bands, 13, 2.0, 1.6);
                set(&mut self.eq_bands, 16, 1.5, 1.1);
            }
            "de-mud" => {
                set(&mut self.eq_bands, 3, -2.0, 1.8);
                set(&mut self.eq_bands, 4, -3.5, 1.9);
                set(&mut self.eq_bands, 5, -2.5, 2.0);
                set(&mut self.eq_bands, 12, 1.5, 1.4);
            }
            "airy-tops" => {
                set(&mut self.eq_bands, 4, -1.5, 1.6);
                set(&mut self.eq_bands, 14, 2.0, 1.4);
                set(&mut self.eq_bands, 16, 2.5, 1.2);
                set(&mut self.eq_bands, 19, 3.0, 0.71);
            }
            _ => {}
        }
    }
}

fn default_ui_zoom() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_show_name() -> String {
    "HKM LIVE BROADCAST".into()
}

fn default_tone_hz() -> f64 {
    1000.0
}

fn default_tone_db() -> f64 {
    -18.0
}

fn default_agc_target() -> f64 {
    -18.0
}

fn default_agc_boost() -> f64 {
    6.0
}

fn default_agc_cut() -> f64 {
    12.0
}

fn default_quality_score() -> f64 {
    80.0
}

fn default_standby_thresh() -> f64 {
    -58.0
}

fn default_standby_hold() -> f64 {
    2000.0
}

fn default_stream_ceiling() -> f64 {
    -1.0
}

fn default_stream_loudness_rider() -> bool {
    true
}

fn default_stream_loudness_target_lufs() -> f64 {
    -16.0
}

fn default_stream_rider_max_boost_db() -> f64 {
    6.0
}

fn default_stream_rider_max_cut_db() -> f64 {
    12.0
}

fn default_record_dir() -> String {
    AudioRecorder::default_recordings_dir()
        .display()
        .to_string()
}

fn default_obs_host() -> String {
    "127.0.0.1".into()
}

fn default_obs_port() -> u16 {
    4455
}

fn default_center_lfe_hz() -> f64 {
    120.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VcaGroupModel {
    pub name: String,
    pub fader_db: f64,
    pub mute: bool,
    pub color_tag: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MixBusModel {
    pub id: String,
    pub name: String,
    pub color_tag: String,
    pub level_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub pan: f64,
    pub assign_main: bool,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
}

impl Default for MixBusModel {
    fn default() -> Self {
        MixBusModel {
            id: "bus-1".into(),
            name: "BUS 1".into(),
            color_tag: "blue".into(),
            level_db: 0.0,
            mute: false,
            solo: false,
            pan: 0.0,
            assign_main: true,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 2.5,
            comp_attack_ms: 12.0,
            comp_release_ms: 140.0,
            comp_makeup_db: 0.0,
        }
    }
}

pub fn default_mix_buses() -> Vec<MixBusModel> {
    vec![
        MixBusModel {
            id: "bus-1".into(),
            name: "BUS 1 SPK1".into(),
            color_tag: "blue".into(),
            assign_main: true,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-2".into(),
            name: "BUS 2 SPK2".into(),
            color_tag: "emerald".into(),
            assign_main: true,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-3".into(),
            name: "BUS 3 SPK3".into(),
            color_tag: "amber".into(),
            assign_main: true,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-4".into(),
            name: "BUS 4 SPK4".into(),
            color_tag: "teal".into(),
            assign_main: false,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-5".into(),
            name: "BUS 5 SPK5".into(),
            color_tag: "orange".into(),
            assign_main: false,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-6".into(),
            name: "BUS 6 AUX".into(),
            color_tag: "yellow".into(),
            assign_main: false,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-7".into(),
            name: "BUS 7 AUX".into(),
            color_tag: "magenta".into(),
            assign_main: false,
            ..Default::default()
        },
        MixBusModel {
            id: "bus-8".into(),
            name: "BUS 8 AUX".into(),
            color_tag: "crimson".into(),
            assign_main: false,
            ..Default::default()
        },
    ]
}

pub fn default_vca_groups() -> Vec<VcaGroupModel> {
    vec![
        VcaGroupModel {
            name: "VCA 1 VOX".into(),
            fader_db: 0.0,
            mute: false,
            color_tag: "blue".into(),
        },
        VcaGroupModel {
            name: "VCA 2 MUSIC".into(),
            fader_db: 0.0,
            mute: false,
            color_tag: "emerald".into(),
        },
        VcaGroupModel {
            name: "VCA 3 MEDIA".into(),
            fader_db: 0.0,
            mute: false,
            color_tag: "amber".into(),
        },
        VcaGroupModel {
            name: "VCA 4 AUX".into(),
            fader_db: 0.0,
            mute: false,
            color_tag: "teal".into(),
        },
    ]
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RecallScope {
    pub mix: bool,
    pub dsp: bool,
    pub output_eq_xover: bool,
    pub routing_matrix: bool,
    /// When `true` (`F-2` default), snapshot recall NEVER overwrites speaker limiters
    /// or active `ProtectionProfile` loudspeaker safety settings!
    pub protection_safe: bool,
}

impl Default for RecallScope {
    fn default() -> Self {
        RecallScope {
            mix: true,
            dsp: true,
            output_eq_xover: true,
            routing_matrix: true,
            protection_safe: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AfsModel {
    pub enabled: bool,
    pub bypass: bool,
    pub ring_out_mode: bool,
    pub freeze_detect: bool,
    pub mode: AfsFilterMode,
    pub fixed_count: u8,
    pub sensitivity_pct: f64,
    pub max_depth_db: f64,
    pub live_lift_enabled: bool,
    pub live_lift_sec: f64,
    pub fixed_filters: Vec<AfsFilterSpec>,
    #[serde(skip)]
    pub clear_live_seq: u64,
    #[serde(skip)]
    pub clear_all_seq: u64,
    #[serde(skip)]
    pub lock_live_to_fixed_seq: u64,
}

impl Default for AfsModel {
    fn default() -> Self {
        AfsModel {
            enabled: false,
            bypass: false,
            ring_out_mode: false,
            freeze_detect: false,
            mode: AfsFilterMode::MusicLow,
            fixed_count: 12,
            sensitivity_pct: 60.0,
            max_depth_db: -18.0,
            live_lift_enabled: true,
            live_lift_sec: 60.0,
            fixed_filters: Vec::new(),
            clear_live_seq: 0,
            clear_all_seq: 0,
            lock_live_to_fixed_seq: 0,
        }
    }
}

impl AfsModel {
    pub fn to_engine_config(&self) -> AfsConfig {
        AfsConfig {
            enabled: self.enabled,
            bypass: self.bypass,
            ring_out_mode: self.ring_out_mode,
            freeze_detect: self.freeze_detect,
            mode: self.mode,
            fixed_count: self.fixed_count.min(24),
            sensitivity_pct: self.sensitivity_pct.clamp(0.0, 100.0) as f32,
            max_depth_db: self.max_depth_db.clamp(-24.0, -3.0) as f32,
            live_lift_enabled: self.live_lift_enabled,
            live_lift_sec: self.live_lift_sec.clamp(5.0, 600.0) as f32,
            fixed_filters: self.fixed_filters.clone(),
            clear_live_seq: self.clear_live_seq,
            clear_all_seq: self.clear_all_seq,
            lock_live_to_fixed_seq: self.lock_live_to_fixed_seq,
        }
    }

    pub fn apply_preset(&mut self, preset_id: &str) {
        self.bypass = false;
        self.ring_out_mode = false;
        self.freeze_detect = false;
        match preset_id {
            "speech" => {
                self.enabled = true;
                self.mode = AfsFilterMode::Speech;
                self.fixed_count = 12;
                self.sensitivity_pct = 75.0;
                self.max_depth_db = -18.0;
                self.live_lift_enabled = true;
                self.live_lift_sec = 45.0;
            }
            "live-band" => {
                self.enabled = true;
                self.mode = AfsFilterMode::MusicMed;
                self.fixed_count = 12;
                self.sensitivity_pct = 55.0;
                self.max_depth_db = -15.0;
                self.live_lift_enabled = true;
                self.live_lift_sec = 30.0;
            }
            "worship" => {
                self.enabled = true;
                self.mode = AfsFilterMode::MusicLow;
                self.fixed_count = 14;
                self.sensitivity_pct = 62.0;
                self.max_depth_db = -16.0;
                self.live_lift_enabled = true;
                self.live_lift_sec = 45.0;
            }
            "acoustic" => {
                self.enabled = true;
                self.mode = AfsFilterMode::MusicHigh;
                self.fixed_count = 16;
                self.sensitivity_pct = 50.0;
                self.max_depth_db = -12.0;
                self.live_lift_enabled = true;
                self.live_lift_sec = 20.0;
            }
            "wedge" => {
                self.enabled = true;
                self.mode = AfsFilterMode::MusicLow;
                self.fixed_count = 18;
                self.sensitivity_pct = 82.0;
                self.max_depth_db = -21.0;
                self.live_lift_enabled = true;
                self.live_lift_sec = 90.0;
            }
            _ => {
                self.enabled = false;
            }
        }
    }

    pub fn sync_fixed_from_telemetry(&mut self, tel: &AfsTelemetry) {
        let next: Vec<AfsFilterSpec> = tel
            .filters
            .iter()
            .filter(|s| s.kind == AfsFilterKind::Fixed && s.cut_db < -0.05)
            .map(|s| AfsFilterSpec {
                freq_hz: s.freq_hz,
                cut_db: s.cut_db,
                q: s.q,
                kind: AfsFilterKind::Fixed,
                locked: true,
                bypassed: s.bypassed,
            })
            .collect();
        self.fixed_filters = next;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShowMemory {
    pub name: String,
    pub notes: String,
    pub channels: Vec<ChannelModel>,
    #[serde(default = "default_vca_groups")]
    pub vca_groups: Vec<VcaGroupModel>,
    #[serde(default = "default_mix_buses")]
    pub mix_buses: Vec<MixBusModel>,
    #[serde(default)]
    pub mute_groups: [bool; 4],
    pub dsp_bypassed: bool,
    pub input_trim_db: f64,
    pub master_output_gain_db: f64,
    pub stereo_width: f64,
    pub polarity_inverted: bool,
    pub master_delay_ms: f64,
    pub mains_hum_notch: String,
    pub dc_blocker_enabled: bool,
    pub clarity: ClarityModel,
    #[serde(default)]
    pub afs: AfsModel,
    pub gate_enabled: bool,
    pub gate_threshold_db: f64,
    pub gate_range_db: f64,
    pub de_esser_enabled: bool,
    pub de_esser_hz: f64,
    pub de_esser_threshold_db: f64,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    pub limiter_release_ms: f64,
    pub zero_latency_mode: bool,
    /// Automatic Input Alignment (ADC): delays faster inputs to the slowest
    /// bound input's timeline so structurally-unfixable input latencies
    /// (loopback / virtual cable / mismatched-rate) never skew the mix.
    #[serde(default = "default_true")]
    pub auto_input_align: bool,
    pub geq31_enabled: bool,
    pub geq31_gains: Vec<f64>,
    pub zones: Vec<ZoneModel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConsoleState {
    pub source_mode: String,
    pub channels: Vec<ChannelModel>,
    pub dsp_bypassed: bool,
    pub input_trim_db: f64,
    pub master_output_gain_db: f64,
    pub stereo_width: f64,
    pub polarity_inverted: bool,
    pub master_delay_ms: f64,
    pub mains_hum_notch: String,
    pub dc_blocker_enabled: bool,
    pub clarity: ClarityModel,
    #[serde(default)]
    pub afs: AfsModel,
    pub gate_enabled: bool,
    pub gate_threshold_db: f64,
    pub gate_range_db: f64,
    pub de_esser_enabled: bool,
    pub de_esser_hz: f64,
    pub de_esser_threshold_db: f64,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    pub limiter_release_ms: f64,
    /// Zero-Latency Live Mode (default: `true` = exact 0.00 ms DSP algorithmic latency out-of-box!)
    #[serde(default = "default_true")]
    pub zero_latency_mode: bool,
    /// Automatic Input Alignment / ADC (default: `true` out-of-box — prepared
    /// for inputs whose structural latency cannot be reduced any further).
    #[serde(default = "default_true")]
    pub auto_input_align: bool,
    pub geq31_enabled: bool,
    pub geq31_gains: Vec<f64>,
    pub zones: Vec<ZoneModel>,
    pub output_endpoint_id: String,
    pub exclusive_mode: bool,
    pub isolation_enabled: bool,
    pub monitor_gain_db: f64,
    pub monitor_muted: bool,
    /// Control Room `-15 dB` Dim switch
    #[serde(default)]
    pub dim_active: bool,
    /// Control Room Mono sum check (`stereo_width = 0.0`)
    #[serde(default)]
    pub mono_sum: bool,
    /// Show & Snapshot Memory metadata
    #[serde(default = "default_show_name")]
    pub show_name: String,
    #[serde(default = "default_vca_groups")]
    pub vca_groups: Vec<VcaGroupModel>,
    #[serde(default = "default_mix_buses")]
    pub mix_buses: Vec<MixBusModel>,
    #[serde(default)]
    pub mute_groups: [bool; 4],
    #[serde(default)]
    pub memories: Vec<ShowMemory>,
    #[serde(default)]
    pub active_memory_idx: Option<usize>,
    /// Global Broadcast Tallies & Alignment Oscillator
    #[serde(default)]
    pub talkback_active: bool,
    #[serde(default)]
    pub emergency_mute: bool,
    #[serde(default)]
    pub test_tone_enabled: bool,
    #[serde(default = "default_tone_hz")]
    pub test_tone_hz: f64,
    #[serde(default = "default_tone_db")]
    pub test_tone_db: f64,
    /// Broadcast Protection Suite (Smart AGC + Quality Gate + Clean Standby Gate)
    #[serde(default)]
    pub smart_agc_enabled: bool,
    #[serde(default = "default_agc_target")]
    pub smart_agc_target_rms_db: f64,
    #[serde(default = "default_agc_boost")]
    pub smart_agc_max_boost_db: f64,
    #[serde(default = "default_agc_cut")]
    pub smart_agc_max_cut_db: f64,
    #[serde(default)]
    pub quality_gate_enabled: bool,
    #[serde(default = "default_quality_score")]
    pub quality_gate_min_score: f64,
    #[serde(default = "default_true")]
    pub quality_gate_feedback_protect: bool,
    #[serde(default = "default_true")]
    pub quality_gate_clip_protect: bool,
    #[serde(default)]
    pub standby_gate_enabled: bool,
    #[serde(default = "default_standby_thresh")]
    pub standby_gate_threshold_db: f64,
    #[serde(default = "default_standby_hold")]
    pub standby_gate_hold_ms: f64,
    /// Loudness Compliance Target (`0`: EBU -23, `1`: ATSC -24, `2`: LIVE -16, `3`: STREAM -14)
    #[serde(default)]
    pub loudness_target_preset: u8,
    /// Interactive UI Zoom factor (`0.85..=1.50`, default `1.0` = 100%)
    #[serde(default = "default_ui_zoom")]
    pub ui_zoom: f32,
    /// Broadcast Spectrum Meter Bridge mode (`0` = HYBRID, `1` = CURVE, `2` = SEG LED)
    #[serde(default)]
    pub spectrum_mode: u8,
    /// When a real >2ch sound card (5.1 / 7.1) is present, expand into discrete mono rails.
    #[serde(default = "default_true")]
    pub multichannel_discrete_mode: bool,
    /// Dedicated pre-rail OBS / Livestream output bus (immune to room monitor mute/dim).
    #[serde(default = "default_true")]
    pub stream_enabled: bool,
    #[serde(default)]
    pub stream_endpoint_id: Option<String>,
    #[serde(default)]
    pub stream_gain_db: f64,
    #[serde(default = "default_stream_ceiling")]
    pub stream_limiter_ceiling_db: f64,
    /// Broadcast Loudness Ride: constant-LUFS gain rider on the OBS/stream bus.
    #[serde(default = "default_stream_loudness_rider")]
    pub stream_loudness_rider: bool,
    /// OBS/stream loudness ride target (LUFS).
    #[serde(default = "default_stream_loudness_target_lufs")]
    pub stream_loudness_target_lufs: f64,
    /// Rider maximum boost authority (dB).
    #[serde(default = "default_stream_rider_max_boost_db")]
    pub stream_rider_max_boost_db: f64,
    /// Rider maximum cut authority (dB).
    #[serde(default = "default_stream_rider_max_cut_db")]
    pub stream_rider_max_cut_db: f64,
    /// Studio Lossless WAV Recorder settings.
    #[serde(default = "default_record_dir")]
    pub record_dir: String,
    #[serde(default)]
    pub record_format: RecordFormat,
    #[serde(default)]
    pub record_source: RecordSource,
    #[serde(default)]
    pub link_rec_with_obs: bool,
    /// OBS WebSocket v5 remote control settings (encrypted at rest via Windows DPAPI).
    #[serde(default = "default_obs_host")]
    pub obs_host: String,
    #[serde(default = "default_obs_port")]
    pub obs_port: u16,
    #[serde(default)]
    pub obs_password: String,
    /// Dedicated PFL / Cue headphone monitor output (`HKM-001`, None = meter only).
    #[serde(default)]
    pub cue_endpoint_id: Option<String>,
    #[serde(default)]
    pub cue_gain_db: f64,
    /// Explicit Solo-In-Place arm switch (`false` = strictly safe non-destructive PFL Cue).
    #[serde(default)]
    pub sip_mode_armed: bool,
    /// Operator-designated failover speaker (`HKM-007`, None = fail silent + alarm).
    #[serde(default)]
    pub failover_endpoint_id: Option<String>,
    #[serde(default)]
    pub allow_default_failover: bool,
    /// Center/LFE discrete jack split crossover frequency in Hz (default 120 Hz).
    #[serde(default = "default_center_lfe_hz")]
    pub center_lfe_xover_hz: f64,
    /// Schema/profile migration revision for persisted console sessions (`2` = full-range opt-in limiter + clean-punch).
    #[serde(default)]
    pub audio_profile_rev: u32,
}

impl Default for ConsoleState {
    fn default() -> Self {
        ConsoleState {
            source_mode: "desktop-audio".into(),
            channels: Vec::new(), // Populated strictly from real detected hardware inputs!
            dsp_bypassed: false,
            input_trim_db: 0.0,
            master_output_gain_db: 0.0,
            stereo_width: 1.0,
            polarity_inverted: false,
            master_delay_ms: 0.0,
            mains_hum_notch: "off".into(),
            dc_blocker_enabled: true,
            clarity: ClarityModel::default(),
            gate_enabled: false,
            gate_threshold_db: -50.0,
            gate_range_db: -30.0,
            de_esser_enabled: false,
            de_esser_hz: 6500.0,
            de_esser_threshold_db: -22.0,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 2.5,
            comp_attack_ms: 12.0,
            comp_release_ms: 140.0,
            comp_makeup_db: 0.0,
            limiter_enabled: true,
            limiter_ceiling_db: -0.3,
            limiter_release_ms: 80.0,
            zero_latency_mode: true,
            auto_input_align: true,
            geq31_enabled: false,
            geq31_gains: vec![0.0; 31],
            zones: Vec::new(), // Populated strictly from real detected hardware speakers!
            output_endpoint_id: String::new(),
            exclusive_mode: false,
            isolation_enabled: true,
            monitor_gain_db: 0.0,
            monitor_muted: false,
            dim_active: false,
            mono_sum: false,
            show_name: default_show_name(),
            vca_groups: default_vca_groups(),
            mix_buses: default_mix_buses(),
            mute_groups: [false; 4],
            memories: Vec::new(),
            active_memory_idx: None,
            talkback_active: false,
            emergency_mute: false,
            test_tone_enabled: false,
            test_tone_hz: 1000.0,
            test_tone_db: -18.0,
            smart_agc_enabled: false,
            smart_agc_target_rms_db: -18.0,
            smart_agc_max_boost_db: 6.0,
            smart_agc_max_cut_db: 12.0,
            quality_gate_enabled: false,
            quality_gate_min_score: 80.0,
            quality_gate_feedback_protect: true,
            quality_gate_clip_protect: true,
            standby_gate_enabled: false,
            standby_gate_threshold_db: -58.0,
            standby_gate_hold_ms: 2000.0,
            loudness_target_preset: 0,
            ui_zoom: 1.0,
            spectrum_mode: 0,
            multichannel_discrete_mode: true,
            stream_enabled: true,
            stream_endpoint_id: None,
            stream_gain_db: 0.0,
            stream_limiter_ceiling_db: -1.0,
            stream_loudness_rider: true,
            stream_loudness_target_lufs: -16.0,
            stream_rider_max_boost_db: 6.0,
            stream_rider_max_cut_db: 12.0,
            record_dir: default_record_dir(),
            record_format: RecordFormat::Wav24Bit,
            record_source: RecordSource::MasterMix,
            link_rec_with_obs: false,
            obs_host: default_obs_host(),
            obs_port: default_obs_port(),
            obs_password: String::new(),
            cue_endpoint_id: None,
            cue_gain_db: 0.0,
            sip_mode_armed: false,
            failover_endpoint_id: None,
            allow_default_failover: false,
            center_lfe_xover_hz: default_center_lfe_hz(),
            afs: AfsModel::default(),
            audio_profile_rev: 4,
        }
    }
}

impl ConsoleState {
    /// Synchronize `channels` and `zones` strictly against the REAL currently available
    /// Windows WASAPI / ASIO hardware devices. Zero hardcoded or disconnected endpoints
    /// ever appear, while preserving saved per-device EQ/Crossover/FIR/Delay/Mix settings!
    pub fn sync_with_hardware_devices(&mut self, devices: &[EngineDeviceInfo]) {
        // 1. REAL AVAILABLE INPUTS (Desktop Loopback if render exists + all real capture devices)
        let prev_channels = std::mem::take(&mut self.channels);
        let has_render = devices.iter().any(|d| d.direction == "render");

        let mut real_inputs: Vec<(String, String)> = Vec::new();
        if has_render {
            real_inputs.push((
                crate::engine::io::DESKTOP_LOOPBACK_ID.to_string(),
                "PC Desktop Audio".to_string(),
            ));
        }
        for d in devices.iter().filter(|d| d.direction == "capture") {
            real_inputs.push((d.id.clone(), d.label.clone()));
        }

        let had_any_unmuted = prev_channels.iter().any(|c| !c.mute);
        for (idx, (id, label)) in real_inputs.into_iter().enumerate() {
            if let Some(mut existing) = prev_channels
                .iter()
                .find(|c| c.hardware_input_id == id)
                .cloned()
            {
                existing.id = format!("ch-{}", idx + 1);
                existing.name = label;
                self.channels.push(existing);
            } else {
                let unmuted = if had_any_unmuted { false } else { idx == 0 };
                self.channels
                    .push(ChannelModel::from_hardware(idx, id, label, unmuted));
            }
        }
        // Guarantee at least the first real input is active if all were muted after device unplug
        if !self.channels.is_empty() && self.channels.iter().all(|c| c.mute) {
            self.channels[0].mute = false;
        }

        // 2. REAL AVAILABLE OUTPUTS / SPEAKERS (only real detected render devices!)
        let prev_zones = std::mem::take(&mut self.zones);
        let mut renders: Vec<&EngineDeviceInfo> =
            devices.iter().filter(|d| d.direction == "render").collect();
        // Put system default speaker first for clean UX
        renders.sort_by_key(|d| (!d.is_default, d.label.to_lowercase()));

        // Resolve active Primary Speaker endpoint strictly to an available real device
        let primary_valid = !self.output_endpoint_id.is_empty()
            && self.output_endpoint_id != "default"
            && renders.iter().any(|d| d.id == self.output_endpoint_id);
        if !primary_valid {
            if let Some(first) = renders.first() {
                self.output_endpoint_id = first.id.clone();
            } else {
                self.output_endpoint_id.clear();
            }
        }

        let in_count = self.channels.len().max(1);
        for dev in renders {
            let is_primary = dev.id == self.output_endpoint_id;
            let hw_ch = dev.channels.max(2);
            let hw_sr = dev.sample_rate.max(44_100);
            let is_vcab = crate::engine::graph::is_virtual_cable_label(&dev.label);

            if !is_vcab && hw_ch > 2 && self.multichannel_discrete_mode {
                let count = (hw_ch as usize).min(16);
                for ch_idx in 0..count {
                    let prefix = format!("ch-{}-", ch_idx + 1);
                    let idx_next = self.zones.len();
                    if let Some(mut existing) = prev_zones
                        .iter()
                        .find(|z| {
                            z.hardware_output_id == dev.id
                                && z.output_channel_pair.starts_with(&prefix)
                        })
                        .cloned()
                    {
                        let fresh = ZoneModel::from_discrete_channel(
                            idx_next, dev, ch_idx, is_primary, in_count,
                        );
                        existing.id = format!("out-{}", idx_next + 1);
                        existing.name = fresh.name;
                        existing.hw_channels = hw_ch;
                        existing.hw_sample_rate = hw_sr;
                        if is_primary {
                            existing.routed_enabled = true;
                            if ch_idx < 2 {
                                existing.role = "main-lr".into();
                            }
                        } else if existing.role == "main-lr" {
                            existing.role = "aux".into();
                        }
                        existing.matrix_sends_db.resize(in_count, -96.0);
                        self.zones.push(existing);
                    } else {
                        self.zones.push(ZoneModel::from_discrete_channel(
                            idx_next, dev, ch_idx, is_primary, in_count,
                        ));
                    }
                }
            } else if !is_vcab && hw_ch > 2 {
                let pair_count = (hw_ch as usize).min(16).div_ceil(2);
                for p_idx in 0..pair_count {
                    let c0 = p_idx * 2;
                    let c1 = c0 + 1;
                    let pair_code = if p_idx == 0 {
                        String::new()
                    } else {
                        format!("channels-{c0}-{c1}")
                    };
                    let idx_next = self.zones.len();
                    if let Some(mut existing) = prev_zones
                        .iter()
                        .find(|z| {
                            z.hardware_output_id == dev.id && z.output_channel_pair == pair_code
                        })
                        .cloned()
                    {
                        existing.id = format!("out-{}", idx_next + 1);
                        existing.name = if p_idx == 0 {
                            dev.label.clone()
                        } else {
                            format!("{} · Ch {}-{}", dev.label, c0 + 1, c1 + 1)
                        };
                        existing.hw_channels = hw_ch;
                        existing.hw_sample_rate = hw_sr;
                        if is_primary && p_idx == 0 {
                            existing.routed_enabled = true;
                            existing.role = "main-lr".into();
                        } else if existing.role == "main-lr" {
                            existing.role = "aux".into();
                        }
                        existing.matrix_sends_db.resize(in_count, -96.0);
                        self.zones.push(existing);
                    } else {
                        let mut z = ZoneModel::from_hardware_device(
                            idx_next,
                            dev,
                            is_primary && p_idx == 0,
                            in_count,
                        );
                        z.output_channel_pair = pair_code;
                        if p_idx > 0 {
                            z.name = format!("{} · Ch {}-{}", dev.label, c0 + 1, c1 + 1);
                        }
                        self.zones.push(z);
                    }
                }
            } else {
                let idx_next = self.zones.len();
                if let Some(mut existing) = prev_zones
                    .iter()
                    .find(|z| {
                        z.hardware_output_id == dev.id
                            && !z.output_channel_pair.starts_with("ch-")
                            && !z.output_channel_pair.starts_with("channels-")
                    })
                    .or_else(|| {
                        prev_zones
                            .iter()
                            .find(|z| z.hardware_output_id == dev.id)
                    })
                    .cloned()
                {
                    existing.id = format!("out-{}", idx_next + 1);
                    existing.name = dev.label.clone();
                    existing.hw_channels = hw_ch;
                    existing.hw_sample_rate = hw_sr;
                    existing.output_channel_pair.clear();
                    if is_primary {
                        existing.routed_enabled = true;
                        existing.role = "main-lr".into();
                    } else if existing.role == "main-lr" {
                        existing.role = "aux".into();
                    }
                    existing.matrix_sends_db.resize(in_count, -96.0);
                    self.zones.push(existing);
                } else {
                    self.zones.push(ZoneModel::from_hardware_device(
                        idx_next, dev, is_primary, in_count,
                    ));
                }
            }
        }
    }

    /// Promote one real detected output speaker to be the Primary Master DAC.
    pub fn set_primary_speaker(&mut self, endpoint_id: &str) {
        self.output_endpoint_id = endpoint_id.to_string();
        for z in &mut self.zones {
            if z.hardware_output_id == endpoint_id {
                z.routed_enabled = true;
                let keep_discrete_role = discrete_channel_prefix(&z.output_channel_pair)
                    .map(|p| p != "ch-1-" && p != "ch-2-")
                    .unwrap_or(false);
                if !keep_discrete_role {
                    z.role = "main-lr".into();
                }
            } else if z.role == "main-lr" {
                z.role = "aux".into();
            }
        }
    }

    pub fn is_virtual_cable_in_use_as_input(
        &self,
        render_label: &str,
        devices: &[EngineDeviceInfo],
    ) -> bool {
        let rl = render_label.to_ascii_lowercase();
        let is_vcab = rl.contains("cable in")
            || rl.contains("vb-audio")
            || rl.contains("vbaudio")
            || rl.contains("voicemeeter")
            || rl.contains("virtual audio")
            || rl.contains("virtual cable");
        if !is_vcab {
            return false;
        }
        let active_cap_ids: Vec<&str> = self
            .channels
            .iter()
            .map(|c| c.hardware_input_id.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        if active_cap_ids.is_empty() {
            return false;
        }
        for dev in devices {
            if dev.direction != "capture" || !active_cap_ids.contains(&dev.id.as_str()) {
                continue;
            }
            let cl = dev.label.to_ascii_lowercase();
            // Any VB-Audio standard CABLE Output pairs with CABLE Input / 16ch
            if (rl.contains("vb-audio") || rl.contains("cable in"))
                && (cl.contains("vb-audio") || cl.contains("cable out"))
            {
                return true;
            }
            if rl.contains("voicemeeter") && cl.contains("voicemeeter") {
                return true;
            }
            if rl.contains("virtual audio cable") && cl.contains("virtual audio cable") {
                return true;
            }
        }
        false
    }

    pub fn auto_select_obs_virtual_cable(&mut self, devices: &[EngineDeviceInfo]) -> Option<String> {
        let matched = devices.iter().find(|d| {
            if d.direction != "render" {
                return false;
            }
            if self.is_virtual_cable_in_use_as_input(&d.label, devices) {
                return false;
            }
            let l = d.label.to_ascii_lowercase();
            l.contains("cable input")
                || l.contains("vb-audio")
                || l.contains("vbaudio")
                || l.contains("voicemeeter")
                || l.contains("virtual audio")
                || l.contains("blackhole")
                || l.contains("obs")
        });
        if let Some(dev) = matched {
            self.stream_endpoint_id = Some(dev.id.clone());
            self.stream_enabled = true;
            Some(dev.label.clone())
        } else {
            None
        }
    }
    pub fn ensure_vca_defaults(&mut self) {
        if self.vca_groups.len() < 4 {
            let defs = default_vca_groups();
            for item in defs.into_iter().take(4).skip(self.vca_groups.len()) {
                self.vca_groups.push(item);
            }
        }
        self.vca_groups.truncate(4);
    }

    pub fn ensure_bus_defaults(&mut self) {
        if self.mix_buses.len() < 8 {
            let defs = default_mix_buses();
            for item in defs.into_iter().take(8).skip(self.mix_buses.len()) {
                self.mix_buses.push(item);
            }
        }
        self.mix_buses.truncate(8);
        for ch in &mut self.channels {
            if ch.bus_sends_db.len() < 8 {
                ch.bus_sends_db.resize(8, -96.0);
            }
        }
        for z in &mut self.zones {
            if z.matrix_bus_sends_db.len() < 8 {
                z.matrix_bus_sends_db.resize(8, -96.0);
            }
        }
    }

    /// 1-click parallel architecture preset matching:
    /// `Inputs -> Mixer -> 5+ Independent Output Buses -> Per-Speaker [DSP -> EQ -> Xover -> Amp -> Speaker]`
    pub fn apply_five_bus_parallel_split(&mut self) {
        self.ensure_bus_defaults();
        let bus_count = self.zones.len().clamp(5, 8);
        for (bi, b) in self.mix_buses.iter_mut().enumerate() {
            if bi < bus_count {
                b.mute = false;
                b.assign_main = false;
                b.level_db = 0.0;
            }
        }
        for ch in &mut self.channels {
            if ch.bus_sends_db.len() < 8 {
                ch.bus_sends_db.resize(8, -96.0);
            }
            if !ch.mute {
                for slot in ch.bus_sends_db.iter_mut().take(bus_count) {
                    if *slot <= -79.0 {
                        *slot = 0.0;
                    }
                }
            }
        }
        for (zi, z) in self.zones.iter_mut().enumerate() {
            if zi < 8 {
                z.routed_enabled = true;
                z.matrix_enabled = false;
                z.bus_source = Some(zi as u8);
            }
        }
    }

    pub fn capture_memory(&self, name: String, notes: String) -> ShowMemory {
        ShowMemory {
            name,
            notes,
            channels: self.channels.clone(),
            vca_groups: self.vca_groups.clone(),
            mix_buses: self.mix_buses.clone(),
            mute_groups: self.mute_groups,
            dsp_bypassed: self.dsp_bypassed,
            input_trim_db: self.input_trim_db,
            master_output_gain_db: self.master_output_gain_db,
            stereo_width: self.stereo_width,
            polarity_inverted: self.polarity_inverted,
            master_delay_ms: self.master_delay_ms,
            mains_hum_notch: self.mains_hum_notch.clone(),
            dc_blocker_enabled: self.dc_blocker_enabled,
            clarity: self.clarity.clone(),
            afs: self.afs.clone(),
            gate_enabled: self.gate_enabled,
            gate_threshold_db: self.gate_threshold_db,
            gate_range_db: self.gate_range_db,
            de_esser_enabled: self.de_esser_enabled,
            de_esser_hz: self.de_esser_hz,
            de_esser_threshold_db: self.de_esser_threshold_db,
            comp_enabled: self.comp_enabled,
            comp_threshold_db: self.comp_threshold_db,
            comp_ratio: self.comp_ratio,
            comp_attack_ms: self.comp_attack_ms,
            comp_release_ms: self.comp_release_ms,
            comp_makeup_db: self.comp_makeup_db,
            limiter_enabled: self.limiter_enabled,
            limiter_ceiling_db: self.limiter_ceiling_db,
            limiter_release_ms: self.limiter_release_ms,
            zero_latency_mode: self.zero_latency_mode,
            auto_input_align: self.auto_input_align,
            geq31_enabled: self.geq31_enabled,
            geq31_gains: self.geq31_gains.clone(),
            zones: self.zones.clone(),
        }
    }

    /// Recall a ShowMemory safely onto live hardware channels/speakers WITHOUT
    /// touching `output_endpoint_id` or `exclusive_mode` (live audio uninterrupted!).
    pub fn recall_memory(&mut self, mem: &ShowMemory, scope: &RecallScope) {
        if scope.mix {
            for (idx, ch) in self.channels.iter_mut().enumerate() {
                let src = mem
                    .channels
                    .iter()
                    .find(|c| !c.hardware_input_id.is_empty() && c.hardware_input_id == ch.hardware_input_id)
                    .or_else(|| mem.channels.get(idx));
                if let Some(s) = src {
                    ch.gain_db = s.gain_db;
                    ch.fader_db = s.fader_db;
                    ch.mute = s.mute;
                    ch.solo = s.solo;
                    ch.pad_db = s.pad_db;
                    ch.polarity_inverted = s.polarity_inverted;
                    ch.hpf_hz = s.hpf_hz;
                    ch.pan = s.pan;
                    ch.comp_enabled = s.comp_enabled;
                    ch.comp_threshold_db = s.comp_threshold_db;
                    ch.comp_ratio = s.comp_ratio;
                    ch.eq_low_db = s.eq_low_db;
                    ch.eq_mid_db = s.eq_mid_db;
                    ch.eq_mid_freq_hz = s.eq_mid_freq_hz;
                    ch.eq_high_db = s.eq_high_db;
                    ch.fx_enabled = s.fx_enabled;
                    ch.fx_slots = s.fx_slots.clone();
                    ch.color_tag = s.color_tag.clone();
                    ch.vca_group = s.vca_group;
                    ch.dyn_pre_eq = s.dyn_pre_eq;
                    ch.assign_main = s.assign_main;
                    ch.mute_group = s.mute_group;
                    ch.bus_sends_db = if s.bus_sends_db.is_empty() {
                        vec![-96.0; 8]
                    } else {
                        let mut v = s.bus_sends_db.clone();
                        if v.len() < 8 {
                            v.resize(8, -96.0);
                        }
                        v
                    };
                    ch.comp_attack_ms = s.comp_attack_ms;
                    ch.comp_release_ms = s.comp_release_ms;
                    ch.comp_makeup_db = s.comp_makeup_db;
                }
            }
            if mem.vca_groups.len() == 4 {
                self.vca_groups = mem.vca_groups.clone();
            }
            if mem.mix_buses.len() == 4 {
                self.mix_buses = mem.mix_buses.clone();
            }
            self.mute_groups = mem.mute_groups;
            self.master_output_gain_db = mem.master_output_gain_db;
            self.input_trim_db = mem.input_trim_db;
        }
        if scope.dsp {
            self.dsp_bypassed = mem.dsp_bypassed;
            self.stereo_width = mem.stereo_width;
            self.polarity_inverted = mem.polarity_inverted;
            self.master_delay_ms = mem.master_delay_ms;
            self.mains_hum_notch = mem.mains_hum_notch.clone();
            self.dc_blocker_enabled = mem.dc_blocker_enabled;
            self.clarity = mem.clarity.clone();
            self.afs = mem.afs.clone();
            self.gate_enabled = mem.gate_enabled;
            self.gate_threshold_db = mem.gate_threshold_db;
            self.gate_range_db = mem.gate_range_db;
            self.de_esser_enabled = mem.de_esser_enabled;
            self.de_esser_hz = mem.de_esser_hz;
            self.de_esser_threshold_db = mem.de_esser_threshold_db;
            self.comp_enabled = mem.comp_enabled;
            self.comp_threshold_db = mem.comp_threshold_db;
            self.comp_ratio = mem.comp_ratio;
            self.comp_attack_ms = mem.comp_attack_ms;
            self.comp_release_ms = mem.comp_release_ms;
            self.comp_makeup_db = mem.comp_makeup_db;
            self.limiter_enabled = mem.limiter_enabled;
            self.limiter_ceiling_db = mem.limiter_ceiling_db;
            self.limiter_release_ms = mem.limiter_release_ms;
            self.zero_latency_mode = mem.zero_latency_mode;
            self.auto_input_align = mem.auto_input_align;
            self.geq31_enabled = mem.geq31_enabled;
            if mem.geq31_gains.len() >= 31 {
                self.geq31_gains = mem.geq31_gains[..31].to_vec();
            }
        }
        if scope.output_eq_xover || scope.routing_matrix {
            for (idx, z) in self.zones.iter_mut().enumerate() {
                let z_prefix = discrete_channel_prefix(&z.output_channel_pair);
                let src = mem
                    .zones
                    .iter()
                    .find(|mz| {
                        !mz.hardware_output_id.is_empty()
                            && mz.hardware_output_id == z.hardware_output_id
                            && match (&z_prefix, discrete_channel_prefix(&mz.output_channel_pair)) {
                                (Some(a), Some(b)) => a == &b,
                                _ => mz.output_channel_pair == z.output_channel_pair,
                            }
                    })
                    .or_else(|| {
                        mem.zones.iter().find(|mz| {
                            !mz.hardware_output_id.is_empty()
                                && mz.hardware_output_id == z.hardware_output_id
                        })
                    })
                    .or_else(|| mem.zones.get(idx));
                if let Some(sz) = src {
                    if scope.output_eq_xover {
                        z.eq_enabled = sz.eq_enabled;
                        z.eq_bands = sz.eq_bands.clone();
                        let prot_locked = scope.protection_safe && z.protection.enabled;
                        if !prot_locked {
                            z.xover_enabled = sz.xover_enabled;
                            z.hpf_enabled = sz.hpf_enabled;
                            z.hpf_hz = sz.hpf_hz;
                            z.hpf_lr24 = sz.hpf_lr24;
                            z.hpf_slope = sz.hpf_slope.clone();
                            z.lpf_enabled = sz.lpf_enabled;
                            z.lpf_hz = sz.lpf_hz;
                            z.lpf_lr24 = sz.lpf_lr24;
                            z.lpf_slope = sz.lpf_slope.clone();
                            z.limiter_enabled = sz.limiter_enabled;
                            z.limiter_ceiling_db = sz.limiter_ceiling_db;
                        } else {
                            // Keep active loudspeaker protection parameters untouched during scene recall (`F-2`).
                            z.hpf_hz = sz.hpf_hz.max(z.protection.min_hpf_hz);
                        }
                        z.phase_ap = sz.phase_ap;
                        z.three_way_enabled = sz.three_way_enabled;
                        z.three_way_sub_mid_hz = sz.three_way_sub_mid_hz;
                        z.three_way_mid_high_hz = sz.three_way_mid_high_hz;
                        z.three_way_sub_gain_db = sz.three_way_sub_gain_db;
                        z.three_way_mid_gain_db = sz.three_way_mid_gain_db;
                        z.three_way_high_gain_db = sz.three_way_high_gain_db;
                        z.three_way_sub_mute = sz.three_way_sub_mute;
                        z.three_way_mid_mute = sz.three_way_mid_mute;
                        z.three_way_high_mute = sz.three_way_high_mute;
                        z.three_way_sub_solo = sz.three_way_sub_solo;
                        z.three_way_mid_solo = sz.three_way_mid_solo;
                        z.three_way_high_solo = sz.three_way_high_solo;
                        z.super_bass_enabled = sz.super_bass_enabled;
                        z.super_bass_boost_db = sz.super_bass_boost_db;
                        z.super_bass_mode = sz.super_bass_mode;
                        z.super_bass_hpf_hz = sz.super_bass_hpf_hz;
                        z.delay_ms = sz.delay_ms;
                        z.delay_locked = sz.delay_locked;
                        z.level_db = sz.level_db;
                    }
                    if scope.routing_matrix {
                        z.matrix_enabled = sz.matrix_enabled;
                        z.matrix_sends_db = sz.matrix_sends_db.clone();
                        z.matrix_sends_db.resize(self.channels.len().max(1), -96.0);
                        z.matrix_bus_sends_db = if sz.matrix_bus_sends_db.is_empty() {
                            vec![-96.0; 8]
                        } else {
                            let mut v = sz.matrix_bus_sends_db.clone();
                            if v.len() < 8 {
                                v.resize(8, -96.0);
                            }
                            v
                        };
                        z.bus_source = sz.bus_source;
                    }
                    if scope.dsp {
                        z.dsp = sz.dsp.clone();
                    }
                }
            }
        }
    }

    pub fn apply_broadcast_template(&mut self, template_id: &str) {
        match template_id {
            "worship-live" => {
                self.clarity = ClarityModel::preset("live-worship");
                self.comp_enabled = true;
                self.comp_threshold_db = -18.0;
                self.comp_ratio = 2.5;
                self.comp_attack_ms = 14.0;
                self.comp_makeup_db = 1.5;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -1.0;
                self.smart_agc_enabled = true;
                self.smart_agc_target_rms_db = -16.0;
                self.loudness_target_preset = 2;
            }
            "broadcast-speech" => {
                self.clarity = ClarityModel::preset("broadcast-voice");
                self.de_esser_enabled = true;
                self.de_esser_hz = 6200.0;
                self.de_esser_threshold_db = -22.0;
                self.comp_enabled = true;
                self.comp_threshold_db = -20.0;
                self.comp_ratio = 3.2;
                self.comp_attack_ms = 8.0;
                self.comp_makeup_db = 2.0;
                self.gate_enabled = true;
                self.gate_threshold_db = -48.0;
                self.smart_agc_enabled = true;
                self.smart_agc_target_rms_db = -23.0;
                self.loudness_target_preset = 0;
            }
            "concert-full" => {
                self.clarity = ClarityModel::preset("studio-clarity");
                self.comp_enabled = true;
                self.comp_threshold_db = -15.0;
                self.comp_ratio = 2.0;
                self.comp_attack_ms = 22.0;
                self.comp_makeup_db = 1.0;
                self.gate_enabled = false;
                self.de_esser_enabled = false;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -0.8;
                self.loudness_target_preset = 2;
            }
            "club-superbass" => {
                self.clarity = ClarityModel::preset("club-bass");
                self.comp_enabled = true;
                self.comp_threshold_db = -14.0;
                self.comp_ratio = 2.8;
                self.comp_attack_ms = 18.0;
                self.comp_release_ms = 110.0;
                self.comp_makeup_db = 1.5;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -0.6;
                self.loudness_target_preset = 2;
                if let Some(z) = self.zones.first_mut() {
                    z.apply_super_bass_preset("earthquake");
                }
            }
            "pa-sub-split" => {
                self.clarity = ClarityModel::preset("live-pa");
                self.comp_enabled = true;
                self.comp_threshold_db = -16.0;
                self.comp_ratio = 2.4;
                self.comp_attack_ms = 16.0;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -1.0;
                self.loudness_target_preset = 2;
                let pri_ep = self.output_endpoint_id.clone();
                let mut assigned_sub = false;
                for z in &mut self.zones {
                    if z.hardware_output_id == pri_ep {
                        z.apply_xover_driver_preset("tops-80");
                    } else if !assigned_sub {
                        z.routed_enabled = true;
                        z.apply_xover_driver_preset("sub-18");
                        z.apply_super_bass_preset("earthquake");
                        assigned_sub = true;
                    }
                }
            }
            _ => {
                self.reset_clean_unity();
                self.clarity = ClarityModel::preset("reference-pure");
                self.gate_enabled = false;
                self.de_esser_enabled = false;
                self.smart_agc_enabled = false;
                self.quality_gate_enabled = false;
                self.standby_gate_enabled = false;
            }
        }
    }

    /// 1-click Master 31-Band Graphic EQ presets.
    pub fn apply_geq31_preset(&mut self, preset_id: &str) {
        if self.geq31_gains.len() < 31 {
            self.geq31_gains.resize(31, 0.0);
        }
        self.geq31_gains.fill(0.0);
        if preset_id == "flat" {
            self.geq31_enabled = false;
            return;
        }
        self.geq31_enabled = true;
        let curve: [f64; 31] = match preset_id {
            "harman-live" => [
                0.5, 1.5, 2.5, 3.0, 2.5, 1.5, 0.5, 0.0, -0.5, -1.0, -1.5, -1.0, -0.5, 0.0, 0.0,
                0.0, 0.5, 0.5, 1.0, 1.5, 1.5, 1.0, 1.5, 1.5, 1.0, 1.0, 0.5, 0.5, 0.0, 0.0, -0.5,
            ],
            "deep-bass" => [
                1.0, 2.5, 4.5, 5.5, 5.0, 3.5, 2.0, 0.5, -0.5, -1.5, -2.0, -1.5, -0.5, 0.0, 0.0,
                0.0, 0.0, 0.5, 0.5, 1.0, 1.5, 1.5, 1.0, 1.5, 2.0, 1.5, 1.0, 0.5, 0.0, 0.0, 0.0,
            ],
            "vocal-clarity" => [
                -4.0, -3.5, -3.0, -2.0, -1.5, -1.0, -0.5, -0.5, -1.0, -1.5, -2.0, -2.0, -1.5, -0.5,
                0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 2.5, 2.0, 1.5, 1.5, 1.0, 0.5, 0.0, 0.0, 0.0, 0.0,
            ],
            "de-mud" => [
                0.0, 0.0, 0.5, 0.5, 0.0, 0.0, -0.5, -1.5, -2.5, -3.5, -3.0, -2.0, -1.0, 0.0, 0.0,
                0.5, 0.5, 1.0, 1.0, 1.5, 1.5, 1.0, 1.0, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0,
            ],
            "warm-acoustic" => [
                0.0, 0.5, 1.5, 2.5, 2.5, 2.0, 1.5, 1.0, 0.5, 0.0, 0.0, 0.0, -0.5, -0.5, 0.0, 0.0,
                -0.5, -1.0, -1.0, -0.5, 0.0, 0.5, 0.5, 1.0, 1.5, 1.5, 1.0, 0.5, 0.0, 0.0, 0.0,
            ],
            _ => [0.0; 31],
        };
        self.geq31_gains.copy_from_slice(&curve);
    }

    /// 1-click Master Bus Dynamics presets.
    pub fn apply_dynamics_preset(&mut self, preset_id: &str) {
        match preset_id {
            "glue" => {
                self.comp_enabled = true;
                self.comp_threshold_db = -16.0;
                self.comp_ratio = 2.0;
                self.comp_attack_ms = 24.0;
                self.comp_release_ms = 140.0;
                self.comp_makeup_db = 1.0;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -1.0;
            }
            "broadcast" => {
                self.gate_enabled = true;
                self.gate_threshold_db = -50.0;
                self.de_esser_enabled = true;
                self.de_esser_hz = 6400.0;
                self.de_esser_threshold_db = -22.0;
                self.comp_enabled = true;
                self.comp_threshold_db = -20.0;
                self.comp_ratio = 3.2;
                self.comp_attack_ms = 10.0;
                self.comp_release_ms = 110.0;
                self.comp_makeup_db = 2.0;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -1.0;
            }
            "concert" => {
                self.comp_enabled = true;
                self.comp_threshold_db = -14.0;
                self.comp_ratio = 2.4;
                self.comp_attack_ms = 20.0;
                self.comp_release_ms = 150.0;
                self.comp_makeup_db = 1.5;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -0.8;
            }
            "club" => {
                self.comp_enabled = true;
                self.comp_threshold_db = -13.0;
                self.comp_ratio = 3.0;
                self.comp_attack_ms = 15.0;
                self.comp_release_ms = 95.0;
                self.comp_makeup_db = 2.0;
                self.limiter_enabled = true;
                self.limiter_ceiling_db = -0.5;
            }
            _ => {
                self.gate_enabled = false;
                self.de_esser_enabled = false;
                self.comp_enabled = false;
                self.comp_makeup_db = 0.0;
            }
        }
    }

    pub fn reset_clean_unity(&mut self) {
        self.dsp_bypassed = false;
        self.input_trim_db = 0.0;
        self.master_output_gain_db = 0.0;
        self.stereo_width = 1.0;
        self.polarity_inverted = false;
        self.master_delay_ms = 0.0;
        self.clarity = ClarityModel::preset("reference-pure");
        self.gate_enabled = false;
        self.gate_threshold_db = -50.0;
        self.de_esser_enabled = false;
        self.comp_enabled = false;
        self.standby_gate_enabled = false;
        self.smart_agc_enabled = false;
        for ch in &mut self.channels {
            ch.gain_db = if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                0.0
            } else {
                24.0
            };
            ch.fader_db = 0.0;
            ch.pad_db = false;
        }
        // Clean reset = unity gains, NOT protection removal (audit D-1:
        // fail safe by default — a mandatory limiter is not a "colour").
        self.limiter_enabled = true;
        self.limiter_ceiling_db = -0.3;
        self.geq31_enabled = false;
        self.geq31_gains.fill(0.0);
        for z in &mut self.zones {
            z.level_db = 0.0;
            if !z.protection.enabled || z.protection.commissioning_override {
                z.limiter_enabled = false;
            }
            z.limiter_ceiling_db = -0.3;
            z.polarity_inverted = false;
            z.mute = false;
            z.standby = false;
        }
    }

    pub fn to_engine_config(&self) -> EngineConfig {
        let parse_filter = |s: &str| match s {
            "lowshelf" => EqFilterType::Lowshelf,
            "highshelf" => EqFilterType::Highshelf,
            "highpass" => EqFilterType::Highpass,
            "lowpass" => EqFilterType::Lowpass,
            "notch" => EqFilterType::Notch,
            "allpass" => EqFilterType::Allpass,
            _ => EqFilterType::Peaking,
        };

        let channels = self
            .channels
            .iter()
            .map(|c| {
                let mut slots = BTreeMap::new();
                for (k, v) in &c.fx_slots {
                    slots.insert(
                        k.clone(),
                        FxSlotState {
                            engaged: v.engaged,
                            params: v.params.clone(),
                        },
                    );
                }
                let (vca_db, vca_mute) = c
                    .vca_group
                    .and_then(|g| self.vca_groups.get(g as usize))
                    .map(|v| (v.fader_db, v.mute))
                    .unwrap_or((0.0, false));
                let eff_fader = (c.fader_db + vca_db).clamp(-48.0, 12.0);
                let eff_mute = c.mute || vca_mute;
                InputChannel {
                    id: c.id.clone(),
                    gain_db: c.gain_db,
                    fader_db: eff_fader,
                    mute: eff_mute,
                    solo: c.solo,
                    pad_db: c.pad_db,
                    polarity_inverted: c.polarity_inverted,
                    hpf_hz: c.hpf_hz,
                    pan: (c.pan * 100.0).clamp(-100.0, 100.0),
                    comp_enabled: Some(c.comp_enabled),
                    comp_threshold_db: Some(c.comp_threshold_db),
                    comp_ratio: Some(c.comp_ratio),
                    comp_attack_ms: Some(c.comp_attack_ms),
                    comp_release_ms: Some(c.comp_release_ms),
                    comp_makeup_db: Some(c.comp_makeup_db),
                    comp_auto_makeup: Some(false),
                    eq_low_db: c.eq_low_db,
                    eq_mid_db: c.eq_mid_db,
                    eq_mid_freq_hz: c.eq_mid_freq_hz,
                    eq_high_db: c.eq_high_db,
                    hardware_input_id: if c.hardware_input_id.is_empty() {
                        None
                    } else {
                        Some(c.hardware_input_id.clone())
                    },
                    fx_rack: Some(FxRackState {
                        enabled: c.fx_enabled,
                        slots,
                    }),
                    dyn_pre_eq: c.dyn_pre_eq,
                    input_delay_ms: c.input_delay_ms.clamp(0.0, 250.0),
                    assign_main: Some(c.assign_main),
                    mute_group: c.mute_group,
                    bus_sends_db: c.bus_sends_db.clone(),
                }
            })
            .collect();

        let mix_buses: Vec<MixBusConfig> = self
            .mix_buses
            .iter()
            .take(8)
            .map(|b| MixBusConfig {
                id: b.id.clone(),
                name: b.name.clone(),
                level_db: b.level_db,
                mute: b.mute,
                solo: b.solo,
                pan: b.pan,
                assign_main: b.assign_main,
                comp_enabled: b.comp_enabled,
                comp_threshold_db: b.comp_threshold_db,
                comp_ratio: b.comp_ratio,
                comp_attack_ms: b.comp_attack_ms,
                comp_release_ms: b.comp_release_ms,
                comp_makeup_db: b.comp_makeup_db,
            })
            .collect();

        let out_ep = if self.output_endpoint_id.is_empty() || self.output_endpoint_id == "default" {
            None
        } else {
            Some(self.output_endpoint_id.clone())
        };
        let jack_owner = out_ep.as_deref().unwrap_or("default");
        let mut verified_output_jack_ids: Vec<String> = Vec::new();
        let mut required_multichannels: u16 = 0;

        let zones = self
            .zones
            .iter()
            .map(|z| {
                let is_primary = z.hardware_output_id == self.output_endpoint_id;
                let active_route = is_primary || z.routed_enabled;
                let output_jack_id = if active_route && !z.output_channel_pair.is_empty() {
                    if let Some(rest) = z.output_channel_pair.strip_prefix("ch-") {
                        if let Some(ch_str) = rest.split('-').next() {
                            if let Ok(ch_num) = ch_str.parse::<u16>() {
                                required_multichannels = required_multichannels.max(ch_num);
                            }
                        }
                    } else if let Some(rest) = z.output_channel_pair.strip_prefix("channels-") {
                        if let Some((a, b)) = rest.split_once('-') {
                            if let (Ok(ca), Ok(cb)) = (a.parse::<u16>(), b.parse::<u16>()) {
                                required_multichannels = required_multichannels.max(ca.max(cb) + 1);
                            }
                        }
                    }
                    let jid = format!("{jack_owner}::jack::{}", z.output_channel_pair);
                    verified_output_jack_ids.push(jid.clone());
                    Some(jid)
                } else {
                    None
                };
                SpeakerZone {
                    id: z.id.clone(),
                    name: z.name.clone(),
                    role: z.role.clone(),
                    level_db: z.level_db,
                    delay_ms: z.delay_ms,
                    mute: z.mute || !active_route,
                    polarity_inverted: z.polarity_inverted,
                    eq_enabled: Some(z.eq_enabled),
                    eq_bands: z
                        .eq_bands
                        .iter()
                        .map(|b| EqBand {
                            enabled: b.enabled,
                            type_: parse_filter(&b.filter_type),
                            frequency: b.frequency,
                            gain_db: b.gain_db,
                            q: b.q,
                        })
                        .collect(),
                    crossover: Some(OutputCrossoverConfig {
                        enabled: z.xover_enabled,
                        hpf_enabled: z.hpf_enabled,
                        hpf_hz: z.hpf_hz,
                        hpf_slope: z.resolved_hpf_slope(),
                        lpf_enabled: z.lpf_enabled,
                        lpf_hz: z.lpf_hz,
                        lpf_slope: z.resolved_lpf_slope(),
                    }),
                    active_crossover: Some(ActiveCrossoverConfig {
                        enabled: z.three_way_enabled || z.super_bass_enabled,
                        sub_to_mid_hz: z.three_way_sub_mid_hz,
                        mid_to_high_hz: z.three_way_mid_high_hz,
                        sub: CrossoverBandConfig {
                            gain_db: z.three_way_sub_gain_db,
                            delay_ms: z.three_way_sub_delay_ms,
                            mute: z.three_way_sub_mute,
                            solo: z.three_way_sub_solo,
                            ..Default::default()
                        },
                        mid: CrossoverBandConfig {
                            gain_db: z.three_way_mid_gain_db,
                            delay_ms: z.three_way_mid_delay_ms,
                            mute: z.three_way_mid_mute,
                            solo: z.three_way_mid_solo,
                            ..Default::default()
                        },
                        high: CrossoverBandConfig {
                            gain_db: z.three_way_high_gain_db,
                            delay_ms: z.three_way_high_delay_ms,
                            mute: z.three_way_high_mute,
                            solo: z.three_way_high_solo,
                            ..Default::default()
                        },
                        super_bass: Some(SuperBassConfig {
                            enabled: z.super_bass_enabled,
                            boost_db: z.super_bass_boost_db,
                            mode: z.super_bass_mode,
                            sub_infrasound_hpf_hz: z.super_bass_hpf_hz,
                        }),
                    }),
                    phase_allpass: z.phase_ap.to_vec(),
                    fir: RailFirConfig {
                        enabled: z.fir_enabled && z.fir_kernel.is_some(),
                        kernel: z.fir_kernel.clone(),
                    },
                    matrix_enabled: z.matrix_enabled,
                    matrix_sends_db: z.matrix_sends_db.clone(),
                    matrix_bus_sends_db: z.matrix_bus_sends_db.clone(),
                    bus_source: z.bus_source,
                    dsp: Some(RailDspConfig {
                        enabled: z.dsp.enabled,
                        input_trim_db: z.dsp.input_trim_db,
                        stereo_width: if z.dsp.mono_sum { 0.0 } else { z.dsp.stereo_width },
                        gate_enabled: z.dsp.gate_enabled,
                        gate_threshold_db: z.dsp.gate_threshold_db,
                        gate_range_db: z.dsp.gate_range_db,
                        comp_enabled: z.dsp.comp_enabled,
                        comp_threshold_db: z.dsp.comp_threshold_db,
                        comp_ratio: z.dsp.comp_ratio,
                        comp_attack_ms: z.dsp.comp_attack_ms,
                        comp_release_ms: z.dsp.comp_release_ms,
                        comp_makeup_db: z.dsp.comp_makeup_db,
                        clarity: ClarityConfig {
                            enabled: z.dsp.clarity.enabled,
                            profile: z.dsp.clarity.profile.clone(),
                            de_mud_pct: z.dsp.clarity.de_mud_pct,
                            focus_pct: z.dsp.clarity.focus_pct,
                            air_silk_pct: z.dsp.clarity.air_silk_pct,
                            deep_bass_pct: z.dsp.clarity.deep_bass_pct,
                            glue_pct: z.dsp.clarity.glue_pct,
                            space_pct: z.dsp.clarity.space_pct,
                            small_speaker_guard: z.dsp.clarity.small_speaker_guard,
                            auto_loudness_match: z.dsp.clarity.auto_loudness_match,
                        },
                    }),
                    protection: Some(z.protection.clone()),
                    amp: Some(OutputAmpConfig {
                        limiter_enabled: z.limiter_enabled,
                        limiter_ceiling_db: z.limiter_ceiling_db,
                        // Decoupled rail release (never identical to the master limiter's
                        // time constants — cascaded identical limiters double-duck).
                        limiter_release_ms: 90.0,
                        standby: z.standby,
                    }),
                    hardware_output_id: if !active_route || z.hardware_output_id.is_empty() {
                        None
                    } else {
                        Some(z.hardware_output_id.clone())
                    },
                    output_jack_id: if active_route { output_jack_id } else { None },
                }
            })
            .collect();

        EngineConfig {
            schema_version: ENGINE_CONFIG_SCHEMA_VERSION,
            source_mode: self.source_mode.clone(),
            channels,
            mix_buses,
            mute_groups: self.mute_groups,
            dsp: DspConfig {
                bypassed: self.dsp_bypassed,
                input_trim_db: self.input_trim_db,
                hpf_enabled: false,
                hpf_hz: 20.0,
                lpf_enabled: false,
                lpf_hz: 20000.0,
                eq_bands: Vec::new(),
                compressor: CompressorConfig {
                    enabled: self.comp_enabled,
                    threshold_db: self.comp_threshold_db,
                    ratio: self.comp_ratio,
                    attack_ms: self.comp_attack_ms,
                    release_ms: self.comp_release_ms,
                    makeup_db: self.comp_makeup_db,
                },
                limiter: LimiterConfig {
                    enabled: self.limiter_enabled,
                    ceiling_db: self.limiter_ceiling_db,
                    release_ms: self.limiter_release_ms,
                    zero_latency: self.zero_latency_mode,
                },
                align: AlignConfig {
                    auto_input_align: self.auto_input_align,
                },
                gate: GateConfig {
                    enabled: self.gate_enabled,
                    threshold_db: self.gate_threshold_db.clamp(-80.0, -20.0),
                    range_db: self.gate_range_db,
                },
                de_esser: DeEsserConfig {
                    enabled: self.de_esser_enabled,
                    frequency_hz: self.de_esser_hz,
                    threshold_db: self.de_esser_threshold_db,
                },
                polarity_inverted: self.polarity_inverted,
                stereo_width: if self.mono_sum { 0.0 } else { self.stereo_width },
                master_delay_ms: self.master_delay_ms,
                master_output_gain_db: self.master_output_gain_db,
                smart_agc: SmartAgcConfig {
                    enabled: self.smart_agc_enabled,
                    target_rms_db: self.smart_agc_target_rms_db,
                    max_boost_db: self.smart_agc_max_boost_db,
                    max_cut_db: self.smart_agc_max_cut_db,
                    gate_floor_db: -52.0,
                },
                quality_gate: QualityGateConfig {
                    enabled: self.quality_gate_enabled,
                    min_quality_score_pct: self.quality_gate_min_score,
                    auto_protect_on_feedback: self.quality_gate_feedback_protect,
                    auto_protect_on_clip: self.quality_gate_clip_protect,
                },
                graphic_eq31: GraphicEq31Config {
                    enabled: self.geq31_enabled,
                    bands: self
                        .geq31_gains
                        .iter()
                        .map(|&g| GraphicEq31Band { gain_db: g })
                        .collect(),
                },
                // Global Master Bus 3-Way crossover stays OFF; each OutputRail owns its
                // own isolated 3-Way LR24 Crossover & Super Bass so rails never bleed!
                crossover: ActiveCrossoverConfig::default(),
                clean_standby: CleanStandbyConfig {
                    dc_blocker_enabled: self.dc_blocker_enabled,
                    adaptive_standby_gate: self.standby_gate_enabled,
                    standby_gate_enabled: Some(self.standby_gate_enabled),
                    standby_gate_threshold_db: self.standby_gate_threshold_db.clamp(-85.0, -40.0),
                    standby_gate_hold_ms: self.standby_gate_hold_ms,
                    mains_hum_notch: self.mains_hum_notch.clone(),
                },
                clarity: ClarityConfig {
                    enabled: self.clarity.enabled,
                    profile: self.clarity.profile.clone(),
                    de_mud_pct: self.clarity.de_mud_pct,
                    focus_pct: self.clarity.focus_pct,
                    air_silk_pct: self.clarity.air_silk_pct,
                    deep_bass_pct: self.clarity.deep_bass_pct,
                    glue_pct: self.clarity.glue_pct,
                    space_pct: self.clarity.space_pct,
                    small_speaker_guard: self.clarity.small_speaker_guard,
                    auto_loudness_match: self.clarity.auto_loudness_match,
                },
                afs: self.afs.to_engine_config(),
            },
            zones,
            verified_output_jack_ids,
            monitor: MonitorParams {
                audible: !self.monitor_muted,
                level_db: self.monitor_gain_db - if self.dim_active { 15.0 } else { 0.0 },
                talkback_active: self.talkback_active,
                emergency_mute: self.emergency_mute,
                output_endpoint_id: out_ep.clone(),
                cue_endpoint_id: self
                    .cue_endpoint_id
                    .as_deref()
                    .filter(|s| !s.is_empty() && *s != "none" && *s != "default")
                    .map(|s| s.to_string()),
                cue_gain_db: self.cue_gain_db,
                sip_mode_armed: self.sip_mode_armed,
                failover_endpoint_id: self
                    .failover_endpoint_id
                    .as_deref()
                    .filter(|s| !s.is_empty() && *s != "none" && *s != "default")
                    .map(|s| s.to_string()),
                allow_default_failover: self.allow_default_failover,
                center_lfe_xover_hz: self.center_lfe_xover_hz,
                stream_endpoint_id: if self.stream_enabled {
                    self.stream_endpoint_id
                        .as_deref()
                        .filter(|s| !s.is_empty() && *s != "none")
                        .map(|s| s.to_string())
                } else {
                    None
                },
                stream_enabled: self.stream_enabled,
                stream_gain_db: self.stream_gain_db,
                stream_limiter_ceiling_db: self.stream_limiter_ceiling_db,
                stream_loudness_rider: self.stream_loudness_rider,
                stream_loudness_target_lufs: self.stream_loudness_target_lufs,
                stream_rider_max_boost_db: self.stream_rider_max_boost_db,
                stream_rider_max_cut_db: self.stream_rider_max_cut_db,
                raw_output: RawOutputConfig {
                    enabled: self.exclusive_mode || out_ep.is_some() || required_multichannels > 2,
                    endpoint_id: out_ep,
                    exclusive: self.exclusive_mode,
                    channels: if required_multichannels > 2 {
                        Some(required_multichannels)
                    } else {
                        None
                    },
                },
                test_tone_enabled: self.test_tone_enabled,
                test_tone_hz: self.test_tone_hz,
                test_tone_db: self.test_tone_db,
            },
        }
    }

    pub fn session_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("HKM Audio System").join("console-v2.json")
    }

    pub fn load_from_disk() -> Self {
        let path = Self::session_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(mut parsed) = serde_json::from_str::<ConsoleState>(&text) {
                if parsed.geq31_gains.len() < 31 {
                    parsed.geq31_gains.resize(31, 0.0);
                }
                for z in &mut parsed.zones {
                    if !z.fir_taps.is_empty() {
                        z.compile_fir_kernel(48_000);
                    }
                }
                parsed.ui_zoom = if parsed.ui_zoom.is_finite() {
                    parsed.ui_zoom.clamp(0.85, 1.50)
                } else {
                    1.0
                };
                parsed.spectrum_mode = parsed.spectrum_mode.min(2);
                if parsed.record_dir.trim().is_empty() {
                    parsed.record_dir = default_record_dir();
                }
                if parsed.obs_host.trim().is_empty() {
                    parsed.obs_host = default_obs_host();
                }
                if parsed.obs_port == 0 {
                    parsed.obs_port = default_obs_port();
                }
                parsed.obs_password = unprotect_secret(&parsed.obs_password);
                parsed.ensure_vca_defaults();
                parsed.ensure_bus_defaults();
                if parsed.audio_profile_rev < 2 {
                    // One-time upgrade to full-range opt-in limiters + Clean Punch (no vocal ducking!)
                    parsed.limiter_enabled = false;
                    for z in &mut parsed.zones {
                        if !z.protection.enabled || z.protection.commissioning_override {
                            z.limiter_enabled = false;
                        }
                    }
                    for ch in &mut parsed.channels {
                        if (ch.hpf_hz - 60.0).abs() < 0.5 {
                            ch.hpf_hz = 20.0;
                        }
                    }
                    if parsed.clarity.profile == "pc-speaker-pro"
                        || parsed.clarity.profile == "studio-clarity"
                    {
                        parsed.clarity = ClarityModel::preset("clean-punch");
                    }
                    parsed.audio_profile_rev = 2;
                    let _ = parsed.save_to_disk();
                }
                if parsed.audio_profile_rev < 3 {
                    // One-time safety upgrade (external audit D-1): out-of-the-box
                    // limiters ON on every rail. Punch comes from the transparent
                    // v2.2.0 PA curve (5 ms lookahead rails, -0.3 dBFS ceilings),
                    // never from removing protection. Operators who genuinely need
                    // a raw rail must use the explicit commissioning override.
                    parsed.limiter_enabled = true;
                    for z in &mut parsed.zones {
                        if !z.protection.commissioning_override {
                            z.limiter_enabled = true;
                        }
                    }
                    parsed.audio_profile_rev = 3;
                    let _ = parsed.save_to_disk();
                }
                if parsed.audio_profile_rev < 4 {
                    // Self-heal extreme/hover-scrolled Noise Gate thresholds (> -20 dBFS)
                    // that silenced low-volume audio and drove operators into preamp clipping.
                    if parsed.gate_threshold_db > -20.0 || !parsed.gate_threshold_db.is_finite() {
                        parsed.gate_enabled = false;
                        parsed.gate_threshold_db = -50.0;
                    }
                    if parsed.standby_gate_threshold_db > -40.0
                        || !parsed.standby_gate_threshold_db.is_finite()
                    {
                        parsed.standby_gate_threshold_db = -64.0;
                    }
                    for z in &mut parsed.zones {
                        if z.dsp.gate_threshold_db > -20.0 || !z.dsp.gate_threshold_db.is_finite() {
                            z.dsp.gate_enabled = false;
                            z.dsp.gate_threshold_db = -50.0;
                        }
                    }
                    for ch in &mut parsed.channels {
                        if !ch.gain_db.is_finite() {
                            ch.gain_db = if ch.hardware_input_id == crate::engine::io::DESKTOP_LOOPBACK_ID {
                                0.0
                            } else {
                                24.0
                            };
                        }
                    }
                    parsed.audio_profile_rev = 4;
                    let _ = parsed.save_to_disk();
                }
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save_to_disk(&self) -> Result<(), String> {
        use std::io::Write;
        let path = Self::session_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut to_save = self.clone();
        to_save.obs_password = protect_secret(&self.obs_password);
        let json = serde_json::to_string_pretty(&to_save).map_err(|e| e.to_string())?;
        let tmp_path = path.with_extension("json.tmp");
        let bak_path = path.with_extension("json.bak");
        {
            let mut f = std::fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
            f.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        if path.exists() {
            let _ = std::fs::copy(&path, &bak_path);
        }
        std::fs::rename(&tmp_path, &path).map_err(|e| e.to_string())
    }
}

/// Protect sensitive secrets (e.g. `obs_password`) at rest using Windows DPAPI (`N-5`).
#[cfg(windows)]
pub fn protect_secret(plain: &str) -> String {
    use base64::Engine;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    if plain.is_empty() || plain.starts_with("dpapi:") {
        return plain.to_string();
    }
    let bytes = plain.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `in_blob` points to valid immutable UTF-8 bytes for the duration of the synchronous
    // DPAPI call; any buffer allocated by CryptProtectData in `out_blob.pbData` is freed via LocalFree.
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            windows::core::PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .is_ok()
    };
    if !ok || out_blob.pbData.is_null() {
        return plain.to_string();
    }
    // SAFETY: `out_blob.pbData` was allocated by `CryptProtectData` with `out_blob.cbData` bytes.
    let enc = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let b64 = base64::engine::general_purpose::STANDARD.encode(enc);
    unsafe {
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut core::ffi::c_void));
    }
    format!("dpapi:{b64}")
}

#[cfg(windows)]
pub fn unprotect_secret(stored: &str) -> String {
    use base64::Engine;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let Some(b64) = stored.strip_prefix("dpapi:") else {
        return stored.to_string();
    };
    let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
        return String::new();
    };
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `in_blob` points to decoded cipher bytes; `out_blob.pbData` is freed cleanly via LocalFree.
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .is_ok()
    };
    if !ok || out_blob.pbData.is_null() {
        return String::new();
    }
    // SAFETY: `out_blob.pbData` has `out_blob.cbData` valid decrypted bytes from `CryptUnprotectData`.
    let plain_bytes =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let out = String::from_utf8_lossy(plain_bytes).into_owned();
    unsafe {
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut core::ffi::c_void));
    }
    out
}

#[cfg(not(windows))]
pub fn protect_secret(plain: &str) -> String {
    plain.to_string()
}

#[cfg(not(windows))]
pub fn unprotect_secret(stored: &str) -> String {
    stored.to_string()
}

// ---------------------------------------------------------------------------
// v2.3.0 — Console-side safe-defaults agreement tests (external audit D-1/Q-1)
// ---------------------------------------------------------------------------
#[cfg(test)]
mod audit_defaults_tests {
    use super::*;

    fn test_device(idx: usize) -> crate::engine::params::EngineDeviceInfo {
        crate::engine::params::EngineDeviceInfo {
            id: format!("dev-{idx}"),
            label: format!("Test Speaker {idx}"),
            direction: "render".into(),
            channels: 2,
            sample_rate: 48_000,
            is_default: idx == 0,
            is_loopback: false,
        }
    }

    /// D-1: the console's out-of-the-box session must be protected — master AND
    /// zone limiters ON, protection profile ON — and must AGREE with the engine's
    /// own defaults (the console always pushes a full EngineConfig, so a fresh
    /// session inherits the console defaults, not the engine ones).
    #[test]
    fn console_defaults_are_safe_and_agree_with_engine() {
        let st = ConsoleState::default();
        assert!(st.limiter_enabled, "master limiter must default ON (D-1)");
        assert!((st.limiter_ceiling_db + 0.3).abs() < 1e-9);
        assert_eq!(st.source_mode, "desktop-audio");

        // Q-1: the default session is reference-pure (bit-transparent clarity).
        assert_eq!(st.clarity.profile, "reference-pure");
        assert!(!st.clarity.enabled);
        assert!(st.clarity.focus_pct.abs() < 1e-9);
        assert!(st.clarity.air_silk_pct.abs() < 1e-9);
        assert!(st.clarity.deep_bass_pct.abs() < 1e-9);
        assert!(!st.clarity.auto_loudness_match);

        // Engine defaults must agree (both sides ship protection ON).
        let ec = st.to_engine_config();
        let engine_default = crate::engine::params::EngineConfig::default();
        assert_eq!(ec.dsp.limiter.enabled, engine_default.dsp.limiter.enabled);
        assert!((ec.dsp.limiter.ceiling_db - engine_default.dsp.limiter.ceiling_db).abs() < 1e-9);

        // Zone factory: a freshly detected speaker is protected out of the box.
        let z = ZoneModel::from_hardware_device(0, &test_device(0), true, 1);
        assert!(z.limiter_enabled, "zone limiter must default ON (D-1)");
        assert!((z.limiter_ceiling_db + 0.3).abs() < 1e-9);
        assert!(z.protection.enabled, "zone protection profile must default ON (D-1)");
        assert!(z.protection.limiter_mandatory);
    }

    /// D-1 / migration: clean-unity reset is a gain reset, NOT a protection bypass.
    #[test]
    fn clean_unity_reset_keeps_protection_defaults() {
        let mut st = ConsoleState::default();
        st.reset_clean_unity();
        assert!(st.limiter_enabled, "clean reset must not disarm the master limiter");
        assert!((st.limiter_ceiling_db + 0.3).abs() < 1e-9);
        assert_eq!(st.clarity.profile, "reference-pure");
    }

    /// LAT alignment plumbing: per-strip input delay maps 1:1 into the engine
    /// config (clamped 0..=250 ms) so the IN DELAY knob survives the web-stack
    /// removal (it previously existed only in the Next.js UI).
    #[test]
    fn input_delay_ms_maps_into_engine_config_clamped() {
        let mut st = ConsoleState {
            channels: vec![ChannelModel::from_hardware(0, "cap-1".into(), "Mic 1".into(), true)],
            ..Default::default()
        };
        st.channels[0].input_delay_ms = 12.5;
        let ec = st.to_engine_config();
        assert!((ec.channels[0].input_delay_ms - 12.5).abs() < 1e-9);

        st.channels[0].input_delay_ms = 999.0; // hand-edited state file
        let ec = st.to_engine_config();
        assert!((ec.channels[0].input_delay_ms - 250.0).abs() < 1e-9, "must clamp to 250 ms");
    }

    #[test]
    fn clean_unity_reset_and_extreme_gate_clamp_protect_low_volumes() {
        let mut st = ConsoleState {
            channels: vec![ChannelModel::from_hardware(0, "cap-1".into(), "Mic 1".into(), true)],
            gate_enabled: true,
            gate_threshold_db: -10.0,
            standby_gate_enabled: true,
            standby_gate_threshold_db: -25.0,
            ..Default::default()
        };
        st.channels[0].gain_db = 60.0;
        let ec = st.to_engine_config();
        assert!(
            ec.dsp.gate.threshold_db <= -20.0,
            "extreme -10 dB gate threshold must clamp <= -20 dB: {}",
            ec.dsp.gate.threshold_db
        );
        assert!(
            ec.dsp.clean_standby.standby_gate_threshold_db <= -40.0,
            "standby gate threshold must clamp <= -40 dB"
        );

        st.reset_clean_unity();
        assert!(!st.gate_enabled, "clean unity reset must disable stray global noise gate");
        assert!(!st.standby_gate_enabled, "clean unity reset must disable standby gate");
        assert!((st.channels[0].gain_db - 24.0).abs() < 1e-9, "clean unity reset restores 0 dB preamp unity (gain_db=24)");
        assert!(st.limiter_enabled, "clean reset must keep D-1 protection active");
    }
}
