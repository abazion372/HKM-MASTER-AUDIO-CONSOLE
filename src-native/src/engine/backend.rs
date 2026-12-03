//! Capability-driven audio backend abstraction and honest platform matrix.
//!
//! The HKM engine separates the real-time DSP graph ([`super::graph::EngineGraph`])
//! from the OS audio I/O driver behind [`AudioBackend`]. Windows WASAPI
//! (Shared + Exclusive + Per-App / Process-Exclusion Loopback) and Pure-Rust
//! Win64 Steinberg ASIO ([`super::asio`]) are both shipping production backends;
//! CoreAudio and PipeWire are explicitly modeled in [`capability_matrix`] as
//! unimplemented roadmap backends rather than stubbed as working.

use super::control::{MAX_RAILS, MAX_STRIPS};
use super::params::EngineDeviceInfo;
use serde::Serialize;

/// Supported or planned host audio driver families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    Wasapi,
    Asio,
    CoreAudio,
    PipeWire,
}

/// Clock domain role of an open hardware stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClockRole {
    /// Drives the engine's render clock (primary output endpoint).
    Master,
    /// Asynchronous capture or auxiliary sink adapted via drift-tracked ASRC.
    FollowerResampled,
    /// Locked to an external hardware word clock / PTP grandmaster.
    ExternalWordClock,
}

/// Honest, machine-readable capability descriptor for an audio backend.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendCapabilities {
    pub kind: BackendKind,
    pub display_name: &'static str,
    /// True ONLY when this backend is implemented and runnable on this build target.
    pub supported: bool,
    pub exclusive_mode: bool,
    pub shared_mode: bool,
    pub process_loopback: bool,
    pub device_hotplug_recovery: bool,
    pub callback_driven: bool,
    pub max_input_channels: u32,
    pub max_output_channels: u32,
    pub supported_sample_rates: &'static [u32],
    pub notes: &'static str,
}

/// Device-independent stream opening specification.
#[derive(Clone, Debug, Default)]
pub struct BackendStreamSpec {
    pub endpoint_id: Option<String>,
    pub exclusive: bool,
    pub channels_hint: Option<u16>,
    pub sample_rate_hint: Option<u32>,
}

/// Hardware-agnostic backend contract for enumerating devices and inspecting
/// platform capabilities without coupling callers to WASAPI COM types.
pub trait AudioBackend: Send + Sync {
    fn kind(&self) -> BackendKind;
    fn capabilities(&self) -> BackendCapabilities;
    fn enumerate_devices(&self) -> Vec<EngineDeviceInfo>;

    fn default_render_endpoint(&self) -> Option<EngineDeviceInfo> {
        self.enumerate_devices()
            .into_iter()
            .find(|d| d.direction == "render" && d.is_default)
    }
}

/// Shipping Windows WASAPI backend (Event-Driven Shared & Exclusive + Process Loopback).
#[derive(Clone, Copy, Debug, Default)]
pub struct WasapiBackend;

impl AudioBackend for WasapiBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Wasapi
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            kind: BackendKind::Wasapi,
            display_name: "Windows WASAPI (Event-Driven Shared / Exclusive + Process Loopback)",
            supported: cfg!(windows),
            exclusive_mode: cfg!(windows),
            shared_mode: cfg!(windows),
            process_loopback: cfg!(windows),
            device_hotplug_recovery: cfg!(windows),
            callback_driven: cfg!(windows),
            max_input_channels: MAX_STRIPS as u32,
            max_output_channels: MAX_RAILS as u32,
            supported_sample_rates: &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000],
            notes: if cfg!(windows) {
                "Production backend: MMCSS Pro Audio render thread, 24-bit/24-in-32/32f/16-bit PCM, \
                 exclusive-to-shared failover, per-app PID and process-exclusion loopback, and \
                 negative-feedback multi-clock ASRC."
            } else {
                "Requires Windows target."
            },
        }
    }

    fn enumerate_devices(&self) -> Vec<EngineDeviceInfo> {
        super::io::enumerate_devices()
    }
}

/// Pure-Rust Win64 Steinberg ASIO backend (`HKLM\SOFTWARE\ASIO` + 24-slot IASIO COM host).
#[derive(Clone, Copy, Debug, Default)]
pub struct AsioBackend;

impl AudioBackend for AsioBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Asio
    }

    fn capabilities(&self) -> BackendCapabilities {
        let supported = cfg!(all(windows, target_arch = "x86_64"));
        BackendCapabilities {
            kind: BackendKind::Asio,
            display_name: "Steinberg ASIO (Pure-Rust Win64 COM Host + WASAPI Failover)",
            supported,
            exclusive_mode: supported,
            shared_mode: false,
            process_loopback: false,
            device_hotplug_recovery: supported,
            callback_driven: supported,
            max_input_channels: MAX_STRIPS as u32,
            max_output_channels: MAX_RAILS as u32,
            supported_sample_rates: &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000],
            notes: if supported {
                "Production backend: pure-Rust Win64 IASIO COM vtable host with wait-free \
                 atomic bufferSwitch callback, 16/24/32-int & 32/64-float sample formats, \
                 and automatic self-healing failover to Windows WASAPI."
            } else {
                "Requires Windows x86_64 target."
            },
        }
    }

    fn enumerate_devices(&self) -> Vec<EngineDeviceInfo> {
        super::asio::list_asio_devices()
    }
}

/// Returns the honest, compile-time-verified capability matrix for all target backends.
pub fn capability_matrix() -> Vec<BackendCapabilities> {
    vec![
        WasapiBackend.capabilities(),
        AsioBackend.capabilities(),
        BackendCapabilities {
            kind: BackendKind::CoreAudio,
            display_name: "macOS CoreAudio (AUHAL)",
            supported: false,
            exclusive_mode: true,
            shared_mode: true,
            process_loopback: false,
            device_hotplug_recovery: true,
            callback_driven: true,
            max_input_channels: MAX_STRIPS as u32,
            max_output_channels: MAX_RAILS as u32,
            supported_sample_rates: &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000],
            notes: "Planned (not yet implemented): macOS target backend.",
        },
        BackendCapabilities {
            kind: BackendKind::PipeWire,
            display_name: "Linux PipeWire / ALSA",
            supported: false,
            exclusive_mode: true,
            shared_mode: true,
            process_loopback: true,
            device_hotplug_recovery: true,
            callback_driven: true,
            max_input_channels: MAX_STRIPS as u32,
            max_output_channels: MAX_RAILS as u32,
            supported_sample_rates: &[44_100, 48_000, 88_200, 96_000, 176_400, 192_000],
            notes: "Planned (not yet implemented): Linux target backend.",
        },
    ]
}
