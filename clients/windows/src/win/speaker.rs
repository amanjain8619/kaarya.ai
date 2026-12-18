//! Live mode's audio output: the live model's voice (PCM16, 24 kHz, mono) on
//! the default playback device through WASAPI shared mode, with
//! AUTOCONVERTPCM so Windows resamples. Audio arrives in bursts, faster than
//! it plays, so it waits in a queue here and `tick` tops the device's half
//! second buffer up; `flush` drops the queue and what the device still holds.

use std::collections::VecDeque;

use kaarya_client_core::live::AudioOut;
use kaarya_client_core::voice::RATE;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole,
    eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

/// Half a second of device buffer (100 ns units).
const BUFFER_HNS: i64 = 5_000_000;
/// Never queue more than this (two minutes): a runaway stream is dropped.
const MAX_QUEUE: usize = RATE as usize * 2 * 120;

pub struct WasapiOut {
    client: IAudioClient,
    render: IAudioRenderClient,
    /// Frames the device buffer holds.
    capacity: u32,
    queue: VecDeque<u8>,
    running: bool,
}

impl WasapiOut {
    /// Open the default speakers. COM is initialized by `win::init`.
    pub fn new() -> Result<WasapiOut, String> {
        let err = |what: &'static str| move |e: windows::core::Error| format!("speakers: {what}: {e}");
        // SAFETY: plain COM calls on interfaces this function owns; the format
        // struct outlives Initialize, which copies it.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err("device list"))?;
            let device = devices
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(err("no default playback device"))?;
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
                .map_err(err("open as 24 kHz mono"))?;
            let capacity = client.GetBufferSize().map_err(err("buffer size"))?;
            let render: IAudioRenderClient = client.GetService().map_err(err("render service"))?;
            Ok(WasapiOut {
                client,
                render,
                capacity,
                queue: VecDeque::new(),
                running: false,
            })
        }
    }

    /// Frames the device has not played yet.
    fn pending(&self) -> u32 {
        // SAFETY: a query on this object's own client.
        unsafe { self.client.GetCurrentPadding() }.unwrap_or(0)
    }
}

impl AudioOut for WasapiOut {
    fn play(&mut self, pcm: &[u8]) {
        if self.queue.len() + pcm.len() <= MAX_QUEUE {
            self.queue.extend(&pcm[..pcm.len() & !1]);
        }
        self.tick();
    }

    fn tick(&mut self) {
        let free = self.capacity.saturating_sub(self.pending());
        let frames = free.min((self.queue.len() / 2) as u32);
        if frames == 0 {
            return;
        }
        // SAFETY: GetBuffer hands out `frames` frames (2 bytes each, mono
        // PCM16) that are filled completely before ReleaseBuffer.
        unsafe {
            let Ok(buffer) = self.render.GetBuffer(frames) else {
                return;
            };
            let dst = std::slice::from_raw_parts_mut(buffer, frames as usize * 2);
            for (d, s) in dst.iter_mut().zip(self.queue.drain(..frames as usize * 2)) {
                *d = s;
            }
            let _ = self.render.ReleaseBuffer(frames, 0);
            if !self.running {
                self.running = self.client.Start().is_ok();
            }
        }
    }

    fn busy(&mut self) -> bool {
        !self.queue.is_empty() || self.pending() > 0
    }

    fn flush(&mut self) {
        self.queue.clear();
        if self.running {
            // SAFETY: stop and empty this object's own stream; it starts again on the next audio.
            unsafe {
                let _ = self.client.Stop();
                let _ = self.client.Reset();
            }
            self.running = false;
        }
    }
}
