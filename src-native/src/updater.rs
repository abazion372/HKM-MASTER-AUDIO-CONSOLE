//! Pure-Rust cryptographic auto-updater for HKM Audio System v2.0.
//!
//! Uses the EXACT same GitHub Releases `latest.json` endpoint and Minisign Ed25519
//! public key as v1.4.2 (`src-tauri/tauri.conf.json`), with zero Tauri/WebView2
//! overhead:
//! - Automatic background scan on startup (non-blocking, zero audio-thread impact)
//! - Manual "Check for Updates" trigger at any time
//! - Streaming download with progress + strict Minisign Ed25519 signature verification
//! - Launches the verified NSIS installer cleanly for in-place upgrade

use base64::Engine as _;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Official HKM Releases manifest endpoint (same as v1.4.2 `tauri.conf.json`).
const UPDATE_ENDPOINT: &str =
    "https://github.com/abazion372/HKM-MASTER-AUDIO-CONSOLE/releases/latest/download/latest.json";

/// Official HKM Minisign Ed25519 public key (base64-encoded minisign pubkey).
const UPDATE_PUBKEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDcxRENEQTQwOUYwMTFENzcKUldSM0hRR2ZRTnJjY1dzbG9RZWo2Q2RVOVJvcmUrS0w5a1J2STFEMFQrRzVTNi9uUkdwbXRLbXcK";

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: String,
    pub pub_date: Option<String>,
    pub download_url: String,
    pub signature: String,
}

#[derive(Clone, Debug)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading { version: String, progress: f32 },
    ReadyToInstall { version: String, installer_path: PathBuf },
    Error(String),
}

#[derive(Deserialize)]
struct LatestManifest {
    version: String,
    #[serde(default)]
    notes: String,
    pub_date: Option<String>,
    #[serde(default)]
    platforms: HashMap<String, PlatformAsset>,
}

#[derive(Deserialize)]
struct PlatformAsset {
    url: String,
    signature: String,
}

#[derive(Clone)]
pub struct AutoUpdater {
    status: Arc<Mutex<UpdateStatus>>,
}

impl AutoUpdater {
    pub fn new() -> Self {
        AutoUpdater {
            status: Arc::new(Mutex::new(UpdateStatus::Idle)),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    /// Trigger a non-blocking background update check (safe on startup or manual click).
    pub fn check_async(&self) {
        {
            let mut g = self.status.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                *g,
                UpdateStatus::Checking | UpdateStatus::Downloading { .. }
            ) {
                return;
            }
            *g = UpdateStatus::Checking;
        }
        let slot = self.status.clone();
        let _ = std::thread::Builder::new()
            .name("hkm-update-scan".into())
            .spawn(move || {
                let next = match check_once() {
                    Ok(Some(info)) => UpdateStatus::Available(info),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(e) => UpdateStatus::Error(e),
                };
                if let Ok(mut g) = slot.lock() {
                    *g = next;
                }
            });
    }

    /// Download & Minisign-verify the available update installer in the background.
    pub fn download_and_verify_async(&self, info: UpdateInfo) {
        {
            let mut g = self.status.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*g, UpdateStatus::Downloading { .. }) {
                return;
            }
            *g = UpdateStatus::Downloading {
                version: info.version.clone(),
                progress: 0.0,
            };
        }
        let slot = self.status.clone();
        let _ = std::thread::Builder::new()
            .name("hkm-update-dl".into())
            .spawn(move || {
                let next = match download_and_verify(&info, &slot) {
                    Ok(path) => UpdateStatus::ReadyToInstall {
                        version: info.version.clone(),
                        installer_path: path,
                    },
                    Err(e) => UpdateStatus::Error(e),
                };
                if let Ok(mut g) = slot.lock() {
                    *g = next;
                }
            });
    }

    /// Launches the verified installer and signals the app to exit cleanly.
    pub fn launch_installer(path: &PathBuf) -> Result<(), String> {
        std::process::Command::new(path)
            .arg("/PASSIVE")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to launch update installer: {e}"))
    }
}

