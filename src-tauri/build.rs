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
        "list_desktop_audio_sessions",
        "native_engine_list_devices",
        "native_engine_start",
        "native_engine_stop",
        "native_engine_update_channels",
        "native_engine_update_dsp",
        "native_engine_update_zones",
        "native_engine_update_monitor",
        "native_engine_set_output_device",
        "native_engine_status",
        "native_engine_telemetry",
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
