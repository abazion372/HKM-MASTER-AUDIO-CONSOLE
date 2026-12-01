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
    pub comp_enabled: Option<bool>,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EqFilterType {
    #[default]
    Peaking,
    Lowshelf,
    Highshelf,
    Highpass,
    Lowpass,
    Notch,
    Allpass,
}

impl<'de> serde::Deserialize<'de> for EqFilterType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "lowshelf" | "low-shelf" => EqFilterType::Lowshelf,
            "highshelf" | "high-shelf" => EqFilterType::Highshelf,
            "highpass" | "high-pass" | "hpf" => EqFilterType::Highpass,
            "lowpass" | "low-pass" | "lpf" => EqFilterType::Lowpass,
            "notch" | "bandstop" | "band-stop" => EqFilterType::Notch,
            "allpass" | "all-pass" => EqFilterType::Allpass,
            _ => EqFilterType::Peaking,
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EqBand {
    pub enabled: bool,
    #[serde(rename = "type")]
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
            enabled: false,
            threshold_db: -18.0,
            ratio: 2.5,
            attack_ms: 12.0,
            release_ms: 140.0,
            makeup_db: 0.0,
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
            enabled: false,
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
            enabled: false,
            target_rms_db: -18.0,
            max_boost_db: 6.0,
            max_cut_db: 12.0,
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
            enabled: false,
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

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GraphicEq31Config {
    pub enabled: bool,
    pub bands: Vec<GraphicEq31Band>,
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

/// Tolerant deserializer for `SuperBassConfig.mode`: accepts both the UI string
/// union (`"punch-808" | "subharmonic" | "deep-sub"`) and legacy numeric indices.
fn de_super_bass_mode<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(match val {
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(2).min(2) as u8,
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "punch-808" | "punch" | "0" => 0,
            "subharmonic" | "sub-harmonic" | "1" => 1,
            _ => 2, // "deep-sub"
        },
        _ => 2,
    })
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SuperBassConfig {
    pub enabled: bool,
    /// 0 = punch-808, 1 = subharmonic, 2 = deep-sub
    #[serde(deserialize_with = "de_super_bass_mode")]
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
            mains_hum_notch: "off".to_string(),
            adaptive_standby_gate: false,
            standby_gate_enabled: Some(false),
            standby_gate_threshold_db: -64.0,
            standby_gate_hold_ms: 2000.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClarityConfig {
    pub enabled: bool,
    /// "reference-pure" | "studio-clarity" | "pc-speaker-pro" | "broadcast-voice" | "live-worship" | "custom"
    pub profile: String,
    /// 0..100 — Adaptive 4-band Dynamic EQ (De-Mud, De-Box, De-Harsh, Ratio De-Esser)
    pub de_mud_pct: f64,
    /// 0..100 — Band-limited (>250 Hz) micro-transient attack focus & room sustain tightener
    pub focus_pct: f64,
    /// 0..100 — 2x oversampled even-order harmonic Air & Silk exciter (>4.2 kHz)
    pub air_silk_pct: f64,
    /// 0..100 — Psychoacoustic upper-bass harmonic enricher (40–95 Hz -> 85–220 Hz)
    pub deep_bass_pct: f64,
    /// 0..100 — Phase-coherent 3-band LR24 parallel mastering glue with auto-makeup
    pub glue_pct: f64,
    /// 0..100 — Elliptical mono-bass (<115 Hz) + correlation-guarded M/S stereo space (>650 Hz)
    pub space_pct: f64,
    /// Small-speaker excursion protection (gentle 48 Hz HPF prevents PC/laptop speaker breakup)
    pub small_speaker_guard: bool,
    /// Window-gated K-weighted loudness calibration (keeps Active DSP loudness-matched to Bypass)
    pub auto_loudness_match: bool,
}

impl Default for ClarityConfig {
    fn default() -> Self {
        ClarityConfig {
            enabled: true,
            profile: "studio-clarity".to_string(),
            de_mud_pct: 45.0,
            focus_pct: 38.0,
            air_silk_pct: 35.0,
            deep_bass_pct: 30.0,
            glue_pct: 35.0,
            space_pct: 35.0,
            small_speaker_guard: false,
            auto_loudness_match: true,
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
    pub clarity: ClarityConfig,
}

impl Default for DspConfig {
    fn default() -> Self {
        DspConfig {
            bypassed: false,
            input_trim_db: 0.0,
            hpf_enabled: false,
            hpf_hz: 20.0,
            lpf_enabled: false,
            lpf_hz: 20000.0,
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
            clarity: ClarityConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Speaker zone (DSP + routing fields only)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputCrossoverSlope {
    #[default]
    LR24,
    LR12,
}

impl<'de> serde::Deserialize<'de> for OutputCrossoverSlope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
        Ok(match raw.trim().to_ascii_uppercase().as_str() {
            // Legacy sessions advertised a non-standard 18 dB/octave
            // implementation. Migrate to the nearest supported acoustic
            // target instead of preserving a false filter label.
            "BW18" | "18" => OutputCrossoverSlope::LR24,
            "LR12" | "12" => OutputCrossoverSlope::LR12,
            _ => OutputCrossoverSlope::LR24,
        })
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
            enabled: false,
            hpf_enabled: false,
            hpf_hz: 80.0,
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
    /// Optional per-rail 3-Way LR24 active crossover & Super Bass (strictly isolated to this rail).
    pub active_crossover: Option<ActiveCrossoverConfig>,
    pub amp: Option<OutputAmpConfig>,
    pub hardware_output_id: Option<String>,
    /// `${deviceId}::jack::${slot}` discrete jack patch.
    pub output_jack_id: Option<String>,
}

// ---------------------------------------------------------------------------
// Monitor / output routing params
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RawOutputConfig {
    pub enabled: bool,
    pub endpoint_id: Option<String>,
    pub channels: Option<u16>,
    pub exclusive: bool,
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

pub const ENGINE_CONFIG_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    ENGINE_CONFIG_SCHEMA_VERSION
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineConfig {
    /// Versioned control-plane schema (defaults to `1` for backwards compatibility).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// "live-mic" | "desktop-audio" | "pink-noise"
    pub source_mode: String,
    pub channels: Vec<InputChannel>,
    pub dsp: DspConfig,
    pub zones: Vec<SpeakerZone>,
    /// Connector IDs currently confirmed by the Windows Device Topology API.
    /// A channel-count or persisted jack ID alone is not proof of a physical output.
    pub verified_output_jack_ids: Vec<String>,
    pub monitor: MonitorParams,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            schema_version: ENGINE_CONFIG_SCHEMA_VERSION,
            source_mode: String::new(),
            channels: Vec::new(),
            dsp: DspConfig::default(),
            zones: Vec::new(),
            verified_output_jack_ids: Vec::new(),
            monitor: MonitorParams::default(),
        }
    }
}

impl EngineConfig {
    /// Canonical deduplicated capture hardware signature used to detect ONLY
    /// genuine capture endpoint set changes (ignoring channel count, unbound
    /// channels, channel IDs, or non-capture mode switches like Pink Noise).
    pub fn capture_binding_signature(&self) -> String {
        let mut bindings: Vec<&str> = self
            .channels
            .iter()
            .filter_map(|ch| ch.hardware_input_id.as_deref())
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .collect();
        if self.source_mode == "desktop-audio" {
            bindings.push(super::io::DESKTOP_LOOPBACK_ID);
        }
        bindings.sort_unstable();
        bindings.dedup();
        let mut sig = String::with_capacity(bindings.len() * 32);
        for b in bindings {
            sig.push_str(b);
            sig.push(',');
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

/// Lock-free real-time render callback timing & fault telemetry snapshot.
#[derive(Clone, Copy, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CallbackStats {
    pub total_callbacks: u64,
    pub total_frames: u64,
    pub deadline_misses: u64,
    pub graph_swaps: u64,
    pub panic_recoveries: u64,
    pub clip_samples: u64,
    pub last_exec_us: u32,
    pub avg_exec_us: u32,
    pub p50_exec_us: u32,
    pub p95_exec_us: u32,
    pub p99_exec_us: u32,
    pub max_exec_us: u32,
    pub deadline_us: u32,
    pub cpu_load_pct: f32,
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
    pub reported_latency_ms: f32,
    pub callback_stats: CallbackStats,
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
