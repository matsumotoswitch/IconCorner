use crate::watcher::MouseButtonHistory;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RAWMOUSE, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_LEFT_BUTTON_UP, RI_MOUSE_RIGHT_BUTTON_DOWN,
    RI_MOUSE_RIGHT_BUTTON_UP,
};

const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;

/// Raw Input (`RIDEV_INPUTSINK`) を用いて低負荷にマウス左／右ボタンの押下・解放履歴を記録する。
///
/// 低レベルフック（`WH_MOUSE_LL`）を使わないためシステム全体のマウス応答を遅延させず、
/// ボタン状態変化が無い移動イベントは即座に無視する。
pub struct MouseButtonTracker {
    is_down: bool,
    last_press_time: Option<Instant>,
    last_press_pos: Option<(i32, i32)>,
    last_release_time: Option<Instant>,
    last_release_pos: Option<(i32, i32)>,
    last_drag_distance: Option<i32>,
}

impl Default for MouseButtonTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl MouseButtonTracker {
    pub fn new() -> Self {
        Self {
            is_down: false,
            last_press_time: None,
            last_press_pos: None,
            last_release_time: None,
            last_release_pos: None,
            last_drag_distance: None,
        }
    }

    /// 指定ウィンドウへマウス Raw Input の受信を登録する。
    pub fn register(hwnd: HWND) -> bool {
        let rid = RAWINPUTDEVICE {
            usUsagePage: HID_USAGE_PAGE_GENERIC,
            usUsage: HID_USAGE_GENERIC_MOUSE,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        unsafe {
            RegisterRawInputDevices(&[rid], std::mem::size_of::<RAWINPUTDEVICE>() as u32).is_ok()
        }
    }

    /// `WM_INPUT` メッセージを処理し、左右ボタンの押下・解放のみを記録する。
    pub fn handle_wm_input(&mut self, lparam: LPARAM) {
        let hraw = HRAWINPUT(lparam.0 as *mut _);
        let mut raw = RAWINPUT::default();
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;

        let copied = unsafe {
            GetRawInputData(
                hraw,
                RID_INPUT,
                Some(&mut raw as *mut _ as *mut _),
                &mut size,
                header_size,
            )
        };
        let min_mouse_bytes = header_size as usize + std::mem::size_of::<RAWMOUSE>();
        if copied == u32::MAX
            || (copied as usize) < min_mouse_bytes
            || raw.header.dwType != RIM_TYPEMOUSE.0
        {
            return;
        }

        let flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags } as u32;
        if flags == 0 {
            return;
        }

        let down = (flags & (RI_MOUSE_LEFT_BUTTON_DOWN | RI_MOUSE_RIGHT_BUTTON_DOWN)) != 0;
        let up = (flags & (RI_MOUSE_LEFT_BUTTON_UP | RI_MOUSE_RIGHT_BUTTON_UP)) != 0;
        if !down && !up {
            return;
        }

        let pos = current_cursor_pos();
        let now = Instant::now();

        if down {
            self.is_down = true;
            self.last_press_time = Some(now);
            self.last_press_pos = Some(pos);
        }
        if up {
            self.is_down = false;
            self.last_release_time = Some(now);
            self.last_release_pos = Some(pos);
            self.last_drag_distance = self.last_press_pos.map(|(px, py)| {
                let dx = (pos.0 - px) as f64;
                let dy = (pos.1 - py) as f64;
                (dx * dx + dy * dy).sqrt().round() as i32
            });
        }
    }

    /// 現在のマウスボタン履歴のスナップショットを返す。
    pub fn snapshot(&self) -> MouseButtonHistory {
        let now = Instant::now();
        let async_down = unsafe {
            (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0
        };
        MouseButtonHistory {
            is_down: self.is_down || async_down,
            ms_since_press: self
                .last_press_time
                .map(|t| now.saturating_duration_since(t).as_millis() as u64),
            ms_since_release: self
                .last_release_time
                .map(|t| now.saturating_duration_since(t).as_millis() as u64),
            drag_distance_px: self.last_drag_distance,
            release_cursor: self.last_release_pos,
        }
    }
}

pub fn current_cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}
