//! Minimal, ABI-exact C bindings to `libobs` (`obs.dll`) resolved dynamically at load time.
//!
//! No Windows import library (`obs.lib`) or OBS C SDK headers are required to compile this crate:
//! `obs.dll` is already loaded in the OBS Studio process when `obs_module_load()` executes, so we
//! resolve its exported C-ABI symbols via `GetModuleHandleA("obs.dll\0")` + `GetProcAddress`.

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_void};

pub const OBS_SOURCE_TYPE_INPUT: u32 = 0;
pub const OBS_ICON_TYPE_AUDIO_INPUT: u32 = 4;
pub const OBS_SOURCE_AUDIO: u32 = 1 << 1;

pub const AUDIO_FORMAT_FLOAT: u32 = 4;
pub const SPEAKERS_STEREO: u32 = 2;
pub const MAX_AV_PLANES: usize = 8;

pub const OBS_TEXT_INFO: u32 = 3;

pub type ObsModuleT = c_void;
pub type ObsSourceT = c_void;
pub type ObsDataT = c_void;
pub type ObsPropertiesT = c_void;
pub type ObsPropertyT = c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObsSourceAudio {
    pub data: [*const u8; MAX_AV_PLANES],
    pub frames: u32,
    pub speakers: u32,
    pub format: u32,
    pub samples_per_sec: u32,
    pub timestamp: u64,
}

impl Default for ObsSourceAudio {
    fn default() -> Self {
        Self {
            data: [std::ptr::null(); MAX_AV_PLANES],
            frames: 0,
            speakers: SPEAKERS_STEREO,
            format: AUDIO_FORMAT_FLOAT,
            samples_per_sec: 48_000,
            timestamp: 0,
        }
    }
}

#[repr(C)]
#[derive(Default)]
pub struct ObsSourceInfo {
    pub id: *const c_char,
    pub r#type: u32,
    pub output_flags: u32,
    pub get_name: Option<unsafe extern "C" fn(*mut c_void) -> *const c_char>,
    pub create: Option<unsafe extern "C" fn(*mut ObsDataT, *mut ObsSourceT) -> *mut c_void>,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    pub get_width: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub get_height: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub get_defaults: Option<unsafe extern "C" fn(*mut ObsDataT)>,
    pub get_properties: Option<unsafe extern "C" fn(*mut c_void) -> *mut ObsPropertiesT>,
    pub update: Option<unsafe extern "C" fn(*mut c_void, *mut ObsDataT)>,
    pub activate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub deactivate: Option<unsafe extern "C" fn(*mut c_void)>,
    pub show: Option<unsafe extern "C" fn(*mut c_void)>,
    pub hide: Option<unsafe extern "C" fn(*mut c_void)>,
    pub video_tick: Option<unsafe extern "C" fn(*mut c_void, f32)>,
    pub video_render: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    pub filter_video: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void>,
    pub filter_audio: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void>,
    pub enum_active_sources: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>,
    pub save: Option<unsafe extern "C" fn(*mut c_void, *mut ObsDataT)>,
    pub load: Option<unsafe extern "C" fn(*mut c_void, *mut ObsDataT)>,
    pub mouse_click: Option<unsafe extern "C" fn(*mut c_void, *const c_void, i32, bool, u32)>,
    pub mouse_move: Option<unsafe extern "C" fn(*mut c_void, *const c_void, bool)>,
    pub mouse_wheel: Option<unsafe extern "C" fn(*mut c_void, *const c_void, i32, i32)>,
    pub focus: Option<unsafe extern "C" fn(*mut c_void, bool)>,
    pub key_click: Option<unsafe extern "C" fn(*mut c_void, *const c_void, bool)>,
    pub filter_remove: Option<unsafe extern "C" fn(*mut c_void, *mut ObsSourceT)>,
    pub type_data: *mut c_void,
    pub free_type_data: Option<unsafe extern "C" fn(*mut c_void)>,
    pub audio_render: Option<
        unsafe extern "C" fn(*mut c_void, *mut u64, *mut c_void, u32, usize, usize) -> bool,
    >,
    pub enum_all_sources: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>,
    pub transition_start: Option<unsafe extern "C" fn(*mut c_void)>,
    pub transition_stop: Option<unsafe extern "C" fn(*mut c_void)>,
    pub get_defaults2: Option<unsafe extern "C" fn(*mut c_void, *mut ObsDataT)>,
    pub get_properties2: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut ObsPropertiesT>,
    pub audio_mix:
        Option<unsafe extern "C" fn(*mut c_void, *mut u64, *mut c_void, usize, usize) -> bool>,
    pub icon_type: u32,
    pub media_play_pause: Option<unsafe extern "C" fn(*mut c_void, bool)>,
    pub media_restart: Option<unsafe extern "C" fn(*mut c_void)>,
    pub media_stop: Option<unsafe extern "C" fn(*mut c_void)>,
    pub media_next: Option<unsafe extern "C" fn(*mut c_void)>,
    pub media_previous: Option<unsafe extern "C" fn(*mut c_void)>,
    pub media_get_duration: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    pub media_get_time: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    pub media_set_time: Option<unsafe extern "C" fn(*mut c_void, i64)>,
    pub media_get_state: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub version: u32,
    pub unversioned_id: *const c_char,
    pub missing_files: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    pub video_get_color_space:
        Option<unsafe extern "C" fn(*mut c_void, usize, *const u32) -> u32>,
    pub filter_add: Option<unsafe extern "C" fn(*mut c_void, *mut ObsSourceT)>,
    pub get_dark_icon: Option<unsafe extern "C" fn(*mut c_void) -> *const c_char>,
    pub get_light_icon: Option<unsafe extern "C" fn(*mut c_void) -> *const c_char>,
}

