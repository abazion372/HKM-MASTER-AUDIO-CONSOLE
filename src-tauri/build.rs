fn main() {
    // Ensure `..\.next\standalone` exists during `cargo check` / `tauri dev`
    // before a full `next build` has been run.
    let _ = std::fs::create_dir_all("../.next/standalone");

    // Register every custom app command in Tauri 2's AppManifest so the ACL
    // compiler generates `allow-*` permissions that grant our local loopback
    // Next.js console server (`http://127.0.0.1:37741..37750` & `localhost:3000`)
    // full access to the native Rust audio engine and desktop APIs!
    let app_manifest = tauri_build::AppManifest::new().commands(&[
        "desktop_api_request",
        "desktop_audio_status",
        "engine_list_devices",
        "engine_start",
        "engine_stop",
        "engine_apply_config",
        "engine_get_status",
        "engine_get_meters",
        "engine_get_telemetry",
        "engine_get_spectrum",
        "engine_restart",
        "list_desktop_audio_sessions",
        "set_desktop_audio_source_isolation",
        "get_apo_status",
        "set_apo_dry_suppression",
        "install_system_apo",
        "uninstall_system_apo",
        "list_jack_descriptions",
        "open_windows_sound_settings",
        "system_cpu_usage",
        "prepare_for_update",
        "finish_update_and_exit",
        "restart_app",
    ]);

    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(app_manifest))
        .expect("failed to run tauri-build");
}
