use std::collections::HashMap;
use windows::core::{Interface, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IServiceProvider, CLSCTX_LOCAL_SERVER,
};
use windows::Win32::UI::Controls::LVM_GETEDITCONTROL;
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IFolderView, IFolderView2, IShellBrowser, IShellFolder, IShellView, IShellWindows,
    SID_STopLevelBrowser, ShellWindows, CSIDL_DESKTOP, FOLDERVIEWMODE, FWF_AUTOARRANGE,
    FWF_SNAPTOGRID, SHGDN_FORPARSING, SHGDN_NORMAL, SVGIO_ALLVIEW, SVSI_POSITIONITEM, SWC_DESKTOP,
    SWFO_NEEDDISPATCH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetSystemMetrics, GetWindowRect, SendMessageW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_SETREDRAW,
};

#[derive(Debug, Clone)]
pub struct DesktopIcon {
    pub index: i32,
    pub display_name: String,
    pub parsing_name: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone)]
pub struct DesktopViewInfo {
    pub item_count: i32,
    pub folder_flags: u32,
    pub auto_arrange: bool,
    pub snap_to_grid: bool,
    pub spacing_cx: i32,
    pub spacing_cy: i32,
    pub icon_size: i32,
    pub shell_view_hwnd: isize,
    pub listview_hwnd: Option<isize>,
    pub listview_rect: Option<(i32, i32, i32, i32)>,
    pub virtual_screen: (i32, i32, i32, i32),
}

#[derive(Debug, Clone)]
pub struct BatchMoveResult {
    pub requested: usize,
    pub applied: usize,
    pub missing: usize,
    pub used_batch_api: bool,
}

struct DesktopComHandles {
    folder_view: IFolderView,
    folder_view2: Option<IFolderView2>,
    shell_folder: IShellFolder,
    shell_view: IShellView,
}

fn acquire_desktop_handles() -> Result<DesktopComHandles, String> {
    unsafe {
        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
                .map_err(|e| format!("IShellWindows の取得に失敗しました: {}", e))?;

        let mut loc = VARIANT::from(CSIDL_DESKTOP as i32);
        let empty = VARIANT::default();
        let mut hwnd = 0i32;

        let disp = shell_windows
            .FindWindowSW(
                &mut loc,
                &empty,
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )
            .map_err(|e| format!("デスクトップウィンドウの取得に失敗しました: {}", e))?;

        let sp: IServiceProvider = disp
            .cast()
            .map_err(|e| format!("IServiceProvider の取得に失敗しました: {}", e))?;

        let browser: IShellBrowser = sp
            .QueryService(&SID_STopLevelBrowser)
            .map_err(|e| format!("IShellBrowser の取得に失敗しました: {}", e))?;

        let shell_view: IShellView = browser
            .QueryActiveShellView()
            .map_err(|e| format!("IShellView の取得に失敗しました: {}", e))?;

        let folder_view: IFolderView = shell_view
            .cast()
            .map_err(|e| format!("IFolderView の取得に失敗しました: {}", e))?;

        let folder_view2: Option<IFolderView2> = shell_view.cast().ok();

        let shell_folder: IShellFolder = folder_view
            .GetFolder()
            .map_err(|e| format!("IShellFolder の取得に失敗しました: {}", e))?;

        Ok(DesktopComHandles {
            folder_view,
            folder_view2,
            shell_folder,
            shell_view,
        })
    }
}

fn strret_to_string(strret: &mut STRRET, pidl: *const ITEMIDLIST) -> String {
    unsafe {
        let mut pwstr = PWSTR::null();
        if windows::Win32::UI::Shell::StrRetToStrW(strret, Some(pidl), &mut pwstr).is_ok()
            && !pwstr.is_null()
        {
            let s = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            return s;
        }
        String::new()
    }
}

fn get_item_names(shell_folder: &IShellFolder, pidl: *const ITEMIDLIST) -> (String, String) {
    unsafe {
        let mut sr_normal = STRRET::default();
        let display_name = if shell_folder
            .GetDisplayNameOf(pidl, SHGDN_NORMAL, &mut sr_normal)
            .is_ok()
        {
            strret_to_string(&mut sr_normal, pidl)
        } else {
            String::new()
        };
        let mut sr_parse = STRRET::default();
        let parsing_name = if shell_folder
            .GetDisplayNameOf(pidl, SHGDN_FORPARSING, &mut sr_parse)
            .is_ok()
        {
            strret_to_string(&mut sr_parse, pidl)
        } else {
            String::new()
        };
        (display_name, parsing_name)
    }
}