pub type FnObsRegisterSourceS = unsafe extern "C" fn(*const ObsSourceInfo, usize);
pub type FnObsSourceOutputAudio = unsafe extern "C" fn(*mut ObsSourceT, *const ObsSourceAudio);
pub type FnOsGettimeNs = unsafe extern "C" fn() -> u64;
pub type FnObsPropertiesCreate = unsafe extern "C" fn() -> *mut ObsPropertiesT;
pub type FnObsPropertiesAddText = unsafe extern "C" fn(
    *mut ObsPropertiesT,
    *const c_char,
    *const c_char,
    u32,
) -> *mut ObsPropertyT;

pub struct ObsApi {
    pub register_source_s: FnObsRegisterSourceS,
    pub source_output_audio: FnObsSourceOutputAudio,
    pub os_gettime_ns: FnOsGettimeNs,
    pub properties_create: Option<FnObsPropertiesCreate>,
    pub properties_add_text: Option<FnObsPropertiesAddText>,
}

#[cfg(windows)]
pub fn resolve_obs_api() -> Option<ObsApi> {
    use windows::core::PCSTR;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

    unsafe {
        let obs_mod = GetModuleHandleA(PCSTR(c"obs.dll".as_ptr() as *const u8)).ok()?;
        let reg = GetProcAddress(obs_mod, PCSTR(c"obs_register_source_s".as_ptr() as *const u8))?;
        let out_audio =
            GetProcAddress(obs_mod, PCSTR(c"obs_source_output_audio".as_ptr() as *const u8))?;
        let gettime = GetProcAddress(obs_mod, PCSTR(c"os_gettime_ns".as_ptr() as *const u8))?;
        let props_create =
            GetProcAddress(obs_mod, PCSTR(c"obs_properties_create".as_ptr() as *const u8));
        let props_add_text = GetProcAddress(
            obs_mod,
            PCSTR(c"obs_properties_add_text".as_ptr() as *const u8),
        );

        type FarProc = unsafe extern "system" fn() -> isize;
        Some(ObsApi {
            register_source_s: std::mem::transmute::<FarProc, FnObsRegisterSourceS>(reg),
            source_output_audio: std::mem::transmute::<FarProc, FnObsSourceOutputAudio>(out_audio),
            os_gettime_ns: std::mem::transmute::<FarProc, FnOsGettimeNs>(gettime),
            properties_create: props_create
                .map(|p| std::mem::transmute::<FarProc, FnObsPropertiesCreate>(p)),
            properties_add_text: props_add_text
                .map(|p| std::mem::transmute::<FarProc, FnObsPropertiesAddText>(p)),
        })
    }
}

#[cfg(not(windows))]
pub fn resolve_obs_api() -> Option<ObsApi> {
    None
}
