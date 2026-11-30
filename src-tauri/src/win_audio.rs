//! Windows Audio System Utilities for HKM Audio System.
//!
//! Provides low-level Windows COM helpers shared by `audio_engine::wasapi_io`,
//! `win_sessions`, `apo`, and `lib`:
//! - Windows 10/11 Process-Exclusion / Per-App Loopback activation (`ActivateAudioInterfaceAsync`)
//! - Physical jack topology inspection (`IKsJackDescription`)
//! - Power management wake lock (`SetThreadExecutionState`)
//! - Default render endpoint & COM apartment helpers
//!
//! All real-time audio capture, 64-bit DSP, resampling, and Exclusive/RAW/ASIO
//! output live inside `crate::audio_engine`.

#![allow(clippy::missing_safety_doc)]

#[cfg(windows)]
mod windows_impl {
    use std::sync::atomic::Ordering;
    use std::sync::{mpsc, Mutex, OnceLock};

    use windows::core::{IUnknown, Interface, GUID, PCSTR, PCWSTR};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IDeviceTopology, IMMDevice, IMMDeviceCollection,
        IMMDeviceEnumerator, IPart, MMDeviceEnumerator, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
    };
    use windows::Win32::Media::KernelStreaming::{IKsJackDescription, KSJACK_DESCRIPTION};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::GetCurrentProcessId;

    const ACTIVATION_TYPE_PROCESS_LOOPBACK: u32 = 1;
    const LOOPBACK_INCLUDE_TARGET: u32 = 0;
    const LOOPBACK_EXCLUDE_TARGET: u32 = 1;
    const VT_BLOB: u16 = 65;

    const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_C000_000000000046);
    const IID_IAGILE_OBJECT: GUID = GUID::from_u128(0x94EA2B94_E9CC_49E0_C0FF_EE64CA8F5B90);
    const IID_IACTIVATE_AUDIO_INTERFACE_COMPLETION_HANDLER: GUID =
        GUID::from_u128(0x41D949AB_9862_444A_80F6_C261334DA5EB);
    const IID_IAUDIO_CLIENT: GUID = GUID::from_u128(0x1CB9AD4C_DBFA_4C32_B178_C2F568A703B2);

    type HResult = i32;
    const S_OK: HResult = 0;
    const E_NOINTERFACE: HResult = 0x80004002u32 as i32;

    #[repr(C)]
    struct AudioClientActivationParamsRaw {
        activation_type: u32,
        target_process_id: u32,
        process_loopback_mode: u32,
    }

    #[repr(C)]
    struct BlobPropVariantRaw {
        vt: u16,
        pad: [u16; 3],
        cb_size: u32,
        pad2: u32,
        data: *const u8,
    }

    #[repr(C)]
    struct CompletionVtable {
        query_interface: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const GUID,
            *mut *mut std::ffi::c_void,
        ) -> HResult,
        add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        activate_completed:
            unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void) -> HResult,
    }

    #[repr(C)]
    struct CompletionHandler {
        vtable: *const CompletionVtable,
        refs: std::sync::atomic::AtomicU32,
        done: Mutex<Option<(HResult, *mut std::ffi::c_void)>>,
        notify: Option<mpsc::Sender<()>>,
    }

    static COMPLETION_VTABLE: CompletionVtable = CompletionVtable {
        query_interface: handler_query_interface,
        add_ref: handler_add_ref,
        release: handler_release,
        activate_completed: handler_activate_completed,
    };

    unsafe extern "system" fn handler_query_interface(
        this: *mut std::ffi::c_void,
        riid: *const GUID,
        out: *mut *mut std::ffi::c_void,
    ) -> HResult {
        let inner = &*(this as *const CompletionHandler);
        if *riid == IID_IUNKNOWN
            || *riid == IID_IAGILE_OBJECT
            || *riid == IID_IACTIVATE_AUDIO_INTERFACE_COMPLETION_HANDLER
        {
            *out = this;
            inner.refs.fetch_add(1, Ordering::Relaxed);
            S_OK
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn handler_add_ref(this: *mut std::ffi::c_void) -> u32 {
        let inner = &*(this as *const CompletionHandler);
        inner.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn handler_release(this: *mut std::ffi::c_void) -> u32 {
        let inner = &*(this as *const CompletionHandler);
        let prev = inner.refs.fetch_sub(1, Ordering::AcqRel);
        let remaining = prev.saturating_sub(1);
        if remaining == 0 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut CompletionHandler));
        }
        remaining
    }

    #[repr(C)]
    struct AsyncOpVtable {
        _query_interface: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const GUID,
            *mut *mut std::ffi::c_void,
        ) -> HResult,
        _add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        get_activate_result: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *mut HResult,
            *mut *mut std::ffi::c_void,
        ) -> HResult,
    }

    unsafe extern "system" fn handler_activate_completed(
        this: *mut std::ffi::c_void,
        operation: *mut std::ffi::c_void,
    ) -> HResult {
        let inner = &*(this as *const CompletionHandler);
        let mut hr: HResult = 0;
        let mut unknown: *mut std::ffi::c_void = std::ptr::null_mut();
        if !operation.is_null() {
            // `operation` is a COM `[in]` borrowed parameter — do NOT Release it here;
            // the caller owns and releases the out-pointer returned by ActivateAudioInterfaceAsync.
            let op_vtable = &*(*(operation as *const *const AsyncOpVtable));
            (op_vtable.get_activate_result)(operation, &mut hr, &mut unknown);
        }
        if let Ok(mut done) = inner.done.lock() {
            *done = Some((hr, unknown));
        }
        if let Some(tx) = inner.notify.as_ref() {
            let _ = tx.send(());
        }
        S_OK
    }

    type ActivateAudioInterfaceAsyncFn = unsafe extern "system" fn(
        *const u16,
        *const GUID,
        *const std::ffi::c_void,
        *mut std::ffi::c_void,
        *mut *mut std::ffi::c_void,
    ) -> HResult;

    fn load_activate_audio_interface_async() -> Option<ActivateAudioInterfaceAsyncFn> {
        static FN_ADDR: OnceLock<usize> = OnceLock::new();
        let addr = *FN_ADDR.get_or_init(|| unsafe {
            let wide: Vec<u16> = "mmdevapi.dll\0".encode_utf16().collect();
            let module = match LoadLibraryW(PCWSTR(wide.as_ptr())) {
                Ok(module) => module,
                Err(_) => return 0,
            };
            GetProcAddress(
                module,
                PCSTR(c"ActivateAudioInterfaceAsync".as_ptr().cast::<u8>()),
            )
                .map(|f| f as usize)
                .unwrap_or(0)
        });
        if addr == 0 {
            None
        } else {
            Some(unsafe { std::mem::transmute::<usize, ActivateAudioInterfaceAsyncFn>(addr) })
        }
    }

    /// Activates a Windows 10 2004+ / Win11 process-loopback `IAudioClient`.
    pub(super) fn activate_process_loopback_client(
        target_pid: Option<u32>,
    ) -> Result<IAudioClient, String> {
        let activate = load_activate_audio_interface_async().ok_or_else(|| {
            "This Windows build does not export ActivateAudioInterfaceAsync (requires Windows 10 \
             version 2004 or newer)."
                .to_string()
        })?;

        let self_pid = unsafe { GetCurrentProcessId() };
        let (pid, mode) = match target_pid {
            Some(pid) => (pid, LOOPBACK_INCLUDE_TARGET),
            None => (self_pid, LOOPBACK_EXCLUDE_TARGET),
        };

        let params = AudioClientActivationParamsRaw {
            activation_type: ACTIVATION_TYPE_PROCESS_LOOPBACK,
            target_process_id: pid,
            process_loopback_mode: mode,
        };
        let variant = BlobPropVariantRaw {
            vt: VT_BLOB,
            pad: [0; 3],
            cb_size: std::mem::size_of::<AudioClientActivationParamsRaw>() as u32,
            pad2: 0,
            data: &params as *const _ as *const u8,
        };

        let (tx, rx) = mpsc::channel::<()>();
        let handler = Box::new(CompletionHandler {
            vtable: &COMPLETION_VTABLE,
            refs: std::sync::atomic::AtomicU32::new(1),
            done: Mutex::new(None),
            notify: Some(tx),
        });
        let handler_ptr: *mut CompletionHandler = Box::into_raw(handler);

        // Microsoft SDK contract: MUST pass L"VAD\\Process_Loopback" (VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)!
        let device_path: Vec<u16> = "VAD\\Process_Loopback\0".encode_utf16().collect();
        let mut operation: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe {
            activate(
                device_path.as_ptr(),
                &IID_IAUDIO_CLIENT,
                &variant as *const BlobPropVariantRaw as *const std::ffi::c_void,
                handler_ptr as *mut std::ffi::c_void,
                &mut operation,
            )
        };

        let result = if hr < 0 {
            Err(format!("ActivateAudioInterfaceAsync failed (0x{:08X}).", hr as u32))
        } else {
            match rx.recv_timeout(std::time::Duration::from_secs(5)) {
                Ok(()) => {
                    let done = unsafe { &*handler_ptr }
                        .done
                        .lock()
                        .ok()
                        .and_then(|mut guard| guard.take())
                        .unwrap_or((-1, std::ptr::null_mut()));
                    if done.0 < 0 {
                        Err(format!("Process loopback activation failed (0x{:08X}).", done.0 as u32))
                    } else if done.1.is_null() {
                        Err("Process loopback activation returned no audio client.".to_string())
                    } else {
                        let unk = unsafe { IUnknown::from_raw(done.1) };
                        unk.cast::<IAudioClient>().map_err(|e| {
                            format!("Process loopback QueryInterface(IAudioClient) failed: {}", e)
                        })
                    }
                }
                Err(_) => Err("Process loopback activation timed out.".to_string()),
            }
        };

        if !operation.is_null() {
            let op_vtable = unsafe { &*(*(operation as *const *const AsyncOpVtable)) };
            unsafe { (op_vtable.release)(operation) };
        }
        unsafe {
            handler_release(handler_ptr as *mut std::ffi::c_void);
        }
        result
    }

    pub(super) fn init_com_mta() -> Result<(), String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() || hr.0 == 0x80010106u32 as i32 {
            Ok(())
        } else {
            Err(format!("CoInitializeEx failed: {:?}", hr))
        }
    }

    pub(super) fn get_default_render_device() -> Result<IMMDevice, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {}", e))?;
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| format!("GetDefaultAudioEndpoint failed: {}", e))
    }

    pub(super) fn get_render_device_by_id(endpoint_id: &str) -> Result<IMMDevice, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {}", e))?;
        let wide: Vec<u16> = endpoint_id.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }
            .map_err(|e| format!("GetDevice('{}') failed: {}", endpoint_id, e))
    }

    fn render_endpoint_friendly_name(endpoint_id: &str) -> String {
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;
        let guid = endpoint_id.rsplit('.').next().unwrap_or(endpoint_id);
        let path = format!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{}\Properties",
            guid
        );
        RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(&path)
            .ok()
            .and_then(|props| {
                props
                    .get_value::<String, _>(r"{a45c254e-df1c-4efd-8020-67d146a850e0},2")
                    .ok()
            })
            .unwrap_or_else(|| "Audio Endpoint".to_string())
    }

    fn first_speaker_bit(mask: u32) -> i32 {
        if mask == 0 { -1 } else { mask.trailing_zeros() as i32 }
    }

    fn connector_type_name(code: i32) -> String {
        match code {
            0 => "unknown",
            1 => "analog-jack-3.5mm",
            2 => "integrated-device",
            3 => "integrated-and-jack",
            0x100 => "unknown-digital",
            0x101 => "hdmi",
            0x102 => "optical",
            0x103 => "digital-other",
            _ => "other",
        }
        .to_string()
    }

    fn geo_location_name(code: i32) -> String {
        match code {
            1 => "rear",
            2 => "front",
            3 => "left",
            4 => "right",
            5 => "top",
            6 => "bottom",
            7 => "rear-panel",
            8 => "rear-mobile",
            9 => "front-mobile",
            10 => "bottom-mobile",
            _ => "other",
        }
        .to_string()
    }

    pub(super) fn list_jack_descriptions() -> Vec<crate::DesktopJackDescription> {
        let mut out = Vec::new();
        if init_com_mta().is_err() {
            return out;
        }
        let enumerator: IMMDeviceEnumerator =
            match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
                Ok(e) => e,
                Err(_) => return out,
            };
        let collection: IMMDeviceCollection =
            match unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) } {
                Ok(c) => c,
                Err(_) => return out,
            };

        let count = unsafe { collection.GetCount() }.unwrap_or(0);
        for i in 0..count {
            let device: IMMDevice = match unsafe { collection.Item(i) } {
                Ok(d) => d,
                Err(_) => continue,
            };
            let endpoint_id = match unsafe { device.GetId() } {
                Ok(pw) => {
                    let text = String::from_utf16_lossy(unsafe { pw.as_wide() });
                    unsafe { CoTaskMemFree(Some(pw.as_ptr() as *const std::ffi::c_void)) };
                    text
                }
                Err(_) => continue,
            };
            if endpoint_id.is_empty() {
                continue;
            }
            let friendly_name = render_endpoint_friendly_name(&endpoint_id);

            let topology: IDeviceTopology =
                match unsafe { device.Activate(CLSCTX_ALL, None) } {
                    Ok(t) => t,
                    Err(_) => continue,
                };
            let connector_count = unsafe { topology.GetConnectorCount() }.unwrap_or(0);
            for c in 0..connector_count {
                let connected = match unsafe { topology.GetConnector(c) }
                    .and_then(|conn| unsafe { conn.GetConnectedTo() })
                {
                    Ok(inner) => inner,
                    Err(_) => continue,
                };
                let jacks: Option<IKsJackDescription> = connected
                    .cast::<IKsJackDescription>()
                    .ok()
                    .or_else(|| {
                        connected
                            .cast::<IPart>()
                            .ok()
                            .and_then(|part| part.cast::<IKsJackDescription>().ok())
                    });
                let Some(jacks) = jacks else { continue };
                let jack_count = unsafe { jacks.GetJackCount() }.unwrap_or(0);
                for j in 0..jack_count {
                    let mut desc: KSJACK_DESCRIPTION = unsafe { std::mem::zeroed() };
                    if unsafe { jacks.GetJackDescription(j, &mut desc) }.is_err() {
                        continue;
                    }
                    out.push(crate::DesktopJackDescription {
                        endpoint_id: endpoint_id.clone(),
                        friendly_name: friendly_name.clone(),
                        jack_index: j,
                        color_rgb: desc.Color & 0x00FF_FFFF,
                        channel: first_speaker_bit(desc.ChannelMapping),
                        is_connected: desc.IsConnected.as_bool(),
                        connector_type: connector_type_name(desc.ConnectionType.0),
                        location: geo_location_name(desc.GeoLocation.0),
                    });
                }
            }
        }
        out
    }

    pub(super) fn query_endpoint_mix_channels(endpoint_id: &str) -> Result<u16, String> {
        init_com_mta()?;
        let device = get_render_device_by_id(endpoint_id)?;
        let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("IAudioClient activation failed: {}", e))?;
        let mix_format: *mut WAVEFORMATEX = unsafe { audio_client.GetMixFormat() }
            .map_err(|e| format!("GetMixFormat failed: {}", e))?;
        if mix_format.is_null() {
            return Ok(2);
        }
        let channels = unsafe { (*mix_format).nChannels };
        unsafe { CoTaskMemFree(Some(mix_format as *const std::ffi::c_void)) };
        Ok(channels.max(2))
    }

    pub(super) fn clsctx_all() -> CLSCTX {
        CLSCTX_ALL
    }
}

