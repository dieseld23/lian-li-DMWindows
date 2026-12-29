//! Readings from a microphone, and the Windows settings that decide what it
//! hears. Sound is reduced to numbers in here, and only a close look hands
//! on what was recorded.

use crate::microphone_setup::{Keep, MeterView, MicrophoneSettings};
use anyhow::{bail, Context, Result};
use lianli_shared::ui_message::{UiError, UiMessage};
use lianli_tuning::hearing::{
    loudest_channel, moments, reduce, Heard, Hearing, METER_WINDOW_SECONDS,
};
use lianli_tuning::loudness::a_weighted_level_db;
use lianli_tuning::spectrum::close_look;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_EnumeratorName, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, E_ACCESSDENIED, PROPERTYKEY};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, AudioCategory_Other, AudioClientProperties, IAudioCaptureClient,
    IAudioClient2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDCLNT_STREAMOPTIONS_RAW, DEVICE_STATE_ACTIVE,
    WAVEFORMATEX,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

/// Windows converts to this from whatever the input runs at, so that every
/// microphone is heard with the same detail at low pitches.
const SAMPLE_RATE: u32 = 48_000;
const BUFFER_100NS: i64 = 2_000_000;
const POLL: Duration = Duration::from_millis(20);
const GRACE: Duration = Duration::from_secs(2);
/// A stream just opened starts with a jolt.
const DISCARD_SECONDS: f32 = 0.3;
/// The live meter closes the microphone once nobody has asked for this long.
const METER_IDLE: Duration = Duration::from_secs(3);
const NO_SOUND_AFTER: Duration = Duration::from_secs(3);

struct Com(bool);

impl Com {
    fn enter() -> Self {
        // SAFETY: paired with CoUninitialize on this thread when it succeeds.
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful call in `enter`.
            unsafe { CoUninitialize() };
        }
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: COM is initialized by the caller's `Com`.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .context("Windows audio is not available")
}

fn property(device: &IMMDevice, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: the returned string is copied and then freed once.
    unsafe {
        let value = device
            .OpenPropertyStore(STGM_READ)
            .ok()?
            .GetValue(key)
            .ok()?;
        let text = PropVariantToStringAlloc(&value).ok()?;
        let copied = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        copied.filter(|text| !text.is_empty())
    }
}

fn name_of(device: &IMMDevice) -> Option<String> {
    property(device, &PKEY_Device_FriendlyName)
}

fn default_input() -> Option<IMMDevice> {
    // SAFETY: plain COM call.
    unsafe {
        enumerator()
            .ok()?
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .ok()
    }
}

fn inputs() -> Vec<IMMDevice> {
    let list = || -> Result<Vec<IMMDevice>> {
        // SAFETY: plain COM calls.
        unsafe {
            let found = enumerator()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            Ok((0..found.GetCount()?)
                .filter_map(|index| found.Item(index).ok())
                .collect())
        }
    };
    list().unwrap_or_default()
}

pub fn available() -> bool {
    let _com = Com::enter();
    let found = inputs();
    !found.is_empty()
}

/// The inputs Windows offers, the default one first.
pub fn names() -> Vec<String> {
    let _com = Com::enter();
    let mut names: Vec<String> = Vec::new();
    for device in default_input().into_iter().chain(inputs()) {
        if let Some(name) = name_of(&device).filter(|name| !names.contains(name)) {
            names.push(name);
        }
    }
    names
}

/// The named input, or the default one when none is named. A named input that
/// is gone is an error: another one would hear the PC from another place.
fn open(name: Option<&str>) -> Result<IMMDevice> {
    match name {
        None => default_input(),
        Some(name) => inputs()
            .into_iter()
            .find(|device| name_of(device).as_deref() == Some(name)),
    }
    .context("No microphone is available")
}

