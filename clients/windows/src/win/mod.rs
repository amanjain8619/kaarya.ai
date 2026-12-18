//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod ax;
pub mod capture;
pub mod input;
pub mod jpeg;
pub mod mic;
pub mod monitor;
pub mod overlay;
pub mod probe;
pub mod speaker;
pub mod speech;

use kaarya_client_core::backend::Backends;
use kaarya_client_core::privacy::TargetBinding;
use std::sync::OnceLock;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use crate::winlist;

/// Once per process, on the thread that runs the session: per-monitor DPI
/// awareness (every coordinate is a physical pixel) and a COM apartment.
pub fn init() -> Result<(), String> {
    // Keep the process-wide multithreaded apartment alive for the life of the
    // process. Otherwise it can be torn down when the first thread that joined
    // it exits, while the windows crate still caches WinRT activation factories
    // made in it, and the next thread to call init() calls through a dangling
    // factory (STATUS_ACCESS_VIOLATION; first seen on real Windows in
    // e2e_windows, whose tests run on separate threads).
    static MTA: OnceLock<Result<(), String>> = OnceLock::new();
    MTA.get_or_init(|| {
        // SAFETY: no preconditions; the usage cookie is deliberately never released.
        unsafe { CoIncrementMTAUsage() }
            .map(|_| ())
            .map_err(|e| format!("COM MTA: {e}"))
    })
    .clone()?;
    // SAFETY: process-wide settings, called before any window or COM object.
    unsafe {
        // Fails when already set (by a manifest): fine either way.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            return Err(format!("COM: {}", windows::core::Error::from(hr)));
        }
    }
    Ok(())
}

/// The app instance for `--private NAME`: the process of the topmost visible
/// window whose executable is NAME.exe.
/// Voice mode's sounds: a short high beep before the microphone starts
/// (it waits for the beep, so the beep is not recorded), a lower one,
/// played in the background, once it has stopped, and a double beep when
/// the brain asks before an action and a tap of the talk keys allows it.
pub fn cue(cue: kaarya_client_core::voice::Cue) {
    use windows::Win32::System::Diagnostics::Debug::Beep;
    match cue {
        kaarya_client_core::voice::Cue::Listening => {
            // SAFETY: plain call; a failed beep only means no sound.
            let _ = unsafe { Beep(880, 70) };
        }
        kaarya_client_core::voice::Cue::Sent => {
            std::thread::spawn(|| {
                // SAFETY: as above.
                let _ = unsafe { Beep(523, 90) };
            });
        }
        kaarya_client_core::voice::Cue::Confirm => {
            // Two quick high beeps: "tap to allow". Played before the wait,
            // so the tap window starts after the sound.
            for _ in 0..2 {
                // SAFETY: as above.
                let _ = unsafe { Beep(1175, 60) };
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        }
    }
}

/// The pointer in global screen pixels (this process is per-monitor DPI
/// aware), for push to talk's `input.audio.end`.
pub fn pointer() -> Option<(f64, f64)> {
    let mut p = windows::Win32::Foundation::POINT::default();
    // SAFETY: a plain query into a local.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) }
        .ok()
        .map(|_| (p.x as f64, p.y as f64))
}

pub fn find_target(name: &str) -> Result<TargetBinding, String> {
    winlist::find_target(&probe::windows(), name, &probe::image_path)
}

/// Capture, UI Automation, input and the process probe. `target` is the
/// bound instance in Private mode; None for full screen.
pub fn backends(target: Option<TargetBinding>) -> Result<Backends, String> {
    Ok(Backends {
        capture: Box::new(capture::WinCapture::new(target)?),
        ax: Box::new(ax::WinAx::new()?),
        input: Box::new(input::WinInput::default()),
        probe: Box::new(probe::WinProbe),
    })
}
