//! WASAPI microphone capture for the STT extension.
//!
//! Microphone policy: a capture thread is started ONLY when the user presses
//! the push-to-talk trigger; `MicCapture::stop` joins that thread, which stops
//! the audio client, releases every COM interface and calls CoUninitialize
//! before it returns. Nothing else in the process opens a microphone, and no
//! audio is ever written to disk.
//!
//! Capture requests 16 kHz mono PCM16 in shared mode with AUTOCONVERTPCM so
//! Windows resamples the endpoint; if the endpoint rejects that request we
//! capture its mix format and downmix/resample in memory to 16 kHz mono float.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::core::{GUID, HRESULT};
use zeroize::Zeroize;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_S_BUFFER_EMPTY, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

pub const TARGET_RATE: u32 = 16_000;
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const E_NOTFOUND: HRESULT = 0x8007_0490_u32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005_u32 as i32;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID {
        data1: d1,
        data2: d2,
        data3: d3,
        data4: d4,
    }
}

const CLSID_MMDEVICE_ENUMERATOR: GUID = guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_IMMDEVICE_ENUMERATOR: GUID = guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_IAUDIO_CLIENT: GUID = guid(0x1CB9AD4C, 0xDBFA, 0x4C32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const IID_IAUDIO_CAPTURE_CLIENT: GUID = guid(0xC8ADBD64, 0xE71E, 0x48A0, [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17]);

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct IUnknownVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
}

unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let vtbl = *(obj as *const *const IUnknownVtbl);
        ((*vtbl).release)(obj);
    }
}

#[repr(C)]
struct IMMDeviceEnumeratorVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
    enum_audio_endpoints: usize,
    get_default_audio_endpoint:
        unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> HRESULT,
    get_device: usize,
    register_endpoint_notification_callback: usize,
    unregister_endpoint_notification_callback: usize,
}

#[repr(C)]
struct IMMDeviceVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
    activate: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        u32,
        *mut c_void,
        *mut *mut c_void,
    ) -> HRESULT,
    open_property_store: usize,
    get_id: usize,
    get_state: usize,
}

#[repr(C)]
struct IAudioClientVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
    initialize: unsafe extern "system" fn(
        *mut c_void,
        i32,
        u32,
        i64,
        i64,
        *const WAVEFORMATEX,
        *const GUID,
    ) -> HRESULT,
    get_buffer_size: usize,
    get_stream_latency: usize,
    get_current_padding: usize,
    is_format_supported: usize,
    get_mix_format: unsafe extern "system" fn(*mut c_void, *mut *mut WAVEFORMATEX) -> HRESULT,
    get_device_period: usize,
    start: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    stop: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    reset: usize,
    set_event_handle: unsafe extern "system" fn(*mut c_void, HANDLE) -> HRESULT,
    get_service: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct IAudioCaptureClientVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
    get_buffer: unsafe extern "system" fn(
        *mut c_void,
        *mut *mut u8,
        *mut u32,
        *mut u32,
        *mut u64,
        *mut u64,
    ) -> HRESULT,
    release_buffer: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
    get_next_packet_size: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
}

unsafe fn audio_client_vtbl<'a>(p: *mut c_void) -> &'a IAudioClientVtbl {
    &**(p as *const *const IAudioClientVtbl)
}
unsafe fn enumerator_vtbl<'a>(p: *mut c_void) -> &'a IMMDeviceEnumeratorVtbl {
    &**(p as *const *const IMMDeviceEnumeratorVtbl)
}
unsafe fn device_vtbl<'a>(p: *mut c_void) -> &'a IMMDeviceVtbl {
    &**(p as *const *const IMMDeviceVtbl)
}
unsafe fn capture_vtbl<'a>(p: *mut c_void) -> &'a IAudioCaptureClientVtbl {
    &**(p as *const *const IAudioCaptureClientVtbl)
}

fn hr_hex(hr: HRESULT) -> String {
    format!("0x{:08X}", hr as u32)
}

