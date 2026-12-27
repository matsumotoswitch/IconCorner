use crate::align::{self, AlignTrigger};
use crate::autostart;
use crate::desktop::{self, DesktopIcon};
use crate::layout::{enumerate_cells, Corner, Direction, GridSize};
use crate::monitor::{self, MonitorInfo};
use crate::settings::{
    save_settings, AppSettings, DragBehavior, MonitorAlignSettings, StorageLocation, StoragePaths,
};
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, FrameRect,
    InvalidateRect, LineTo, MoveToEx, Polygon, RoundRect, SelectObject, SetBkMode, SetTextColor,
    UpdateWindow, ValidateRect, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_NORMAL, HBRUSH,
    HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, DRAWITEMSTRUCT, ICC_LISTVIEW_CLASSES, ICC_STANDARD_CLASSES,
    ICC_TAB_CLASSES, INITCOMMONCONTROLSEX, LIST_VIEW_ITEM_STATE_FLAGS, LVCOLUMNW, LVCF_WIDTH,
    LVIF_TEXT, LVITEMW, LVM_DELETEALLITEMS, LVM_INSERTCOLUMNW, LVM_INSERTITEMW,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMSTATE, LVN_ITEMCHANGED, LVS_EX_CHECKBOXES,
    LVS_EX_FULLROWSELECT, LVS_NOCOLUMNHEADER, LVS_REPORT, LVS_SHOWSELALWAYS, LVIS_STATEIMAGEMASK,
    NMLISTVIEW, NMHDR, TCIF_TEXT, TCITEMW, TCM_GETCURSEL, TCM_INSERTITEMW, TCM_SETCURSEL,
    TCN_SELCHANGE, WC_LISTVIEWW, WC_TABCONTROLW,
};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetSystemMetrics,
    GetWindowLongPtrW, LoadCursorW, LoadImageW, MessageBoxW, PostMessageW, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, BM_GETCHECK,
    BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_AUTORADIOBUTTON, BS_GROUPBOX, BS_OWNERDRAW,
    BS_PUSHBUTTON, CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, HICON, HMENU, HWND_BOTTOM, IDC_ARROW,
    IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, SM_CXICON,
    SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SW_RESTORE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_DRAWITEM, WM_NOTIFY, WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_BORDER, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_EX_CONTROLPARENT, WS_GROUP, WS_MINIMIZEBOX, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const SETTINGS_WINDOW_CLASS: &str = "IconCornerSettingsWindow";
const PREVIEW_CANVAS_CLASS: &str = "IconCornerPreviewCanvas";

const IDC_TAB_MONITORS: i32 = 1001;
const IDC_BTN_CORNER_TL: i32 = 1010;
const IDC_BTN_CORNER_TR: i32 = 1011;
const IDC_BTN_CORNER_BL: i32 = 1012;
const IDC_BTN_CORNER_BR: i32 = 1013;
const IDC_RADIO_DIR_VERT: i32 = 1020;
const IDC_RADIO_DIR_HORIZ: i32 = 1021;
const IDC_PREVIEW_CANVAS: i32 = 1025;
const IDC_COMBO_NEW_MONITOR: i32 = 1030;
const IDC_RADIO_DRAG_KEEP: i32 = 1031;
const IDC_RADIO_DRAG_FREE: i32 = 1032;
const IDC_LIST_EXCLUDED: i32 = 1040;
const IDC_BTN_REFRESH_ICONS: i32 = 1041;
const IDC_CHK_AUTO_START: i32 = 1050;
const IDC_RADIO_STORE_USER: i32 = 1051;
const IDC_RADIO_STORE_PORTABLE: i32 = 1052;
const IDC_BTN_UNDO: i32 = 1060;
const IDC_BTN_ALIGN_NOW: i32 = 1061;
const IDC_BTN_CLOSE: i32 = 1062;

pub const WM_APP_SYNC_WATCHER: u32 = WM_APP + 5;
pub const WM_APP_DEFERRED_EXIT: u32 = WM_APP + 6;
pub const WM_APP_DEFERRED_CLOSE_SETTINGS: u32 = WM_APP + 7;

pub struct SharedAppState {
    pub settings: AppSettings,
    pub paths: StoragePaths,
    pub paused: bool,
    pub settings_hwnd: Option<HWND>,
    pub tray_hwnd: Option<HWND>,
    pub modal_depth: usize,
    pub pending_exit: bool,
    pub pending_close_settings: bool,
}

/// モーダルループ（`MessageBoxW` / `TrackPopupMenu`）中の再入終了を遅延制御する RAII ガード。
pub struct ModalGuard {
    shared: Rc<RefCell<SharedAppState>>,
}

