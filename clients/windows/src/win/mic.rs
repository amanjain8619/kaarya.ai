//! The microphone for push to talk: WASAPI shared-mode capture on the default
//! input device, asking Windows to convert to what the brain takes (PCM16,
//! 24 kHz, mono) with AUTOCONVERTPCM, so nothing is resampled here. Opened
//! once, started on each press and stopped on release; audio from before a
//! press is dropped (Reset), so only what is said while the keys are held
//! is sent.

use kaarya_client_core::voice::{Mic, RATE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

/// One second of buffer (100 ns units): the loop reads every ~20 ms.
const BUFFER_HNS: i64 = 10_000_000;

pub struct WasapiMic {
    open: Option<(IAudioClient, IAudioCaptureClient)>,
    running: bool,
}

impl WasapiMic {
    pub fn new() -> WasapiMic {
        WasapiMic {
            open: None,
            running: false,
        }
    }

    /// Open the default microphone, once. COM is initialized by `win::init`.
    fn open(&mut self) -> Result<(), String> {
        if self.open.is_some() {
            return Ok(());
        }
        let err = |what: &'static str| move |e: windows::core::Error| format!("microphone: {what}: {e}");
        // SAFETY: plain COM calls on interfaces this function owns; the format
        // struct outlives Initialize, which copies it.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err("device list"))?;
            let device = devices.GetDefaultAudioEndpoint(eCapture, eConsole).map_err(|e| {
                format!(
                    "microphone: no default recording device ({e}). Plug one in, or allow desktop apps \
                     to use the microphone in Windows Settings, Privacy & security, Microphone."
                )
            })?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(err("activate"))?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    BUFFER_HNS,
                    0,
                    &format,
                    None,
                )
                .map_err(|e| {
                    format!(
                        "microphone: cannot open it as 24 kHz mono ({e}). If Windows blocks the \
                         microphone, allow desktop apps in Settings, Privacy & security, Microphone."
                    )
                })?;
            let capture: IAudioCaptureClient = client.GetService().map_err(err("capture service"))?;
            self.open = Some((client, capture));
        }
        Ok(())
    }
}

impl Default for WasapiMic {
    fn default() -> Self {
        Self::new()
    }
}

impl Mic for WasapiMic {
    /// Open the device when voice mode starts (nothing is recorded until a
    /// press starts the stream), so the first press keeps its first words.
    fn prepare(&mut self) -> Result<(), String> {
        self.open()
    }

    fn start(&mut self) -> Result<(), String> {
        self.open()?;
        let Some((client, _)) = &self.open else {
            return Err("microphone: not open".into());
        };
        // SAFETY: the stream is stopped here; Reset drops what it holds.
        unsafe {
            if self.running {
                let _ = client.Stop();
            }
            let _ = client.Reset();
            client.Start().map_err(|e| format!("microphone: start: {e}"))?;
        }
        self.running = true;
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>, String> {
        let Some((_, capture)) = &self.open else {
            return Ok(Vec::new());
        };
        if !self.running {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        // SAFETY: each GetBuffer is paired with ReleaseBuffer; the data
        // pointer is read only for `frames` 2-byte frames before that.
        unsafe {
            loop {
                let packet = capture
                    .GetNextPacketSize()
                    .map_err(|e| format!("microphone: read: {e}"))?;
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|e| format!("microphone: read: {e}"))?;
                let bytes = frames as usize * 2;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    out.resize(out.len() + bytes, 0);
                } else {
                    out.extend_from_slice(std::slice::from_raw_parts(data, bytes));
                }
                capture
                    .ReleaseBuffer(frames)
                    .map_err(|e| format!("microphone: read: {e}"))?;
            }
        }
        Ok(out)
    }

    fn stop(&mut self) {
        if let Some((client, _)) = &self.open
            && self.running
        {
            // SAFETY: stopping a started stream; a failure leaves nothing to undo.
            unsafe {
                let _ = client.Stop();
            }
        }
        self.running = false;
    }
}

impl Drop for WasapiMic {
    fn drop(&mut self) {
        self.stop();
    }
}
