//! Spoken replies with the voice Windows ships (SAPI): on this PC, no key and
//! no network. Replies queue up and play in the background; `stop` cuts
//! everything off at once (the user talks, takes over or presses Esc twice).

use windows::Win32::Media::Speech::{ISpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK, SpVoice};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::HSTRING;

pub struct Voice(ISpVoice);

impl Voice {
    /// Call `win::init` first (COM).
    pub fn new() -> Result<Voice, String> {
        // SAFETY: COM is initialized by win::init.
        unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) }
            .map(Voice)
            .map_err(|e| format!("no Windows voice: {e}"))
    }

    /// Queue `text` to be read aloud; returns at once.
    pub fn say(&self, text: &str) {
        let flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
        // SAFETY: a call on this thread's voice; a failure only means silence.
        let _ = unsafe { self.0.Speak(&HSTRING::from(text), flags, None) };
    }

    /// Stop speaking and drop what is queued.
    pub fn stop(&self) {
        let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32;
        // SAFETY: as above.
        let _ = unsafe { self.0.Speak(&HSTRING::new(), flags, None) };
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop();
    }
}
