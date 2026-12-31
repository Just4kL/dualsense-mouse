//! Windows WASAPI shared-mode, event-driven render output (stage 3).
//!
//! This is the only module allowed to use `unsafe` (COM FFI via `windows-sys`).
//! The stream is opened lazily on a dedicated `dsm-audio-out` thread:
//!
//! - default render endpoint (`eRender` / `eConsole`);
//! - shared mode, engine format 48 kHz stereo `f32`, `AUTOCONVERTPCM` lets
//!   Windows convert to the endpoint mix format;
//! - event-driven (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) with a 100 ms buffer;
//! - the callback fills WASAPI's own buffer directly; no allocation, locks,
//!   file I/O or logging happen in the render path.
//!
//! The stop event is owned by the control thread (`WasapiOutput`); the thread
//! owns all COM objects it creates, stops the client and releases everything
//! before returning and calling `CoUninitialize`.
//!
//! After the source buffer is exhausted, the thread keeps feeding silence for
//! [`DRAIN_AFTER_END`] so queued audio plays out before the stream is stopped
//! (200 ms wait slice + 250 ms drain are the reasons end-of-track status is
//! reported slightly after the last audible sample).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::error::AudioError;
use crate::live::{LiveCore, LiveRenderState};
use crate::playback::{
    PlaybackCore, RenderState, SurroundCore, ERR_STAGE_COM, ERR_STAGE_DEVICE, ERR_STAGE_INIT,
    ERR_STAGE_RENDER, ERR_STAGE_WAIT, OUTPUT_CHANNELS, OUTPUT_SAMPLE_RATE,
};
use crate::surround::{SURROUND_51_CHANNELS, WAVE_CHANNEL_MASK_51};

const CLSID_MMDEVICE_ENUMERATOR: GUID =
    GUID::from_u128(0xBCDE_0395_E52F_467C_8E3D_C457_9291_692E);
const IID_IMMDEVICE_ENUMERATOR: GUID =
    GUID::from_u128(0xA956_64D2_9614_4F35_A746_DE8D_B636_17E6);
const IID_IAUDIO_CLIENT: GUID = GUID::from_u128(0x1CB9_AD4C_DBFA_4C32_B178_C2F5_68A7_03B2);
const IID_IAUDIO_RENDER_CLIENT: GUID =
    GUID::from_u128(0xF294_ACFC_3146_4483_A7BF_ADDC_A7C2_60E2);

const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;
const E_NOTFOUND: HRESULT = 0x8007_0490_u32 as i32;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

/// 100 ms shared buffer in 100-ns units.
const BUFFER_DURATION_100NS: i64 = 1_000_000;
/// Maximum wait slice; a timeout just re-checks the stop/end state.
const WAIT_SLICE_MS: u32 = 200;
/// How long silence is fed after the source ends so queued audio drains out.
const DRAIN_AFTER_END: Duration = Duration::from_millis(250);
/// After a stop request the stream keeps feeding the 5 ms declick fade-out and
/// silence for this long (100 ms shared buffer + 50 ms margin) before stopping.
const STOP_DRAIN_AFTER_STOP: Duration = Duration::from_millis(150);
/// Buffer-event poll interval while the stream is draining a stop request.
const STOP_POLL_MS: u32 = 20;
/// How long `WasapiOutput::start` waits for the output thread to report ready.
const READY_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Raw COM vtables (IAudioClient prefix matches Windows SDK order)
// ---------------------------------------------------------------------------

type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;

#[repr(C)]
struct IUnknownVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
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
    get_buffer_size: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    get_stream_latency: usize,
    get_current_padding: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
    is_format_supported: usize,
    get_mix_format: usize,
    get_device_period: usize,
    start: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    stop: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    reset: usize,
    set_event_handle: unsafe extern "system" fn(*mut c_void, HANDLE) -> HRESULT,
    get_service: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct IAudioRenderClientVtbl {
    query_interface: usize,
    add_ref: usize,
    release: ReleaseFn,
    get_buffer: unsafe extern "system" fn(*mut c_void, u32, *mut *mut u8) -> HRESULT,
    release_buffer: unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT,
}