fn find_listview_under(shell_view_hwnd: HWND) -> Option<HWND> {
    unsafe {
        let class_name: Vec<u16> = "SysListView32\0".encode_utf16().collect();
        let lv = FindWindowExW(
            shell_view_hwnd,
            HWND::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
        )
        .ok()?;
        if lv.0.is_null() {
            None
        } else {
            Some(lv)
        }
    }
}

/// 現在のデスクトップアイコン一覧と位置を取得する。
pub fn list_desktop_icons() -> Result<Vec<DesktopIcon>, String> {
    let handles = acquire_desktop_handles()?;
    unsafe {
        let count = handles
            .folder_view
            .ItemCount(SVGIO_ALLVIEW)
            .map_err(|e| format!("アイコン数の取得に失敗しました: {}", e))?;

        let mut icons = Vec::with_capacity(count.max(0) as usize);
        for index in 0..count {
            let pidl = match handles.folder_view.Item(index) {
                Ok(p) => p,
                Err(_) => continue,
            };
            if pidl.is_null() {
                continue;
            }

            let pt = handles
                .folder_view
                .GetItemPosition(pidl)
                .unwrap_or(POINT { x: 0, y: 0 });
            let (display_name, parsing_name) = get_item_names(&handles.shell_folder, pidl);
            CoTaskMemFree(Some(pidl as *const _));

            icons.push(DesktopIcon {
                index,
                display_name,
                parsing_name,
                x: pt.x,
                y: pt.y,
            });
        }

        Ok(icons)
    }
}

/// 指定した `parsing_name` に一致するアイコンの位置を書き換える（表示名での照合は行わない）。
pub fn set_icon_position(parsing_name: &str, x: i32, y: i32) -> Result<bool, String> {
    let res = set_icon_positions_batch(&[(parsing_name.to_string(), x, y)])?;
    Ok(res.applied > 0)
}

