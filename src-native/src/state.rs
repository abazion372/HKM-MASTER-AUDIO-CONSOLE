//! Persistent console session state for HKM Audio System v2.0.
//!
//! Serializes cleanly to `%APPDATA%\HKM Audio System\console-v2.json` and maps
//! 1:1 into `crate::engine::params::EngineConfig` with ZERO HTTP / ZERO IPC!

use crate::engine::params::{
    ActiveCrossoverConfig, ClarityConfig, CleanStandbyConfig, CompressorConfig,
    CrossoverBandConfig, DeEsserConfig, DspConfig, EngineConfig, EqBand, EqFilterType,
    FxRackState, FxSlotState, GateConfig, GraphicEq31Band, GraphicEq31Config, InputChannel,
    LimiterConfig, MonitorParams, OutputAmpConfig, OutputCrossoverConfig, OutputCrossoverSlope,
    QualityGateConfig, RawOutputConfig, SmartAgcConfig, SpeakerZone, SuperBassConfig,
    ENGINE_CONFIG_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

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
    Home = 0,
    Inputs = 1,
    Mixer = 2,
    Dsp = 3,
    OutputEq = 4,
    Crossover = 5,
    Amplifiers = 6,
    Speakers = 7,
    Patchbay = 8,
}

impl ConsoleTab {
    pub const ALL: [ConsoleTab; 9] = [
        ConsoleTab::Home,
        ConsoleTab::Inputs,
        ConsoleTab::Mixer,
        ConsoleTab::Dsp,
        ConsoleTab::OutputEq,
        ConsoleTab::Crossover,
        ConsoleTab::Amplifiers,
        ConsoleTab::Speakers,
        ConsoleTab::Patchbay,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConsoleTab::Home => "HOME",
            ConsoleTab::Inputs => "INPUTS",
            ConsoleTab::Mixer => "MIXER",
            ConsoleTab::Dsp => "DSP",
            ConsoleTab::OutputEq => "OUTPUT EQ",
            ConsoleTab::Crossover => "CROSSOVER",
            ConsoleTab::Amplifiers => "AMPLIFIERS",
            ConsoleTab::Speakers => "SPEAKERS",
            ConsoleTab::Patchbay => "PATCHBAY",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            ConsoleTab::Home => "[1]",
            ConsoleTab::Inputs => "[2]",
            ConsoleTab::Mixer => "[3]",
            ConsoleTab::Dsp => "[4]",
            ConsoleTab::OutputEq => "[5]",
            ConsoleTab::Crossover => "[6]",
            ConsoleTab::Amplifiers => "[7]",
            ConsoleTab::Speakers => "[8]",
            ConsoleTab::Patchbay => "[9]",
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
}

impl ChannelModel {
    pub fn default_channel(idx: usize) -> Self {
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

        ChannelModel {
            id: format!("ch-{}", idx + 1),
            name: match idx {
                0 => "Default Audio In".into(),
                1 => "Lead Vocal Mic".into(),
                2 => "Pastor / Pulpit".into(),
                3 => "Keys / Media L/R".into(),
                _ => format!("Input CH {}", idx + 1),
            },
            gain_db: 0.0,
            fader_db: 0.0,
            mute: idx > 0,
            solo: false,
            pad_db: false,
            polarity_inverted: false,
            hpf_hz: if idx == 0 { 20.0 } else { 80.0 },
            pan: 0.0,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            eq_low_db: 0.0,
            eq_mid_db: 0.0,
            eq_mid_freq_hz: 1200.0,
            eq_high_db: 0.0,
            hardware_input_id: if idx == 0 {
                crate::engine::io::DESKTOP_LOOPBACK_ID.into()
            } else {
                String::new()
            },
            fx_enabled: false,
            fx_slots,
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
        Self::preset("studio-clarity")
    }
}

impl ClarityModel {
    pub fn preset(id: &str) -> Self {
        match id {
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
                auto_loudness_match: true,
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
                auto_loudness_match: true,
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
                auto_loudness_match: true,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ZoneModel {
    pub id: String,
    pub name: String,
    pub role: String,
    pub level_db: f64,
    pub delay_ms: f64,
    pub mute: bool,
    pub polarity_inverted: bool,
    pub eq_enabled: bool,
    pub eq_bands: Vec<EqBandModel>,
    pub xover_enabled: bool,
    pub hpf_enabled: bool,
    pub hpf_hz: f64,
    pub hpf_lr24: bool,
    pub lpf_enabled: bool,
    pub lpf_hz: f64,
    pub lpf_lr24: bool,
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
    pub super_bass_enabled: bool,
    #[serde(default)]
    pub super_bass_boost_db: f64,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    pub standby: bool,
    pub hardware_output_id: String,
}

impl ZoneModel {
    pub fn default_zones() -> Vec<Self> {
        let mk_eq = || -> Vec<EqBandModel> {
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
        };
        let specs = [
            ("zone-main", "Main PA L/R", "main-lr", false, 30.0, false, 20000.0),
            ("zone-sub", "Subwoofer Array", "sub", true, 30.0, true, 90.0),
            ("zone-delay", "Rear Delay Fill", "delay", true, 95.0, false, 20000.0),
            ("zone-mon", "Stage Monitors", "monitor", true, 100.0, false, 18000.0),
            ("zone-stream", "Broadcast / Stream", "livestream", false, 25.0, false, 20000.0),
        ];
        specs
            .iter()
            .map(|&(id, name, role, hpf_on, hpf_hz, lpf_on, lpf_hz)| ZoneModel {
                id: id.into(),
                name: name.into(),
                role: role.into(),
                level_db: 0.0,
                delay_ms: 0.0,
                mute: false,
                polarity_inverted: false,
                eq_enabled: true,
                eq_bands: mk_eq(),
                xover_enabled: hpf_on || lpf_on,
                hpf_enabled: hpf_on,
                hpf_hz,
                hpf_lr24: true,
                lpf_enabled: lpf_on,
                lpf_hz,
                lpf_lr24: true,
                three_way_enabled: false,
                three_way_sub_mid_hz: 85.0,
                three_way_mid_high_hz: 2500.0,
                three_way_sub_gain_db: 0.0,
                three_way_mid_gain_db: 0.0,
                three_way_high_gain_db: 0.0,
                three_way_sub_delay_ms: 0.0,
                three_way_mid_delay_ms: 0.0,
                three_way_high_delay_ms: 0.0,
                super_bass_enabled: false,
                super_bass_boost_db: 0.0,
                limiter_enabled: true,
                limiter_ceiling_db: -1.0,
                standby: false,
                hardware_output_id: if role == "main-lr" { "default".into() } else { String::new() },
            })
            .collect()
    }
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
    pub geq31_enabled: bool,
    pub geq31_gains: Vec<f64>,
    pub zones: Vec<ZoneModel>,
    pub output_endpoint_id: String,
    pub exclusive_mode: bool,
    pub isolation_enabled: bool,
    pub monitor_gain_db: f64,
    pub monitor_muted: bool,
}

impl Default for ConsoleState {
    fn default() -> Self {
        ConsoleState {
            source_mode: "desktop-audio".into(),
            channels: (0..4).map(ChannelModel::default_channel).collect(),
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
            limiter_ceiling_db: -1.0,
            limiter_release_ms: 80.0,
            geq31_enabled: false,
            geq31_gains: vec![0.0; 31],
            zones: ZoneModel::default_zones(),
            output_endpoint_id: "default".into(),
            exclusive_mode: false,
            isolation_enabled: true,
            monitor_gain_db: 0.0,
            monitor_muted: false,
        }
    }
}

impl ConsoleState {
    pub fn reset_clean_unity(&mut self) {
        self.dsp_bypassed = false;
        self.input_trim_db = 0.0;
        self.master_output_gain_db = 0.0;
        self.stereo_width = 1.0;
        self.polarity_inverted = false;
        self.master_delay_ms = 0.0;
        self.clarity = ClarityModel::preset("studio-clarity");
        self.comp_enabled = false;
        self.limiter_enabled = true;
        self.limiter_ceiling_db = -1.0;
        self.geq31_enabled = false;
        self.geq31_gains.fill(0.0);
        for z in &mut self.zones {
            z.level_db = 0.0;
            z.limiter_ceiling_db = -1.0;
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
                InputChannel {
                    id: c.id.clone(),
                    gain_db: c.gain_db,
                    fader_db: c.fader_db,
                    mute: c.mute,
                    solo: c.solo,
                    pad_db: c.pad_db,
                    polarity_inverted: c.polarity_inverted,
                    hpf_hz: c.hpf_hz,
                    pan: c.pan,
                    comp_enabled: Some(c.comp_enabled),
                    comp_threshold_db: Some(c.comp_threshold_db),
                    comp_ratio: Some(c.comp_ratio),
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
                }
            })
            .collect();

        let zones = self
            .zones
            .iter()
            .map(|z| SpeakerZone {
                id: z.id.clone(),
                name: z.name.clone(),
                role: z.role.clone(),
                level_db: z.level_db,
                delay_ms: z.delay_ms,
                mute: z.mute,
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
                    hpf_slope: if z.hpf_lr24 {
                        OutputCrossoverSlope::LR24
                    } else {
                        OutputCrossoverSlope::LR12
                    },
                    lpf_enabled: z.lpf_enabled,
                    lpf_hz: z.lpf_hz,
                    lpf_slope: if z.lpf_lr24 {
                        OutputCrossoverSlope::LR24
                    } else {
                        OutputCrossoverSlope::LR12
                    },
                }),
                active_crossover: Some(ActiveCrossoverConfig {
                    enabled: z.three_way_enabled,
                    sub_to_mid_hz: z.three_way_sub_mid_hz,
                    mid_to_high_hz: z.three_way_mid_high_hz,
                    sub: CrossoverBandConfig {
                        gain_db: z.three_way_sub_gain_db,
                        delay_ms: z.three_way_sub_delay_ms,
                        ..Default::default()
                    },
                    mid: CrossoverBandConfig {
                        gain_db: z.three_way_mid_gain_db,
                        delay_ms: z.three_way_mid_delay_ms,
                        ..Default::default()
                    },
                    high: CrossoverBandConfig {
                        gain_db: z.three_way_high_gain_db,
                        delay_ms: z.three_way_high_delay_ms,
                        ..Default::default()
                    },
                    super_bass: Some(SuperBassConfig {
                        enabled: z.super_bass_enabled,
                        boost_db: z.super_bass_boost_db,
                        mode: 0,
                        sub_infrasound_hpf_hz: 28.0,
                    }),
                }),
                amp: Some(OutputAmpConfig {
                    limiter_enabled: z.limiter_enabled,
                    limiter_ceiling_db: z.limiter_ceiling_db,
                    standby: z.standby,
                }),
                hardware_output_id: if z.hardware_output_id.is_empty() {
                    None
                } else {
                    Some(z.hardware_output_id.clone())
                },
                output_jack_id: None,
            })
            .collect();

        let out_ep = if self.output_endpoint_id.is_empty() || self.output_endpoint_id == "default" {
            None
        } else {
            Some(self.output_endpoint_id.clone())
        };

        EngineConfig {
            schema_version: ENGINE_CONFIG_SCHEMA_VERSION,
            source_mode: self.source_mode.clone(),
            channels,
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
                },
                gate: GateConfig {
                    enabled: self.gate_enabled,
                    threshold_db: self.gate_threshold_db,
                    range_db: self.gate_range_db,
                },
                de_esser: DeEsserConfig {
                    enabled: self.de_esser_enabled,
                    frequency_hz: self.de_esser_hz,
                    threshold_db: self.de_esser_threshold_db,
                },
                polarity_inverted: self.polarity_inverted,
                stereo_width: self.stereo_width,
                master_delay_ms: self.master_delay_ms,
                master_output_gain_db: self.master_output_gain_db,
                smart_agc: SmartAgcConfig::default(),
                quality_gate: QualityGateConfig::default(),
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
                    adaptive_standby_gate: false,
                    standby_gate_enabled: Some(false),
                    standby_gate_threshold_db: -58.0,
                    standby_gate_hold_ms: 2000.0,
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
            },
            zones,
            verified_output_jack_ids: Vec::new(),
            monitor: MonitorParams {
                audible: !self.monitor_muted,
                level_db: self.monitor_gain_db,
                talkback_active: false,
                emergency_mute: false,
                output_endpoint_id: out_ep.clone(),
                stream_endpoint_id: None,
                raw_output: RawOutputConfig {
                    enabled: self.exclusive_mode || out_ep.is_some(),
                    endpoint_id: out_ep,
                    exclusive: self.exclusive_mode,
                    channels: None,
                },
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
                if parsed.channels.is_empty() {
                    parsed.channels = (0..4).map(ChannelModel::default_channel).collect();
                }
                if parsed.zones.is_empty() {
                    parsed.zones = ZoneModel::default_zones();
                }
                if parsed.geq31_gains.len() < 31 {
                    parsed.geq31_gains.resize(31, 0.0);
                }
                return parsed;
            }
        }
        Self::default()
    }

    pub fn save_to_disk(&self) -> Result<(), String> {
        let path = Self::session_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())
    }
}