unsafe fn enumerator_vtbl<'a>(ptr: *mut c_void) -> &'a IMMDeviceEnumeratorVtbl {
    unsafe { &**(ptr as *const *const IMMDeviceEnumeratorVtbl) }
}

unsafe fn device_vtbl<'a>(ptr: *mut c_void) -> &'a IMMDeviceVtbl {
    unsafe { &**(ptr as *const *const IMMDeviceVtbl) }
}

unsafe fn audio_client_vtbl<'a>(ptr: *mut c_void) -> &'a IAudioClientVtbl {
    unsafe { &**(ptr as *const *const IAudioClientVtbl) }
}

unsafe fn render_client_vtbl<'a>(ptr: *mut c_void) -> &'a IAudioRenderClientVtbl {
    unsafe { &**(ptr as *const *const IAudioRenderClientVtbl) }
}

unsafe fn com_release(ptr: *mut c_void) {
    if !ptr.is_null() {
        unsafe {
            let vtbl = &**(ptr as *const *const IUnknownVtbl);
            (vtbl.release)(ptr);
        }
    }
}

// ---------------------------------------------------------------------------
// Small RAII helpers
// ---------------------------------------------------------------------------

struct ComPtr(*mut c_void);

impl ComPtr {
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
    fn is_null(&self) -> bool {
        self.0.is_null()
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { com_release(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

struct SafeHandle(HANDLE);

// An owned kernel HANDLE may be closed from any thread; the stop event is
// created on the control thread and waited on by the output thread.
unsafe impl Send for SafeHandle {}

impl Drop for SafeHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SendHandle(usize);

unsafe impl Send for SendHandle {}

impl SendHandle {
    fn from_handle(handle: HANDLE) -> Self {
        Self(handle as usize)
    }
    fn handle(self) -> HANDLE {
        self.0 as HANDLE
    }
}

struct ComGuard {
    should_uninitialize: bool,
}

impl ComGuard {
    fn init() -> Result<Self, SetupError> {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) };
        if hr >= 0 {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Another apartment model is already active on this thread; COM is
            // still usable and must not be uninitialized by us.
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(SetupError::new(ERR_STAGE_COM, "COM initialization failed", hr))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe { CoUninitialize() };
        }
    }
}

struct SetupError {
    stage: u8,
    hr: HRESULT,
    message: String,
}

impl SetupError {
    fn new(stage: u8, context: &str, hr: HRESULT) -> Self {
        let message = if hr != 0 {
            format!("{context} (0x{:08X})", hr as u32)
        } else {
            context.to_string()
        };
        Self { stage, hr, message }
    }
}

// ---------------------------------------------------------------------------
// Stream lifetime
// ---------------------------------------------------------------------------

struct StreamResources {
    // Declaration order matters only for cleanup before CoUninitialize; the
    // explicit Drop below stops the client before any interface is released.
    // kept alive until the stream is torn down
    _enumerator: ComPtr,
    _device: ComPtr,
    client: ComPtr,
    render: ComPtr,
    buffer_event: SafeHandle,
    buffer_frames: u32,
    channels: u16,
    started: bool,
}

impl Drop for StreamResources {
    fn drop(&mut self) {
        if self.started && !self.client.is_null() {
            unsafe {
                let _ = (audio_client_vtbl(self.client.as_ptr()).stop)(self.client.as_ptr());
            }
            self.started = false;
        }
        // The remaining COM interfaces and the event handle are released by
        // their own Drop implementations after this function returns.
    }
}

struct StreamContext {
    stream: StreamResources,
    _com: ComGuard,
}

impl StreamContext {
    fn stop(&mut self) {
        if self.stream.started && !self.stream.client.is_null() {
            unsafe {
                let _ = (audio_client_vtbl(self.stream.client.as_ptr()).stop)(
                    self.stream.client.as_ptr(),
                );
            }
            self.stream.started = false;
        }
    }
}

/// `WAVE_FORMAT_EXTENSIBLE` 48 kHz 5.1 float format (FL FR FC LFE BL BR,
/// mask `0x003F`, `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`) for shared-mode WASAPI.
fn wave_format_extensible_51() -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: 0xFFFE, // WAVE_FORMAT_EXTENSIBLE
            nChannels: SURROUND_51_CHANNELS as u16,
            nSamplesPerSec: OUTPUT_SAMPLE_RATE,
            nAvgBytesPerSec: OUTPUT_SAMPLE_RATE * SURROUND_51_CHANNELS as u32 * 4,
            nBlockAlign: SURROUND_51_CHANNELS as u16 * 4,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: WAVE_CHANNEL_MASK_51,
        SubFormat: GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71),
    }
}