pub fn enter_modal_guard(shared: &Rc<RefCell<SharedAppState>>) -> ModalGuard {
    shared.borrow_mut().modal_depth += 1;
    ModalGuard {
        shared: Rc::clone(shared),
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        let (trigger_exit, trigger_close_settings, tray_hwnd, settings_hwnd) = {
            let mut sh = self.shared.borrow_mut();
            sh.modal_depth = sh.modal_depth.saturating_sub(1);
            if sh.modal_depth == 0 {
                (
                    sh.pending_exit,
                    sh.pending_close_settings,
                    sh.tray_hwnd,
                    sh.settings_hwnd,
                )
            } else {
                (false, false, None, None)
            }
        };

        unsafe {
            if trigger_exit {
                if let Some(th) = tray_hwnd {
                    let _ = PostMessageW(th, WM_APP_DEFERRED_EXIT, WPARAM(0), LPARAM(0));
                }
            } else if trigger_close_settings {
                if let Some(shwnd) = settings_hwnd {
                    let _ = PostMessageW(
                        shwnd,
                        WM_APP_DEFERRED_CLOSE_SETTINGS,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

fn notify_tray_sync(shared: &Rc<RefCell<SharedAppState>>) {
    if let Some(th) = shared.borrow().tray_hwnd {
        unsafe {
            let _ = PostMessageW(th, WM_APP_SYNC_WATCHER, WPARAM(0), LPARAM(0));
        }
    }
}

struct SettingsDialogState {
    shared: Rc<RefCell<SharedAppState>>,
    monitors: Vec<MonitorInfo>,
    selected_monitor_idx: usize,
    desktop_icons: Vec<DesktopIcon>,
    populating_list: bool,
    dpi: u32,
    font_regular: HFONT,
    font_bold: HFONT,
    bg_brush: HBRUSH,
    hwnd_tab: HWND,
    hwnd_btn_tl: HWND,
    hwnd_btn_tr: HWND,
    hwnd_btn_bl: HWND,
    hwnd_btn_br: HWND,
    hwnd_dir_vert: HWND,
    hwnd_dir_horiz: HWND,
    hwnd_preview: HWND,
    hwnd_combo_monitor: HWND,
    hwnd_drag_keep: HWND,
    hwnd_drag_free: HWND,
    hwnd_list_excluded: HWND,
    hwnd_chk_autostart: HWND,
    hwnd_store_user: HWND,
    hwnd_store_portable: HWND,
}

impl Drop for SettingsDialogState {
    fn drop(&mut self) {
        unsafe {
            if !self.font_regular.0.is_null() {
                let _ = DeleteObject(self.font_regular);
            }
            if !self.font_bold.0.is_null() {
                let _ = DeleteObject(self.font_bold);
            }
            if !self.bg_brush.0.is_null() {
                let _ = DeleteObject(self.bg_brush);
            }
        }
    }
}

unsafe fn clone_dialog_state(hwnd: HWND) -> Option<Rc<RefCell<SettingsDialogState>>> {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsDialogState>;
    if ptr.is_null() {
        return None;
    }
    Rc::increment_strong_count(ptr);
    Some(Rc::from_raw(ptr))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn scale(px: i32, dpi: u32) -> i32 {
    (px * dpi as i32 + 48) / 96
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

pub fn show_info_message(
    owner: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
    title: &str,
    text: &str,
) {
    let _modal = enter_modal_guard(shared);
    let t = wide(title);
    let m = wide(text);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_warning_message(
    owner: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
    title: &str,
    text: &str,
) {
    let _modal = enter_modal_guard(shared);
    show_warning_message_standalone(owner, title, text);
}

/// `SharedAppState` 構築前の初期化エラー等を表示するための単独警告ダイアログ。
pub fn show_warning_message_standalone(owner: HWND, title: &str, text: &str) {
    let t = wide(title);
    let m = wide(text);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
    }
}

fn init_window_classes(hinstance: HINSTANCE) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES | ICC_TAB_CLASSES | ICC_LISTVIEW_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let icon_big = LoadImageW(
            hinstance,
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_SHARED | LR_DEFAULTSIZE,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let icon_small = LoadImageW(
            hinstance,
            PCWSTR(1 as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default();

        let cursor = LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default();
        let bg_brush = CreateSolidBrush(rgb(255, 255, 255));

        let cls_name = wide(SETTINGS_WINDOW_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: hinstance,
            hIcon: icon_big,
            hIconSm: icon_small,
            hCursor: cursor,
            hbrBackground: bg_brush,
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let preview_name = wide(PREVIEW_CANVAS_CLASS);
        let pwc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(preview_wnd_proc),
            hInstance: hinstance,
            hCursor: cursor,
            lpszClassName: PCWSTR(preview_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&pwc);
    });
}

/// 設定画面を開く。既に開いている場合は前面に表示する。
pub fn open_settings_window(shared: Rc<RefCell<SharedAppState>>) {
    if let Some(hwnd) = shared.borrow().settings_hwnd {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }

    unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null()).unwrap_or_default().into();
        init_window_classes(hinstance);

        let monitors = monitor::enumerate_monitors();
        let desktop_icons = desktop::list_desktop_icons().unwrap_or_default();

        let state_rc = Rc::new(RefCell::new(SettingsDialogState {
            shared: Rc::clone(&shared),
            monitors,
            selected_monitor_idx: 0,
            desktop_icons,
            populating_list: false,
            dpi: 96,
            font_regular: HFONT::default(),
            font_bold: HFONT::default(),
            bg_brush: CreateSolidBrush(rgb(255, 255, 255)),
            hwnd_tab: HWND::default(),
            hwnd_btn_tl: HWND::default(),
            hwnd_btn_tr: HWND::default(),
            hwnd_btn_bl: HWND::default(),
            hwnd_btn_br: HWND::default(),
            hwnd_dir_vert: HWND::default(),
            hwnd_dir_horiz: HWND::default(),
            hwnd_preview: HWND::default(),
            hwnd_combo_monitor: HWND::default(),
            hwnd_drag_keep: HWND::default(),
            hwnd_drag_free: HWND::default(),
            hwnd_list_excluded: HWND::default(),
            hwnd_chk_autostart: HWND::default(),
            hwnd_store_user: HWND::default(),
            hwnd_store_portable: HWND::default(),
        }));
        let state_ptr = Rc::as_ptr(&state_rc);

        let cls_name = wide(SETTINGS_WINDOW_CLASS);
        let title = wide("IconCorner の設定");
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;

        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            560,
            660,
            HWND::default(),
            HMENU::default(),
            hinstance,
            Some(state_ptr as *const _),
        );

        if let Ok(hwnd) = hwnd {
            if !hwnd.0.is_null() {
                shared.borrow_mut().settings_hwnd = Some(hwnd);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = UpdateWindow(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

impl SettingsDialogState {
    fn current_monitor_id(&self) -> String {
        self.monitors
            .get(self.selected_monitor_idx)
            .map(|m| m.id.clone())
            .unwrap_or_else(|| "PRIMARY".to_string())
    }

    fn current_monitor_align(&self) -> MonitorAlignSettings {
        let id = self.current_monitor_id();
        self.shared.borrow().settings.monitor_settings(&id)
    }

    fn sync_monitor_controls(&self) {
        let cfg = self.current_monitor_align();
        unsafe {
            let _ = InvalidateRect(self.hwnd_btn_tl, None, true);
            let _ = InvalidateRect(self.hwnd_btn_tr, None, true);
            let _ = InvalidateRect(self.hwnd_btn_bl, None, true);
            let _ = InvalidateRect(self.hwnd_btn_br, None, true);

            SendMessageW(
                self.hwnd_dir_vert,
                BM_SETCHECK,
                WPARAM(usize::from(cfg.direction == Direction::VerticalFirst)),
                LPARAM(0),
            );
            SendMessageW(
                self.hwnd_dir_horiz,
                BM_SETCHECK,
                WPARAM(usize::from(cfg.direction == Direction::HorizontalFirst)),
                LPARAM(0),
            );

            let _ = InvalidateRect(self.hwnd_preview, None, true);
        }
    }

    fn sync_general_controls(&self) {
        let actual_autostart = autostart::query_autostart_status().is_effectively_enabled();
        {
            let mut sh = self.shared.borrow_mut();
            sh.settings.auto_start = actual_autostart;
        }
        let sh = self.shared.borrow();
        let s = &sh.settings;

        let target_idx = s
            .new_file_monitor
            .as_deref()
            .and_then(|id| self.monitors.iter().position(|m| m.id == id))
            .unwrap_or(0);

        unsafe {
            SendMessageW(
                self.hwnd_combo_monitor,
                CB_SETCURSEL,
                WPARAM(target_idx),
                LPARAM(0),
            );

            SendMessageW(
                self.hwnd_drag_keep,
                BM_SETCHECK,
                WPARAM(usize::from(s.drag_behavior == DragBehavior::KeepPosition)),
                LPARAM(0),
            );
            SendMessageW(
                self.hwnd_drag_free,
                BM_SETCHECK,
                WPARAM(usize::from(s.drag_behavior == DragBehavior::MoveToFreeSlot)),
                LPARAM(0),
            );

            SendMessageW(
                self.hwnd_chk_autostart,
                BM_SETCHECK,
                WPARAM(usize::from(actual_autostart)),
                LPARAM(0),
            );

            SendMessageW(
                self.hwnd_store_user,
                BM_SETCHECK,
                WPARAM(usize::from(s.storage_location == StorageLocation::UserProfile)),
                LPARAM(0),
            );
            SendMessageW(
                self.hwnd_store_portable,
                BM_SETCHECK,
                WPARAM(usize::from(s.storage_location == StorageLocation::Portable)),
                LPARAM(0),
            );
        }
    }

    fn populate_excluded_list(&mut self) {
        self.populating_list = true;
        unsafe {
            SendMessageW(
                self.hwnd_list_excluded,
                LVM_DELETEALLITEMS,
                WPARAM(0),
                LPARAM(0),
            );

            let excluded_set = self.shared.borrow().settings.excluded_set();
            for (idx, icon) in self.desktop_icons.iter().enumerate() {
                let mut text = wide(&icon.display_name);
                let item = LVITEMW {
                    mask: LVIF_TEXT,
                    iItem: idx as i32,
                    iSubItem: 0,
                    pszText: PWSTR(text.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    self.hwnd_list_excluded,
                    LVM_INSERTITEMW,
                    WPARAM(0),
                    LPARAM(&item as *const LVITEMW as isize),
                );

                // parsing_name のみで HashSet 照合（表示名での取り違えを防止）
                let checked = !icon.parsing_name.is_empty()
                    && excluded_set.contains(&icon.parsing_name.to_ascii_lowercase());
                let state_item = LVITEMW {
                    stateMask: LVIS_STATEIMAGEMASK,
                    state: LIST_VIEW_ITEM_STATE_FLAGS(if checked { 2 << 12 } else { 1 << 12 }),
                    ..Default::default()
                };
                SendMessageW(
                    self.hwnd_list_excluded,
                    LVM_SETITEMSTATE,
                    WPARAM(idx),
                    LPARAM(&state_item as *const LVITEMW as isize),
                );
            }
        }
        self.populating_list = false;
    }

    fn is_own_corner_button(&self, ctl_hwnd: HWND) -> bool {
        !ctl_hwnd.0.is_null()
            && (ctl_hwnd == self.hwnd_btn_tl
                || ctl_hwnd == self.hwnd_btn_tr
                || ctl_hwnd == self.hwnd_btn_bl
                || ctl_hwnd == self.hwnd_btn_br)
    }
}

/// 設定保存（モーダル警告を出す前に `SettingsDialogState` の借用を必ず解放した状態で呼ぶ）。
fn persist_settings_modal(
    hwnd: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
    revert_storage_on_err: Option<StorageLocation>,
) -> bool {
    let result = {
        let sh = shared.borrow();
        save_settings(&sh.settings, &sh.paths)
    };
    match result {
        Ok(_) => true,
        Err(err) => {
            if let Some(prev) = revert_storage_on_err {
                shared.borrow_mut().settings.storage_location = prev;
            }
            show_warning_message(
                hwnd,
                shared,
                "設定を保存できませんでした",
                &format!("設定ファイルの保存中に問題が発生しました。\n\n{}", err),
            );
            false
        }
    }
}

/// 基準角・方向変更時の更新・保存・確認ダイアログ処理。
/// モーダル表示中は `SettingsDialogState` の `RefCell` を一切借用しないため再入安全。
fn update_monitor_align_action(
    hwnd: HWND,
    state_rc: &Rc<RefCell<SettingsDialogState>>,
    f: impl FnOnce(&mut MonitorAlignSettings),
) {
    let (shared, changed) = {
        let st = state_rc.borrow();
        let id = st.current_monitor_id();
        let before = st.current_monitor_align();
        let mut after = before;
        f(&mut after);
        if after == before {
            return;
        }
        st.shared.borrow_mut().settings.set_monitor_settings(&id, after);
        st.sync_monitor_controls();
        (Rc::clone(&st.shared), true)
    };

    if !changed {
        return;
    }

    let saved = persist_settings_modal(hwnd, &shared, None);
    let paused = shared.borrow().paused;
    let pending_exit = shared.borrow().pending_exit;

    if saved && !paused && !pending_exit {
        let agreed = align::ask_yes_no(
            hwnd,
            &shared,
            "整列の確認",
            "新しい並べ方でデスクトップのアイコンを今すぐ整列しますか？\n\
             （「いいえ」を選ぶと、今の配置は変えずに設定だけ保存します）",
        );
        if agreed && !shared.borrow().pending_exit {
            if let Err(e) = align::execute_full_align(hwnd, &shared, AlignTrigger::SettingsChanged)
            {
                show_warning_message(hwnd, &shared, "整列できませんでした", &e);
            }
            notify_tray_sync(&shared);
        }
    }
}

unsafe fn create_child(
    parent: HWND,
    hinstance: HINSTANCE,
    class_name: &str,
    text: &str,
    style: u32,
    ex_style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
    font: HFONT,
) -> HWND {
    let cls = wide(class_name);
    let txt = wide(text);
    let hwnd = CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(ex_style),
        PCWSTR(cls.as_ptr()),
        PCWSTR(txt.as_ptr()),
        windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(style),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as isize as *mut _),
        hinstance,
        None,
    )
    .unwrap_or_default();

    if !font.0.is_null() {
        SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }
    hwnd
}

unsafe fn build_controls(hwnd: HWND, state_rc: &Rc<RefCell<SettingsDialogState>>) {
    let mut state = state_rc.borrow_mut();
    let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null()).unwrap_or_default().into();
    let dpi = GetDpiForWindow(hwnd).max(96);
    state.dpi = dpi;
    let sc = |v: i32| scale(v, dpi);

    // クライアントサイズ 544 x 636 (96 DPI 基準) を画面中央へ配置
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: sc(544),
        bottom: sc(636),
    };
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let _ = AdjustWindowRectExForDpi(&mut wr, style, false, WS_EX_CONTROLPARENT, dpi);
    let win_w = wr.right - wr.left;
    let win_h = wr.bottom - wr.top;
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let screen_h = GetSystemMetrics(SM_CYSCREEN);
    let pos_x = ((screen_w - win_w) / 2).max(0);
    let pos_y = ((screen_h - win_h) / 2).max(0);
    let _ = SetWindowPos(hwnd, HWND::default(), pos_x, pos_y, win_w, win_h, SWP_NOZORDER);

    let font_face = wide("Yu Gothic UI");
    let font_height = -((9 * dpi as i32 + 36) / 72);
    state.font_regular = CreateFontW(
        font_height,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        PCWSTR(font_face.as_ptr()),
    );
    state.font_bold = CreateFontW(
        font_height,
        0,
        0,
        0,
        FW_BOLD.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        PCWSTR(font_face.as_ptr()),
    );

    let font = state.font_regular;
    let font_b = state.font_bold;

    // 1. モニタータブ
    let tab_cls = String::from_utf16_lossy(WC_TABCONTROLW.as_wide());
    state.hwnd_tab = create_child(
        hwnd,
        hinstance,
        &tab_cls,
        "",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0,
        0,
        sc(14),
        sc(12),
        sc(516),
        sc(224),
        IDC_TAB_MONITORS,
        font,
    );

    if state.monitors.is_empty() {
        let mut label = wide("モニター1（メイン）");
        let item = TCITEMW {
            mask: TCIF_TEXT,
            pszText: PWSTR(label.as_mut_ptr()),
            ..Default::default()
        };
        SendMessageW(
            state.hwnd_tab,
            TCM_INSERTITEMW,
            WPARAM(0),
            LPARAM(&item as *const TCITEMW as isize),
        );
    } else {
        for (i, m) in state.monitors.iter().enumerate() {
            let mut label = wide(&m.display_name);
            let item = TCITEMW {
                mask: TCIF_TEXT,
                pszText: PWSTR(label.as_mut_ptr()),
                ..Default::default()
            };
            SendMessageW(
                state.hwnd_tab,
                TCM_INSERTITEMW,
                WPARAM(i),
                LPARAM(&item as *const TCITEMW as isize),
            );
        }
    }
    SendMessageW(state.hwnd_tab, TCM_SETCURSEL, WPARAM(0), LPARAM(0));

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "基準角",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(48),
        sc(100),
        sc(18),
        0,
        font_b,
    );

    let btn_style = (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_OWNERDRAW as u32);
    state.hwnd_btn_tl = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "左上",
        btn_style,
        0,
        sc(28),
        sc(70),
        sc(106),
        sc(36),
        IDC_BTN_CORNER_TL,
        font,
    );
    state.hwnd_btn_tr = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "右上",
        btn_style,
        0,
        sc(142),
        sc(70),
        sc(106),
        sc(36),
        IDC_BTN_CORNER_TR,
        font,
    );
    state.hwnd_btn_bl = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "左下",
        btn_style,
        0,
        sc(28),
        sc(112),
        sc(106),
        sc(36),
        IDC_BTN_CORNER_BL,
        font,
    );
    state.hwnd_btn_br = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "右下",
        btn_style,
        0,
        sc(142),
        sc(112),
        sc(106),
        sc(36),
        IDC_BTN_CORNER_BR,
        font,
    );

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "並べる方向",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(158),
        sc(120),
        sc(18),
        0,
        font_b,
    );

    state.hwnd_dir_vert = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "縦に進んでから横へ",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_GROUP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(28),
        sc(179),
        sc(220),
        sc(20),
        IDC_RADIO_DIR_VERT,
        font,
    );
    state.hwnd_dir_horiz = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "横に進んでから縦へ",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(28),
        sc(202),
        sc(220),
        sc(20),
        IDC_RADIO_DIR_HORIZ,
        font,
    );

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "並び順の見本",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(274),
        sc(48),
        sc(160),
        sc(18),
        0,
        font_b,
    );

    state.hwnd_preview = create_child(
        hwnd,
        hinstance,
        PREVIEW_CANVAS_CLASS,
        "",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(274),
        sc(70),
        sc(240),
        sc(150),
        IDC_PREVIEW_CANVAS,
        font,
    );
    // プレビューキャンバスも Rc クローンで安全に所有共有する（WM_DESTROY で解放）
    let preview_raw = Rc::into_raw(Rc::clone(state_rc));
    SetWindowLongPtrW(state.hwnd_preview, GWLP_USERDATA, preview_raw as isize);

    // 2. 新しいファイル
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "新しいファイル",
        (WS_CHILD | WS_VISIBLE).0 | (BS_GROUPBOX as u32),
        0,
        sc(14),
        sc(246),
        sc(516),
        sc(86),
        0,
        font_b,
    );

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "入れる画面：",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(272),
        sc(94),
        sc(20),
        0,
        font,
    );

    state.hwnd_combo_monitor = create_child(
        hwnd,
        hinstance,
        "COMBOBOX",
        "",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL).0 | (CBS_DROPDOWNLIST as u32),
        0,
        sc(126),
        sc(268),
        sc(230),
        sc(160),
        IDC_COMBO_NEW_MONITOR,
        font,
    );
    if state.monitors.is_empty() {
        let label = wide("モニター1（メイン）");
        SendMessageW(
            state.hwnd_combo_monitor,
            CB_ADDSTRING,
            WPARAM(0),
            LPARAM(label.as_ptr() as isize),
        );
    } else {
        for m in &state.monitors {
            let label = wide(&m.display_name);
            SendMessageW(
                state.hwnd_combo_monitor,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(label.as_ptr() as isize),
            );
        }
    }

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "ドラッグして置いたファイル：",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(301),
        sc(176),
        sc(20),
        0,
        font,
    );

    state.hwnd_drag_keep = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "置いた場所のまま",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_GROUP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(208),
        sc(300),
        sc(144),
        sc(20),
        IDC_RADIO_DRAG_KEEP,
        font,
    );
    state.hwnd_drag_free = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "空き場所へ入れる",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(360),
        sc(300),
        sc(150),
        sc(20),
        IDC_RADIO_DRAG_FREE,
        font,
    );

    // 3. 動かさないアイコン
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "動かさないアイコン",
        (WS_CHILD | WS_VISIBLE).0 | (BS_GROUPBOX as u32),
        0,
        sc(14),
        sc(342),
        sc(516),
        sc(144),
        0,
        font_b,
    );

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "チェックを入れたアイコンは整列の対象から外します。",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(364),
        sc(390),
        sc(18),
        0,
        font,
    );

    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "一覧を更新",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_PUSHBUTTON as u32),
        0,
        sc(430),
        sc(359),
        sc(86),
        sc(24),
        IDC_BTN_REFRESH_ICONS,
        font,
    );

    let lv_cls = String::from_utf16_lossy(WC_LISTVIEWW.as_wide());
    state.hwnd_list_excluded = create_child(
        hwnd,
        hinstance,
        &lv_cls,
        "",
        (WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | WS_VSCROLL).0
            | LVS_REPORT
            | LVS_NOCOLUMNHEADER
            | LVS_SHOWSELALWAYS,
        0,
        sc(28),
        sc(388),
        sc(488),
        sc(86),
        IDC_LIST_EXCLUDED,
        font,
    );
    SendMessageW(
        state.hwnd_list_excluded,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        WPARAM(0),
        LPARAM((LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT) as isize),
    );
    let col = LVCOLUMNW {
        mask: LVCF_WIDTH,
        cx: sc(456),
        ..Default::default()
    };
    SendMessageW(
        state.hwnd_list_excluded,
        LVM_INSERTCOLUMNW,
        WPARAM(0),
        LPARAM(&col as *const LVCOLUMNW as isize),
    );

    // 4. その他
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "その他",
        (WS_CHILD | WS_VISIBLE).0 | (BS_GROUPBOX as u32),
        0,
        sc(14),
        sc(496),
        sc(516),
        sc(84),
        0,
        font_b,
    );

    state.hwnd_chk_autostart = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "Windows の起動時に自動で始める",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_AUTOCHECKBOX as u32),
        0,
        sc(28),
        sc(518),
        sc(320),
        sc(20),
        IDC_CHK_AUTO_START,
        font,
    );

    create_child(
        hwnd,
        hinstance,
        "STATIC",
        "設定の保存先：",
        (WS_CHILD | WS_VISIBLE).0,
        0,
        sc(28),
        sc(548),
        sc(102),
        sc(20),
        0,
        font,
    );

    state.hwnd_store_user = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "このPCのユーザー設定",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_GROUP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(132),
        sc(547),
        sc(170),
        sc(20),
        IDC_RADIO_STORE_USER,
        font,
    );
    state.hwnd_store_portable = create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "プログラムと同じフォルダー",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_AUTORADIOBUTTON as u32),
        0,
        sc(308),
        sc(547),
        sc(208),
        sc(20),
        IDC_RADIO_STORE_PORTABLE,
        font,
    );

    // 5. 下部ボタン
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "直前の配置に戻す",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_PUSHBUTTON as u32),
        0,
        sc(14),
        sc(592),
        sc(136),
        sc(30),
        IDC_BTN_UNDO,
        font,
    );
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "今すぐ整列",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_PUSHBUTTON as u32),
        0,
        sc(158),
        sc(592),
        sc(108),
        sc(30),
        IDC_BTN_ALIGN_NOW,
        font,
    );
    create_child(
        hwnd,
        hinstance,
        "BUTTON",
        "閉じる",
        (WS_CHILD | WS_VISIBLE | WS_TABSTOP).0 | (BS_PUSHBUTTON as u32),
        0,
        sc(434),
        sc(592),
        sc(96),
        sc(30),
        IDC_BTN_CLOSE,
        font,
    );

    let _ = SetWindowPos(
        state.hwnd_tab,
        HWND_BOTTOM,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE,
    );

    state.sync_monitor_controls();
    state.sync_general_controls();
    state.populate_excluded_list();
}