fn map_endpoint_error(hr: HRESULT) -> String {
    if hr == E_NOTFOUND {
        "Microphone not found / Микрофон не найден".to_string()
    } else if hr == E_ACCESSDENIED {
        "Microphone access denied / Доступ к микрофону запрещён (разрешите микрофон в параметрах Windows)".to_string()
    } else {
        format!("Failed to open microphone / Не удалось открыть микрофон ({})", hr_hex(hr))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MixFormat {
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
    pub float: bool,
}

impl MixFormat {
    pub fn supported(&self) -> bool {
        (self.float && self.bits == 32)
            || (!self.float && matches!(self.bits, 16 | 24 | 32))
            || (self.float && self.bits == 64)
    }
}

fn format_from_waveformat(ptr: *const WAVEFORMATEX) -> MixFormat {
    unsafe {
        let base = std::ptr::read_unaligned(ptr);
        let mut float = base.wFormatTag == WAVE_FORMAT_IEEE_FLOAT;
        if base.wFormatTag == WAVE_FORMAT_EXTENSIBLE {
            // WAVEFORMATEXTENSIBLE: base(18) + union(2) + channelMask(4) +
            // SubFormat GUID at offset 24; the first u32 is the format tag.
            let sub = std::ptr::read_unaligned((ptr as *const u8).add(24) as *const u32);
            float = sub == WAVE_FORMAT_IEEE_FLOAT as u32;
        }
        MixFormat {
            channels: base.nChannels.max(1),
            rate: base.nSamplesPerSec.max(1),
            bits: base.wBitsPerSample,
            float,
        }
    }
}

struct Vtables {
    enumerator: *mut c_void,
    device: *mut c_void,
    client: *mut c_void,
    capture: *mut c_void,
    event: HANDLE,
}

impl Drop for Vtables {
    fn drop(&mut self) {
        unsafe {
            if !self.capture.is_null() {
                com_release(self.capture);
            }
            if !self.client.is_null() {
                let vt = audio_client_vtbl(self.client);
                let _ = (vt.stop)(self.client);
                com_release(self.client);
            }
            if !self.device.is_null() {
                com_release(self.device);
            }
            if !self.enumerator.is_null() {
                com_release(self.enumerator);
            }
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
        }
    }
}

fn com_result(hr: HRESULT, what: &str) -> Result<(), String> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(format!("{what}: {}", hr_hex(hr)))
    }
}