/// 複数アイコンの位置をまとめて書き換える。
///
/// まず `WM_SETREDRAW(FALSE)` で再描画を抑止した上で、`IFolderView::SelectAndPositionItems` に
/// PIDL 配列と座標配列を一括で渡す。一括呼び出しに失敗した場合は 1 件ずつへフォールバックする。
pub fn set_icon_positions_batch(moves: &[(String, i32, i32)]) -> Result<BatchMoveResult, String> {
    if moves.is_empty() {
        return Ok(BatchMoveResult {
            requested: 0,
            applied: 0,
            missing: 0,
            used_batch_api: true,
        });
    }

    let handles = acquire_desktop_handles()?;
    unsafe {
        let count = handles
            .folder_view
            .ItemCount(SVGIO_ALLVIEW)
            .map_err(|e| format!("アイコン数の取得に失敗しました: {}", e))?;

        // 要求された parsing_name (小文字正規化) -> 目標座標
        let mut wanted: HashMap<String, POINT> = HashMap::with_capacity(moves.len());
        for (name, x, y) in moves {
            wanted.insert(name.to_ascii_lowercase(), POINT { x: *x, y: *y });
        }

        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(moves.len());
        let mut points: Vec<POINT> = Vec::with_capacity(moves.len());

        for index in 0..count {
            let pidl = match handles.folder_view.Item(index) {
                Ok(p) => p,
                Err(_) => continue,
            };
            if pidl.is_null() {
                continue;
            }

            let (_display_name, item_parsing) = get_item_names(&handles.shell_folder, pidl);
            if item_parsing.is_empty() {
                CoTaskMemFree(Some(pidl as *const _));
                continue;
            }
            let key_parsing = item_parsing.to_ascii_lowercase();

            if let Some(pt) = wanted.remove(&key_parsing) {
                pidls.push(pidl);
                points.push(pt);
            } else {
                CoTaskMemFree(Some(pidl as *const _));
            }
        }

        let matched = pidls.len();
        let missing = moves.len().saturating_sub(matched);

        if matched == 0 {
            return Ok(BatchMoveResult {
                requested: moves.len(),
                applied: 0,
                missing,
                used_batch_api: true,
            });
        }

        // 再描画を一時抑止してちらつきを減らす
        let lv_hwnd = handles
            .shell_view
            .GetWindow()
            .ok()
            .and_then(find_listview_under);
        if let Some(lv) = lv_hwnd {
            SendMessageW(lv, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }

        let const_pidls: Vec<*const ITEMIDLIST> = pidls.iter().map(|&p| p as *const _).collect();
        let batch_res = handles.folder_view.SelectAndPositionItems(
            const_pidls.len() as u32,
            const_pidls.as_ptr(),
            Some(points.as_ptr()),
            SVSI_POSITIONITEM.0 as u32,
        );

        let (applied, used_batch_api, final_err) = match batch_res {
            Ok(()) => (matched, true, None),
            Err(_) => {
                // 一括 API が拒否された場合は 1 件ずつフォールバック
                let mut ok_count = 0usize;
                let mut last_err = None;
                for (&p, pt) in const_pidls.iter().zip(points.iter()) {
                    match handles.folder_view.SelectAndPositionItems(
                        1,
                        &p,
                        Some(pt),
                        SVSI_POSITIONITEM.0 as u32,
                    ) {
                        Ok(()) => ok_count += 1,
                        Err(e) => last_err = Some(format!("アイコン位置の設定に失敗しました: {}", e)),
                    }
                }
                (ok_count, false, if ok_count == 0 { last_err } else { None })
            }
        };

        if let Some(lv) = lv_hwnd {
            SendMessageW(lv, WM_SETREDRAW, WPARAM(1), LPARAM(0));
            let _ = InvalidateRect(lv, None, true);
        }

        for p in pidls {
            CoTaskMemFree(Some(p as *const _));
        }

        if let Some(err) = final_err {
            return Err(err);
        }

        Ok(BatchMoveResult {
            requested: moves.len(),
            applied,
            missing,
            used_batch_api,
        })
    }
}

/// Windows のデスクトップ「アイコンの自動整列」(`FWF_AUTOARRANGE`) をオン／オフ切り替える。
/// 切り替え後にフラグを再読み取りし、期待した状態になったか検証する。
pub fn set_auto_arrange(enabled: bool) -> Result<bool, String> {
    let handles = acquire_desktop_handles()?;
    let fv2 = handles
        .folder_view2
        .as_ref()
        .ok_or_else(|| "IFolderView2 が利用できませんでした。".to_string())?;

    let mask = FWF_AUTOARRANGE.0 as u32;
    let flags = if enabled { mask } else { 0 };

    unsafe {
        fv2.SetCurrentFolderFlags(mask, flags)
            .map_err(|e| format!("自動整列の切り替えに失敗しました: {}", e))?;

        let after = fv2
            .GetCurrentFolderFlags()
            .map_err(|e| format!("切り替え後の状態確認に失敗しました: {}", e))?;
        let now_enabled = (after & mask) != 0;
        Ok(now_enabled == enabled)
    }
}

/// デスクトップビューの状態（自動整列・格子揃え・間隔・アイコンサイズ・ListView座標など）を取得する。
pub fn get_desktop_view_info() -> Result<DesktopViewInfo, String> {
    let handles = acquire_desktop_handles()?;
    unsafe {
        let item_count = handles
            .folder_view
            .ItemCount(SVGIO_ALLVIEW)
            .unwrap_or(0);

        let folder_flags = handles
            .folder_view2
            .as_ref()
            .and_then(|fv2| fv2.GetCurrentFolderFlags().ok())
            .unwrap_or(0);

        let auto_arrange = (folder_flags & (FWF_AUTOARRANGE.0 as u32)) != 0;
        let snap_to_grid = (folder_flags & (FWF_SNAPTOGRID.0 as u32)) != 0;

        let mut spacing = POINT::default();
        let _ = handles.folder_view.GetSpacing(&mut spacing);

        let mut icon_size = 48i32;
        if let Some(fv2) = handles.folder_view2.as_ref() {
            let mut mode = FOLDERVIEWMODE::default();
            let mut sz = 0i32;
            if fv2.GetViewModeAndIconSize(&mut mode, &mut sz).is_ok() && sz > 0 {
                icon_size = sz;
            }
        }

        let sv_hwnd = handles.shell_view.GetWindow().unwrap_or_default();
        let lv_hwnd = find_listview_under(sv_hwnd);
        let lv_rect = lv_hwnd.and_then(|h| {
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_ok() {
                Some((r.left, r.top, r.right, r.bottom))
            } else {
                None
            }
        });

        let virtual_screen = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );

        Ok(DesktopViewInfo {
            item_count,
            folder_flags,
            auto_arrange,
            snap_to_grid,
            spacing_cx: spacing.x,
            spacing_cy: spacing.y,
            icon_size,
            shell_view_hwnd: sv_hwnd.0 as isize,
            listview_hwnd: lv_hwnd.map(|h| h.0 as isize),
            listview_rect: lv_rect,
            virtual_screen,
        })
    }
}

/// デスクトップアイコンの名前変更（インライン編集）が行われている場合、その Edit コントロールの HWND を返す。
pub fn get_desktop_edit_control() -> Option<isize> {
    let handles = acquire_desktop_handles().ok()?;
    unsafe {
        let sv_hwnd = handles.shell_view.GetWindow().ok()?;
        let lv_hwnd = find_listview_under(sv_hwnd)?;
        let res = SendMessageW(lv_hwnd, LVM_GETEDITCONTROL, WPARAM(0), LPARAM(0));
        if res.0 != 0 {
            Some(res.0)
        } else {
            None
        }
    }
}