unsafe fn draw_corner_button(dis: &DRAWITEMSTRUCT, state: &SettingsDialogState) {
    let corner = match dis.CtlID as i32 {
        IDC_BTN_CORNER_TL => Corner::TopLeft,
        IDC_BTN_CORNER_TR => Corner::TopRight,
        IDC_BTN_CORNER_BL => Corner::BottomLeft,
        IDC_BTN_CORNER_BR => Corner::BottomRight,
        _ => return,
    };

    let selected = state.current_monitor_align().corner == corner;
    let hdc = dis.hDC;
    let rc = dis.rcItem;

    let bg_color = if selected {
        rgb(37, 108, 232)
    } else {
        rgb(255, 255, 255)
    };
    let border_color = if selected {
        rgb(24, 78, 184)
    } else {
        rgb(196, 202, 212)
    };
    let text_color = if selected {
        rgb(255, 255, 255)
    } else {
        rgb(36, 41, 48)
    };

    let tab_bg = CreateSolidBrush(rgb(255, 255, 255));
    FillRect(hdc, &rc, tab_bg);
    let _ = DeleteObject(tab_bg);

    let brush = CreateSolidBrush(bg_color);
    let pen = CreatePen(PS_SOLID, if selected { 2 } else { 1 }, border_color);
    let old_brush = SelectObject(hdc, brush);
    let old_pen = SelectObject(hdc, pen);
    let r = scale(6, state.dpi);
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);

    let accent = if selected {
        rgb(255, 255, 255)
    } else {
        rgb(120, 145, 190)
    };
    let accent_pen = CreatePen(PS_SOLID, scale(2, state.dpi).max(2), accent);
    let _ = SelectObject(hdc, accent_pen);
    let m = scale(7, state.dpi);
    let arm = scale(7, state.dpi);
    match corner {
        Corner::TopLeft => {
            let _ = MoveToEx(hdc, rc.left + m, rc.top + m + arm, None);
            let _ = LineTo(hdc, rc.left + m, rc.top + m);
            let _ = LineTo(hdc, rc.left + m + arm, rc.top + m);
        }
        Corner::TopRight => {
            let _ = MoveToEx(hdc, rc.right - m - arm, rc.top + m, None);
            let _ = LineTo(hdc, rc.right - m, rc.top + m);
            let _ = LineTo(hdc, rc.right - m, rc.top + m + arm);
        }
        Corner::BottomLeft => {
            let _ = MoveToEx(hdc, rc.left + m, rc.bottom - m - arm, None);
            let _ = LineTo(hdc, rc.left + m, rc.bottom - m);
            let _ = LineTo(hdc, rc.left + m + arm, rc.bottom - m);
        }
        Corner::BottomRight => {
            let _ = MoveToEx(hdc, rc.right - m - arm, rc.bottom - m, None);
            let _ = LineTo(hdc, rc.right - m, rc.bottom - m);
            let _ = LineTo(hdc, rc.right - m, rc.bottom - m - arm);
        }
    }

    let font = if selected {
        state.font_bold
    } else {
        state.font_regular
    };
    let old_font = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, text_color);

    let mut label = wide(corner.label_ja());
    let label_len = label.len() - 1;
    let mut text_rc = rc;
    DrawTextW(
        hdc,
        &mut label[..label_len],
        &mut text_rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    SelectObject(hdc, old_font);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(brush);
    let _ = DeleteObject(pen);
    let _ = DeleteObject(accent_pen);
}

unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsDialogState>;
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Rc::from_raw(ptr));
        }
        return LRESULT(0);
    }

    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);

        if let Some(state_rc) = clone_dialog_state(hwnd) {
            if let Ok(state) = state_rc.try_borrow() {
                let cfg = state.current_monitor_align();
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);

                let mem_dc = CreateCompatibleDC(hdc);
                let bmp = CreateCompatibleBitmap(hdc, w, h);
                let old_bmp = SelectObject(mem_dc, bmp);

                let bg = CreateSolidBrush(rgb(236, 243, 253));
                FillRect(mem_dc, &rc, bg);
                let _ = DeleteObject(bg);

                let frame_brush = CreateSolidBrush(rgb(185, 204, 232));
                FrameRect(mem_dc, &rc, frame_brush);
                let _ = DeleteObject(frame_brush);

                let tb_h = scale(12, state.dpi);
                let tb_rc = RECT {
                    left: 1,
                    top: h - tb_h - 1,
                    right: w - 1,
                    bottom: h - 1,
                };
                let tb_brush = CreateSolidBrush(rgb(214, 226, 244));
                FillRect(mem_dc, &tb_rc, tb_brush);
                let _ = DeleteObject(tb_brush);

                let cols = 4usize;
                let rows = 3usize;
                let pad_x = scale(14, state.dpi);
                let pad_top = scale(12, state.dpi);
                let pad_bot = tb_h + scale(10, state.dpi);
                let area_w = w - pad_x * 2;
                let area_h = h - pad_top - pad_bot;
                let cell_w = area_w / cols as i32;
                let cell_h = area_h / rows as i32;
                let box_w = (cell_w - scale(12, state.dpi)).max(scale(24, state.dpi));
                let box_h = (cell_h - scale(8, state.dpi)).max(scale(22, state.dpi));

                let order = enumerate_cells(GridSize { cols, rows }, cfg.corner, cfg.direction);
                let center_of = |col: usize, row: usize| -> (i32, i32) {
                    let cx = pad_x + col as i32 * cell_w + cell_w / 2;
                    let cy = pad_top + row as i32 * cell_h + cell_h / 2;
                    (cx, cy)
                };

                let line_pen =
                    CreatePen(PS_SOLID, scale(2, state.dpi).max(1), rgb(148, 184, 240));
                let old_pen = SelectObject(mem_dc, line_pen);
                for pair in order.windows(2) {
                    let (x1, y1) = center_of(pair[0].col, pair[0].row);
                    let (x2, y2) = center_of(pair[1].col, pair[1].row);
                    let _ = MoveToEx(mem_dc, x1, y1, None);
                    let _ = LineTo(mem_dc, x2, y2);
                }
                SelectObject(mem_dc, old_pen);
                let _ = DeleteObject(line_pen);

                let old_font = SelectObject(mem_dc, state.font_bold);
                SetBkMode(mem_dc, TRANSPARENT);
                let rad = scale(6, state.dpi);

                for (idx, cell) in order.iter().enumerate() {
                    let (cx, cy) = center_of(cell.col, cell.row);
                    let left = cx - box_w / 2;
                    let top = cy - box_h / 2;
                    let right = left + box_w;
                    let bottom = top + box_h;

                    let (fill_col, stroke_col, txt_col) = if idx == 0 {
                        (rgb(30, 102, 232), rgb(20, 72, 178), rgb(255, 255, 255))
                    } else if idx <= 3 {
                        (rgb(82, 142, 244), rgb(44, 106, 212), rgb(255, 255, 255))
                    } else if idx <= 7 {
                        (rgb(168, 202, 250), rgb(104, 152, 224), rgb(24, 54, 108))
                    } else {
                        (rgb(255, 255, 255), rgb(156, 184, 224), rgb(64, 88, 128))
                    };

                    let b = CreateSolidBrush(fill_col);
                    let p = CreatePen(PS_SOLID, 1, stroke_col);
                    let ob = SelectObject(mem_dc, b);
                    let op = SelectObject(mem_dc, p);
                    let _ = RoundRect(mem_dc, left, top, right, bottom, rad, rad);
                    SelectObject(mem_dc, ob);
                    SelectObject(mem_dc, op);
                    let _ = DeleteObject(b);
                    let _ = DeleteObject(p);

                    SetTextColor(mem_dc, txt_col);
                    let mut num = wide(&(idx + 1).to_string());
                    let num_len = num.len() - 1;
                    let mut tr = RECT {
                        left,
                        top,
                        right,
                        bottom,
                    };
                    DrawTextW(
                        mem_dc,
                        &mut num[..num_len],
                        &mut tr,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                }

                let corner_pen =
                    CreatePen(PS_SOLID, scale(3, state.dpi).max(2), rgb(25, 92, 214));
                let op2 = SelectObject(mem_dc, corner_pen);
                let cm = scale(5, state.dpi);
                let clen = scale(14, state.dpi);
                let bot_y = h - tb_h - cm;
                match cfg.corner {
                    Corner::TopLeft => {
                        let _ = MoveToEx(mem_dc, cm, cm + clen, None);
                        let _ = LineTo(mem_dc, cm, cm);
                        let _ = LineTo(mem_dc, cm + clen, cm);
                    }
                    Corner::TopRight => {
                        let _ = MoveToEx(mem_dc, w - cm - clen, cm, None);
                        let _ = LineTo(mem_dc, w - cm, cm);
                        let _ = LineTo(mem_dc, w - cm, cm + clen);
                    }
                    Corner::BottomLeft => {
                        let _ = MoveToEx(mem_dc, cm, bot_y - clen, None);
                        let _ = LineTo(mem_dc, cm, bot_y);
                        let _ = LineTo(mem_dc, cm + clen, bot_y);
                    }
                    Corner::BottomRight => {
                        let _ = MoveToEx(mem_dc, w - cm - clen, bot_y, None);
                        let _ = LineTo(mem_dc, w - cm, bot_y);
                        let _ = LineTo(mem_dc, w - cm, bot_y - clen);
                    }
                }
                SelectObject(mem_dc, op2);
                let _ = DeleteObject(corner_pen);

                if order.len() >= 2 {
                    let (x1, y1) = center_of(order[0].col, order[0].row);
                    let (x2, y2) = center_of(order[1].col, order[1].row);
                    let mx = (x1 + x2) / 2;
                    let my = (y1 + y2) / 2;
                    let dx = (x2 - x1).signum();
                    let dy = (y2 - y1).signum();
                    let sz = scale(4, state.dpi).max(3);
                    let pts = if dx != 0 {
                        [
                            windows::Win32::Foundation::POINT {
                                x: mx + dx * sz,
                                y: my,
                            },
                            windows::Win32::Foundation::POINT {
                                x: mx - dx * sz,
                                y: my - sz,
                            },
                            windows::Win32::Foundation::POINT {
                                x: mx - dx * sz,
                                y: my + sz,
                            },
                        ]
                    } else {
                        [
                            windows::Win32::Foundation::POINT {
                                x: mx,
                                y: my + dy * sz,
                            },
                            windows::Win32::Foundation::POINT {
                                x: mx - sz,
                                y: my - dy * sz,
                            },
                            windows::Win32::Foundation::POINT {
                                x: mx + sz,
                                y: my - dy * sz,
                            },
                        ]
                    };
                    let ab = CreateSolidBrush(rgb(30, 102, 232));
                    let ap = CreatePen(PS_SOLID, 1, rgb(30, 102, 232));
                    let ob = SelectObject(mem_dc, ab);
                    let op = SelectObject(mem_dc, ap);
                    let _ = Polygon(mem_dc, &pts);
                    SelectObject(mem_dc, ob);
                    SelectObject(mem_dc, op);
                    let _ = DeleteObject(ab);
                    let _ = DeleteObject(ap);
                }

                SelectObject(mem_dc, old_font);
                let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(bmp);
                let _ = DeleteDC(mem_dc);
            }
        }

        let _ = ValidateRect(hwnd, None);
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            if lparam.0 != 0 {
                let cs =
                    &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
                let raw = cs.lpCreateParams as *const RefCell<SettingsDialogState>;
                if !raw.is_null() {
                    Rc::increment_strong_count(raw);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
                    if let Some(state_rc) = clone_dialog_state(hwnd) {
                        build_controls(hwnd, &state_rc);
                    }
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut _);
            if let Some(state_rc) = clone_dialog_state(hwnd) {
                if let Ok(state) = state_rc.try_borrow() {
                    SetBkMode(hdc, TRANSPARENT);
                    return LRESULT(state.bg_brush.0 as isize);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DRAWITEM => {
            if lparam.0 == 0 {
                return LRESULT(0);
            }
            if let Some(state_rc) = clone_dialog_state(hwnd) {
                if let Ok(state) = state_rc.try_borrow() {
                    let dis = &*(lparam.0 as *const DRAWITEMSTRUCT);
                    // 自前の基準角ボタンからのメッセージのみ受け付ける
                    if state.is_own_corner_button(dis.hwndItem) {
                        draw_corner_button(dis, &state);
                        return LRESULT(1);
                    }
                }
            }
            LRESULT(0)
        }
        WM_NOTIFY => {
            if lparam.0 == 0 {
                return LRESULT(0);
            }
            let Some(state_rc) = clone_dialog_state(hwnd) else {
                return LRESULT(0);
            };
            let hdr = &*(lparam.0 as *const NMHDR);
            let mut need_persist_shared: Option<Rc<RefCell<SharedAppState>>> = None;

            if let Ok(mut state) = state_rc.try_borrow_mut() {
                if hdr.hwndFrom == state.hwnd_tab
                    && hdr.idFrom as i32 == IDC_TAB_MONITORS
                    && hdr.code == TCN_SELCHANGE
                {
                    let sel = SendMessageW(state.hwnd_tab, TCM_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if sel >= 0 {
                        state.selected_monitor_idx = sel as usize;
                        state.sync_monitor_controls();
                    }
                } else if hdr.hwndFrom == state.hwnd_list_excluded
                    && hdr.idFrom as i32 == IDC_LIST_EXCLUDED
                    && hdr.code == LVN_ITEMCHANGED
                    && !state.populating_list
                {
                    let nmlv = &*(lparam.0 as *const NMLISTVIEW);
                    let old_state = (nmlv.uOldState & LVIS_STATEIMAGEMASK.0) >> 12;
                    let new_state = (nmlv.uNewState & LVIS_STATEIMAGEMASK.0) >> 12;
                    if old_state != 0 && new_state != 0 && old_state != new_state {
                        let idx = nmlv.iItem as usize;
                        if let Some(icon) = state.desktop_icons.get(idx) {
                            if !icon.parsing_name.is_empty() {
                                let checked = new_state == 2;
                                state
                                    .shared
                                    .borrow_mut()
                                    .settings
                                    .set_excluded(&icon.parsing_name, checked);
                                need_persist_shared = Some(Rc::clone(&state.shared));
                            }
                        }
                    }
                }
            }

            if let Some(shared) = need_persist_shared {
                persist_settings_modal(hwnd, &shared, None);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as i32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let Some(state_rc) = clone_dialog_state(hwnd) else {
                return LRESULT(0);
            };
            let shared = Rc::clone(&state_rc.borrow().shared);

            match (id, code) {
                (IDC_BTN_CORNER_TL, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| c.corner = Corner::TopLeft);
                }
                (IDC_BTN_CORNER_TR, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| c.corner = Corner::TopRight);
                }
                (IDC_BTN_CORNER_BL, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| c.corner = Corner::BottomLeft);
                }
                (IDC_BTN_CORNER_BR, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| {
                        c.corner = Corner::BottomRight
                    });
                }
                (IDC_RADIO_DIR_VERT, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| {
                        c.direction = Direction::VerticalFirst
                    });
                }
                (IDC_RADIO_DIR_HORIZ, BN_CLICKED) => {
                    update_monitor_align_action(hwnd, &state_rc, |c| {
                        c.direction = Direction::HorizontalFirst
                    });
                }
                (IDC_COMBO_NEW_MONITOR, CBN_SELCHANGE) => {
                    let changed = {
                        let st = state_rc.borrow();
                        let sel = SendMessageW(
                            st.hwnd_combo_monitor,
                            CB_GETCURSEL,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .0;
                        if sel >= 0 {
                            let mon_id = st.monitors.get(sel as usize).map(|m| m.id.clone());
                            shared.borrow_mut().settings.new_file_monitor = mon_id;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        persist_settings_modal(hwnd, &shared, None);
                    }
                }
                (IDC_RADIO_DRAG_KEEP, BN_CLICKED) => {
                    shared.borrow_mut().settings.drag_behavior = DragBehavior::KeepPosition;
                    persist_settings_modal(hwnd, &shared, None);
                }
                (IDC_RADIO_DRAG_FREE, BN_CLICKED) => {
                    shared.borrow_mut().settings.drag_behavior = DragBehavior::MoveToFreeSlot;
                    persist_settings_modal(hwnd, &shared, None);
                }
                (IDC_BTN_REFRESH_ICONS, BN_CLICKED) => match desktop::list_desktop_icons() {
                    Ok(icons) => {
                        let mut st = state_rc.borrow_mut();
                        st.desktop_icons = icons;
                        st.populate_excluded_list();
                    }
                    Err(e) => {
                        show_warning_message(
                            hwnd,
                            &shared,
                            "アイコン一覧を取得できませんでした",
                            &e,
                        );
                    }
                },
                (IDC_CHK_AUTO_START, BN_CLICKED) => {
                    let checked = {
                        let st = state_rc.borrow();
                        SendMessageW(st.hwnd_chk_autostart, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                            != 0
                    };
                    match autostart::set_autostart_enabled(checked) {
                        Ok(()) => {
                            shared.borrow_mut().settings.auto_start = checked;
                            persist_settings_modal(hwnd, &shared, None);
                        }
                        Err(err) => {
                            show_warning_message(
                                hwnd,
                                &shared,
                                "自動起動の設定を変更できませんでした",
                                &format!("Windows への登録変更に失敗しました。\n\n{}", err),
                            );
                            if let Ok(st) = state_rc.try_borrow() {
                                st.sync_general_controls();
                            }
                        }
                    }
                }
                (IDC_RADIO_STORE_USER, BN_CLICKED) => {
                    let prev = shared.borrow().settings.storage_location;
                    if prev != StorageLocation::UserProfile {
                        shared.borrow_mut().settings.storage_location =
                            StorageLocation::UserProfile;
                        if !persist_settings_modal(hwnd, &shared, Some(prev)) {
                            if let Ok(st) = state_rc.try_borrow() {
                                st.sync_general_controls();
                            }
                        }
                    }
                }
                (IDC_RADIO_STORE_PORTABLE, BN_CLICKED) => {
                    let prev = shared.borrow().settings.storage_location;
                    if prev != StorageLocation::Portable {
                        shared.borrow_mut().settings.storage_location = StorageLocation::Portable;
                        if !persist_settings_modal(hwnd, &shared, Some(prev)) {
                            if let Ok(st) = state_rc.try_borrow() {
                                st.sync_general_controls();
                            }
                        }
                    }
                }
                (IDC_BTN_UNDO, BN_CLICKED) => {
                    if let Err(e) = align::execute_restore_last_layout(hwnd, &shared) {
                        show_warning_message(hwnd, &shared, "直前の配置に戻せませんでした", &e);
                    }
                    notify_tray_sync(&shared);
                }
                (IDC_BTN_ALIGN_NOW, BN_CLICKED) => {
                    if let Err(e) = align::execute_full_align(hwnd, &shared, AlignTrigger::Manual) {
                        show_warning_message(hwnd, &shared, "整列できませんでした", &e);
                    }
                    notify_tray_sync(&shared);
                }
                (IDC_BTN_CLOSE, BN_CLICKED) => {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(state_rc) = clone_dialog_state(hwnd) {
                let shared = Rc::clone(&state_rc.borrow().shared);
                if shared.borrow().modal_depth > 0 {
                    shared.borrow_mut().pending_close_settings = true;
                    return LRESULT(0);
                }
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_APP_DEFERRED_CLOSE_SETTINGS => {
            if let Some(state_rc) = clone_dialog_state(hwnd) {
                let shared = Rc::clone(&state_rc.borrow().shared);
                let mut sh = shared.borrow_mut();
                if sh.modal_depth == 0 {
                    sh.pending_close_settings = false;
                    drop(sh);
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<SettingsDialogState>;
            if !ptr.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state_rc = Rc::from_raw(ptr);
                let shared = Rc::clone(&state_rc.borrow().shared);
                {
                    let mut sh = shared.borrow_mut();
                    if sh.settings_hwnd == Some(hwnd) {
                        sh.settings_hwnd = None;
                    }
                    sh.pending_close_settings = false;
                }
                drop(state_rc);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
