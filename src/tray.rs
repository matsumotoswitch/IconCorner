use crate::align::{self, AlignTrigger};
use crate::autostart;
use crate::fs_watch::{DesktopFolderWatcher, FsWatchEvent};
use crate::monitor;
use crate::mouse_track::{current_cursor_pos, MouseButtonTracker};
use crate::settings::{load_settings, StoragePaths};
use crate::ui::{
    enter_modal_guard, open_settings_window, show_warning_message,
    show_warning_message_standalone, SharedAppState, WM_APP_DEFERRED_EXIT, WM_APP_SYNC_WATCHER,
};
use crate::watcher::{NewIconWatcher, WatcherNotification};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, EndDialog, FindWindowW, GetClassNameW,
    GetCursorPos, GetLastActivePopup, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindow, KillTimer, LoadImageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetMenuDefaultItem, SetTimer,
    SetWindowLongPtrW, TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HICON, HMENU, IMAGE_ICON,
    LR_SHARED, MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, SM_CYSMICON, SPI_SETWORKAREA,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_INPUT, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW,
};

pub const SINGLE_INSTANCE_MUTEX: &str = "Local\\IconCorner_SingleInstance_Mutex";
const TRAY_HOST_CLASS: &str = "IconCornerTrayHostWindow";

const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_SHOW_SETTINGS: u32 = WM_APP + 2;
const WM_APP_STARTUP_ALIGN: u32 = WM_APP + 3;
const WM_APP_FS_EVENT: u32 = WM_APP + 4;

const TIMER_DISPLAY_DEBOUNCE: usize = 3001;
const DISPLAY_DEBOUNCE_MS: u32 = 1500;

const TIMER_WATCH_POLL: usize = 3002;
/// アイドル時の監視ポーリング間隔（ms）
pub const WATCH_IDLE_INTERVAL_MS: u32 = 2000;
/// フォルダー変化直後・保留中のアクティブ監視間隔（ms）
pub const WATCH_ACTIVE_INTERVAL_MS: u32 = 300;
/// フォルダー変化後にアクティブ監視を継続する最大時間（ms）
pub const WATCH_ACTIVE_WINDOW_MS: u64 = 5000;

const IDM_ALIGN_NOW: usize = 2001;
const IDM_UNDO: usize = 2002;
const IDM_TOGGLE_PAUSE: usize = 2003;
const IDM_SETTINGS: usize = 2004;
const IDM_EXIT: usize = 2005;

type MonitorSignature = Vec<(String, i32, i32, i32, i32, i32, i32, i32, i32)>;

struct TrayHostState {
    shared: Rc<RefCell<SharedAppState>>,
    tray_icon: HICON,
    msg_taskbar_created: u32,
    last_monitor_signature: MonitorSignature,
    display_confirm_in_progress: bool,
    watcher: NewIconWatcher,
    mouse_tracker: MouseButtonTracker,
    fs_watcher: Option<DesktopFolderWatcher>,
    active_until: Option<Instant>,
    current_watch_interval_ms: u32,
    watching_started: bool,
}

unsafe fn clone_tray_state(hwnd: HWND) -> Option<Rc<RefCell<TrayHostState>>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<TrayHostState>;
    if ptr.is_null() {
        return None;
    }
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

impl TrayHostState {
    fn ensure_watch_timer(&mut self, hwnd: HWND, interval_ms: u32) {
        if self.current_watch_interval_ms != interval_ms {
            self.current_watch_interval_ms = interval_ms;
            unsafe {
                SetTimer(hwnd, TIMER_WATCH_POLL, interval_ms, None);
            }
        }
    }

    fn start_watching(&mut self, hwnd: HWND) {
        let _ = self.watcher.sync_baseline_now();
        self.watching_started = true;
        self.ensure_watch_timer(hwnd, WATCH_IDLE_INTERVAL_MS);
    }

    fn enter_active_watch(&mut self, hwnd: HWND) {
        self.active_until = Some(Instant::now() + Duration::from_millis(WATCH_ACTIVE_WINDOW_MS));
        if self.watching_started {
            self.ensure_watch_timer(hwnd, WATCH_ACTIVE_INTERVAL_MS);
        }
    }

