//! Control-plane parameter model — the serde mirror of the web console's state.
//!
//! The console persists and pushes the SAME JSON shapes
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

fn default_preamp_gain_db() -> f64 {
    24.0
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InputChannel {
    pub id: String,
    #[serde(default = "default_preamp_gain_db")]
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
    pub comp_attack_ms: Option<f64>,
    pub comp_release_ms: Option<f64>,
    pub comp_makeup_db: Option<f64>,
    pub comp_auto_makeup: Option<bool>,
    pub eq_low_db: f64,
    pub eq_mid_db: f64,
    pub eq_mid_freq_hz: f64,
    pub eq_high_db: f64,
    pub hardware_input_id: Option<String>,
    pub fx_rack: Option<FxRackState>,
    /// Per-path DSP processing order: `false` = EQ/FX -> Dynamics, `true` = Dynamics -> EQ/FX.
    pub dyn_pre_eq: bool,
    /// Input latency alignment delay (ms, 0..=250). Delays THIS strip so faster sources
    /// (ASIO direct / low-latency mics) can be time-aligned with slower sources
    /// (loopback / process-loopback / virtual-cable feeds) for zero-offset mixing.
    /// Applied with the dual-tap crossfading DelayLine before the strip preamp.
    #[serde(default)]
    pub input_delay_ms: f64,
    /// Route this strip into Main L/R bus (`None` / `Some(true)` = assigned; `Some(false)` = bus/matrix only).
    pub assign_main: Option<bool>,
    /// Optional Mute Group assignment (`Some(0..=3)` for Mute Groups 1..4).
    pub mute_group: Option<u8>,
    /// Per-Mix-Bus send levels in dB (`<= -79.0` = off) for Mix Buses `0..MAX_BUSES`.
    pub bus_sends_db: Vec<f64>,
}

impl Default for InputChannel {
    fn default() -> Self {
        InputChannel {
            id: String::new(),
            gain_db: default_preamp_gain_db(),
            fader_db: 0.0,
            mute: false,
            solo: false,
            pad_db: false,
            polarity_inverted: false,
            hpf_hz: 20.0,
            pan: 0.0,
            comp_enabled: None,
            comp_threshold_db: None,
            comp_ratio: None,
            comp_attack_ms: None,
            comp_release_ms: None,
            comp_makeup_db: None,
            comp_auto_makeup: None,
            eq_low_db: 0.0,
            eq_mid_db: 0.0,
            eq_mid_freq_hz: 1200.0,
            eq_high_db: 0.0,
            hardware_input_id: None,
            fx_rack: None,
            dyn_pre_eq: false,
            input_delay_ms: 0.0,
            assign_main: None,
            mute_group: None,
            bus_sends_db: Vec::new(),
        }
    }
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
    /// When `true` (out-of-the-box default!), delivers EXACT 0.00 ms (0 samples)
    /// DSP algorithmic latency. Set `false` for optional 5.0 ms mastering lookahead.
    pub zero_latency: bool,
}

/// Automatic input alignment (ADC / PDC-style delay compensation) — the
/// industry-standard remedy for inputs whose structural latency CANNOT be
/// reduced any further (process loopback, virtual cables, mismatched-rate
/// devices, driver buffering): the mixer measures every bound input's live
/// latency (EMA-smoothed over ~1.5 s) and automatically delays every faster
/// input by (max − own) so ALL inputs land on one shared timeline, additive
/// with the manual per-channel `inputDelayMs` knob. This is what Pro Tools ADC,
/// Cubase/Logic PDC and JUCE `setLatencySamples` hosts do; out-of-the-box it is
/// ON, and with a single input (or all-zero-latency ASIO inputs) it changes
/// nothing (compensation is exactly 0 ms).
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AlignConfig {
    pub auto_input_align: bool,
}

impl Default for AlignConfig {
    fn default() -> Self {
        AlignConfig {
            auto_input_align: true,
        }
    }
}

impl Default for LimiterConfig {
    fn default() -> Self {
        LimiterConfig {
            enabled: true,
            // -0.3 dBFS default ceiling: full-scale hot output for PA feeds (the old
            // -1.0 dBFS policy forfeited ~12% of DAC voltage before the amp ever saw signal).
            ceiling_db: -0.3,
            release_ms: 50.0,
            zero_latency: true,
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
            enabled: false,
            profile: "reference-pure".to_string(),
            de_mud_pct: 0.0,
            focus_pct: 0.0,
            air_silk_pct: 0.0,
            deep_bass_pct: 0.0,
            glue_pct: 0.0,
            space_pct: 0.0,
            small_speaker_guard: false,
            auto_loudness_match: true,
        }
    }
}

/// Bandwidth & discrimination profile for the 24-Filter Acoustic Feedback Suppressor (AFS).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AfsFilterMode {
    Speech,
    #[default]
    MusicLow,
    MusicMed,
    MusicHigh,
}