fn open_client() -> Result<(Vtables, bool, MixFormat), String> {
    unsafe {
        let com_hr = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED as u32);
        // S_OK / S_FALSE are fine; RPC_E_CHANGED_MODE means another mode is
        // already active on this thread (still a valid COM apartment).
        if com_hr < 0 && com_hr != RPC_E_CHANGED_MODE {
            return Err(format!("COM not initialized / COM не инициализирован ({})", hr_hex(com_hr)));
        }
        let mut enumerator: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        );
        if hr < 0 {
            CoUninitialize();
            return Err(format!("Audio subsystem unavailable / Аудиоподсистема недоступна ({})", hr_hex(hr)));
        }
        let mut device: *mut c_void = std::ptr::null_mut();
        let hr = (enumerator_vtbl(enumerator).get_default_audio_endpoint)(
            enumerator,
            1, // eCapture
            0, // eConsole
            &mut device,
        );
        if hr < 0 {
            com_release(device);
            com_release(enumerator);
            CoUninitialize();
            return Err(map_endpoint_error(hr));
        }
        let mut event: HANDLE = std::ptr::null_mut();
        let mut vt = Vtables {
            enumerator,
            device,
            client: std::ptr::null_mut(),
            capture: std::ptr::null_mut(),
            event,
        };

        // Preferred path: shared-mode request for 16 kHz mono PCM16, letting
        // Windows convert the endpoint format through AUTOCONVERTPCM.
        let want = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: 1,
            nSamplesPerSec: TARGET_RATE,
            nAvgBytesPerSec: TARGET_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        for attempt in 0..2 {
            let mut client: *mut c_void = std::ptr::null_mut();
            let hr = (device_vtbl(device).activate)(
                device,
                &IID_IAUDIO_CLIENT,
                CLSCTX_ALL,
                std::ptr::null_mut(),
                &mut client,
            );
            if hr < 0 {
                return Err(format!("Audio client not created / Аудиоклиент не создан ({})", hr_hex(hr)));
            }
            let (fmt_ptr, direct_this, mix_fmt): (*const WAVEFORMATEX, bool, MixFormat) =
                if attempt == 0 {
                    (&want, true, MixFormat { channels: 1, rate: TARGET_RATE, bits: 16, float: false })
                } else {
                    let mut mix: *mut WAVEFORMATEX = std::ptr::null_mut();
                    let hr = (audio_client_vtbl(client).get_mix_format)(client, &mut mix);
                    if hr < 0 || mix.is_null() {
                        com_release(client);
                        return Err(format!("Microphone mix format unavailable / Формат микрофона не получен ({})", hr_hex(hr)));
                    }
                    let mf = format_from_waveformat(mix);
                    (mix, false, mf)
                };
            let hr = (audio_client_vtbl(client).initialize)(
                client,
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                0,
                0,
                fmt_ptr,
                std::ptr::null(),
            );
            if !direct_this {
                CoTaskMemFree(fmt_ptr as *const c_void);
            }
            if hr >= 0 {
                vt.client = client;
                if !direct_this && !mix_fmt.supported() {
                    return Err(format!(
                        "Unsupported microphone format / Формат микрофона не поддерживается ({} Hz, {} ch, {} bit)",
                        mix_fmt.rate, mix_fmt.channels, mix_fmt.bits
                    ));
                }
                event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
                if event.is_null() {
                    return Err("Failed to create capture event / Не удалось создать событие захвата".into());
                }
                vt.event = event;
                com_result(
                    (audio_client_vtbl(vt.client).set_event_handle)(vt.client, event),
                    "SetEventHandle",
                )?;
                let mut capture: *mut c_void = std::ptr::null_mut();
                com_result(
                    (audio_client_vtbl(vt.client).get_service)(
                        vt.client,
                        &IID_IAUDIO_CAPTURE_CLIENT,
                        &mut capture,
                    ),
                    "IAudioCaptureClient",
                )?;
                vt.capture = capture;
                com_result(
                    (audio_client_vtbl(vt.client).start)(vt.client),
                    "Start microphone / Запуск микрофона",
                )?;
                return Ok((vt, direct_this, mix_fmt));
            }
            com_release(client);
            if attempt == 0 {
                // The preferred 16 kHz stream was refused: fall back to the
                // endpoint mix format below.
                continue;
            }
            return Err(format!("Microphone not initialized / Микрофон не инициализирован ({})", hr_hex(hr)));
        }
        Err("Microphone not initialized / Микрофон не инициализирован".into())
    }
}

