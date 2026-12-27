use iconcorner::align::{apply_snapshot_restore, capture_snapshot};
use iconcorner::desktop;
use iconcorner::fs_watch::{DesktopFolderWatcher, FsWatchEvent};
use iconcorner::layout::{Corner, Direction};
use iconcorner::monitor;
use iconcorner::mouse_track::current_cursor_pos;
use iconcorner::settings::{AppSettings, DragBehavior, MonitorAlignSettings};
use iconcorner::watcher::{
    MouseButtonHistory, NewIconWatcher, WatcherNotification,
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

struct TempGuard(Vec<PathBuf>);
impl Drop for TempGuard {
    fn drop(&mut self) {
        for p in &self.0 {
            if p.exists() {
                let _ = fs::remove_file(p);
            }
        }
    }
}

fn get_desktop_dir() -> PathBuf {
    unsafe {
        let pwstr = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None)
            .expect("SHGetKnownFolderPath failed");
        let s = pwstr.to_string().unwrap_or_default();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        PathBuf::from(s)
    }
}

fn get_icon_pos(path: &Path) -> Option<(i32, i32)> {
    let target = path.to_string_lossy().to_ascii_lowercase();
    desktop::list_desktop_icons().ok()?.into_iter().find_map(|i| {
        if i.parsing_name.to_ascii_lowercase() == target {
            Some((i.x, i.y))
        } else {
            None
        }
    })
}

fn check_existing_unchanged(
    existing_before: &HashMap<String, (i32, i32)>,
    label: &str,
) -> usize {
    let now = desktop::list_desktop_icons().expect("list icons");
    let now_map: HashMap<String, (i32, i32)> = now
        .iter()
        .map(|i| (i.parsing_name.to_ascii_lowercase(), (i.x, i.y)))
        .collect();
    let mut moved = 0usize;
    for (k, &(bx, by)) in existing_before {
        match now_map.get(k) {
            Some(&(nx, ny)) if nx == bx && ny == by => {}
            Some(&(nx, ny)) => {
                println!("  [WARN] Existing moved ({}): {} ({},{}) -> ({},{})", label, k, bx, by, nx, ny);
                moved += 1;
            }
            None => {
                println!("  [WARN] Existing missing ({}): {}", label, k);
                moved += 1;
            }
        }
    }
    println!(
        "  Existing icons check [{}]: {}/{} unchanged (diffs={})",
        label,
        existing_before.len() - moved,
        existing_before.len(),
        moved
    );
    moved
}

