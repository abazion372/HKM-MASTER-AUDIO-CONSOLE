//! Control-plane parameter model — the serde mirror of the web console's state.
//!
//! The webview sends the SAME JSON shapes it already persists
//! (`InputChannel[]`, `DspConfig`, `SpeakerZone[]` — see `src/hkm/types/audio.ts`).
//! The engine never sends audio to JS; these structs carry only parameters and
//! routing selectors. Every field is tolerant (defaults on missing/unknown) so
//! older saved sessions hydrate cleanly.
//!
//! Normalization (clamping to the exact ranges the WebAudio graph enforced)
//! happens once, here, when the config is accepted — the DSP hot path can then
//! trust every value.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

#[inline]
pub(crate) fn clamp_f(v: f64, lo: f64, hi: f64) -> f64 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        lo
    }
}

#[inline]
pub(crate) fn db_to_linear(db: f64) -> f64 {
    if db <= -80.0 {
        0.0
    } else {
        10f64.powf(clamp_f(db, -80.0, 36.0) / 20.0)
    }
}

// ---------------------------------------------------------------------------
// FX rack (per-channel pedalboard)
// ---------------------------------------------------------------------------

pub const FX_SLOT_IDS: [&str; 12] = [
    "noiseGate",
    "wah",
    "octaver",
    "compressor",
    "overdrive",
    "distortion",
    "phaser",
    "chorus",
    "flanger",
    "tremolo",
    "delay",
    "reverb",
];

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FxSlotState {
    pub engaged: bool,
    pub params: std::collections::BTreeMap<String, f64>,
}