/// Linear/box resampler to 16 kHz. For integer decimation factors (48k→16k,
/// 96k→16k) it averages groups (anti-alias); otherwise linear interpolation.
pub fn resample_to_16k(src: &[f32], rate: u32) -> Vec<f32> {
    if src.is_empty() {
        return Vec::new();
    }
    if rate == TARGET_RATE {
        return src.to_vec();
    }
    let rate = rate.max(1);
    if rate > TARGET_RATE && rate % TARGET_RATE == 0 {
        let k = (rate / TARGET_RATE) as usize;
        let mut out = Vec::with_capacity(src.len() / k + 1);
        for chunk in src.chunks_exact(k) {
            let sum: f32 = chunk.iter().copied().sum();
            out.push(sum / k as f32);
        }
        return out;
    }
    let ratio = rate as f64 / TARGET_RATE as f64;
    let n = ((src.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let pos = i as f64 * ratio;
        let i0 = pos.floor() as usize;
        let frac = (pos - i0 as f64) as f32;
        let a = src[i0.min(src.len() - 1)];
        let b = src.get(i0 + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Decode interleaved PCM/float frames into mono f32, averaging channels.
pub fn decode_frames(
    data: &[u8],
    frames: usize,
    fmt: MixFormat,
    out: &mut Vec<f32>,
) -> Result<(), String> {
    if !fmt.supported() {
        return Err(format!(
            "Формат микрофона не поддерживается ({} бит)",
            fmt.bits
        ));
    }
    let ch = fmt.channels.max(1) as usize;
    let bytes = (fmt.bits / 8) as usize;
    let frame_bytes = bytes * ch;
    if data.len() < frames * frame_bytes {
        return Err("Короткий аудиобуфер микрофона".into());
    }
    out.reserve(frames);
    for f in 0..frames {
        let base = f * frame_bytes;
        let mut sum = 0.0f32;
        for c in 0..ch {
            let p = base + c * bytes;
            let s = if fmt.float && fmt.bits == 32 {
                f32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]])
            } else if fmt.float && fmt.bits == 64 {
                f64::from_le_bytes([
                    data[p], data[p + 1], data[p + 2], data[p + 3], data[p + 4], data[p + 5],
                    data[p + 6], data[p + 7],
                ]) as f32
            } else if fmt.bits == 16 {
                i16::from_le_bytes([data[p], data[p + 1]]) as f32 / 32768.0
            } else if fmt.bits == 24 {
                let v = (data[p] as i32)
                    | ((data[p + 1] as i32) << 8)
                    | ((data[p + 2] as i8 as i32) << 16);
                v as f32 / 8_388_608.0
            } else {
                i32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as f32
                    / 2_147_483_648.0
            };
            sum += s;
        }
        out.push(sum / ch as f32);
    }
    Ok(())
}

pub struct CaptureOutcome {
    pub samples: Vec<f32>,
    pub error: Option<String>,
    pub capped: bool,
    /// Maximum absolute sample value 0..1+ over the recording.
    pub peak: f32,
    /// RMS level of the recording in dBFS (-100 for silence).
    pub rms_db: f32,
}

pub fn rms_to_dbfs(rms: f32) -> f32 {
    20.0 * rms.max(1e-5).log10()
}

pub struct MicCapture {
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    dbfs: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
    handle: Option<JoinHandle<CaptureOutcome>>,
}

impl MicCapture {
    /// Open the default microphone and start capturing. Blocks only until the
    /// thread reports whether the endpoint opened (≤ 3 s).
    pub fn start(max_samples: usize) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let dbfs_v = Arc::new(AtomicU32::new(rms_to_dbfs(0.0).to_bits()));
        let peak_v = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let (ready_tx, ready_rx) = sync_channel::<Result<(), String>>(0);
        let stop_thr = stop.clone();
        let level_thr = level.clone();
        let dbfs_thr = dbfs_v.clone();
        let peak_thr = peak_v.clone();
        let handle = std::thread::Builder::new()
            .name("stt-mic".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                capture_thread(stop_thr, level_thr, dbfs_thr, peak_thr, ready_tx, max_samples)
            })
            .map_err(|e| format!("Microphone thread not started / Поток микрофона не запущен: {e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                level,
                dbfs: dbfs_v,
                peak: peak_v,
                handle: Some(handle),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err(e)
            }
            Err(RecvTimeoutError::Timeout) => {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
                Err("Microphone did not respond in time / Микрофон не ответил вовремя".into())
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err("Microphone thread exited unexpectedly / Поток микрофона завершился неожиданно".into())
            }
        }
    }

    /// Smoothed input level 0..1 for the overlay meter.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    /// Instantaneous RMS level of the last captured block in dBFS (-100..0).
    pub fn dbfs(&self) -> f32 {
        f32::from_bits(self.dbfs.load(Ordering::Relaxed)).clamp(-100.0, 0.0)
    }

    /// Peak absolute amplitude seen since capture started (0..1+).
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed)).clamp(0.0, 1.5)
    }

    /// Stop the capture thread and release the microphone. Returns after the
    /// thread has stopped WASAPI, released all COM objects and called
    /// CoUninitialize; only then may the caller run recognition/insertion.
    pub fn stop(mut self) -> CaptureOutcome {
        self.stop.store(true, Ordering::SeqCst);
        match self.handle.take().map(|h| h.join()) {
            Some(Ok(out)) => out,
            Some(Err(_)) => CaptureOutcome {
                samples: Vec::new(),
                error: Some("Microphone thread crashed / Поток микрофона аварийно завершился".into()),
                capped: false,
                peak: 0.0,
                rms_db: rms_to_dbfs(0.0),
            },
            None => CaptureOutcome {
                samples: Vec::new(),
                error: Some("Microphone already stopped / Микрофон уже остановлен".into()),
                capped: false,
                peak: 0.0,
                rms_db: rms_to_dbfs(0.0),
            },
        }
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn capture_thread(
    stop: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    dbfs: Arc<AtomicU32>,
    peak: Arc<AtomicU32>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
    max_samples: usize,
) -> CaptureOutcome {
    let (vt, direct, mix) = match open_client() {
        Ok(v) => {
            let _ = ready_tx.send(Ok(()));
            v
        }
        Err(e) => {
            let _ = ready_tx.send(Err(e.clone()));
            return CaptureOutcome {
                samples: Vec::new(),
                error: Some(e),
                capped: false,
                peak: 0.0,
                rms_db: rms_to_dbfs(0.0),
            };
        }
    };
    let mut samples: Vec<f32> = Vec::new();
    let mut mix_mono: Vec<f32> = Vec::new();
    let max_src = ((max_samples as u64) * mix.rate as u64 / TARGET_RATE as u64 + 32) as usize;
    let mut error: Option<String> = None;
    let mut capped = false;
    let capture = vt.capture;
    let client = vt.client;
    let mut scratch: Vec<f32> = Vec::new();
    let mut err_hr: Option<HRESULT> = None;

    'capture: while !stop.load(Ordering::Relaxed) {
        let wait = unsafe { WaitForSingleObject(vt.event, 20) };
        if wait != WAIT_OBJECT_0 {
            continue;
        }
        loop {
            if stop.load(Ordering::Relaxed) {
                break 'capture;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            let mut pos: u64 = 0;
            let mut qpc: u64 = 0;
            let hr = unsafe {
                (capture_vtbl(capture).get_buffer)(
                    capture,
                    &mut data,
                    &mut frames,
                    &mut flags,
                    &mut pos,
                    &mut qpc,
                )
            };
            if hr == AUDCLNT_S_BUFFER_EMPTY {
                break;
            }
            if hr < 0 {
                err_hr = Some(hr);
                break 'capture;
            }
            if frames == 0 {
                unsafe {
                    let _ = (capture_vtbl(capture).release_buffer)(capture, 0);
                }
                break;
            }
            let mut new_energy = 0.0f32;
            scratch.clear();
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT as u32) == 0 && !data.is_null() {
                let bytes = frames as usize * mix.channels as usize * (mix.bits as usize / 8);
                let buf = unsafe { std::slice::from_raw_parts(data, bytes) };
                let fmt = if direct {
                    MixFormat {
                        channels: 1,
                        rate: TARGET_RATE,
                        bits: 16,
                        float: false,
                    }
                } else {
                    mix
                };
                if let Err(e) = decode_frames(buf, frames as usize, fmt, &mut scratch) {
                    error = Some(e);
                    unsafe {
                        let _ = (capture_vtbl(capture).release_buffer)(capture, frames);
                    }
                    break 'capture;
                }
                for &s in &scratch {
                    new_energy += s * s;
                }
                if direct {
                    samples.extend_from_slice(&scratch);
                } else {
                    mix_mono.extend_from_slice(&scratch);
                }
            }
            unsafe {
                let _ = (capture_vtbl(capture).release_buffer)(capture, frames);
            }
            // Smoothed level for the overlay meter, instantaneous RMS dBFS and
            // the running peak: all updated even for silent blocks so the UI
            // decays instead of freezing at the last loud value.
            let rms = if scratch.is_empty() {
                0.0
            } else {
                (new_energy / scratch.len() as f32).sqrt()
            };
            let prev = f32::from_bits(level.load(Ordering::Relaxed));
            let lvl = (rms * 5.0).max(prev * 0.82).clamp(0.0, 1.0);
            level.store(lvl.to_bits(), Ordering::Relaxed);
            dbfs.store(rms_to_dbfs(rms).to_bits(), Ordering::Relaxed);
            if !scratch.is_empty() {
                let mut p = f32::from_bits(peak.load(Ordering::Relaxed));
                for &s in &scratch {
                    p = p.max(s.abs());
                }
                peak.store(p.to_bits(), Ordering::Relaxed);
            }
            if (direct && samples.len() >= max_samples)
                || (!direct && mix_mono.len() >= max_src)
            {
                capped = true;
                break 'capture;
            }
        }
    }

    // Explicitly stop the stream while COM is still initialized; `vt` Drop
    // then releases every interface and closes the event before this thread
    // returns (CoUninitialize below runs after `vt` drops).
    unsafe {
        let _ = (audio_client_vtbl(client).stop)(client);
    }
    drop(vt);
    unsafe {
        CoUninitialize();
    }
    if let Some(hr) = err_hr {
        if error.is_none() {
            error = Some(format!(
                "Microphone capture interrupted (device unplugged? {}) / Захват микрофона прерван",
                hr_hex(hr)
            ));
        }
    }
    let mut out = if direct {
        samples
    } else {
        let res = resample_to_16k(&mix_mono, mix.rate);
        // Wipe intermediate buffers; only the trimmed recording travels to ASR
        // and is zeroized there right after recognition.
        mix_mono.zeroize();
        samples.zeroize();
        res
    };
    scratch.zeroize();
    if out.len() > max_samples {
        out[max_samples..].zeroize();
        out.truncate(max_samples);
    }
    let peak_val = out.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    let rms_sum: f32 = out.iter().map(|&s| s * s).sum();
    let rms_all = (rms_sum / out.len().max(1) as f32).sqrt();
    let rms_db = rms_to_dbfs(rms_all);
    CaptureOutcome {
        samples: out,
        error,
        capped,
        peak: peak_val,
        rms_db,
    }
}