fn consent(path: PCWSTR) -> Option<bool> {
    let mut text = [0u16; 32];
    let mut bytes = std::mem::size_of_val(&text) as u32;
    // SAFETY: the buffer outlives the call and `bytes` holds its size.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            w!("Value"),
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let end = text.iter().position(|unit| *unit == 0)?;
    Some(String::from_utf16_lossy(&text[..end]) == "Allow")
}

fn allowed() -> Option<bool> {
    let all = consent(w!(
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone"
    ));
    let desktop = consent(w!(
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged"
    ));
    match (all, desktop) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
        _ => Some(true),
    }
}

fn volume(device: &IMMDevice) -> Result<IAudioEndpointVolume> {
    // SAFETY: plain COM call.
    unsafe { device.Activate(CLSCTX_ALL, None) }
        .context("Windows does not offer the level of this microphone")
}

pub fn settings(name: Option<&str>) -> Result<MicrophoneSettings> {
    let _com = Com::enter();
    let device = open(name)?;
    let volume = volume(&device)?;
    // SAFETY: plain COM calls.
    let (muted, level) = unsafe {
        (
            volume.GetMute()?.as_bool(),
            volume.GetMasterVolumeLevelScalar()?,
        )
    };
    Ok(MicrophoneSettings {
        name: name_of(&device).unwrap_or_default(),
        allowed: allowed(),
        muted,
        level_percent: (level * 100.0).round().clamp(0.0, 100.0) as u8,
        software_only: property(&device, &PKEY_Device_EnumeratorName)
            .is_some_and(|bus| bus.eq_ignore_ascii_case("ROOT")),
    })
}

pub fn unmute(name: Option<&str>) -> Result<()> {
    let _com = Com::enter();
    let volume = volume(&open(name)?)?;
    // SAFETY: a null event context means no context.
    unsafe { volume.SetMute(false, std::ptr::null()) }
        .context("Windows did not unmute the microphone")?;
    Ok(())
}

pub fn set_level(name: Option<&str>, percent: u8) -> Result<()> {
    let _com = Com::enter();
    let level = f32::from(percent.min(100)) / 100.0;
    let volume = volume(&open(name)?)?;
    // SAFETY: a null event context means no context.
    unsafe { volume.SetMasterVolumeLevelScalar(level, std::ptr::null()) }
        .context("Windows did not change the microphone level")?;
    Ok(())
}

fn not_opened(error: windows::core::Error) -> anyhow::Error {
    if error.code() == E_ACCESSDENIED {
        return UiError::new(
            UiMessage::new("gui.tuning.microphoneDenied"),
            "Windows does not let apps use the microphone. Allow it in Windows Settings under Privacy & security, Microphone",
        )
        .into();
    }
    anyhow::Error::new(error).context("The microphone could not be opened")
}

/// An open microphone.
struct Capture {
    client: IAudioClient2,
    reader: IAudioCaptureClient,
    channels: usize,
    /// Windows and the driver leave the sound as it is: no noise reduction
    /// and no automatic level.
    unfiltered: bool,
}

impl Capture {
    fn start(device: &IMMDevice) -> Result<Self> {
        Self::start_as(device, true).or_else(|_| Self::start_as(device, false))
    }

