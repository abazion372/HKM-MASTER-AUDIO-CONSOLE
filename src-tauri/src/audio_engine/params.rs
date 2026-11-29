//! Serde parameter contracts & lock-free configuration snapshots for
//! HKM Core Audio Engine v2 (Native Rust 64-Bit DSP).
//!
//! Field names match the TypeScript types in `src/hkm/types/audio.ts`
//! (`camelCase`) so the React console can push live parameter updates directly
//! via Tauri IPC with zero glue mapping overhead.

use serde::{Deserialize, Serialize};

pub const MAX_CHANNELS: usize = 16;
pub const MAX_ZONES: usize = 16;
pub const MAX_EQ_BANDS: usize = 20;
pub const MAX_MASTER_PEQ_BANDS: usize = 8;
pub const ISO_31_FREQUENCIES: [f64; 31] = [
    20.0, 25.0, 31.5, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0,
    500.0, 630.0, 800.0, 1000.0, 1250.0, 1600.0, 2000.0, 2500.0, 3150.0, 4000.0, 5000.0, 6300.0,
    8000.0, 10000.0, 12500.0, 16000.0, 20000.0,
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChannelParam {
    pub id: String,
    pub index: usize,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_neg48")]
    pub fader_db: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub pad_db: bool,
    #[serde(default)]
    pub polarity_inverted: bool,
    #[serde(default = "default_20")]
    pub hpf_hz: f64,
    #[serde(default)]
    pub pan: f64,
    #[serde(default = "default_neg48")]
    pub gate_threshold_db: f64,
    #[serde(default = "default_neg18")]
    pub comp_threshold_db: f64,
    #[serde(default = "default_comp_ratio")]
    pub comp_ratio: f64,
    #[serde(default)]
    pub eq_low_db: f64,
    #[serde(default)]
    pub eq_mid_db: f64,
    #[serde(default = "default_1200")]
    pub eq_mid_freq_hz: f64,
    #[serde(default)]
    pub eq_high_db: f64,
    #[serde(default)]
    pub hardware_input_id: Option<String>,
    #[serde(default)]
    pub hardware_input_label: Option<String>,
    /// `'mic' | 'line' | 'inst'` — controls honest unity gain staging.
    #[serde(default)]
    pub input_mode: Option<String>,
    #[serde(default = "default_true")]
    pub main_pa_assign: Option<bool>,
}

fn default_neg48() -> f64 {
    -48.0
}
fn default_neg18() -> f64 {
    -18.0
}
fn default_20() -> f64 {
    20.0
}
fn default_1200() -> f64 {
    1200.0
}
fn default_comp_ratio() -> f64 {
    3.0
}
fn default_true() -> Option<bool> {
    Some(true)
}
fn default_one() -> f64 {
    1.0
}
fn default_1000() -> f64 {
    1000.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEqBand {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(rename = "type", default = "default_peaking")]
    pub filter_type: String,
    #[serde(default = "default_1000")]
    pub frequency: f64,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_one")]
    pub q: f64,
}

fn default_peaking() -> String {
    "peaking".to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCompressorConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_neg18")]
    pub threshold_db: f64,
    #[serde(default = "default_comp_ratio")]
    pub ratio: f64,
    #[serde(default = "default_12")]
    pub attack_ms: f64,
    #[serde(default = "default_140")]
    pub release_ms: f64,
    #[serde(default)]
    pub makeup_db: f64,
}
fn default_12() -> f64 {
    12.0
}
fn default_140() -> f64 {
    140.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeLimiterConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_neg1")]
    pub ceiling_db: f64,
    #[serde(default = "default_60")]
    pub release_ms: f64,
}
fn default_neg1() -> f64 {
    -1.0
}
fn default_60() -> f64 {
    60.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeGateConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_neg48")]
    pub threshold_db: f64,
    #[serde(default = "default_neg24")]
    pub range_db: f64,
}
fn default_neg24() -> f64 {
    -24.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDeEsserConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_6200")]
    pub frequency_hz: f64,
    #[serde(default = "default_neg22")]
    pub threshold_db: f64,
}
fn default_6200() -> f64 {
    6200.0
}
fn default_neg22() -> f64 {
    -22.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeGraphicEq31Band {
    #[serde(default)]
    pub hz: Option<f64>,
    #[serde(default)]
    pub frequency_hz: Option<f64>,
    #[serde(default)]
    pub gain_db: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeGraphicEq31Config {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub bands: Vec<NativeGraphicEq31Band>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCleanStandbyConfig {
    #[serde(default)]
    pub dc_blocker_enabled: bool,
    #[serde(default = "default_off")]
    pub mains_hum_notch: String,
    #[serde(default)]
    pub adaptive_standby_gate: bool,
    #[serde(default = "default_neg64")]
    pub standby_gate_threshold_db: f64,
}
fn default_off() -> String {
    "off".to_string()
}
fn default_neg64() -> f64 {
    -64.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeDspConfig {
    #[serde(default)]
    pub bypassed: bool,
    #[serde(default)]
    pub input_trim_db: f64,
    #[serde(default)]
    pub hpf_enabled: bool,
    #[serde(default = "default_20")]
    pub hpf_hz: f64,
    #[serde(default)]
    pub lpf_enabled: bool,
    #[serde(default = "default_18500")]
    pub lpf_hz: f64,
    #[serde(default)]
    pub eq_bands: Vec<NativeEqBand>,
    #[serde(default)]
    pub compressor: Option<NativeCompressorConfig>,
    #[serde(default)]
    pub limiter: Option<NativeLimiterConfig>,
    #[serde(default)]
    pub gate: Option<NativeGateConfig>,
    #[serde(default)]
    pub de_esser: Option<NativeDeEsserConfig>,
    #[serde(default)]
    pub polarity_inverted: bool,
    #[serde(default = "default_one")]
    pub stereo_width: f64,
    #[serde(default)]
    pub master_delay_ms: f64,
    #[serde(default)]
    pub master_output_gain_db: Option<f64>,
    #[serde(default)]
    pub graphic_eq31: Option<NativeGraphicEq31Config>,
    #[serde(default)]
    pub clean_standby: Option<NativeCleanStandbyConfig>,
}
fn default_18500() -> f64 {
    18500.0
}

impl Default for NativeDspConfig {
    fn default() -> Self {
        Self {
            bypassed: false,
            input_trim_db: 0.0,
            hpf_enabled: false,
            hpf_hz: 20.0,
            lpf_enabled: false,
            lpf_hz: 20000.0,
            eq_bands: Vec::new(),
            compressor: None,
            limiter: Some(NativeLimiterConfig {
                enabled: true,
                ceiling_db: -1.0,
                release_ms: 60.0,
            }),
            gate: None,
            de_esser: None,
            polarity_inverted: false,
            stereo_width: 1.0,
            master_delay_ms: 0.0,
            master_output_gain_db: Some(0.0),
            graphic_eq31: None,
            clean_standby: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeOutputCrossover {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub hpf_enabled: bool,
    #[serde(default = "default_20")]
    pub hpf_hz: f64,
    #[serde(default = "default_lr24")]
    pub hpf_slope: String,
    #[serde(default)]
    pub lpf_enabled: bool,
    #[serde(default = "default_20000")]
    pub lpf_hz: f64,
    #[serde(default = "default_lr24")]
    pub lpf_slope: String,
}
fn default_lr24() -> String {
    "LR24".to_string()
}
fn default_20000() -> f64 {
    20000.0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeOutputAmp {
    #[serde(default)]
    pub standby: bool,
    #[serde(default = "default_bool_true")]
    pub limiter_enabled: bool,
    #[serde(default = "default_neg1")]
    pub limiter_ceiling_db: f64,
}
fn default_bool_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSpeakerZone {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub delay_ms: f64,
    #[serde(default)]
    pub level_db: f64,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub polarity_inverted: bool,
    #[serde(default)]
    pub eq_enabled: Option<bool>,
    #[serde(default)]
    pub eq_bands: Option<Vec<NativeEqBand>>,
    #[serde(default)]
    pub crossover: Option<NativeOutputCrossover>,
    #[serde(default)]
    pub amp: Option<NativeOutputAmp>,
    #[serde(default)]
    pub hardware_output_id: Option<String>,
    #[serde(default)]
    pub hardware_output: Option<String>,
}

/// Output monitor & safety routing state pushed from the console header.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMonitorState {
    pub monitor_audible: bool,
    pub monitor_level_db: f64,
    pub talkback_active: bool,
    pub emergency_muted: bool,
}

impl Default for NativeMonitorState {
    fn default() -> Self {
        Self {
            monitor_audible: true,
            monitor_level_db: 0.0,
            talkback_active: false,
            emergency_muted: false,
        }
    }
}

/// Complete engine start configuration passed from frontend `liveAudioEngine`.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeStartRequest {
    /// `'live-mic' | 'desktop-audio' | 'pink-noise'`
    pub source_mode: String,
    /// Optional preferred output device ID or friendly label (`None` = system default).
    pub output_device_id: Option<String>,
    pub output_device_label: Option<String>,
    /// `'wasapi-exclusive' | 'wasapi-raw' | 'asio' | 'auto'`
    #[serde(default = "default_auto")]
    pub driver_preference: String,
    /// Requested sample rate (default 48000 Hz; exclusive/ASIO negotiates cleanly).
    #[serde(default = "default_48000")]
    pub sample_rate: u32,
    pub channels: Vec<NativeChannelParam>,
    pub dsp: NativeDspConfig,
    pub zones: Vec<NativeSpeakerZone>,
    pub monitor: NativeMonitorState,
}
fn default_auto() -> String {
    "auto".to_string()
}
fn default_48000() -> u32 {
    48_000
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeAudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: String, // "input" | "output" | "asio"
    pub is_default: bool,
    pub channels: u16,
    pub sample_rate: u32,
    pub backend: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEngineStatus {
    pub running: bool,
    pub backend: String,
    pub exclusive_mode: bool,
    pub raw_mode: bool,
    pub bypassed: bool,
    pub sample_rate: u32,
    pub buffer_frames: u32,
    pub bit_depth: u16,
    pub output_channels: u16,
    pub round_trip_latency_ms: f64,
    pub output_device_name: String,
    pub active_input_label: String,
    pub active_input_count: usize,
    pub xruns: u64,
    pub cpu_load_pct: f64,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChannelMeter {
    pub rms_db: f64,
    pub peak_db: f64,
    pub comp_gr_db: f64,
    pub active: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeZoneMeter {
    pub zone_id: String,
    pub rms_db: f64,
    pub peak_db: f64,
    pub true_peak_db: f64,
    pub limiter_reduction_db: f64,
    pub clipping: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeFeedbackRisk {
    pub detected: bool,
    pub severity: String, // "clear" | "watch" | "critical"
    pub frequency_hz: Option<f64>,
    pub held_sec: f64,
    pub prominence_db: f64,
    pub persistence_sec: f64,
    pub confidence: f64,
}

impl Default for NativeFeedbackRisk {
    fn default() -> Self {
        Self {
            detected: false,
            severity: "clear".to_string(),
            frequency_hz: None,
            held_sec: 0.0,
            prominence_db: 0.0,
            persistence_sec: 0.0,
            confidence: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeHumRisk {
    pub detected: bool,
    pub fundamental_hz: Option<u32>,
    pub harmonic100_db: f64,
    pub harmonic150_db: f64,
    pub confidence: f64,
}

impl Default for NativeHumRisk {
    fn default() -> Self {
        Self {
            detected: false,
            fundamental_hz: None,
            harmonic100_db: -96.0,
            harmonic150_db: -96.0,
            confidence: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMudRisk {
    pub detected: bool,
    pub band_energy_db: f64,
    pub center_hz: u32,
}

impl Default for NativeMudRisk {
    fn default() -> Self {
        Self {
            detected: false,
            band_energy_db: -96.0,
            center_hz: 220,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTelemetrySnapshot {
    pub running: bool,
    pub sample_rate: u32,
    pub backend: String,
    pub exclusive_mode: bool,
    pub bypassed: bool,
    pub round_trip_latency_ms: f64,
    pub xruns: u64,
    pub active_input_label: String,
    pub captured_channels: usize,
    pub pre_rms_db: f64,
    pub post_rms_db: f64,
    pub post_l_rms_db: f64,
    pub post_r_rms_db: f64,
    pub pre_peak_db: f64,
    pub post_peak_db: f64,
    pub post_l_peak_db: f64,
    pub post_r_peak_db: f64,
    pub true_peak_db: f64,
    pub estimated_lufs: f64,
    pub gain_reduction_db: f64,
    pub noise_floor_db: f64,
    pub clipping_events: u64,
    pub feedback_risk: NativeFeedbackRisk,
    pub hum_risk: NativeHumRisk,
    pub mud_risk: NativeMudRisk,
    pub channels: Vec<NativeChannelMeter>,
    pub zones: Vec<NativeZoneMeter>,
    /// Optional 2048-bin dB Pre/Post spectrum (populated only when requested).
    pub spectrum_pre_db: Option<Vec<f32>>,
    pub spectrum_post_db: Option<Vec<f32>>,
}