/// Read a WAV file (PCM/float, any common rate/channels) into 16 kHz mono
/// float. Used only by the diagnostic `--feed-wav` mode and tests; the
/// extension never writes audio.
pub fn read_wav_file(path: &std::path::Path) -> Result<Vec<f32>, String> {
    let b = std::fs::read(path).map_err(|e| format!("WAV read failed / WAV не прочитан: {e}"))?;
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err("Not a WAV file (missing RIFF/WAVE) / Не WAV-файл".into());
    }
    let mut pos = 12usize;
    let mut fmt: Option<MixFormat> = None;
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let sz = u32::from_le_bytes([b[pos + 4], b[pos + 5], b[pos + 6], b[pos + 7]]) as usize;
        let start = pos + 8;
        let end = start.saturating_add(sz).min(b.len());
        if id == b"fmt " && end.saturating_sub(start) >= 16 {
            let body = &b[start..end];
            let tag = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]).max(1);
            let rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            let mut float = tag == WAVE_FORMAT_IEEE_FLOAT;
            if tag == WAVE_FORMAT_EXTENSIBLE && body.len() >= 40 {
                float = u32::from_le_bytes([body[24], body[25], body[26], body[27]])
                    == WAVE_FORMAT_IEEE_FLOAT as u32;
            }
            fmt = Some(MixFormat { channels, rate, bits, float });
        } else if id == b"data" {
            data = Some(&b[start..end]);
        }
        pos = start + sz + (sz & 1);
    }
    let fmt = fmt.ok_or("В WAV нет fmt")?;
    let data = data.ok_or("В WAV нет data")?;
    let frame_bytes = (fmt.bits as usize / 8).max(1) * fmt.channels as usize;
    let frames = data.len() / frame_bytes.max(1);
    let mut mono = Vec::new();
    decode_frames(data, frames, fmt, &mut mono)?;
    Ok(resample_to_16k(&mono, fmt.rate))
}

