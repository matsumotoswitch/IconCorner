use iconcorner::desktop;
use iconcorner::monitor;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, IShellWindows, SHGetKnownFolderPath, ShellWindows, KF_FLAG_DEFAULT,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

struct TempFileGuard(Vec<PathBuf>);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        for p in &self.0 {
            if p.exists() {
                let _ = fs::remove_file(p);
            }
        }
    }
}

fn get_desktop_dir() -> Result<PathBuf, String> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("デスクトップパスの取得に失敗: {}", e))?;
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        Ok(PathBuf::from(s))
    }
}

fn wait_for_icon(
    parsing_path: &Path,
    timeout: Duration,
) -> Option<(desktop::DesktopIcon, Duration)> {
    let target = parsing_path.to_string_lossy().to_string();
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Ok(icons) = desktop::list_desktop_icons() {
            if let Some(found) = icons
                .into_iter()
                .find(|ic| ic.parsing_name.eq_ignore_ascii_case(&target))
            {
                return Some((found, start.elapsed()));
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    None
}

fn find_free_test_position(
    icons: &[desktop::DesktopIcon],
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    step_x: i32,
    step_y: i32,
) -> (i32, i32) {
    let sx = step_x.max(80);
    let sy = step_y.max(100);
    // 右寄り・下寄りの空き候補を探索して既存アイコンと被らない座標を選ぶ
    for col_back in 1..6 {
        for row_back in 1..5 {
            let x = (work_right - sx * col_back).max(work_left + 40);
            let y = (work_bottom - sy * row_back).max(work_top + 40);
            let clash = icons
                .iter()
                .any(|ic| (ic.x - x).abs() < sx / 2 && (ic.y - y).abs() < sy / 2);
            if !clash {
                return (x, y);
            }
        }
    }
    (work_left + sx * 4, work_top + sy * 2)
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    println!("=== IconCorner Desktop Prototype Probe ===");

    // 1. モニター構成と DPI
    let monitors = monitor::enumerate_monitors();
    println!("\n[1] Monitors ({} detected):", monitors.len());
    for m in &monitors {
        println!(
            "  - {} [id={}] bounds=({},{})-({},{}) work=({},{})-({},{}) dpi={}x{}",
            m.display_name,
            m.id,
            m.bounds.left,
            m.bounds.top,
            m.bounds.right,
            m.bounds.bottom,
            m.work_area.left,
            m.work_area.top,
            m.work_area.right,
            m.work_area.bottom,
            m.dpi_x,
            m.dpi_y
        );
    }

    // 開いている ShellWindows 数も確認
    unsafe {
        if let Ok(sw) = CoCreateInstance::<_, IShellWindows>(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
        {
            if let Ok(cnt) = sw.Count() {
                println!("  Open IShellWindows (Explorer folders/IE) count: {}", cnt);
            }
        }
    }

    // 2. デスクトップビュー情報
    println!("\n[2] Desktop View Info:");
    let view_info = match desktop::get_desktop_view_info() {
        Ok(info) => {
            println!("  item_count     : {}", info.item_count);
            println!(
                "  folder_flags   : 0x{:08X} (auto_arrange={}, snap_to_grid={})",
                info.folder_flags, info.auto_arrange, info.snap_to_grid
            );
            println!("  spacing        : cx={}, cy={}", info.spacing_cx, info.spacing_cy);
            println!("  shell_view_hwnd: 0x{:X}", info.shell_view_hwnd);
            println!("  listview_hwnd  : {:?}", info.listview_hwnd.map(|h| format!("0x{:X}", h)));
            println!("  listview_rect  : {:?}", info.listview_rect);
            println!("  virtual_screen : {:?}", info.virtual_screen);
            println!(
                "  edit_control   : {:?}",
                desktop::get_desktop_edit_control()
            );
            Some(info)
        }
        Err(e) => {
            println!("  ERROR: {}", e);
            None
        }
    };

    // 3. アイコン一覧と現在位置の読み取り
    println!("\n[3] Existing Desktop Icons:");
    let initial_icons = match desktop::list_desktop_icons() {
        Ok(icons) => {
            println!("  Total read: {}", icons.len());
            for ic in icons.iter().take(10) {
                println!(
                    "    [#{:02}] ({:5}, {:5}) display=\"{}\" parsing=\"{}\"",
                    ic.index, ic.x, ic.y, ic.display_name, ic.parsing_name
                );
            }
            if icons.len() > 10 {
                println!("    ... ({} more icons omitted)", icons.len() - 10);
            }
            if !icons.is_empty() {
                let min_x = icons.iter().map(|i| i.x).min().unwrap();
                let max_x = icons.iter().map(|i| i.x).max().unwrap();
                let min_y = icons.iter().map(|i| i.y).min().unwrap();
                let max_y = icons.iter().map(|i| i.y).max().unwrap();
                println!("  Coordinate bounds: x=[{}..{}], y=[{}..{}]", min_x, max_x, min_y, max_y);
            }
            icons
        }
        Err(e) => {
            println!("  ERROR: {}", e);
            Vec::new()
        }
    };

    // 4. 一時ファイルを使った出現検知・位置書き換え・維持・リネーム検証
    println!("\n[4] Temp File Creation, Positioning & Persistence Probe:");
    let mut guard = TempFileGuard(Vec::new());
    match get_desktop_dir() {
        Ok(desktop_dir) => {
            println!("  Desktop dir: {}", desktop_dir.display());
            let probe_file = desktop_dir.join("IconCorner_probe_tmp.txt");
            let renamed_file = desktop_dir.join("IconCorner_probe_renamed.txt");
            guard.0.push(probe_file.clone());
            guard.0.push(renamed_file.clone());

            let _ = fs::remove_file(&probe_file);
            let _ = fs::remove_file(&renamed_file);

            let mut cur_pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cur_pt);
            }
            let lbtn = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) };
            let rbtn = unsafe { GetAsyncKeyState(VK_RBUTTON.0 as i32) };

            if let Err(e) = fs::write(&probe_file, "IconCorner prototype probe temp file") {
                println!("  ERROR creating temp file: {}", e);
            } else {
                println!(
                    "  Created temp file. cursor=({}, {}), lbtn=0x{:04X}, rbtn=0x{:04X}",
                    cur_pt.x, cur_pt.y, lbtn as u16, rbtn as u16
                );

                match wait_for_icon(&probe_file, Duration::from_secs(5)) {
                    Some((created_ic, elapsed)) => {
                        println!(
                            "  Appeared in IFolderView after {} ms at ({}, {}) [display=\"{}\"]",
                            elapsed.as_millis(),
                            created_ic.x,
                            created_ic.y,
                            created_ic.display_name
                        );

                        // 移動先を計算して書き込み
                        let primary = monitors.first();
                        let (wl, wt, wr, wb) = primary
                            .map(|m| {
                                (
                                    m.work_area.left,
                                    m.work_area.top,
                                    m.work_area.right,
                                    m.work_area.bottom,
                                )
                            })
                            .unwrap_or((0, 0, 1280, 720));
                        let (sx, sy) = view_info
                            .as_ref()
                            .map(|v| (v.spacing_cx, v.spacing_cy))
                            .unwrap_or((80, 100));
                        let (target_x, target_y) =
                            find_free_test_position(&initial_icons, wl, wt, wr, wb, sx, sy);

                        println!(
                            "  Attempting SelectAndPositionItems -> target=({}, {})",
                            target_x, target_y
                        );
                        match desktop::set_icon_position(
                            &created_ic.parsing_name,
                            target_x,
                            target_y,
                        ) {
                            Ok(true) => {
                                for wait_ms in [50u64, 500, 2000] {
                                    thread::sleep(Duration::from_millis(wait_ms));
                                    if let Ok(icons_now) = desktop::list_desktop_icons() {
                                        if let Some(now) = icons_now.iter().find(|i| {
                                            i.parsing_name
                                                .eq_ignore_ascii_case(&created_ic.parsing_name)
                                        }) {
                                            println!(
                                                "    After +{}ms: pos=({}, {}) (delta from target: dx={}, dy={})",
                                                wait_ms,
                                                now.x,
                                                now.y,
                                                now.x - target_x,
                                                now.y - target_y
                                            );
                                        }
                                    }
                                }

                                // 5. リネーム（MoveFile）前後での位置と見え方の検証
                                println!("\n[5] Rename Probe (fs::rename):");
                                if let Err(e) = fs::rename(&probe_file, &renamed_file) {
                                    println!("  ERROR renaming temp file: {}", e);
                                } else {
                                    match wait_for_icon(&renamed_file, Duration::from_secs(5)) {
                                        Some((ren_ic, ren_elapsed)) => {
                                            println!(
                                                "  Renamed item appeared after {} ms at ({}, {}) [display=\"{}\"]",
                                                ren_elapsed.as_millis(),
                                                ren_ic.x,
                                                ren_ic.y,
                                                ren_ic.display_name
                                            );
                                        }
                                        None => {
                                            println!("  Renamed item did NOT appear within 5s");
                                        }
                                    }
                                }
                            }
                            Ok(false) => println!("  set_icon_position returned Ok(false) (not found)"),
                            Err(e) => println!("  ERROR set_icon_position: {}", e),
                        }
                    }
                    None => {
                        println!("  Temp file did NOT appear in IFolderView within 5s");
                    }
                }
            }

            // 6. コピー配置の座標観測（新規作成との比較）
            println!("\n[6] Copy-from-Temp Placement Probe:");
            let src_tmp = std::env::temp_dir().join("IconCorner_probe_src.txt");
            let dst_copy = desktop_dir.join("IconCorner_probe_copy.txt");
            guard.0.push(src_tmp.clone());
            guard.0.push(dst_copy.clone());
            let _ = fs::write(&src_tmp, "copy probe");
            if fs::copy(&src_tmp, &dst_copy).is_ok() {
                if let Some((cp_ic, cp_elapsed)) = wait_for_icon(&dst_copy, Duration::from_secs(5)) {
                    println!(
                        "  Copied file appeared after {} ms at ({}, {})",
                        cp_elapsed.as_millis(),
                        cp_ic.x,
                        cp_ic.y
                    );
                } else {
                    println!("  Copied file did NOT appear within 5s");
                }
            }
        }
        Err(e) => println!("  ERROR: {}", e),
    }

    drop(guard);
    println!("\nCleaned up temporary probe files.");

    unsafe {
        CoUninitialize();
    }
}
