#![windows_subsystem = "windows"]

use iconcorner::tray;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let force_open_settings = std::env::args().any(|a| a == "--open-settings");
    let suppress_startup_align = std::env::args().any(|a| a == "--no-startup-align");
    let _ = tray::run_tray_app(force_open_settings, suppress_startup_align);

    unsafe {
        CoUninitialize();
    }
}