fn pump_watcher(
    watcher: &mut NewIconWatcher,
    fs_watcher: &DesktopFolderWatcher,
    settings: &AppSettings,
    paused: bool,
    duration: Duration,
) -> (usize, Vec<WatcherNotification>) {
    let start = Instant::now();
    let mut total_placed = 0usize;
    let mut notifs = Vec::new();
    while start.elapsed() < duration {
        for ev in fs_watcher.drain_events() {
            match ev {
                FsWatchEvent::RenamedNew(p) => watcher.record_fs_rename(&p),
                FsWatchEvent::Added(p) => watcher.record_fs_added(&p),
                FsWatchEvent::Removed(_) => {}
            }
        }
        let cursor = current_cursor_pos();
        let outcome = watcher.tick(
            settings,
            paused,
            true,
            cursor,
            MouseButtonHistory::default(),
        );
        total_placed += outcome.placed_count;
        for line in outcome.decision_logs {
            println!("    {}", line);
        }
        notifs.extend(outcome.notifications);
        thread::sleep(Duration::from_millis(250));
    }
    (total_placed, notifs)
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    println!("=== IconCorner New-Icon Watcher Real-Machine Verification ===");

    let desktop_dir = get_desktop_dir();
    let monitors = monitor::enumerate_monitors();
    let primary_id = monitors
        .first()
        .map(|m| m.id.clone())
        .unwrap_or_else(|| "\\\\.\\DISPLAY1".to_string());

    let mut settings = AppSettings::default();
    settings.set_monitor_settings(
        &primary_id,
        MonitorAlignSettings {
            corner: Corner::TopRight,
            direction: Direction::VerticalFirst,
        },
    );
    settings.new_file_monitor = Some(primary_id.clone());
    settings.drag_behavior = DragBehavior::KeepPosition;

    let initial_info = desktop::get_desktop_view_info().expect("view_info");
    let initial_icons = desktop::list_desktop_icons().expect("initial icons");
    let backup_snap = capture_snapshot(&initial_icons);
    let existing_map: HashMap<String, (i32, i32)> = initial_icons
        .iter()
        .map(|i| (i.parsing_name.to_ascii_lowercase(), (i.x, i.y)))
        .collect();
    println!(
        "Initial baseline: {} icons, auto_arrange={}, target={} (TopRight/VerticalFirst)",
        initial_icons.len(),
        initial_info.auto_arrange,
        primary_id
    );

    let fs_watcher = DesktopFolderWatcher::start(None, 0).expect("fs_watcher");
    let mut watcher = NewIconWatcher::new();
    let base_cnt = watcher.sync_baseline_now().expect("sync baseline");
    println!("Watcher initialized with {} baseline icons.", base_cnt);

    let mut guard = TempGuard(Vec::new());
    let mut all_ok = true;

    // ------------------------------------------------------------------
    // Test 1: 単一ファイル作成 → 右上1番目 (1844, 2)
    // ------------------------------------------------------------------
    println!("\n[Test 1] Single file create:");
    let f_create = desktop_dir.join("IconCorner_wv_create.txt");
    guard.0.push(f_create.clone());
    let _ = fs::remove_file(&f_create);
    fs::write(&f_create, "create").expect("write f_create");
    let (placed, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(3000));
    let pos1 = get_icon_pos(&f_create);
    println!("  placed={}, final_pos={:?} (expected Some((1844, 2)))", placed, pos1);
    if pos1 != Some((1844, 2)) {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 2: 別フォルダーからコピー → 右上2番目 (1844, 103)
    // ------------------------------------------------------------------
    println!("\n[Test 2] Copy from temp dir:");
    let f_src = std::env::temp_dir().join("IconCorner_wv_src.txt");
    let f_copy = desktop_dir.join("IconCorner_wv_copy.txt");
    guard.0.push(f_src.clone());
    guard.0.push(f_copy.clone());
    fs::write(&f_src, "copy").expect("write f_src");
    let _ = fs::remove_file(&f_copy);
    fs::copy(&f_src, &f_copy).expect("copy");
    let (placed, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(3000));
    let pos2 = get_icon_pos(&f_copy);
    println!("  placed={}, final_pos={:?} (expected Some((1844, 103)))", placed, pos2);
    if pos2 != Some((1844, 103)) {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 3: 改名（create -> renamed）で位置が動かないこと
    // ------------------------------------------------------------------
    println!("\n[Test 3] Rename existing temp icon (must stay at (1844, 2)):");
    let f_renamed = desktop_dir.join("IconCorner_wv_renamed.txt");
    guard.0.push(f_renamed.clone());
    let _ = fs::remove_file(&f_renamed);
    fs::rename(&f_create, &f_renamed).expect("rename");
    let (placed, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(3000));
    let pos_ren = get_icon_pos(&f_renamed);
    println!("  placed={}, pos_after_rename={:?} (expected placed=0, pos=Some((1844, 2)))", placed, pos_ren);
    if placed != 0 || pos_ren != Some((1844, 2)) {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 4: 削除して空いた (1844, 2) に次の新規が入ること
    // ------------------------------------------------------------------
    println!("\n[Test 4] Delete (1844, 2) then create new file (must fill (1844, 2)):");
    fs::remove_file(&f_renamed).expect("remove renamed");
    // 削除が IFolderView に反映され基準から外れるのを待つ
    let _ = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(2200));
    let f_refill = desktop_dir.join("IconCorner_wv_refill.txt");
    guard.0.push(f_refill.clone());
    fs::write(&f_refill, "refill").expect("write refill");
    let (placed, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(3000));
    let pos_refill = get_icon_pos(&f_refill);
    let pos_copy_still = get_icon_pos(&f_copy);
    println!(
        "  placed={}, refill_pos={:?} (expected Some((1844, 2))), copy_still={:?}",
        placed, pos_refill, pos_copy_still
    );
    if pos_refill != Some((1844, 2)) || pos_copy_still != Some((1844, 103)) {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 5: 5 個の連続作成 → 右上 3〜7 番目 (1844, 204..608) へ重複なく配置
    // ------------------------------------------------------------------
    println!("\n[Test 5] Burst create 5 files:");
    let mut batch_files = Vec::new();
    for i in 1..=5 {
        let p = desktop_dir.join(format!("IconCorner_wv_batch_{}.txt", i));
        guard.0.push(p.clone());
        let _ = fs::remove_file(&p);
        fs::write(&p, format!("batch {}", i)).expect("write batch");
        batch_files.push(p);
        thread::sleep(Duration::from_millis(40));
    }
    let (placed, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(4500));
    let mut batch_positions = Vec::new();
    for p in &batch_files {
        let pos = get_icon_pos(p);
        println!("  {} -> {:?}", p.file_name().unwrap().to_string_lossy(), pos);
        batch_positions.push(pos);
    }
    let expected_set: std::collections::HashSet<(i32, i32)> = [
        (1844, 204),
        (1844, 305),
        (1844, 406),
        (1844, 507),
        (1844, 608),
    ]
    .into_iter()
    .collect();
    let actual_set: std::collections::HashSet<(i32, i32)> =
        batch_positions.iter().flatten().copied().collect();
    println!("  placed={}, unique_expected_match={}", placed, actual_set == expected_set);
    if actual_set != expected_set {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 6: ダウンロード中間ファイル (.crdownload) は保留し、完了改名後に配置
    // ------------------------------------------------------------------
    println!("\n[Test 6] Temp intermediate file (.crdownload -> .txt):");
    let f_dl_tmp = desktop_dir.join("IconCorner_wv_dl.txt.crdownload");
    let f_dl_done = desktop_dir.join("IconCorner_wv_dl.txt");
    guard.0.push(f_dl_tmp.clone());
    guard.0.push(f_dl_done.clone());
    let _ = fs::remove_file(&f_dl_tmp);
    let _ = fs::remove_file(&f_dl_done);
    fs::write(&f_dl_tmp, "downloading...").expect("write dl tmp");
    let (placed_tmp, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(2500));
    let pos_dl_tmp = get_icon_pos(&f_dl_tmp);
    println!("  While .crdownload: placed={} (expected 0), pos={:?}", placed_tmp, pos_dl_tmp);
    fs::rename(&f_dl_tmp, &f_dl_done).expect("finish dl rename");
    let (placed_done, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(3000));
    let pos_dl_done = get_icon_pos(&f_dl_done);
    println!("  After rename to .txt: placed={}, final_pos={:?} (expected Some((1844, 709)))", placed_done, pos_dl_done);
    if placed_tmp != 0 || pos_dl_done != Some((1844, 709)) {
        all_ok = false;
    }

    // ------------------------------------------------------------------
    // Test 7: 一時停止中に作成 → 動かず、再開後も遡って動かないこと
    // ------------------------------------------------------------------
    println!("\n[Test 7] Create while paused -> must stay unmoved even after resume:");
    let f_paused = desktop_dir.join("IconCorner_wv_paused.txt");
    guard.0.push(f_paused.clone());
    let _ = fs::remove_file(&f_paused);
    fs::write(&f_paused, "paused").expect("write paused");
    let (placed_p, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, true, Duration::from_millis(2500));
    let pos_while_paused = get_icon_pos(&f_paused);
    println!("  While paused: placed={} (expected 0), pos={:?}", placed_p, pos_while_paused);
    // 再開操作と同等
    watcher.reset_after_resume();
    let _ = watcher.sync_baseline_now();
    let (placed_after, _) = pump_watcher(&mut watcher, &fs_watcher, &settings, false, Duration::from_millis(2000));
    let pos_after_resume = get_icon_pos(&f_paused);
    println!(
        "  After resume: placed={} (expected 0), pos={:?} (same={})",
        placed_after,
        pos_after_resume,
        pos_while_paused == pos_after_resume && pos_after_resume.is_some()
    );
    if placed_p != 0 || placed_after != 0 || pos_while_paused != pos_after_resume {
        all_ok = false;
    }

    // Tests 1-7 終了時点で既存 85 アイコンが 1px も動いていないことを検証
    if check_existing_unchanged(&existing_map, "After Tests 1-7") != 0 {
        all_ok = false;
    }

    // 一時ファイルを一旦すべて削除してクリーンにしてから Test 8 へ
    drop(guard);
    thread::sleep(Duration::from_millis(1800));
    let _ = watcher.sync_baseline_now();

    // ------------------------------------------------------------------
    // Test 8: 自動整列オン状態での新規ファイル作成（競合なし・通知は1回のみ）
    // ------------------------------------------------------------------
    println!("\n[Test 8] Auto-arrange ON with new files (no conflict, notify once):");
    let f_aa1 = desktop_dir.join("IconCorner_wv_aa_1.txt");
    let f_aa2 = desktop_dir.join("IconCorner_wv_aa_2.txt");
    let guard_aa = TempGuard(vec![f_aa1.clone(), f_aa2.clone()]);

    desktop::set_auto_arrange(true).expect("enable auto_arrange");
    thread::sleep(Duration::from_millis(400));

    fs::write(&f_aa1, "aa1").expect("write aa1");
    let mut aa_notifs = Vec::new();
    let mut aa_paused_flag = false;
    let mut aa_placed = 0usize;

    // 1個目のあと複数ティック回す（自動一時停止をシミュレートしつつ、仮に一時停止解除せずに呼び続けても1回しか通知しないことも確認）
    for i in 0..8 {
        if i == 3 {
            fs::write(&f_aa2, "aa2").expect("write aa2");
        }
        let outcome = watcher.tick(
            &settings,
            false, // paused=false のまま叩いても auto_arrange_notified で1回のみ通知されることを検証
            true,
            current_cursor_pos(),
            MouseButtonHistory::default(),
        );
        aa_placed += outcome.placed_count;
        if outcome.auto_paused_by_windows {
            aa_paused_flag = true;
        }
        aa_notifs.extend(outcome.notifications);
        thread::sleep(Duration::from_millis(300));
    }

    let aa_notif_count = aa_notifs
        .iter()
        .filter(|n| **n == WatcherNotification::AutoArrangePaused)
        .count();
    println!(
        "  auto_paused_by_windows={}, placed={} (expected 0), AutoArrangePaused notifications={} (expected 1)",
        aa_paused_flag, aa_placed, aa_notif_count
    );
    if !aa_paused_flag || aa_placed != 0 || aa_notif_count != 1 {
        all_ok = false;
    }

    // 自動整列を元の状態へ戻し、一時ファイル削除＋既存 85 アイコン復元
    desktop::set_auto_arrange(initial_info.auto_arrange).expect("restore auto_arrange");
    drop(guard_aa);
    thread::sleep(Duration::from_millis(1500));
    let restore = apply_snapshot_restore(&backup_snap).expect("restore backup");
    thread::sleep(Duration::from_millis(400));
    let final_info = desktop::get_desktop_view_info().expect("final view info");
    let final_diffs = check_existing_unchanged(&existing_map, "Final after Test 8 restore");
    println!(
        "  Restored auto_arrange={} (expected {}), restore_moved={}, final_diffs={}",
        final_info.auto_arrange, initial_info.auto_arrange, restore.moved, final_diffs
    );
    if final_info.auto_arrange != initial_info.auto_arrange || final_diffs != 0 {
        all_ok = false;
    }

    println!("\n=== ALL VERIFICATIONS PASSED: {} ===", all_ok);
    unsafe {
        CoUninitialize();
    }
    if !all_ok {
        std::process::exit(1);
    }
}
