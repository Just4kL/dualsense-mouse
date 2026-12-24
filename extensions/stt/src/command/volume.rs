//! Windows Core Audio master volume/mute control through raw COM vtable calls
//! (`IMMDeviceEnumerator` → default render endpoint → `IAudioEndpointVolume`).
//! No extra crates; COM is initialized per operation on the calling thread.

use std::ffi::c_void;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};

const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID::from_u128(0xBCDE0395_E52F_467C_8E3D_C4579291692E);
const IID_IMMDEVICE_ENUMERATOR: GUID = GUID::from_u128(0xA95664D2_9614_4F35_A746_DE8DB63617E6);
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID::from_u128(0x5CDF2C82_841E_4546_9722_0CF74078229A);
const E_RENDER: i32 = 0;
const E_CONSOLE: i32 = 0;

unsafe fn vcall<F: Copy>(obj: *mut c_void, index: usize) -> F {
    let vtbl = *(obj as *const *const *const c_void);
    let fp = *vtbl.add(index);
    std::mem::transmute_copy::<*const c_void, F>(&fp)
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = vcall(obj, 2);
        f(obj);
    }
}

fn with_endpoint<T>(f: impl FnOnce(*mut c_void) -> Result<T, String>) -> Result<T, String> {
    unsafe {
        let hr_init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let initialized = hr_init >= 0;
        let result = (|| {
            let mut enumerator: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_MMDEVICE_ENUMERATOR,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_IMMDEVICE_ENUMERATOR,
                &mut enumerator,
            );
            if hr < 0 || enumerator.is_null() {
                return Err(format!("IMMDeviceEnumerator: 0x{:08X}", hr as u32));
            }
            let get_default: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT =
                vcall(enumerator, 4);
            let mut device: *mut c_void = std::ptr::null_mut();
            let hr = get_default(enumerator, E_RENDER, E_CONSOLE, &mut device);
            release(enumerator);
            if hr < 0 || device.is_null() {
                return Err(format!("GetDefaultAudioEndpoint: 0x{:08X}", hr as u32));
            }
            let activate: unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                u32,
                *mut c_void,
                *mut *mut c_void,
            ) -> HRESULT = vcall(device, 3);
            let mut volume: *mut c_void = std::ptr::null_mut();
            let hr = activate(
                device,
                &IID_IAUDIO_ENDPOINT_VOLUME,
                CLSCTX_ALL as u32,
                std::ptr::null_mut(),
                &mut volume,
            );
            release(device);
            if hr < 0 || volume.is_null() {
                return Err(format!("IAudioEndpointVolume: 0x{:08X}", hr as u32));
            }
            let out = f(volume);
            release(volume);
            out
        })();
        if initialized {
            CoUninitialize();
        }
        result
    }
}

/// Master output volume in percent (0..=100).
pub fn get_percent() -> Result<u8, String> {
    with_endpoint(|vol| unsafe {
        let get: unsafe extern "system" fn(*mut c_void, *mut f32) -> HRESULT = vcall(vol, 9);
        let mut value: f32 = 0.0;
        let hr = get(vol, &mut value);
        if hr < 0 {
            Err(format!("GetMasterVolumeLevelScalar: 0x{:08X}", hr as u32))
        } else {
            Ok((value.clamp(0.0, 1.0) * 100.0).round() as u8)
        }
    })
}

/// Set master output volume in percent (clamped to 0..=100); returns applied value.
pub fn set_percent(percent: u8) -> Result<u8, String> {
    let p = percent.min(100);
    with_endpoint(|vol| unsafe {
        let set: unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> HRESULT = vcall(vol, 7);
        let hr = set(vol, p as f32 / 100.0, std::ptr::null());
        if hr < 0 {
            Err(format!("SetMasterVolumeLevelScalar: 0x{:08X}", hr as u32))
        } else {
            Ok(p)
        }
    })
}

pub fn set_mute(muted: bool) -> Result<(), String> {
    with_endpoint(|vol| unsafe {
        let set: unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> HRESULT = vcall(vol, 14);
        let hr = set(vol, if muted { 1 } else { 0 }, std::ptr::null());
        if hr < 0 {
            Err(format!("SetMute: 0x{:08X}", hr as u32))
        } else {
            Ok(())
        }
    })
}
