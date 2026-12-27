use iconcorner::align::{apply_snapshot_restore, build_full_align_plan, capture_snapshot};
use iconcorner::desktop;
use iconcorner::layout::{Corner, Direction};
use iconcorner::monitor;
use iconcorner::settings::{AppSettings, MonitorAlignSettings};
use iconcorner::snapshot::{load_snapshot, save_snapshot, LayoutSnapshot};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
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

fn wait_for_icons(paths: &[PathBuf], timeout: Duration) -> Result<Vec<desktop::DesktopIcon>, String> {
    let targets: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .collect();
    let start = Instant::now();
    while start.elapsed() < timeout {
        let icons = desktop::list_desktop_icons()?;
        let found: Vec<_> = icons
            .iter()
            .filter(|ic| targets.contains(&ic.parsing_name.to_ascii_lowercase()))
            .cloned()
            .collect();
        if found.len() == targets.len() {
            return Ok(found);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("Timed out waiting for temp icons to appear".into())
}

fn diff_against_snapshot(snap: &LayoutSnapshot, now: &[desktop::DesktopIcon]) -> (usize, Vec<String>) {
    let map: HashMap<String, (i32, i32)> = now
        .iter()
        .map(|i| (i.parsing_name.to_ascii_lowercase(), (i.x, i.y)))
        .collect();
    let mut matched = 0usize;
    let mut diffs = Vec::new();
    for e in &snap.icons {
        let k = e.parsing_name.to_ascii_lowercase();
        match map.get(&k) {
            Some(&(x, y)) if x == e.x && y == e.y => matched += 1,
            Some(&(x, y)) => diffs.push(format!(
                "MISMATCH {}: expected ({},{}) got ({},{})",
                e.display_name, e.x, e.y, x, y
            )),
            None => diffs.push(format!("MISSING {}", e.display_name)),
        }
    }
    (matched, diffs)
}

fn run_stage1_temp() {
    println!("=== STAGE 1: Small-Scale Snapshot Save / Batch Move / Restore (3 Temp Icons) ===");
    let desktop_dir = get_desktop_dir();
    let snap_file = std::env::temp_dir().join("iconcorner_stage1_snap.json");
    let mut guard = TempGuard(vec![snap_file.clone()]);

    let tmp_paths: Vec<PathBuf> = (1..=3)
        .map(|i| desktop_dir.join(format!("IconCorner_stage1_tmp_{}.txt", i)))
        .collect();
    for p in &tmp_paths {
        let _ = fs::remove_file(p);
        guard.0.push(p.clone());
        fs::write(p, "stage1 temp").expect("write temp");
    }

    let created = wait_for_icons(&tmp_paths, Duration::from_secs(6)).expect("wait temp icons");
    println!("Created {} temp icons:", created.len());
    for ic in &created {
        println!("  {} at ({}, {})", ic.display_name, ic.x, ic.y);
    }

    // 既存含む全アイコンのスナップショットを保存
    let before_all = desktop::list_desktop_icons().expect("list before");
    let snap = capture_snapshot(&before_all);
    save_snapshot(&snap, &snap_file).expect("save snap");
    let snap_bytes_before = fs::read(&snap_file).expect("read snap bytes");

    // 右端の空きマス 3 箇所へ一括移動（18列目: x = 26 + 18*101 = 1844）
    let targets = [(1844, 2), (1844, 103), (1844, 204)];
    let moves: Vec<(String, i32, i32)> = created
        .iter()
        .zip(targets.iter())
        .map(|(ic, &(tx, ty))| (ic.parsing_name.clone(), tx, ty))
        .collect();

    let t0 = Instant::now();
    let batch = desktop::set_icon_positions_batch(&moves).expect("batch move");
    println!(
        "Batch move result: requested={} applied={} missing={} used_batch_api={} elapsed={}ms",
        batch.requested,
        batch.applied,
        batch.missing,
        batch.used_batch_api,
        t0.elapsed().as_millis()
    );

    thread::sleep(Duration::from_millis(300));
    let after_move = desktop::list_desktop_icons().expect("list after move");
    for (ic, &(tx, ty)) in created.iter().zip(targets.iter()) {
        if let Some(cur) = after_move
            .iter()
            .find(|i| i.parsing_name.eq_ignore_ascii_case(&ic.parsing_name))
        {
            println!(
                "  After move: {} expected=({},{}) actual=({},{})",
                cur.display_name, tx, ty, cur.x, cur.y
            );
        }
    }

    // スナップショットから復元
    let loaded = load_snapshot(&snap_file)
        .expect("load snap")
        .expect("snap exists");
    let t1 = Instant::now();
    let restore = apply_snapshot_restore(&loaded).expect("restore");
    println!(
        "Restore result: total={} moved={} already={} missing={} used_batch_api={} elapsed={}ms",
        restore.total_in_snapshot,
        restore.moved,
        restore.already_in_place,
        restore.skipped_missing,
        restore.used_batch_api,
        t1.elapsed().as_millis()
    );

    thread::sleep(Duration::from_millis(300));
    let after_restore = desktop::list_desktop_icons().expect("list after restore");
    let (matched, diffs) = diff_against_snapshot(&loaded, &after_restore);
    let snap_bytes_after = fs::read(&snap_file).expect("read snap bytes after");

    println!(
        "Verification: matched={}/{} diffs={} snapshot_unchanged={}",
        matched,
        loaded.icons.len(),
        diffs.len(),
        snap_bytes_before == snap_bytes_after
    );
    for d in &diffs {
        println!("  {}", d);
    }
    drop(guard);
    println!("Stage 1 cleaned up.");
}

fn run_stage2_full_roundtrip() {
    println!("=== STAGE 2: Full Desktop Align (TopRight/Vertical) -> Restore Roundtrip ===");
    let snap_file = std::env::temp_dir().join("iconcorner_stage2_snap.json");
    let _guard = TempGuard(vec![snap_file.clone()]);

    let view_info = desktop::get_desktop_view_info().expect("view_info");
    let monitors = monitor::enumerate_monitors();
    let before_icons = desktop::list_desktop_icons().expect("list before");
    let snap = capture_snapshot(&before_icons);
    save_snapshot(&snap, &snap_file).expect("save snap");

    // 右上・縦優先で全体整列の計画を作成
    let mut settings = AppSettings::default();
    if let Some(m) = monitors.first() {
        settings.set_monitor_settings(
            &m.id,
            MonitorAlignSettings {
                corner: Corner::TopRight,
                direction: Direction::VerticalFirst,
            },
        );
    }

    let plan = build_full_align_plan(&settings, &monitors, &before_icons, &view_info);
    let log_str = plan.format_plan_log();
    let log_lines: Vec<&str> = log_str.lines().collect();
    println!("Plan log (first 8 lines of {}):", log_lines.len());
    for l in log_lines.iter().take(8) {
        println!("  {}", l);
    }

    let moves = plan.all_moves();
    let t0 = Instant::now();
    let batch = desktop::set_icon_positions_batch(&moves).expect("full batch move");
    println!(
        "Full align applied: requested={} applied={} missing={} used_batch_api={} overflow={} elapsed={}ms",
        batch.requested,
        batch.applied,
        batch.missing,
        batch.used_batch_api,
        plan.total_overflow(),
        t0.elapsed().as_millis()
    );

    thread::sleep(Duration::from_millis(500));
    let aligned_icons = desktop::list_desktop_icons().expect("list after align");
    let min_x = aligned_icons.iter().map(|i| i.x).min().unwrap_or(0);
    let max_x = aligned_icons.iter().map(|i| i.x).max().unwrap_or(0);
    let min_y = aligned_icons.iter().map(|i| i.y).min().unwrap_or(0);
    let max_y = aligned_icons.iter().map(|i| i.y).max().unwrap_or(0);
    println!(
        "After TopRight align bounds: x=[{}..{}], y=[{}..{}] (count={})",
        min_x,
        max_x,
        min_y,
        max_y,
        aligned_icons.len()
    );

    // 計画通りの座標に実際に移動したか全件照合
    let aligned_map: HashMap<String, (i32, i32)> = aligned_icons
        .iter()
        .map(|i| (i.parsing_name.to_ascii_lowercase(), (i.x, i.y)))
        .collect();
    let mut plan_exact = 0usize;
    let mut plan_diff = 0usize;
    for (id, tx, ty) in &moves {
        if aligned_map.get(&id.to_ascii_lowercase()) == Some(&(*tx, *ty)) {
            plan_exact += 1;
        } else {
            plan_diff += 1;
        }
    }
    println!(
        "Plan position exact match: {}/{} (diffs={})",
        plan_exact,
        moves.len(),
        plan_diff
    );

    // 直ちに直前の配置へ戻す
    let loaded = load_snapshot(&snap_file)
        .expect("load snap")
        .expect("snap exists");
    let t1 = Instant::now();
    let restore = apply_snapshot_restore(&loaded).expect("restore");
    println!(
        "Restore applied: moved={} already={} missing={} used_batch_api={} elapsed={}ms",
        restore.moved,
        restore.already_in_place,
        restore.skipped_missing,
        restore.used_batch_api,
        t1.elapsed().as_millis()
    );

    thread::sleep(Duration::from_millis(500));
    let restored_icons = desktop::list_desktop_icons().expect("list restored");
    let (matched, diffs) = diff_against_snapshot(&loaded, &restored_icons);
    println!(
        "Roundtrip restore verification: matched={}/{} diffs={}",
        matched,
        loaded.icons.len(),
        diffs.len()
    );
    for d in diffs.iter().take(10) {
        println!("  {}", d);
    }
}

fn run_stage3_auto_arrange() {
    println!("=== STAGE 3: Auto-Arrange Flag Toggle & Temp Icon Position Probe ===");
    let desktop_dir = get_desktop_dir();
    let tmp_path = desktop_dir.join("IconCorner_aa_probe.txt");
    let guard = TempGuard(vec![tmp_path.clone()]);

    let initial_info = desktop::get_desktop_view_info().expect("initial view info");
    let initial_icons = desktop::list_desktop_icons().expect("initial icons");
    let backup = capture_snapshot(&initial_icons);
    println!(
        "Initial state: auto_arrange={} snap_to_grid={} icon_count={}",
        initial_info.auto_arrange, initial_info.snap_to_grid, initial_icons.len()
    );

    let _ = fs::remove_file(&tmp_path);
    fs::write(&tmp_path, "auto-arrange probe").expect("write aa temp");
    let created = wait_for_icons(std::slice::from_ref(&tmp_path), Duration::from_secs(6))
        .expect("wait aa temp");
    let tmp_ic = &created[0];
    println!(
        "Created temp icon '{}' at ({}, {})",
        tmp_ic.display_name, tmp_ic.x, tmp_ic.y
    );

    // 1. API で auto_arrange をオンにできるか検証
    match desktop::set_auto_arrange(true) {
        Ok(ok) => println!("set_auto_arrange(true) -> Ok({})", ok),
        Err(e) => println!("set_auto_arrange(true) -> Err({})", e),
    }
    thread::sleep(Duration::from_millis(400));
    let on_info = desktop::get_desktop_view_info().expect("info after on");
    println!(
        "After turning ON: auto_arrange={} flags=0x{:08X}",
        on_info.auto_arrange, on_info.folder_flags
    );

    // 2. auto_arrange オンの状態で一時アイコンの移動を試行
    let before_try = desktop::list_desktop_icons()
        .ok()
        .and_then(|v| {
            v.into_iter()
                .find(|i| i.parsing_name.eq_ignore_ascii_case(&tmp_ic.parsing_name))
        });
    if let Some(ref ic) = before_try {
        println!("Temp icon pos while auto_arrange=ON: ({}, {})", ic.x, ic.y);
    }
    let target = (1844, 911);
    let move_res = desktop::set_icon_position(&tmp_ic.parsing_name, target.0, target.1);
    println!(
        "set_icon_position({}, {}) while auto_arrange=ON -> {:?}",
        target.0, target.1, move_res
    );
    thread::sleep(Duration::from_millis(500));
    let after_try = desktop::list_desktop_icons()
        .ok()
        .and_then(|v| {
            v.into_iter()
                .find(|i| i.parsing_name.eq_ignore_ascii_case(&tmp_ic.parsing_name))
        });
    if let Some(ref ic) = after_try {
        println!("Temp icon pos 500ms after move attempt: ({}, {})", ic.x, ic.y);
    }

    // 3. API で auto_arrange をオフに戻せるか検証
    match desktop::set_auto_arrange(initial_info.auto_arrange) {
        Ok(ok) => println!("set_auto_arrange({}) -> Ok({})", initial_info.auto_arrange, ok),
        Err(e) => println!("set_auto_arrange({}) -> Err({})", initial_info.auto_arrange, e),
    }
    thread::sleep(Duration::from_millis(400));
    let off_info = desktop::get_desktop_view_info().expect("info after off");
    println!(
        "After restoring flag: auto_arrange={} flags=0x{:08X}",
        off_info.auto_arrange, off_info.folder_flags
    );

    // 一時ファイルを削除し、既存アイコンの座標をバックアップから完全復元
    drop(guard);
    thread::sleep(Duration::from_millis(1200));
    let restore = apply_snapshot_restore(&backup).expect("restore backup");
    thread::sleep(Duration::from_millis(500));
    let final_icons = desktop::list_desktop_icons().expect("final icons");
    let (matched, diffs) = diff_against_snapshot(&backup, &final_icons);
    println!(
        "Backup restore after Stage 3: moved={} matched={}/{} diffs={}",
        restore.moved,
        matched,
        backup.icons.len(),
        diffs.len()
    );
    for d in diffs.iter().take(10) {
        println!("  {}", d);
    }
}

fn main() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let arg = std::env::args().nth(1).unwrap_or_default();
    match arg.as_str() {
        "--dump-icons" => {
            let mut icons = desktop::list_desktop_icons().expect("list icons");
            icons.sort_by(|a, b| a.parsing_name.cmp(&b.parsing_name));
            for ic in icons {
                println!("{}|{}|{}", ic.parsing_name, ic.x, ic.y);
            }
        }
        "--stage1-temp" => run_stage1_temp(),
        "--stage2-full-roundtrip" => run_stage2_full_roundtrip(),
        "--stage3-auto-arrange" => run_stage3_auto_arrange(),
        _ => {
            println!("Usage: align_verify [--stage1-temp | --stage2-full-roundtrip | --stage3-auto-arrange]");
        }
    }

    unsafe {
        CoUninitialize();
    }
}