fn setup_stream(channels: u16) -> Result<StreamContext, SetupError> {
    if channels != OUTPUT_CHANNELS && channels != SURROUND_51_CHANNELS as u16 {
        return Err(SetupError::new(
            ERR_STAGE_INIT,
            "unsupported WASAPI output channel layout",
            0,
        ));
    }
    let com = ComGuard::init()?;

    unsafe {
        let mut enumerator_raw: *mut c_void = ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator_raw,
        );
        if hr < 0 {
            return Err(SetupError::new(
                ERR_STAGE_COM,
                "cannot create MMDeviceEnumerator",
                hr,
            ));
        }
        let enumerator = ComPtr(enumerator_raw);

        let mut device_raw: *mut c_void = ptr::null_mut();
        // eRender = 0, eConsole = 0.
        let hr = (enumerator_vtbl(enumerator.as_ptr()).get_default_audio_endpoint)(
            enumerator.as_ptr(),
            0,
            0,
            &mut device_raw,
        );
        if hr < 0 {
            let context = if hr == E_NOTFOUND {
                "no default audio output device is available"
            } else {
                "cannot open the default audio output device"
            };
            return Err(SetupError::new(ERR_STAGE_DEVICE, context, hr));
        }
        let device = ComPtr(device_raw);

        let mut client_raw: *mut c_void = ptr::null_mut();
        let hr = (device_vtbl(device.as_ptr()).activate)(
            device.as_ptr(),
            &IID_IAUDIO_CLIENT,
            CLSCTX_ALL,
            ptr::null_mut(),
            &mut client_raw,
        );
        if hr < 0 {
            return Err(SetupError::new(
                ERR_STAGE_DEVICE,
                "cannot activate IAudioClient on the default output",
                hr,
            ));
        }
        let client = ComPtr(client_raw);

        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        let hr = if channels == SURROUND_51_CHANNELS as u16 {
            let ext = wave_format_extensible_51();
            // `WAVEFORMATEXTENSIBLE` starts with the `WAVEFORMATEX` header;
            // the pointer cast avoids taking a reference to a packed field.
            let format_ptr = (&ext as *const WAVEFORMATEXTENSIBLE) as *const WAVEFORMATEX;
            (audio_client_vtbl(client.as_ptr()).initialize)(
                client.as_ptr(),
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                BUFFER_DURATION_100NS,
                0,
                format_ptr,
                ptr::null(),
            )
        } else {
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
                nChannels: OUTPUT_CHANNELS,
                nSamplesPerSec: OUTPUT_SAMPLE_RATE,
                nAvgBytesPerSec: OUTPUT_SAMPLE_RATE * OUTPUT_CHANNELS as u32 * 4,
                nBlockAlign: OUTPUT_CHANNELS * 4,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            (audio_client_vtbl(client.as_ptr()).initialize)(
                client.as_ptr(),
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                BUFFER_DURATION_100NS,
                0,
                &format,
                ptr::null(),
            )
        };
        if hr < 0 {
            let context = if channels == SURROUND_51_CHANNELS as u16 {
                "WASAPI shared-mode 48 kHz 5.1 float initialization failed"
            } else {
                "WASAPI shared-mode 48 kHz stereo float initialization failed"
            };
            return Err(SetupError::new(ERR_STAGE_INIT, context, hr));
        }

        let buffer_event_raw = CreateEventW(ptr::null(), 0, 0, ptr::null());
        if buffer_event_raw.is_null() {
            return Err(SetupError::new(
                ERR_STAGE_INIT,
                "cannot create WASAPI buffer event",
                0,
            ));
        }
        let buffer_event = SafeHandle(buffer_event_raw);
        let hr = (audio_client_vtbl(client.as_ptr()).set_event_handle)(
            client.as_ptr(),
            buffer_event.0,
        );
        if hr < 0 {
            return Err(SetupError::new(
                ERR_STAGE_INIT,
                "IAudioClient::SetEventHandle failed",
                hr,
            ));
        }

        let mut render_raw: *mut c_void = ptr::null_mut();
        let hr = (audio_client_vtbl(client.as_ptr()).get_service)(
            client.as_ptr(),
            &IID_IAUDIO_RENDER_CLIENT,
            &mut render_raw,
        );
        if hr < 0 {
            return Err(SetupError::new(
                ERR_STAGE_INIT,
                "cannot obtain IAudioRenderClient",
                hr,
            ));
        }
        let render = ComPtr(render_raw);

        let mut buffer_frames: u32 = 0;
        let hr = (audio_client_vtbl(client.as_ptr()).get_buffer_size)(
            client.as_ptr(),
            &mut buffer_frames,
        );
        if hr < 0 || buffer_frames == 0 {
            return Err(SetupError::new(
                ERR_STAGE_INIT,
                "IAudioClient::GetBufferSize failed",
                hr,
            ));
        }

        let hr = (audio_client_vtbl(client.as_ptr()).start)(client.as_ptr());
        if hr < 0 {
            return Err(SetupError::new(
                ERR_STAGE_INIT,
                "IAudioClient::Start failed",
                hr,
            ));
        }

        Ok(StreamContext {
            stream: StreamResources {
                _enumerator: enumerator,
                _device: device,
                client,
                render,
                buffer_event,
                buffer_frames,
                channels,
                started: true,
            },
            _com: com,
        })
    }
}