/// tinyasr needs 16 kHz mono float; clamp extreme resampler output to [-1, 1].
pub fn clamp_pcm(pcm: &mut [f32]) {
    for s in pcm {
        if s.is_nan() {
            *s = 0.0;
        } else {
            *s = s.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_wav(rate: u32, channels: u16, bits: u16, float: bool, samples: &[f32]) -> Vec<u8> {
        let bytes = (bits / 8) as usize;
        let mut data = Vec::new();
        for s in samples {
            if float {
                data.extend_from_slice(&s.to_le_bytes());
            } else if bits == 16 {
                data.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            } else {
                data.extend_from_slice(&((s.clamp(-1.0, 1.0) * 127.0) as i8).to_le_bytes());
            }
        }
        let tag: u16 = if float { 3 } else { 1 };
        let block = channels * bits / 8;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&tag.to_le_bytes());
        b.extend_from_slice(&channels.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * block as u32).to_le_bytes());
        b.extend_from_slice(&block.to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        let _ = bytes;
        b
    }

    #[test]
    fn decode_downmixes_channels_and_scales_pcm16() {
        let fmt = MixFormat { channels: 2, rate: 48000, bits: 16, float: false };
        // two stereo frames: L/R = (+16384, -16384) -> avg 0; (32767, 32767) ≈ 1
        let data: [i16; 4] = [16384, -16384, 32767, 32767];
        let bytes: Vec<u8> = data.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = Vec::new();
        decode_frames(&bytes, 2, fmt, &mut out).unwrap();
        assert_eq!(out.len(), 2);
        assert!(out[0].abs() < 1e-6);
        assert!((out[1] - 0.99997).abs() < 0.001);
    }

    #[test]
    fn resample_48k_to_16k_boxes_groups_of_three() {
        let src: Vec<f32> = (0..12).map(|i| i as f32).collect();
        let out = resample_to_16k(&src, 48_000);
        assert_eq!(out, vec![1.0, 4.0, 7.0, 10.0]);
    }

    #[test]
    fn resample_44k1_to_16k_preserves_duration_and_bounds() {
        let src: Vec<f32> = (0..4410).map(|i| (i as f32 * 0.01).sin()).collect();
        let out = resample_to_16k(&src, 44_100);
        assert!((out.len() as i64 - 1600).abs() <= 2, "len={}", out.len());
        assert!(out.iter().all(|v| v.is_finite()));
        assert_eq!(resample_to_16k(&[], 48_000), Vec::<f32>::new());
        assert_eq!(resample_to_16k(&[0.5, -0.5], 16_000), vec![0.5, -0.5]);
    }

    #[test]
    fn wav_reader_handles_pcm16_and_float32_stereo_48k() {
        let dir = std::env::temp_dir().join(format!("stt_wav_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 48k stereo float32 with 3 frames per output sample (480 samples ->
        // 160 output samples at 16 kHz); constant 0.25 should stay 0.25.
        let pcm: Vec<f32> = vec![0.25; 480 * 2];
        let p = dir.join("stereo_f32.wav");
        std::fs::write(&p, pcm_wav(48_000, 2, 32, true, &pcm)).unwrap();
        let out = read_wav_file(&p).unwrap();
        assert_eq!(out.len(), 160);
        assert!(out.iter().all(|v| (*v - 0.25).abs() < 1e-4));
        // PCM16 mono 16 kHz.
        let p2 = dir.join("mono_i16.wav");
        let src: Vec<f32> = vec![0.0, 0.5, -0.5, 0.25];
        std::fs::write(&p2, pcm_wav(16_000, 1, 16, false, &src)).unwrap();
        let out2 = read_wav_file(&p2).unwrap();
        assert_eq!(out2.len(), 4);
        assert!((out2[1] - 0.5).abs() < 0.001);
        assert!((out2[2] + 0.5).abs() < 0.001);
        // Junk is rejected, not panicked.
        let p3 = dir.join("junk.wav");
        std::fs::write(&p3, b"not a wav").unwrap();
        assert!(read_wav_file(&p3).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_format_and_short_buffer_are_errors() {
        let mut out = Vec::new();
        let bad = MixFormat { channels: 1, rate: 48000, bits: 8, float: false };
        assert!(decode_frames(&[0u8; 4], 1, bad, &mut out).is_err());
        let good = MixFormat { channels: 1, rate: 16000, bits: 16, float: false };
        assert!(decode_frames(&[0u8; 2], 2, good, &mut out).is_err());
    }

    #[test]
    fn clamp_pcm_replaces_nan_and_clamps() {
        let mut v = [f32::NAN, 5.0, -5.0, 0.5, f32::INFINITY];
        clamp_pcm(&mut v);
        assert_eq!(v, [0.0, 1.0, -1.0, 0.5, 1.0]);
    }
}
