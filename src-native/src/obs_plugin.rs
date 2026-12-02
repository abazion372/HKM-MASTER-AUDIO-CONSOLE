//! One-Click OBS Studio Native Plugin Installer & Inspector (`hkm_audio_source.dll`).
//!
//! Installs `hkm_audio_source.dll` into the official OBS Studio Windows global plugins path:
//!   `%ProgramData%\obs-studio\plugins\hkm_audio_source\bin\64bit\hkm_audio_source.dll`
//!   `%ProgramData%\obs-studio\plugins\hkm_audio_source\data`

use std::path::{Path, PathBuf};

pub const OBS_PLUGIN_MODULE_NAME: &str = "hkm_audio_source";
pub const OBS_PLUGIN_DLL_NAME: &str = "hkm_audio_source.dll";

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct ObsPluginStatus {
    pub obs_detected: bool,
    pub plugin_installed: bool,
    pub bundled_dll_found: bool,
    pub needs_update: bool,
    pub installed_path: PathBuf,
    pub bundled_path: Option<PathBuf>,
}

fn program_data_dir() -> PathBuf {
    std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("ALLUSERSPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

pub fn plugin_root_dir() -> PathBuf {
    program_data_dir()
        .join("obs-studio")
        .join("plugins")
        .join(OBS_PLUGIN_MODULE_NAME)
}

pub fn installed_dll_path() -> PathBuf {
    plugin_root_dir()
        .join("bin")
        .join("64bit")
        .join(OBS_PLUGIN_DLL_NAME)
}

pub fn is_obs_installed() -> bool {
    let candidates = [
        Path::new(r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
        Path::new(r"C:\Program Files\obs-studio\bin\64bit\obs.dll"),
        Path::new(r"C:\Program Files (x86)\obs-studio\bin\64bit\obs64.exe"),
    ];
    if candidates.iter().any(|p| p.exists()) {
        return true;
    }
    program_data_dir().join("obs-studio").exists()
}

pub fn find_bundled_plugin_dll() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p1 = dir.join("obs-plugin").join(OBS_PLUGIN_DLL_NAME);
            if p1.is_file() {
                return Some(p1);
            }
            let p2 = dir.join(OBS_PLUGIN_DLL_NAME);
            if p2.is_file() {
                return Some(p2);
            }
            // Dev builds: target/{debug,release}/hkm-audio-system.exe -> repo root/src-obs-plugin/target/release
            let mut cur: Option<&Path> = Some(dir);
            for _ in 0..4 {
                if let Some(parent) = cur {
                    let dev = parent
                        .join("src-obs-plugin")
                        .join("target")
                        .join("release")
                        .join(OBS_PLUGIN_DLL_NAME);
                    if dev.is_file() {
                        return Some(dev);
                    }
                    cur = parent.parent();
                }
            }
        }
    }
    let manifest_fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|root| {
            root.join("src-obs-plugin")
                .join("target")
                .join("release")
                .join(OBS_PLUGIN_DLL_NAME)
        });
    manifest_fallback.filter(|p| p.is_file())
}

pub fn inspect_status() -> ObsPluginStatus {
    let installed_path = installed_dll_path();
    let plugin_installed = installed_path.is_file();
    let bundled_path = find_bundled_plugin_dll();
    let bundled_dll_found = bundled_path.is_some();
    let obs_detected = is_obs_installed();

    let needs_update = match (plugin_installed, &bundled_path) {
        (true, Some(src)) => files_differ(src, &installed_path),
        _ => false,
    };

    ObsPluginStatus {
        obs_detected,
        plugin_installed,
        bundled_dll_found,
        needs_update,
        installed_path,
        bundled_path,
    }
}

fn files_differ(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return true;
    };
    if ma.len() != mb.len() {
        return true;
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(ba), Ok(bb)) => ba != bb,
        _ => true,
    }
}

pub fn install_plugin() -> Result<PathBuf, String> {
    let src = find_bundled_plugin_dll().ok_or_else(|| {
        "Bundled OBS plugin (hkm_audio_source.dll) not found alongside executable.".to_string()
    })?;
    let root = plugin_root_dir();
    let bin_dir = root.join("bin").join("64bit");
    let data_dir = root.join("data");
    let dst = bin_dir.join(OBS_PLUGIN_DLL_NAME);

    std::fs::create_dir_all(&bin_dir)
        .map_err(|e| format!("Cannot create '{}': {e}", bin_dir.display()))?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("Cannot create '{}': {e}", data_dir.display()))?;

    std::fs::copy(&src, &dst).map_err(|e| {
        if e.raw_os_error() == Some(32) || e.kind() == std::io::ErrorKind::PermissionDenied {
            "Close OBS Studio first so the existing plugin DLL can be replaced, then click Install again.".to_string()
        } else {
            format!("Failed copying OBS plugin to '{}': {e}", dst.display())
        }
    })?;

    Ok(dst)
}

#[allow(dead_code)]
pub fn uninstall_plugin() -> Result<(), String> {
    let root = plugin_root_dir();
    if root.exists() {
        std::fs::remove_dir_all(&root).map_err(|e| {
            if e.raw_os_error() == Some(32) {
                "Close OBS Studio before removing the HKM OBS plugin.".to_string()
            } else {
                format!("Failed removing '{}': {e}", root.display())
            }
        })?;
    }
    Ok(())
}