fn parse_version(raw: &str) -> Result<semver::Version, String> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    semver::Version::parse(clean).map_err(|e| format!("Invalid version '{raw}': {e}"))
}

fn check_once() -> Result<Option<UpdateInfo>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(12))
        .user_agent(&format!("HKM-Audio-System/{CURRENT_VERSION}"))
        .build();

    let resp = agent
        .get(UPDATE_ENDPOINT)
        .call()
        .map_err(|e| format!("Update check unavailable: {e}"))?;

    let manifest: LatestManifest = resp
        .into_json()
        .map_err(|e| format!("Invalid update manifest JSON: {e}"))?;

    let cur = parse_version(CURRENT_VERSION)?;
    let remote = parse_version(&manifest.version)?;
    if remote <= cur {
        return Ok(None);
    }

    let asset = manifest
        .platforms
        .get("windows-x86_64")
        .or_else(|| manifest.platforms.get("windows-x86_64-nsis"))
        .ok_or_else(|| "No windows-x86_64 installer published in release manifest.".to_string())?;

    Ok(Some(UpdateInfo {
        version: remote.to_string(),
        notes: manifest.notes,
        pub_date: manifest.pub_date,
        download_url: asset.url.clone(),
        signature: asset.signature.clone(),
    }))
}

fn decode_minisign_pubkey() -> Result<minisign_verify::PublicKey, String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(UPDATE_PUBKEY_B64.trim())
        .map_err(|e| format!("Invalid updater public key base64: {e}"))?;
    let key_text =
        String::from_utf8(raw).map_err(|e| format!("Invalid updater public key UTF-8: {e}"))?;
    minisign_verify::PublicKey::decode(&key_text)
        .map_err(|e| format!("Invalid minisign public key: {e}"))
}

fn decode_minisign_signature(sig_field: &str) -> Result<minisign_verify::Signature, String> {
    let trimmed = sig_field.trim();
    if trimmed.starts_with("untrusted comment:") {
        return minisign_verify::Signature::decode(trimmed)
            .map_err(|e| format!("Invalid minisign signature: {e}"));
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|e| format!("Invalid signature base64: {e}"))?;
    let sig_text =
        String::from_utf8(raw).map_err(|e| format!("Invalid signature UTF-8: {e}"))?;
    minisign_verify::Signature::decode(&sig_text)
        .map_err(|e| format!("Invalid minisign signature: {e}"))
}

fn download_and_verify(
    info: &UpdateInfo,
    slot: &Arc<Mutex<UpdateStatus>>,
) -> Result<PathBuf, String> {
    let pk = decode_minisign_pubkey()?;
    let sig = decode_minisign_signature(&info.signature)?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(90))
        .user_agent(&format!("HKM-Audio-System/{CURRENT_VERSION}"))
        .build();

    let resp = agent
        .get(&info.download_url)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;

    let total_len: usize = resp
        .header("Content-Length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    let mut reader = resp.into_reader();
    let mut bytes = Vec::with_capacity(total_len.min(128 * 1024 * 1024));
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Download read interrupted: {e}"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if total_len > 0 {
            let pct = (bytes.len() as f32 / total_len as f32).clamp(0.0, 0.99);
            if let Ok(mut g) = slot.lock() {
                *g = UpdateStatus::Downloading {
                    version: info.version.clone(),
                    progress: pct,
                };
            }
        }
    }

    // Strict Ed25519 cryptographic verification (rejects any tampered binary!)
    pk.verify(&bytes, &sig, false)
        .map_err(|e| format!("Cryptographic signature verification failed: {e}"))?;

    let out_path =
        std::env::temp_dir().join(format!("HKM-Audio-System-Update-{}.exe", info.version));
    std::fs::write(&out_path, &bytes)
        .map_err(|e| format!("Failed writing verified update installer: {e}"))?;
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_minisign_pubkey_and_semver_parse_cleanly() {
        let pk = decode_minisign_pubkey().expect("HKM Minisign Ed25519 public key must decode");
        let _ = pk;
        let cur = parse_version(CURRENT_VERSION).expect("current version valid semver");
        let next = parse_version("v99.0.0").expect("remote version valid semver");
        assert!(next > cur);
    }
}