/// Uniform handle over the finite-buffer [`PlaybackCore`] (Player) and the
/// continuous game mixer [`LiveCore`] (LivePlayer).
pub(crate) enum StreamCore {
    File(Arc<PlaybackCore>),
    Live(Arc<LiveCore>),
    Surround(Arc<SurroundCore>),
}

impl StreamCore {
    fn fill(
        &self,
        file_state: &mut RenderState,
        live_state: &mut LiveRenderState,
        out: &mut [f32],
    ) {
        match self {
            Self::File(core) => core.fill(file_state, out),
            Self::Live(core) => core.fill(live_state, out),
            Self::Surround(core) => core.fill(file_state, out),
        }
    }

    fn set_error(&self, stage: u8, hr: i32) {
        match self {
            Self::File(core) => core.set_error(stage, hr),
            Self::Live(core) => core.set_error(stage, hr),
            Self::Surround(core) => core.set_error(stage, hr),
        }
    }

    fn inc_underrun(&self) {
        match self {
            Self::File(core) => core.inc_underrun(),
            Self::Live(core) => core.inc_underrun(),
            Self::Surround(core) => core.inc_underrun(),
        }
    }

    fn stop_requested(&self) -> bool {
        match self {
            Self::File(core) => core.stop_requested(),
            Self::Live(core) => core.stop_requested(),
            Self::Surround(core) => core.stop_requested(),
        }
    }

    fn request_stop(&self) {
        match self {
            Self::File(core) => core.request_stop(),
            Self::Live(core) => core.request_stop(),
            Self::Surround(core) => core.request_stop(),
        }
    }

    fn volume(&self) -> f32 {
        match self {
            Self::File(core) => core.volume(),
            Self::Live(core) => core.volume(),
            Self::Surround(core) => core.volume(),
        }
    }

    fn end_reached(&self) -> bool {
        match self {
            Self::File(core) => core.end_reached(),
            Self::Live(core) => core.end_reached(),
            Self::Surround(core) => core.end_reached(),
        }
    }

    fn channels(&self) -> u16 {
        match self {
            Self::File(_) | Self::Live(_) => OUTPUT_CHANNELS,
            Self::Surround(_) => SURROUND_51_CHANNELS as u16,
        }
    }
}