    fn handle_watch_tick(&mut self, hwnd: HWND) {
        if !self.watching_started {
            return;
        }
        let now = Instant::now();
        let in_active_window = self.active_until.is_some_and(|until| now < until);
        let force_full = in_active_window || self.watcher.has_pending();

        let (settings_clone, paused, pending_exit) = {
            let sh = self.shared.borrow();
            (sh.settings.clone(), sh.paused, sh.pending_exit)
        };

        if paused || pending_exit {
            self.active_until = None;
            self.ensure_watch_timer(hwnd, WATCH_IDLE_INTERVAL_MS);
            return;
        }

        let cursor = current_cursor_pos();
        let mouse_hist = self.mouse_tracker.snapshot();
        let outcome = self
            .watcher
            .tick(&settings_clone, paused, force_full, cursor, mouse_hist);

        if outcome.auto_paused_by_windows {
            self.shared.borrow_mut().paused = true;
            unsafe {
                update_tray_tooltip(hwnd, true);
            }
        }

        for notif in outcome.notifications {
            match notif {
                WatcherNotification::NoFreeSlot { overflow_count } => {
                    let msg = if overflow_count <= 1 {
                        "画面に空き場所が無いため、新しいアイコンをその場に残しました。"
                            .to_string()
                    } else {
                        format!(
                            "画面に空き場所が無いため、{} 個の新しいアイコンをその場に残しました。",
                            overflow_count
                        )
                    };
                    unsafe {
                        show_tray_balloon(hwnd, "IconCorner", &msg);
                    }
                }
                WatcherNotification::AutoArrangePaused => unsafe {
                    show_tray_balloon(
                        hwnd,
                        "IconCorner を一時停止しました",
                        "Windows の「アイコンの自動整列」がオンになっているため、一時停止しました。",
                    );
                },
            }
        }

        if outcome.has_pending || in_active_window {
            self.ensure_watch_timer(hwnd, WATCH_ACTIVE_INTERVAL_MS);
        } else {
            self.active_until = None;
            self.ensure_watch_timer(hwnd, WATCH_IDLE_INTERVAL_MS);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn copy_wide_into(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let max_chars = dst.len().saturating_sub(1);
    for (slot, ch) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = ch;
    }
}

fn current_monitor_signature() -> MonitorSignature {
    monitor::enumerate_monitors()
        .into_iter()
        .map(|m| {
            (
                m.id,
                m.bounds.left,
                m.bounds.top,
                m.bounds.right,
                m.bounds.bottom,
                m.work_area.left,
                m.work_area.top,
                m.work_area.right,
                m.work_area.bottom,
            )
        })
        .collect()
}

fn normalize_exe_path(path: &str) -> String {
    let trimmed = path.trim();
    trimmed
        .strip_prefix(r"\\?\")
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// 指定 PID の実行ファイルパスを取得し、現在のプロセス自身と同じ exe か検証する。
fn is_process_same_exe(pid: u32, self_exe: &Path) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return false;
        }
        let target_path = String::from_utf16_lossy(&buf[..len as usize]);
        normalize_exe_path(&target_path) == normalize_exe_path(&self_exe.to_string_lossy())
    }
}

/// 二重起動防止用のミューテックス。ドロップ時に解放される。
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() && !self.handle.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// 二重起動を確認する。
///
/// - `Ok(Some(guard))`: 正常に新規インスタンスとして起動可能。
/// - `Ok(None)`: 既に起動中（既存ウィンドウが自 exe であることを確認できた場合のみ前面表示を依頼）。
/// - `Err(msg)`: ミューテックス作成自体に失敗（利用者に理由を通知するため）。
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>, String> {
    unsafe {
        let name = wide(SINGLE_INSTANCE_MUTEX);
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))
            .map_err(|e| format!("二重起動の防止処理（ミューテックス作成）に失敗しました: {}", e))?;

        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            if let Ok(self_exe) = std::env::current_exe() {
                let cls = wide(TRAY_HOST_CLASS);
                if let Ok(existing) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
                    if !existing.0.is_null() {
                        let mut pid = 0u32;
                        let _ = GetWindowThreadProcessId(existing, Some(&mut pid));
                        // 既存ウィンドウの所有プロセスが自 exe であることを確認してから送信する
                        if is_process_same_exe(pid, &self_exe) {
                            let _ = AllowSetForegroundWindow(pid);
                            let _ =
                                PostMessageW(existing, WM_APP_SHOW_SETTINGS, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            }
            return Ok(None);
        }
        Ok(Some(SingleInstanceGuard { handle }))
    }
}

unsafe fn set_tray_tip(nid: &mut NOTIFYICONDATAW, paused: bool) {
    let tip = if paused {
        "IconCorner（一時停止中）"
    } else {
        "IconCorner"
    };
    copy_wide_into(&mut nid.szTip, tip);
}

unsafe fn add_tray_icon(hwnd: HWND, hicon: HICON, paused: bool) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = hicon;
    set_tray_tip(&mut nid, paused);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn update_tray_tooltip(hwnd: HWND, paused: bool) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;
    set_tray_tip(&mut nid, paused);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn show_tray_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    copy_wide_into(&mut nid.szInfoTitle, title);
    copy_wide_into(&mut nid.szInfo, body);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_tray_menu(hwnd: HWND, shared: &Rc<RefCell<SharedAppState>>, paused: bool) {
    let _modal = enter_modal_guard(shared);
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let lbl_align = wide("今すぐ整列");
    let lbl_undo = wide("直前の配置に戻す");
    let lbl_pause = wide(if paused { "再開" } else { "一時停止" });
    let lbl_settings = wide("設定...");
    let lbl_exit = wide("終了");

    let _ = AppendMenuW(menu, MF_STRING, IDM_ALIGN_NOW, PCWSTR(lbl_align.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_UNDO, PCWSTR(lbl_undo.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_TOGGLE_PAUSE, PCWSTR(lbl_pause.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_SETTINGS, PCWSTR(lbl_settings.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, PCWSTR(lbl_exit.as_ptr()));

    let _ = SetMenuDefaultItem(menu, IDM_SETTINGS as u32, 0);

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

/// モーダル表示中に終了要求が来た場合、即時破棄せず遅延終了を予約し、
/// 開いている確認ダイアログ等へ閉じるメッセージを投げてモーダルを安全に終了させる。
unsafe fn request_safe_exit(tray_hwnd: HWND, shared: &Rc<RefCell<SharedAppState>>) {
    let (in_modal, settings_hwnd) = {
        let mut sh = shared.borrow_mut();
        sh.pending_exit = true;
        (sh.modal_depth > 0, sh.settings_hwnd)
    };

    if in_modal {
        for owner in [settings_hwnd, Some(tray_hwnd)].into_iter().flatten() {
            let popup = GetLastActivePopup(owner);
            if !popup.0.is_null() && popup != owner && IsWindow(popup).as_bool() {
                let mut cls_buf = [0u16; 32];
                let len = GetClassNameW(popup, &mut cls_buf) as usize;
                let cls = String::from_utf16_lossy(&cls_buf[..len]);
                if cls == "#32770" {
                    // MB_YESNO 等の MessageBoxW は WM_CLOSE を無視するため EndDialog で安全に閉じる
                    let _ = EndDialog(popup, 0);
                } else {
                    let _ = PostMessageW(popup, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        return;
    }

    if let Some(shwnd) = settings_hwnd {
        let _ = DestroyWindow(shwnd);
    }
    let _ = DestroyWindow(tray_hwnd);
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        let _ = KillTimer(hwnd, TIMER_DISPLAY_DEBOUNCE);
        let _ = KillTimer(hwnd, TIMER_WATCH_POLL);
        remove_tray_icon(hwnd);
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<TrayHostState>;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Rc::from_raw(ptr));
        }
        PostQuitMessage(0);
        return LRESULT(0);
    }

    let Some(state_rc) = clone_tray_state(hwnd) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };

    // TaskbarCreated（動的メッセージ）チェック
    let is_taskbar_created = {
        let st = state_rc.borrow();
        st.msg_taskbar_created != 0 && msg == st.msg_taskbar_created
    };
    if is_taskbar_created {
        let mut st = state_rc.borrow_mut();
        let paused = st.shared.borrow().paused;
        add_tray_icon(hwnd, st.tray_icon, paused);
        st.watcher.notify_explorer_restarted();
        st.enter_active_watch(hwnd);
        return LRESULT(0);
    }

    let shared = Rc::clone(&state_rc.borrow().shared);

    match msg {
        WM_INPUT => {
            if let Ok(mut st) = state_rc.try_borrow_mut() {
                st.mouse_tracker.handle_wm_input(lparam);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            match event {
                WM_LBUTTONDBLCLK => {
                    open_settings_window(Rc::clone(&shared));
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    let paused = shared.borrow().paused;
                    show_tray_menu(hwnd, &shared, paused);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_SHOW_SETTINGS => {
            open_settings_window(Rc::clone(&shared));
            LRESULT(0)
        }
        WM_APP_STARTUP_ALIGN => {
            if !shared.borrow().paused && !shared.borrow().pending_exit {
                if let Err(e) = align::execute_full_align(hwnd, &shared, AlignTrigger::Startup) {
                    show_warning_message(hwnd, &shared, "整列できませんでした", &e);
                }
                let paused = shared.borrow().paused;
                update_tray_tooltip(hwnd, paused);
            }
            if !shared.borrow().pending_exit {
                if let Ok(mut st) = state_rc.try_borrow_mut() {
                    st.start_watching(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_FS_EVENT => {
            if let Ok(mut st) = state_rc.try_borrow_mut() {
                let events = st
                    .fs_watcher
                    .as_ref()
                    .map(|w| w.drain_events())
                    .unwrap_or_default();
                for ev in events {
                    match ev {
                        FsWatchEvent::RenamedNew(path) => {
                            st.watcher.record_fs_rename(&path);
                        }
                        FsWatchEvent::Added(path) => {
                            st.watcher.record_fs_added(&path);
                        }
                        FsWatchEvent::Removed(_) => {}
                    }
                }
                if !shared.borrow().paused && !shared.borrow().pending_exit {
                    st.enter_active_watch(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_SYNC_WATCHER => {
            let paused = shared.borrow().paused;
            update_tray_tooltip(hwnd, paused);
            if let Ok(mut st) = state_rc.try_borrow_mut() {
                let _ = st.watcher.sync_baseline_now();
            }
            LRESULT(0)
        }
        WM_APP_DEFERRED_EXIT => {
            request_safe_exit(hwnd, &shared);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            if !shared.borrow().paused && !shared.borrow().pending_exit {
                SetTimer(hwnd, TIMER_DISPLAY_DEBOUNCE, DISPLAY_DEBOUNCE_MS, None);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if wparam.0 == SPI_SETWORKAREA.0 as usize
                && !shared.borrow().paused
                && !shared.borrow().pending_exit
            {
                SetTimer(hwnd, TIMER_DISPLAY_DEBOUNCE, DISPLAY_DEBOUNCE_MS, None);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DISPLAY_DEBOUNCE {
                let _ = KillTimer(hwnd, TIMER_DISPLAY_DEBOUNCE);
                let should_confirm = {
                    let Ok(mut st) = state_rc.try_borrow_mut() else {
                        return LRESULT(0);
                    };
                    let sig = current_monitor_signature();
                    let changed = sig != st.last_monitor_signature;
                    st.last_monitor_signature = sig;

                    let paused = shared.borrow().paused;
                    let pending_exit = shared.borrow().pending_exit;
                    if changed && !paused && !pending_exit && !st.display_confirm_in_progress {
                        st.display_confirm_in_progress = true;
                        true
                    } else {
                        false
                    }
                };

                if should_confirm {
                    let agreed = align::ask_yes_no(
                        hwnd,
                        &shared,
                        "画面の構成が変わりました",
                        "画面の解像度やモニターの構成が変わりました。\n\
                         新しい画面に合わせてデスクトップのアイコンを整列しますか？",
                    );
                    if agreed && !shared.borrow().pending_exit {
                        if let Err(e) =
                            align::execute_full_align(hwnd, &shared, AlignTrigger::DisplayChanged)
                        {
                            show_warning_message(hwnd, &shared, "整列できませんでした", &e);
                        }
                        let now_paused = shared.borrow().paused;
                        update_tray_tooltip(hwnd, now_paused);
                        if let Ok(mut st) = state_rc.try_borrow_mut() {
                            let _ = st.watcher.sync_baseline_now();
                        }
                    }
                    if let Ok(mut st) = state_rc.try_borrow_mut() {
                        st.display_confirm_in_progress = false;
                    }
                }
                return LRESULT(0);
            } else if wparam.0 == TIMER_WATCH_POLL {
                // モーダル表示中は監視ティックをスキップし再入を防ぐ
                if shared.borrow().modal_depth == 0 {
                    if let Ok(mut st) = state_rc.try_borrow_mut() {
                        st.handle_watch_tick(hwnd);
                    }
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                IDM_ALIGN_NOW => {
                    if let Err(e) = align::execute_full_align(hwnd, &shared, AlignTrigger::Manual) {
                        show_warning_message(hwnd, &shared, "整列できませんでした", &e);
                    }
                    let paused = shared.borrow().paused;
                    update_tray_tooltip(hwnd, paused);
                    if let Ok(mut st) = state_rc.try_borrow_mut() {
                        let _ = st.watcher.sync_baseline_now();
                    }
                }
                IDM_UNDO => {
                    if let Err(e) = align::execute_restore_last_layout(hwnd, &shared) {
                        show_warning_message(hwnd, &shared, "直前の配置に戻せませんでした", &e);
                    }
                    let paused = shared.borrow().paused;
                    update_tray_tooltip(hwnd, paused);
                    if let Ok(mut st) = state_rc.try_borrow_mut() {
                        let _ = st.watcher.sync_baseline_now();
                    }
                }
                IDM_TOGGLE_PAUSE => {
                    let now_paused = {
                        let mut sh = shared.borrow_mut();
                        sh.paused = !sh.paused;
                        sh.paused
                    };
                    update_tray_tooltip(hwnd, now_paused);
                    if !now_paused {
                        if let Ok(mut st) = state_rc.try_borrow_mut() {
                            st.watcher.reset_after_resume();
                            let _ = st.watcher.sync_baseline_now();
                        }
                    }
                }
                IDM_SETTINGS => {
                    open_settings_window(Rc::clone(&shared));
                }
                IDM_EXIT => {
                    request_safe_exit(hwnd, &shared);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            request_safe_exit(hwnd, &shared);
            LRESULT(0)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                let settings_hwnd = shared.borrow().settings_hwnd;
                if let Some(shwnd) = settings_hwnd {
                    let _ = DestroyWindow(shwnd);
                }
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_tray_app(force_open_settings: bool, suppress_startup_align: bool) -> Result<(), String> {
    let _guard = match acquire_single_instance() {
        Ok(Some(g)) => g,
        Ok(None) => return Ok(()),
        Err(err) => {
            show_warning_message_standalone(
                HWND::default(),
                "IconCorner を起動できませんでした",
                &format!("起動時の初期化に失敗しました。\n\n{}", err),
            );
            return Err(err);
        }
    };

    let paths = StoragePaths::default_paths();
    let mut loaded = load_settings(&paths);
    let autostart_status = autostart::sync_autostart_path_on_startup();
    loaded.settings.auto_start = autostart_status.is_effectively_enabled();
    let open_initially = force_open_settings || loaded.is_first_run;
    let should_startup_align = !loaded.is_first_run && !suppress_startup_align;

    let shared = Rc::new(RefCell::new(SharedAppState {
        settings: loaded.settings,
        paths,
        paused: false,
        settings_hwnd: None,
        tray_hwnd: None,
        modal_depth: 0,
        pending_exit: false,
        pending_close_settings: false,
    }));

    unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map_err(|e| format!("モジュールハンドルの取得に失敗しました: {}", e))?
            .into();

        let cls_name = wide(TRAY_HOST_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(wide("IconCorner").as_ptr()),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            hinstance,
            None,
        )
        .map_err(|e| format!("トレイ用ウィンドウの作成に失敗しました: {}", e))?;

        shared.borrow_mut().tray_hwnd = Some(hwnd);

        let tray_icon = LoadImageW(
            hinstance,
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let tb_msg_name = wide("TaskbarCreated");
        let msg_taskbar_created = RegisterWindowMessageW(PCWSTR(tb_msg_name.as_ptr()));

        let _ = MouseButtonTracker::register(hwnd);
        let fs_watcher = DesktopFolderWatcher::start(Some(hwnd), WM_APP_FS_EVENT).ok();

        let state_rc = Rc::new(RefCell::new(TrayHostState {
            shared: Rc::clone(&shared),
            tray_icon,
            msg_taskbar_created,
            last_monitor_signature: current_monitor_signature(),
            display_confirm_in_progress: false,
            watcher: NewIconWatcher::new(),
            mouse_tracker: MouseButtonTracker::new(),
            fs_watcher,
            active_until: None,
            current_watch_interval_ms: 0,
            watching_started: false,
        }));
        let state_raw = Rc::into_raw(Rc::clone(&state_rc));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_raw as isize);

        add_tray_icon(hwnd, tray_icon, false);

        if open_initially {
            open_settings_window(Rc::clone(&shared));
        }

        if should_startup_align {
            let _ = PostMessageW(hwnd, WM_APP_STARTUP_ALIGN, WPARAM(0), LPARAM(0));
        } else {
            state_rc.borrow_mut().start_watching(hwnd);
        }

        // `GetMessageW` のエラー戻り値 (-1) を真として扱わない（0 または -1 でループ終了）
        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if ret <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}