impl AfsFilterMode {
    pub const ALL: [AfsFilterMode; 4] = [
        AfsFilterMode::Speech,
        AfsFilterMode::MusicLow,
        AfsFilterMode::MusicMed,
        AfsFilterMode::MusicHigh,
    ];

    /// Biquad peaking Q matched to pro 1/10 – 1/80 octave surgical notch widths.
    pub fn default_q(self) -> f32 {
        match self {
            AfsFilterMode::Speech => 14.4,    // ~1/10 oct
            AfsFilterMode::MusicLow => 28.8,  // ~1/20 oct
            AfsFilterMode::MusicMed => 57.7,  // ~1/40 oct
            AfsFilterMode::MusicHigh => 115.4, // ~1/80 oct
        }
    }

    pub fn bandwidth_label(self) -> &'static str {
        match self {
            AfsFilterMode::Speech => "1/10 oct",
            AfsFilterMode::MusicLow => "1/20 oct",
            AfsFilterMode::MusicMed => "1/40 oct",
            AfsFilterMode::MusicHigh => "1/80 oct",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            AfsFilterMode::Speech => "SPEECH 1/10",
            AfsFilterMode::MusicLow => "MUS LO 1/20",
            AfsFilterMode::MusicMed => "MUS MD 1/40",
            AfsFilterMode::MusicHigh => "MUS HI 1/80",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AfsFilterKind {
    #[default]
    Empty,
    Fixed,
    Live,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AfsFilterSpec {
    pub freq_hz: f32,
    pub cut_db: f32,
    pub q: f32,
    pub kind: AfsFilterKind,
    pub locked: bool,
    pub bypassed: bool,
}

impl Default for AfsFilterSpec {
    fn default() -> Self {
        AfsFilterSpec {
            freq_hz: 1000.0,
            cut_db: 0.0,
            q: 28.8,
            kind: AfsFilterKind::Empty,
            locked: false,
            bypassed: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AfsConfig {
    pub enabled: bool,
    pub bypass: bool,
    pub ring_out_mode: bool,
    pub freeze_detect: bool,
    pub mode: AfsFilterMode,
    pub fixed_count: u8,
    pub sensitivity_pct: f32,
    pub max_depth_db: f32,
    pub live_lift_enabled: bool,
    pub live_lift_sec: f32,
    pub fixed_filters: Vec<AfsFilterSpec>,
    pub clear_live_seq: u64,
    pub clear_all_seq: u64,
    pub lock_live_to_fixed_seq: u64,
}

impl Default for AfsConfig {
    fn default() -> Self {
        AfsConfig {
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
    pub afs: AfsConfig,
    pub align: AlignConfig,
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
            afs: AfsConfig::default(),
            align: AlignConfig::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Speaker zone (DSP + routing fields only)
// ---------------------------------------------------------------------------

/// Full pro-audio crossover slope & alignment library (6–48 dB/oct across
/// Linkwitz-Riley, Butterworth, and Bessel — matching Audiotec Fischer / Lake!).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum OutputCrossoverSlope {
    BW6,
    LR12,
    BW12,
    BS12,
    BW18,
    BS18,
    #[default]
    LR24,
    BW24,
    BS24,
    LR36,
    BW36,
    BS36,
    LR48,
    BW48,
    BS48,
}

/// One cascaded filter stage descriptor: `(is_first_order, pole_q)`.
#[derive(Clone, Copy, Debug)]
pub struct CrossoverStageSpec {
    pub first_order: bool,
    pub q: f32,
}

impl OutputCrossoverSlope {
    pub const ALL: [OutputCrossoverSlope; 15] = [
        OutputCrossoverSlope::BW6,
        OutputCrossoverSlope::LR12,
        OutputCrossoverSlope::BW12,
        OutputCrossoverSlope::BS12,
        OutputCrossoverSlope::BW18,
        OutputCrossoverSlope::BS18,
        OutputCrossoverSlope::LR24,
        OutputCrossoverSlope::BW24,
        OutputCrossoverSlope::BS24,
        OutputCrossoverSlope::LR36,
        OutputCrossoverSlope::BW36,
        OutputCrossoverSlope::BS36,
        OutputCrossoverSlope::LR48,
        OutputCrossoverSlope::BW48,
        OutputCrossoverSlope::BS48,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::BW6 => "BW6",
            Self::LR12 => "LR12",
            Self::BW12 => "BW12",
            Self::BS12 => "BS12",
            Self::BW18 => "BW18",
            Self::BS18 => "BS18",
            Self::LR24 => "LR24",
            Self::BW24 => "BW24",
            Self::BS24 => "BS24",
            Self::LR36 => "LR36",
            Self::BW36 => "BW36",
            Self::BS36 => "BS36",
            Self::LR48 => "LR48",
            Self::BW48 => "BW48",
            Self::BS48 => "BS48",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BW6 => "6 dB/oct Butterworth",
            Self::LR12 => "12 dB/oct Linkwitz-Riley",
            Self::BW12 => "12 dB/oct Butterworth",
            Self::BS12 => "12 dB/oct Bessel",
            Self::BW18 => "18 dB/oct Butterworth",
            Self::BS18 => "18 dB/oct Bessel",
            Self::LR24 => "24 dB/oct Linkwitz-Riley",
            Self::BW24 => "24 dB/oct Butterworth",
            Self::BS24 => "24 dB/oct Bessel",
            Self::LR36 => "36 dB/oct Linkwitz-Riley",
            Self::BW36 => "36 dB/oct Butterworth",
            Self::BS36 => "36 dB/oct Bessel",
            Self::LR48 => "48 dB/oct Linkwitz-Riley",
            Self::BW48 => "48 dB/oct Butterworth",
            Self::BS48 => "48 dB/oct Bessel",
        }
    }

    pub fn from_code(raw: &str) -> Self {
        match raw.trim().to_ascii_uppercase().as_str() {
            "BW6" | "6" | "6DB" => Self::BW6,
            "LR12" | "12" => Self::LR12,
            "BW12" => Self::BW12,
            "BS12" | "BESSEL12" => Self::BS12,
            "BW18" | "18" => Self::BW18,
            "BS18" | "BESSEL18" => Self::BS18,
            "BW24" => Self::BW24,
            "BS24" | "BESSEL24" => Self::BS24,
            "LR36" | "36" => Self::LR36,
            "BW36" => Self::BW36,
            "BS36" | "BESSEL36" => Self::BS36,
            "LR48" | "48" => Self::LR48,
            "BW48" => Self::BW48,
            "BS48" | "BESSEL48" => Self::BS48,
            _ => Self::LR24,
        }
    }

    /// Returns up to 4 cascaded textbook pole stages (`(first_order, Q)`).
    pub fn stages(self) -> &'static [CrossoverStageSpec] {
        const S1: CrossoverStageSpec = CrossoverStageSpec {
            first_order: true,
            q: 0.707_106_77,
        };
        const fn s2(q: f32) -> CrossoverStageSpec {
            CrossoverStageSpec {
                first_order: false,
                q,
            }
        }
        const BW6: &[CrossoverStageSpec] = &[S1];
        const LR12: &[CrossoverStageSpec] = &[s2(0.5)];
        const BW12: &[CrossoverStageSpec] = &[s2(0.707_106_77)];
        const BS12: &[CrossoverStageSpec] = &[s2(0.577_350_26)];
        const BW18: &[CrossoverStageSpec] = &[S1, s2(1.0)];
        const BS18: &[CrossoverStageSpec] = &[S1, s2(0.691_046_6)];
        const LR24: &[CrossoverStageSpec] = &[s2(0.707_106_77), s2(0.707_106_77)];
        const BW24: &[CrossoverStageSpec] = &[s2(0.541_196_1), s2(1.306_563)];
        const BS24: &[CrossoverStageSpec] = &[s2(0.521_934_6), s2(0.805_538_3)];
        const LR36: &[CrossoverStageSpec] = &[S1, S1, s2(1.0), s2(1.0)];
        const BW36: &[CrossoverStageSpec] = &[s2(0.517_638_1), s2(0.707_106_77), s2(1.931_851_7)];
        const BS36: &[CrossoverStageSpec] = &[s2(0.510_317_8), s2(0.611_194_55), s2(1.023_314)];
        const LR48: &[CrossoverStageSpec] = &[
            s2(0.541_196_1),
            s2(1.306_563),
            s2(0.541_196_1),
            s2(1.306_563),
        ];
        const BW48: &[CrossoverStageSpec] = &[
            s2(0.509_795_6),
            s2(0.601_344_9),
            s2(0.899_976_2),
            s2(2.562_915_6),
        ];
        const BS48: &[CrossoverStageSpec] = &[
            s2(0.505_991_1),
            s2(0.559_609_2),
            s2(0.710_852_1),
            s2(1.225_669_4),
        ];
        match self {
            Self::BW6 => BW6,
            Self::LR12 => LR12,
            Self::BW12 => BW12,
            Self::BS12 => BS12,
            Self::BW18 => BW18,
            Self::BS18 => BS18,
            Self::LR24 => LR24,
            Self::BW24 => BW24,
            Self::BS24 => BS24,
            Self::LR36 => LR36,
            Self::BW36 => BW36,
            Self::BS36 => BS36,
            Self::LR48 => LR48,
            Self::BW48 => BW48,
            Self::BS48 => BS48,
        }
    }
}

impl<'de> serde::Deserialize<'de> for OutputCrossoverSlope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = Option::<String>::deserialize(deserializer)?.unwrap_or_default();
        Ok(Self::from_code(&raw))
    }
}

/// Per-rail All-Pass Phase Alignment band (1st-order 90°/180° or 2nd-order 180°/360°
/// acoustic phase rotation with exact 0.00 dB magnitude ripple!).
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AllPassPhaseBand {
    pub enabled: bool,
    /// `1` = 1st-order All-Pass, `2` = 2nd-order All-Pass.
    pub order: u8,
    pub frequency_hz: f64,
    pub q: f64,
}

impl Default for AllPassPhaseBand {
    fn default() -> Self {
        AllPassPhaseBand {
            enabled: false,
            order: 2,
            frequency_hz: 100.0,
            q: 0.707,
        }
    }
}

/// Per-rail real-time Linear-Phase FIR Convolution slot (kernel compiled OFF audio thread!).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RailFirConfig {
    pub enabled: bool,
    #[serde(skip)]
    pub kernel: Option<std::sync::Arc<super::fir::FirKernel>>,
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

fn default_limiter_release_ms() -> f64 {
    90.0
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputAmpConfig {
    pub standby: bool,
    pub limiter_enabled: bool,
    pub limiter_ceiling_db: f64,
    /// Per-zone limiter release (ms, 35..=500). Decoupled from the master limiter so
    /// cascaded stages never share identical time constants (double-duck pumping fix).
    #[serde(default = "default_limiter_release_ms")]
    pub limiter_release_ms: f64,
}

impl Default for OutputAmpConfig {
    fn default() -> Self {
        OutputAmpConfig {
            standby: false,
            limiter_enabled: true,
            limiter_ceiling_db: -0.3,
            limiter_release_ms: default_limiter_release_ms(),
        }
    }
}

fn default_max_ceiling_db() -> f64 {
    // Aligned with the rail limiter ceiling clamp (-0.2 dBFS minimum): protection
    // profiles no longer silently derate a full-scale -0.3 dBFS PA ceiling.
    -0.2
}

fn default_driver_class() -> String {
    "full-range".into()
}

/// Hardware Loudspeaker Protection Profile (`R-1`).
/// When `enabled == true && !commissioning_override`, the audio engine enforces
/// minimum protective HPF and mandatory limiting directly in `OutputRail::apply`
/// regardless of user DSP settings or UI overrides.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProtectionProfile {
    pub enabled: bool,
    #[serde(default = "default_driver_class")]
    pub driver_class: String,
    pub min_hpf_hz: f64,
    #[serde(default = "default_max_ceiling_db")]
    pub max_ceiling_db: f64,
    #[serde(default = "default_true_mon")]
    pub limiter_mandatory: bool,
    pub commissioning_override: bool,
}

impl Default for ProtectionProfile {
    fn default() -> Self {
        ProtectionProfile {
            // Out-of-the-box protection ON (external audit D-1 / ground rule:
            // "fail safe by default" — punch comes from the transparent v2.2.0
            // PA curve, never from removing the loudspeaker safety rail).
            enabled: true,
            driver_class: default_driver_class(),
            min_hpf_hz: 20.0,
            max_ceiling_db: default_max_ceiling_db(),
            limiter_mandatory: true,
            commissioning_override: false,
        }
    }
}

/// Per-speaker-rail dedicated DSP stage (`Rail -> DSP -> EQ -> Crossover -> Amplifier -> Speaker`).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RailDspConfig {
    pub enabled: bool,
    pub input_trim_db: f64,
    pub stereo_width: f64,
    pub gate_enabled: bool,
    pub gate_threshold_db: f64,
    pub gate_range_db: f64,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
    pub clarity: ClarityConfig,
}

impl Default for RailDspConfig {
    fn default() -> Self {
        RailDspConfig {
            enabled: false,
            input_trim_db: 0.0,
            stereo_width: 1.0,
            gate_enabled: false,
            gate_threshold_db: -50.0,
            gate_range_db: -30.0,
            comp_enabled: false,
            comp_threshold_db: -18.0,
            comp_ratio: 2.5,
            comp_attack_ms: 12.0,
            comp_release_ms: 140.0,
            comp_makeup_db: 0.0,
            clarity: ClarityConfig::default(),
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
    /// Per-rail All-Pass Phase Alignment filters (up to 2 independent 1st/2nd-order stages).
    pub phase_allpass: Vec<AllPassPhaseBand>,
    /// Per-rail Linear-Phase Partitioned FIR Convolution filter (up to 4096 taps).
    pub fir: RailFirConfig,
    /// When `true`, this rail receives an independent `N x M` custom mix from input strips
    /// (and optionally Mix Buses via `matrix_bus_sends_db`) instead of the shared Master L/R bus!
    pub matrix_enabled: bool,
    /// Per-input-strip send levels in dB (`<= -79.0` = muted/off) when `matrix_enabled == true`.
    pub matrix_sends_db: Vec<f64>,
    /// Optional Mix-Bus-to-Matrix send levels in dB (`<= -79.0` = muted/off).
    pub matrix_bus_sends_db: Vec<f64>,
    /// Optional source selection (`None` = Master L/R or Matrix; `Some(0..MAX_BUSES)` = Mix Bus source).
    pub bus_source: Option<u8>,
    /// Mandatory loudspeaker protection profile (minimum HPF & non-bypassable ceiling).
    pub protection: Option<ProtectionProfile>,
    /// Dedicated per-speaker DSP stage running BEFORE per-rail EQ & Crossover.
    pub dsp: Option<RailDspConfig>,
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

fn default_true_mon() -> bool {
    true
}

fn default_stream_ceiling_db() -> f64 {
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

fn default_center_lfe_hz() -> f64 {
    120.0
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
    /// Optional dedicated PFL / Cue headphone monitor render endpoint.
    pub cue_endpoint_id: Option<String>,
    /// PFL / Cue monitor bus level (-48..+12 dB).
    pub cue_gain_db: f64,
    /// Explicit Solo-In-Place arm flag (`false` = strictly non-destructive PFL Cue!).
    pub sip_mode_armed: bool,
    /// Operator-designated failover render endpoint (when primary output fails).
    pub failover_endpoint_id: Option<String>,
    /// Explicit permission to fall back to OS Default speaker on primary failure (default `false` = fail silent + alarm).
    pub allow_default_failover: bool,
    /// Center/LFE hardware split crossover frequency in Hz (default 120 Hz, clamped 40..300 Hz).
    #[serde(default = "default_center_lfe_hz")]
    pub center_lfe_xover_hz: f64,
    /// OBS/stream render endpoint (None = disabled).
    pub stream_endpoint_id: Option<String>,
    /// Dedicated broadcast stream bus active gate (independent of PA mute).
    #[serde(default = "default_true_mon")]
    pub stream_enabled: bool,
    /// Dedicated broadcast stream bus trim (-36..+12 dB).
    #[serde(default)]
    pub stream_gain_db: f64,
    /// Dedicated broadcast stream bus True-Peak ceiling (-12..-0.1 dBTP).
    #[serde(default = "default_stream_ceiling_db")]
    pub stream_limiter_ceiling_db: f64,
    /// Broadcast Loudness Ride: constant-LUFS gain rider on the OBS/stream bus
    /// (EBU R128-class short-term loudness AGC; punch window preserved).
    #[serde(default = "default_stream_loudness_rider")]
    pub stream_loudness_rider: bool,
    /// OBS/stream loudness ride target in LUFS (-30..-8, default -16:
    /// EBU R 128 s2 streaming band / AES streaming recommendation).
    #[serde(default = "default_stream_loudness_target_lufs")]
    pub stream_loudness_target_lufs: f64,
    /// Rider maximum boost authority in dB (0..18, default +6).
    #[serde(default = "default_stream_rider_max_boost_db")]
    pub stream_rider_max_boost_db: f64,
    /// Rider maximum cut authority in dB (0..24, default 12).
    #[serde(default = "default_stream_rider_max_cut_db")]
    pub stream_rider_max_cut_db: f64,
    /// Single-speaker / raw native path override.
    pub raw_output: RawOutputConfig,
    /// Broadcast alignment test tone oscillator.
    pub test_tone_enabled: bool,
    pub test_tone_hz: f64,
    pub test_tone_db: f64,
}

impl Default for MonitorParams {
    fn default() -> Self {
        MonitorParams {
            audible: false,
            level_db: 0.0,
            talkback_active: false,
            emergency_mute: false,
            output_endpoint_id: None,
            cue_endpoint_id: None,
            cue_gain_db: 0.0,
            sip_mode_armed: false,
            failover_endpoint_id: None,
            allow_default_failover: false,
            center_lfe_xover_hz: default_center_lfe_hz(),
            stream_endpoint_id: None,
            stream_enabled: true,
            stream_gain_db: 0.0,
            stream_limiter_ceiling_db: -1.0,
            stream_loudness_rider: true,
            stream_loudness_target_lufs: -16.0,
            stream_rider_max_boost_db: 6.0,
            stream_rider_max_cut_db: 12.0,
            raw_output: RawOutputConfig::default(),
            test_tone_enabled: false,
            test_tone_hz: 1000.0,
            test_tone_db: -18.0,
        }
    }
}

/// Stereo Mix Bus / Subgroup / Aux Bus (`HKM-002` / `F-1`).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MixBusConfig {
    pub id: String,
    pub name: String,
    pub level_db: f64,
    pub mute: bool,
    pub solo: bool,
    pub pan: f64,
    /// When `true` (Subgroup mode), this bus sums into Main L/R pre-MasterChain.
    /// When `false` (Aux/Monitor mode), it feeds only Zone `bus_source` / Matrix sends.
    #[serde(default = "default_true_mon")]
    pub assign_main: bool,
    pub comp_enabled: bool,
    pub comp_threshold_db: f64,
    pub comp_ratio: f64,
    pub comp_attack_ms: f64,
    pub comp_release_ms: f64,
    pub comp_makeup_db: f64,
}

impl Default for MixBusConfig {
    fn default() -> Self {
        MixBusConfig {
            id: String::new(),
            name: String::new(),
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

// ---------------------------------------------------------------------------
// Whole-engine config snapshot
// ---------------------------------------------------------------------------

pub const ENGINE_CONFIG_SCHEMA_VERSION: u32 = 2;

fn default_schema_version() -> u32 {
    ENGINE_CONFIG_SCHEMA_VERSION
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineConfig {
    /// Versioned control-plane schema (defaults to `2` for Mix Buses + Cue/PFL + Protection).
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// "live-mic" | "desktop-audio" | "pink-noise"
    pub source_mode: String,
    pub channels: Vec<InputChannel>,
    /// Up to 4 stereo Mix Buses (Subgroups or Aux sends).
    pub mix_buses: Vec<MixBusConfig>,
    /// 4 global Mute Groups (silencing all channels assigned to group `0..4`).
    pub mute_groups: [bool; 4],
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
            mix_buses: Vec::new(),
            mute_groups: [false; 4],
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
    pub fault_latched: bool,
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
    pub fault_latched: bool,
    pub reported_latency_ms: f32,
    /// Per-channel automatic input alignment delay (ms) currently applied by
    /// `dsp.align.autoInputAlign` (0.0 when off / no misalignment).
    pub channel_align_ms: Vec<f32>,
    /// The EMA-smoothed maximum live input latency all inputs are aligned to
    /// (0.0 when auto-align is off or all inputs already report ~0 ms).
    pub align_anchor_ms: f32,
    pub callback_stats: CallbackStats,
    pub last_error: Option<String>,
    /// Non-error operator notices (amber, not red): expected operational
    /// conditions like a parked capture input waiting for its card's single
    /// HDAudio recording bus (Xonar DGX class capture-pin arbitration).
    pub last_notice: Option<String>,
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