/// Fills one WASAPI buffer if there is room. Returns `false` after latching an
/// error into `core`; `true` means the stream should continue.
fn render_available(
    core: &StreamCore,
    stream: &StreamResources,
    render_state: &mut RenderState,
    live_state: &mut LiveRenderState,
) -> bool {
    let buffer_frames = stream.buffer_frames;
    let client = stream.client.as_ptr();
    let render = stream.render.as_ptr();
    let mut padding: u32 = 0;
    // SAFETY: client is a live IAudioClient; padding is a valid out pointer.
    let hr = unsafe { (audio_client_vtbl(client).get_current_padding)(client, &mut padding) };
    if hr < 0 {
        core.set_error(ERR_STAGE_RENDER, hr);
        return false;
    }
    if padding >= buffer_frames {
        // Event fired but the engine buffer is still full. Do not count an
        // underrun during the stop drain, where this is expected/normal.
        if !core.stop_requested() {
            core.inc_underrun();
        }
        return true;
    }
    let available = buffer_frames - padding;
    let mut data: *mut u8 = ptr::null_mut();
    // SAFETY: render is a live IAudioRenderClient; data is an out pointer.
    let hr = unsafe { (render_client_vtbl(render).get_buffer)(render, available, &mut data) };
    if hr < 0 {
        core.set_error(ERR_STAGE_RENDER, hr);
        return false;
    }
    if data.is_null() {
        core.set_error(ERR_STAGE_RENDER, 0);
        return false;
    }
    // SAFETY: GetBuffer returned `available` stereo f32 frames, valid until
    // ReleaseBuffer. The callback does no I/O or allocation; it only writes
    // into this WASAPI buffer.
    let samples = unsafe {
        std::slice::from_raw_parts_mut(
            data as *mut f32,
            available as usize * stream.channels as usize,
        )
    };
    core.fill(render_state, live_state, samples);
    // SAFETY: same live render client; frames were filled above.
    let hr = unsafe { (render_client_vtbl(render).release_buffer)(render, available, 0) };
    if hr < 0 {
        core.set_error(ERR_STAGE_RENDER, hr);
        return false;
    }
    true
}

fn run_stream(core: &StreamCore, ctx: &mut StreamContext, stop_event: HANDLE) {
    let mut render_state = RenderState::new(core.volume());
    let mut live_state = LiveRenderState::new(core.volume());
    let mut end_seen_at: Option<Instant> = None;
    let mut stopping_since: Option<Instant> = None;
    let handles = [stop_event, ctx.stream.buffer_event.0];

    loop {
        if stopping_since.is_none() {
            // SAFETY: both handles are valid for the duration of the loop;
            // the slice is alive for the call.
            let wait = unsafe {
                WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, WAIT_SLICE_MS)
            };
            if wait == WAIT_OBJECT_0 {
                // Stop requested: keep feeding the declick fade-out and zero
                // frames for STOP_DRAIN_AFTER_STOP before stopping the client,
                // so queued audio and the fade are not cut off.
                core.request_stop();
                stopping_since = Some(Instant::now());
                if !render_available(core, &ctx.stream, &mut render_state, &mut live_state) {
                    break;
                }
            } else if wait == WAIT_OBJECT_0 + 1 {
                if !render_available(core, &ctx.stream, &mut render_state, &mut live_state) {
                    break;
                }
            } else if wait == WAIT_FAILED {
                core.set_error(ERR_STAGE_WAIT, 0);
                break;
            }

            // Once the source is exhausted, keep feeding silence for
            // DRAIN_AFTER_END so queued audio is not cut off. A seek back into
            // the buffer (or a stop request) changes the flow.
            if core.end_reached() {
                match end_seen_at {
                    None => end_seen_at = Some(Instant::now()),
                    Some(since) if since.elapsed() >= DRAIN_AFTER_END => break,
                    Some(_) => {}
                }
            } else {
                end_seen_at = None;
            }
        } else {
            // Stopping: stop_event is manual-reset and stays signaled, so wait
            // only for buffer events from now on and poll for the drain end.
            // SAFETY: buffer_event is valid for the lifetime of ctx.stream.
            let wait = unsafe { WaitForSingleObject(ctx.stream.buffer_event.0, STOP_POLL_MS) };
            if wait == WAIT_OBJECT_0 {
                if !render_available(core, &ctx.stream, &mut render_state, &mut live_state) {
                    break;
                }
            } else if wait == WAIT_FAILED {
                core.set_error(ERR_STAGE_WAIT, 0);
                break;
            }
            if stopping_since.map_or(false, |since| since.elapsed() >= STOP_DRAIN_AFTER_STOP) {
                break;
            }
        }
    }
}