    fn start_as(device: &IMMDevice, unfiltered: bool) -> Result<Self> {
        // SAFETY: the mix format is read before it is freed, and the format
        // passed to Initialize lives through the call.
        unsafe {
            let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None).map_err(not_opened)?;
            if unfiltered {
                client.SetClientProperties(&AudioClientProperties {
                    cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                    bIsOffload: false.into(),
                    eCategory: AudioCategory_Other,
                    Options: AUDCLNT_STREAMOPTIONS_RAW,
                })?;
            }
            let mix = client.GetMixFormat().map_err(not_opened)?;
            let channels = (*mix).nChannels.clamp(1, 2);
            CoTaskMemFree(Some(mix.cast_const().cast()));
            let block = channels * 4;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_IEEE_FLOAT as u16,
                nChannels: channels,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * u32::from(block),
                nBlockAlign: block,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    BUFFER_100NS,
                    0,
                    &format,
                    None,
                )
                .map_err(not_opened)?;
            let reader: IAudioCaptureClient = client.GetService().map_err(not_opened)?;
            client
                .Start()
                .context("The microphone could not be started")?;
            Ok(Self {
                client,
                reader,
                channels: usize::from(channels),
                unfiltered,
            })
        }
    }

    /// Appends what has arrived since the last call, channels interleaved.
    fn read(&self, into: &mut Vec<f32>) -> Result<()> {
        // SAFETY: the buffer holds `frames` frames of `channels` floats until
        // it is released, and nothing keeps a reference to it past that.
        unsafe {
            while self.reader.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                self.reader
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * self.channels;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    into.resize(into.len() + samples, 0.0);
                } else {
                    into.extend_from_slice(std::slice::from_raw_parts(
                        data.cast_const().cast::<f32>(),
                        samples,
                    ));
                }
                self.reader.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }

    /// Records for so many seconds and returns the louder channel.
    /// One channel of sound, and the moment it began.
    fn record(&self, seconds: f32) -> Result<(Vec<f32>, Instant)> {
        let began = Instant::now() + Duration::from_secs_f32(DISCARD_SECONDS);
        let frames = |seconds: f32| (SAMPLE_RATE as f32 * seconds) as usize * self.channels;
        let (skip, wanted) = (frames(DISCARD_SECONDS), frames(DISCARD_SECONDS + seconds));
        let deadline = Instant::now() + Duration::from_secs_f32(DISCARD_SECONDS + seconds) + GRACE;
        let mut samples = Vec::with_capacity(wanted + frames(0.5));
        while samples.len() < wanted && Instant::now() < deadline {
            std::thread::sleep(POLL);
            self.read(&mut samples)?;
        }
        samples.truncate(wanted);
        let heard = samples.get(skip..).unwrap_or_default();
        Ok((loudest_channel(heard, self.channels), began))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: stopping a started stream.
        let _ = unsafe { self.client.Stop() };
    }
}

/// What was heard, and the moment the recording began.
/// `keep` is handed the recording of a close look.
pub fn measure(
    name: Option<&str>,
    seconds: f32,
    each_moment: bool,
    keep: Option<Keep>,
) -> Result<(Heard, Instant)> {
    let _com = Com::enter();
    let capture = Capture::start(&open(name)?)?;
    let (samples, began) = capture.record(seconds)?;
    let Some(mut heard) = reduce(&samples, SAMPLE_RATE) else {
        bail!("The microphone delivered too little sound to measure");
    };
    if each_moment {
        heard.moments = moments(&samples, SAMPLE_RATE);
    }
    if let Some(keep) = keep {
        heard.close = close_look(&samples, SAMPLE_RATE);
        keep(&samples, SAMPLE_RATE);
    }
    Ok((heard, began))
}

/// Whether the sound of this microphone comes without filtering.
pub fn unfiltered(name: Option<&str>) -> Result<bool> {
    let _com = Com::enter();
    let capture = Capture::start(&open(name)?)?;
    let unfiltered = capture.unfiltered;
    Ok(unfiltered)
}

struct MeterState {
    hearing: Hearing,
    unfiltered: bool,
    asked_at: Instant,
    failed: Option<anyhow::Error>,
}

struct Meter {
    name: Option<String>,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<MeterState>>,
}

static METER: Mutex<Option<Meter>> = Mutex::new(None);