impl FxSlotState {
    /// Read a knob with the catalog default fallback (fxDefinition.ts tables).
    pub fn p(&self, id: &str, default: f64) -> f64 {
        self.params
            .get(id)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FxRackState {
    pub enabled: bool,
    pub slots: std::collections::BTreeMap<String, FxSlotState>,
}

// ---------------------------------------------------------------------------
// Input channel (DSP + binding fields only)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InputChannel {
    pub id: String,
    pub gain_db: f64,
    pub fader_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub pad_db: bool,
    pub polarity_inverted: bool,
    pub hpf_hz: f64,
    pub pan: f64,
    pub comp_threshold_db: Option<f64>,
    pub comp_ratio: Option<f64>,
    pub eq_low_db: f64,
    pub eq_mid_db: f64,
    pub eq_mid_freq_hz: f64,
    pub eq_high_db: f64,
    pub hardware_input_id: Option<String>,
    pub fx_rack: Option<FxRackState>,
}

// ---------------------------------------------------------------------------
// EQ bands
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EqFilterType {
    Peaking,
    Lowshelf,
    Highshelf,
    Highpass,
    Lowpass,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqBand {
    pub enabled: bool,
    pub type_: EqFilterType,
    pub frequency: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl Default for EqBand {
    fn default() -> Self {
        EqBand {
            enabled: false,
            type_: EqFilterType::Peaking,
            frequency: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Master DSP config (DspConfig)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CompressorConfig {
    pub enabled: bool,
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub makeup_db: f64,
}

impl Default for CompressorConfig {
    fn default() -> Self {
        CompressorConfig {
            enabled: true,
            threshold_db: -18.0,
            ratio: 3.2,
            attack_ms: 12.0,
            release_ms: 140.0,
            makeup_db: 2.5,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LimiterConfig {
    pub enabled: bool,
    pub ceiling_db: f64,
    pub release_ms: f64,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        LimiterConfig {
            enabled: true,
            ceiling_db: -1.0,
            release_ms: 50.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GateConfig {
    pub enabled: bool,
    pub threshold_db: f64,
    pub range_db: f64,
}

impl Default for GateConfig {
    fn default() -> Self {
        GateConfig {
            enabled: false,
            threshold_db: -48.0,
            range_db: -24.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeEsserConfig {
    pub enabled: bool,
    pub frequency_hz: f64,
    pub threshold_db: f64,
}

impl Default for DeEsserConfig {
    fn default() -> Self {
        DeEsserConfig {
            enabled: true,
            frequency_hz: 6200.0,
            threshold_db: -22.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SmartAgcConfig {
    pub enabled: bool,
    pub target_rms_db: f64,
    pub max_boost_db: f64,
    pub max_cut_db: f64,
    pub gate_floor_db: f64,
}

impl Default for SmartAgcConfig {
    fn default() -> Self {
        SmartAgcConfig {
            enabled: true,
            target_rms_db: -18.0,
            max_boost_db: 14.0,
            max_cut_db: 18.0,
            gate_floor_db: -52.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QualityGateConfig {
    pub enabled: bool,
    pub min_quality_score_pct: f64,
    pub auto_protect_on_feedback: bool,
    pub auto_protect_on_clip: bool,
}

impl Default for QualityGateConfig {
    fn default() -> Self {
        QualityGateConfig {
            enabled: true,
            min_quality_score_pct: 80.0,
            auto_protect_on_feedback: true,
            auto_protect_on_clip: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GraphicEq31Band {
    pub gain_db: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GraphicEq31Config {
    pub enabled: bool,
    pub bands: Vec<GraphicEq31Band>,
}

impl Default for GraphicEq31Config {
    fn default() -> Self {
        GraphicEq31Config {
            enabled: false,
            bands: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CrossoverBandConfig {
    pub gain_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub polarity_inverted: bool,
    pub delay_ms: f64,
}

impl Default for CrossoverBandConfig {
    fn default() -> Self {
        CrossoverBandConfig {
            gain_db: 0.0,
            mute: false,
            solo: false,
            polarity_inverted: false,
            delay_ms: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SuperBassConfig {
    pub enabled: bool,
    /// 0 = punch-808, 1 = subharmonic, 2 = deep-sub (option index)
    pub mode: u8,
    pub boost_db: f64,
    pub sub_infrasound_hpf_hz: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActiveCrossoverConfig {
    pub enabled: bool,
    pub sub_to_mid_hz: f64,
    pub mid_to_high_hz: f64,
    pub sub: CrossoverBandConfig,
    pub mid: CrossoverBandConfig,
    pub high: CrossoverBandConfig,
    pub super_bass: Option<SuperBassConfig>,
}

impl Default for ActiveCrossoverConfig {
    fn default() -> Self {
        ActiveCrossoverConfig {
            enabled: false,
            sub_to_mid_hz: 80.0,
            mid_to_high_hz: 2500.0,
            sub: CrossoverBandConfig::default(),
            mid: CrossoverBandConfig::default(),
            high: CrossoverBandConfig::default(),
            super_bass: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CleanStandbyConfig {
    pub dc_blocker_enabled: bool,
    /// "off" | "50hz" | "60hz"
    pub mains_hum_notch: String,
    pub adaptive_standby_gate: bool,
    pub standby_gate_enabled: Option<bool>,
    pub standby_gate_threshold_db: f64,
    pub standby_gate_hold_ms: f64,
}

impl Default for CleanStandbyConfig {
    fn default() -> Self {
        CleanStandbyConfig {
            dc_blocker_enabled: true,
            mains_hum_notch: "60hz".to_string(),
            adaptive_standby_gate: true,
            standby_gate_enabled: None,
            standby_gate_threshold_db: -64.0,
            standby_gate_hold_ms: 2000.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DspConfig {
    pub bypassed: bool,
    pub input_trim_db: f64,
    pub hpf_enabled: bool,
    pub hpf_hz: f64,
    pub lpf_enabled: bool,
    pub lpf_hz: f64,
    pub eq_bands: Vec<EqBand>,
    pub compressor: CompressorConfig,
    pub limiter: LimiterConfig,
    pub gate: GateConfig,
    pub de_esser: DeEsserConfig,
    pub polarity_inverted: bool,
    pub stereo_width: f64,
    pub master_delay_ms: f64,
    pub master_output_gain_db: f64,
    pub smart_agc: SmartAgcConfig,
    pub quality_gate: QualityGateConfig,
    pub graphic_eq31: GraphicEq31Config,
    pub crossover: ActiveCrossoverConfig,
    pub clean_standby: CleanStandbyConfig,
}

impl Default for DspConfig {
    fn default() -> Self {
        DspConfig {
            bypassed: false,
            input_trim_db: 0.0,
            hpf_enabled: true,
            hpf_hz: 95.0,
            lpf_enabled: false,
            lpf_hz: 18500.0,
            eq_bands: Vec::new(),
            compressor: CompressorConfig::default(),
            limiter: LimiterConfig::default(),
            gate: GateConfig::default(),
            de_esser: DeEsserConfig::default(),
            polarity_inverted: false,
            stereo_width: 1.0,
            master_delay_ms: 0.0,
            master_output_gain_db: 0.0,
            smart_agc: SmartAgcConfig::default(),
            quality_gate: QualityGateConfig::default(),
            graphic_eq31: GraphicEq31Config::default(),
            crossover: ActiveCrossoverConfig::default(),
            clean_standby: CleanStandbyConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Speaker zone (DSP + routing fields only)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputCrossoverSlope {
    LR24,
    BW18,
    LR12,
}

impl Default for OutputCrossoverSlope {
    fn default() -> Self {
        OutputCrossoverSlope::LR24
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputCrossoverConfig {
    pub enabled: bool,
    pub hpf_enabled: bool,
    pub hpf_hz: f64,
    pub hpf_slope: OutputCrossoverSlope,
    pub lpf_enabled: bool,
    pub lpf_hz: f64,
    pub lpf_slope: OutputCrossoverSlope,
}

impl Default for OutputCrossoverConfig {
    fn default() -> Self {
        OutputCrossoverConfig {
            enabled: true,
            hpf_enabled: true,
            hpf_hz: 100.0,
            hpf_slope: OutputCrossoverSlope::LR24,
            lpf_enabled: false,
            lpf_hz: 18000.0,
            lpf_slope: OutputCrossoverSlope::LR24,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputAmpConfig {
    pub standby: bool,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
}

impl Default for OutputAmpConfig {
    fn default() -> Self {
        OutputAmpConfig {
            standby: false,
            limiter_enabled: true,
            limiter_ceiling_db: -1.0,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpeakerZone {
    pub id: String,
    pub name: String,
    pub role: String,
    pub delay_ms: f64,
    pub level_db: f64,
    pub mute: bool,
    pub polarity_inverted: bool,
    pub eq_enabled: Option<bool>,
    pub eq_bands: Vec<EqBand>,
    pub crossover: Option<OutputCrossoverConfig>,
    pub amp: Option<OutputAmpConfig>,
    pub hardware_output_id: Option<String>,
    /// `${deviceId}::jack::${slot}` discrete jack patch.
    pub output_jack_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Monitor / output routing params
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RawOutputConfig {
    pub enabled: bool,
    pub endpoint_id: Option<String>,
    pub channels: Option<u16>,
    pub exclusive: bool,
}

impl Default for RawOutputConfig {
    fn default() -> Self {
        RawOutputConfig {
            enabled: false,
            endpoint_id: None,
            channels: None,
            exclusive: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MonitorParams {
    pub audible: bool,
    /// Clamped −48..+6 dB.
    pub level_db: f64,
    pub talkback_active: bool,
    pub emergency_mute: bool,
    /// Primary PA render endpoint (None = system default).
    pub output_endpoint_id: Option<String>,
    /// OBS/stream render endpoint (None = disabled).
    pub stream_endpoint_id: Option<String>,
    /// Single-speaker / raw native path override.
    pub raw_output: RawOutputConfig,
}

impl Default for MonitorParams {
    fn default() -> Self {
        MonitorParams {
            audible: false,
            level_db: 0.0,
            talkback_active: false,
            emergency_mute: false,
            output_endpoint_id: None,
            stream_endpoint_id: None,
            raw_output: RawOutputConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Whole-engine config snapshot
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineConfig {
    /// "live-mic" | "desktop-audio" | "pink-noise"
    pub source_mode: String,
    pub channels: Vec<InputChannel>,
    pub dsp: DspConfig,
    pub zones: Vec<SpeakerZone>,
    pub monitor: MonitorParams,
}

impl EngineConfig {
    /// Binding signature used to detect which capture streams must be opened
    /// or closed (device set changes), mirroring the old sync signature.
    pub fn capture_binding_signature(&self) -> String {
        let mut sig = format!("src={};", self.source_mode);
        for ch in &self.channels {
            sig.push_str(&format!(
                "{}:{},",
                ch.id,
                ch.hardware_input_id.as_deref().unwrap_or("")
            ));
        }
        sig
    }
}

// ---------------------------------------------------------------------------
// Status / telemetry payloads (Rust → JS)
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDeviceInfo {
    pub id: String,
    pub label: String,
    /// "render" | "capture" | "loopback"
    pub direction: String,
    pub channels: u32,
    pub sample_rate: u32,
    pub is_default: bool,
    /// True for the synthetic desktop-audio loopback sources.
    pub is_loopback: bool,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub running: bool,
    pub sample_rate: u32,
    pub period_frames: u32,
    pub render_channels: u32,
    pub render_endpoint: Option<String>,
    pub render_mode: Option<String>,
    pub captures: Vec<String>,
    pub underruns: u64,
    pub overruns: u64,
    pub recoveries: u32,
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMeter {
    pub rms_db: f32,
    pub peak_db: f32,
    pub comp_gr_db: f32,
    pub noise_floor_db: f32,
}

#[derive(Clone, Copy, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RailMeter {
    pub rms_db: f32,
    pub peak_db: f32,
    pub limiter_reduction_db: f32,
    pub clipping: bool,
}