fn output_thread_main(
    core: StreamCore,
    stop_event: SendHandle,
    ready_tx: SyncSender<std::result::Result<(), String>>,
) {
    let mut ctx = match setup_stream(core.channels()) {
        Ok(ctx) => ctx,
        Err(err) => {
            core.set_error(err.stage, err.hr);
            let _ = ready_tx.send(Err(err.message));
            return;
        }
    };

    if ready_tx.send(Ok(())).is_err() {
        // Control side disappeared while starting up; ctx drops below and
        // stops/releases the stream.
        return;
    }

    run_stream(&core, &mut ctx, stop_event.handle());
    ctx.stop();
    // ctx drops here: stream.client Stop (already stopped), COM interfaces
    // released, event closed, and only then ComGuard runs CoUninitialize.
}

// ---------------------------------------------------------------------------
// Public(crate) output handle used by Player
// ---------------------------------------------------------------------------

/// Handle to a running output thread and its stop event.
///
/// Dropping the handle signals the stop event and joins the thread, ensuring
/// the WASAPI stream and COM objects are released before returning.
pub(crate) struct WasapiOutput {
    core: StreamCore,
    stop_event: Option<SafeHandle>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiOutput {
    /// Spawns the output thread and waits until the stream is initialized and
    /// started. Any setup error is returned synchronously as `AudioError::Output`.
    pub(crate) fn start(core: Arc<PlaybackCore>) -> Result<Self, AudioError> {
        Self::start_core(StreamCore::File(core))
    }

    /// Starts a continuous stream for the live game mixer.
    pub(crate) fn start_live(core: Arc<LiveCore>) -> Result<Self, AudioError> {
        Self::start_core(StreamCore::Live(core))
    }

    /// Starts a 48 kHz 5.1 shared-mode float stream for [`SurroundPlayer`].
    pub(crate) fn start_51(core: Arc<SurroundCore>) -> Result<Self, AudioError> {
        Self::start_core(StreamCore::Surround(core))
    }

    fn start_core(core: StreamCore) -> Result<Self, AudioError> {
        let stop_event_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if stop_event_raw.is_null() {
            return Err(AudioError::Output(
                "cannot create the audio output stop event".into(),
            ));
        }
        let stop_event = SafeHandle(stop_event_raw);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<std::result::Result<(), String>>(1);
        let thread_core = match &core {
            StreamCore::File(file) => StreamCore::File(Arc::clone(file)),
            StreamCore::Live(live) => StreamCore::Live(Arc::clone(live)),
            StreamCore::Surround(surround) => StreamCore::Surround(Arc::clone(surround)),
        };
        let thread_stop = SendHandle::from_handle(stop_event.0);
        let spawned = thread::Builder::new()
            .name("dsm-audio-out".into())
            .spawn(move || output_thread_main(thread_core, thread_stop, ready_tx));
        let thread = match spawned {
            Ok(thread) => thread,
            Err(err) => return Err(AudioError::Output(format!("cannot spawn audio thread: {err}"))),
        };

        let mut output = Self {
            core,
            stop_event: Some(stop_event),
            thread: Some(thread),
        };
        match ready_rx.recv_timeout(READY_TIMEOUT) {
            Ok(Ok(())) => Ok(output),
            Ok(Err(message)) => {
                output.stop_and_join();
                Err(AudioError::Output(message))
            }
            Err(_) => {
                output.stop_and_join();
                Err(AudioError::Output(
                    "audio output stream did not become ready in time".into(),
                ))
            }
        }
    }

    fn request_stop(&self) {
        // Flag the declick fade-out first, then wake the output thread.
        self.core.request_stop();
        if let Some(event) = &self.stop_event {
            unsafe {
                SetEvent(event.0);
            }
        }
    }

    fn stop_and_join(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Signals the stop event and waits for the output thread to finish.
    pub(crate) fn join(mut self) {
        self.stop_and_join();
    }

    /// True once the output thread has exited (naturally, on error or stop).
    pub(crate) fn is_finished(&self) -> bool {
        self.thread.as_ref().map_or(true, |thread| thread.is_finished())
    }
}

impl Drop for WasapiOutput {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}