fn follow(name: Option<&str>, stop: &AtomicBool, state: &Mutex<MeterState>) -> Result<()> {
    let _com = Com::enter();
    let capture = Capture::start(&open(name)?)?;
    if let Ok(mut state) = state.lock() {
        state.unfiltered = capture.unfiltered;
    }
    let window = (SAMPLE_RATE as f32 * METER_WINDOW_SECONDS) as usize * capture.channels;
    let mut skip = (SAMPLE_RATE as f32 * DISCARD_SECONDS) as usize * capture.channels;
    let mut samples = Vec::new();
    let mut arrived_at = Instant::now();
    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(POLL);
        let before = samples.len();
        capture.read(&mut samples)?;
        if samples.len() > before {
            arrived_at = Instant::now();
        }
        let forgotten = state
            .lock()
            .map_or(true, |state| state.asked_at.elapsed() > METER_IDLE);
        if forgotten {
            return Ok(());
        }
        if arrived_at.elapsed() > NO_SOUND_AFTER {
            bail!("No sound arrives from it");
        }
        let jolt = skip.min(samples.len());
        samples.drain(..jolt);
        skip -= jolt;
        while samples.len() >= window {
            let block: Vec<f32> = samples.drain(..window).collect();
            let heard = loudest_channel(&block, capture.channels);
            let peak = heard.iter().fold(0.0f32, |peak, at| peak.max(at.abs()));
            let Ok(mut state) = state.lock() else {
                return Ok(());
            };
            state
                .hearing
                .feed(a_weighted_level_db(&heard, SAMPLE_RATE), peak);
        }
    }
    Ok(())
}

/// What the live meter reads now. Starts it when it is not running for this
/// input. `None` until the first reading is in.
pub fn meter(name: Option<&str>) -> Result<Option<MeterView>> {
    let mut running = METER
        .lock()
        .map_err(|_| anyhow::anyhow!("The meter failed"))?;
    if let Some(meter) = running
        .as_ref()
        .filter(|meter| meter.name.as_deref() == name && Arc::strong_count(&meter.state) > 1)
    {
        let mut state = meter
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("The meter failed"))?;
        state.asked_at = Instant::now();
        return Ok(state.hearing.view().map(|hearing| MeterView {
            hearing,
            unfiltered: state.unfiltered,
        }));
    }
    if let Some(ended) = running.take() {
        ended.stop.store(true, Ordering::Release);
        let failed = ended
            .state
            .lock()
            .ok()
            .and_then(|mut state| state.failed.take());
        if let Some(failed) = failed.filter(|_| ended.name.as_deref() == name) {
            return Err(failed);
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(Mutex::new(MeterState {
        hearing: Hearing::default(),
        unfiltered: false,
        asked_at: Instant::now(),
        failed: None,
    }));
    let (thread_stop, thread_state) = (Arc::clone(&stop), Arc::clone(&state));
    let input = name.map(str::to_owned);
    std::thread::Builder::new()
        .name("microphone-meter".into())
        .spawn(move || {
            if let Err(error) = follow(input.as_deref(), &thread_stop, &thread_state) {
                if let Ok(mut state) = thread_state.lock() {
                    state.failed = Some(error);
                }
            }
        })
        .context("The meter could not be started")?;
    *running = Some(Meter {
        name: name.map(str::to_owned),
        stop,
        state,
    });
    Ok(None)
}

pub fn stop_meter() {
    if let Some(meter) = METER.lock().ok().and_then(|mut running| running.take()) {
        meter.stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a microphone: `cargo test -p lianli-gui --lib microphone -- --ignored --nocapture`.
    #[test]
    #[ignore = "opens the real microphones for a second each"]
    fn every_input_opens_and_reads_steadily() {
        for name in names() {
            let settings = settings(Some(&name)).unwrap();
            let heard = measure(Some(&name), 2.0, false, None)
                .map(|(heard, _)| (heard.level_db, heard.spread_db));
            println!(
                "{settings:?} {heard:?} unfiltered={:?}",
                unfiltered(Some(&name))
            );
        }
        let first = names().into_iter().next();
        let mut views = Vec::new();
        for _ in 0..20 {
            views.extend(meter(first.as_deref()).unwrap());
            std::thread::sleep(Duration::from_millis(200));
        }
        stop_meter();
        assert!(!views.is_empty());
        println!("{:?}", views.last());
    }
}