#[cfg(windows)]
use windows_impl as sys;

#[cfg(windows)]
pub fn com_init_for_caller() -> Result<(), String> {
    sys::init_com_mta()
}

#[cfg(windows)]
pub fn default_render_device() -> Result<windows::Win32::Media::Audio::IMMDevice, String> {
    sys::get_default_render_device()
}

#[cfg(windows)]
#[allow(dead_code)]
pub fn render_device_by_id(
    endpoint_id: &str,
) -> Result<windows::Win32::Media::Audio::IMMDevice, String> {
    sys::get_render_device_by_id(endpoint_id)
}

#[cfg(windows)]
pub fn clsctx_all() -> windows::Win32::System::Com::CLSCTX {
    sys::clsctx_all()
}

#[cfg(windows)]
pub fn default_render_endpoint_id() -> Result<String, String> {
    let _ = sys::init_com_mta();
    let device = sys::get_default_render_device()?;
    let id = unsafe { device.GetId() }.map_err(|e| format!("IMMDevice::GetId failed: {}", e))?;
    let wide = unsafe { id.as_wide() };
    let text = String::from_utf16_lossy(wide);
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(id.as_ptr() as *const std::ffi::c_void))
    };
    Ok(text)
}

#[cfg(windows)]
pub fn list_jack_descriptions() -> Vec<crate::DesktopJackDescription> {
    sys::list_jack_descriptions()
}

#[cfg(not(windows))]
pub fn list_jack_descriptions() -> Vec<crate::DesktopJackDescription> {
    Vec::new()
}

#[cfg(windows)]
pub fn query_endpoint_mix_channels(endpoint_id: &str) -> Result<u16, String> {
    sys::query_endpoint_mix_channels(endpoint_id)
}

#[cfg(windows)]
pub(crate) fn activate_process_loopback_client(
    target_pid: Option<u32>,
) -> Result<windows::Win32::Media::Audio::IAudioClient, String> {
    sys::activate_process_loopback_client(target_pid)
}

#[cfg(windows)]
pub fn set_system_awake(keep_awake: bool) {
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
    extern "system" {
        fn SetThreadExecutionState(es_flags: u32) -> u32;
    }
    let flags = if keep_awake {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
pub fn set_system_awake(_keep_awake: bool) {}
