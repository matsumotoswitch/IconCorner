use crate::desktop::{self, BatchMoveResult, DesktopIcon, DesktopViewInfo};
use crate::layout::{
    assign_icons_to_monitors, compute_monitor_grid, plan_monitor_alignment, Corner, Direction,
    GridMetrics, GridSize, MonitorAlignPlan, MonitorRegion, PositionedIcon,
};
use crate::monitor::{self, MonitorInfo};
use crate::settings::AppSettings;
use crate::snapshot::{load_snapshot, save_snapshot, IconPositionEntry, LayoutSnapshot};
use crate::ui::{
    enter_modal_guard, show_info_message, show_warning_message, SharedAppState,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
#[cfg(debug_assertions)]
use windows::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONQUESTION, MB_YESNO,
};

/// 全体整列の起動契機
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignTrigger {
    Manual,
    Startup,
    SettingsChanged,
    DisplayChanged,
}

/// 1モニター分の計画と付帯情報
#[derive(Debug, Clone)]
pub struct PlannedMonitor {
    pub monitor_id: String,
    pub display_name: String,
    pub corner: Corner,
    pub direction: Direction,
    pub grid: GridSize,
    pub metrics: GridMetrics,
    pub plan: MonitorAlignPlan<String>,
}

/// 全モニター分の全体整列計画
#[derive(Debug, Clone)]
pub struct FullAlignPlan {
    pub monitors: Vec<PlannedMonitor>,
}

impl FullAlignPlan {
    pub fn all_moves(&self) -> Vec<(String, i32, i32)> {
        let mut out = Vec::new();
        for m in &self.monitors {
            for item in &m.plan.moves {
                out.push((item.id.clone(), item.to_x, item.to_y));
            }
        }
        out
    }

    pub fn total_overflow(&self) -> usize {
        self.monitors
            .iter()
            .map(|m| m.plan.overflow_ids.len())
            .sum()
    }

    /// 実行前の計画を人間が読めるデバッグログ文字列として整形する。
    pub fn format_plan_log(&self) -> String {
        let mut lines = Vec::new();
        lines.push("[IconCorner] Align Plan Summary:".to_string());
        for m in &self.monitors {
            lines.push(format!(
                "  Monitor '{}' [{}] corner={} dir={} grid={}x{} origin=({},{}) step=({},{}) moves={} unchanged={} excluded={} overflow={}",
                m.display_name,
                m.monitor_id,
                m.corner.label_ja(),
                m.direction.label_ja(),
                m.grid.cols,
                m.grid.rows,
                m.metrics.origin_x,
                m.metrics.origin_y,
                m.metrics.cell_width,
                m.metrics.cell_height,
                m.plan.moves.len(),
                m.plan.unchanged_count,
                m.plan.excluded_count,
                m.plan.overflow_ids.len(),
            ));
            for mv in &m.plan.moves {
                lines.push(format!(
                    "    MOVE ({},{}) -> ({},{}) [cell {},{}] {}",
                    mv.from_x, mv.from_y, mv.to_x, mv.to_y, mv.cell.col, mv.cell.row, mv.id
                ));
            }
            for ov in &m.plan.overflow_ids {
                lines.push(format!("    OVERFLOW (unmoved) {}", ov));
            }
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone)]
pub struct RestoreSummary {
    pub total_in_snapshot: usize,
    pub moved: usize,
    pub already_in_place: usize,
    pub skipped_missing: usize,
    pub used_batch_api: bool,
}

#[derive(Debug, Clone)]
pub enum AlignRunOutcome {
    Applied {
        batch: BatchMoveResult,
        overflow_count: usize,
    },
    AlreadyAligned,
    SkippedEditing,
    PausedByUser,
    AutoArrangeFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoArrangeOutcome {
    Ready,
    TurnedOff,
    PausedByUser,
    TurnOffFailed,
}

/// デバッグビルドでのみ `OutputDebugStringW` へ詳細ログを出力する。
/// リリースビルドではファイルパス等を含むデバッグ出力を一切行わない。
pub fn log_debug(text: &str) {
    #[cfg(debug_assertions)]
    {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push('\n' as u16);
        wide.push(0);
        unsafe {
            OutputDebugStringW(PCWSTR(wide.as_ptr()));
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = text;
    }
}

pub fn ask_yes_no(owner: HWND, shared: &Rc<RefCell<SharedAppState>>, title: &str, text: &str) -> bool {
    let _modal = enter_modal_guard(shared);
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let m: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let agreed = unsafe {
        MessageBoxW(
            owner,
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    };
    // モーダル表示中に終了要求が入っていた場合は「いいえ」扱いで中断する
    if shared.borrow().pending_exit {
        return false;
    }
    agreed
}

/// 復元する座標 `(x, y)`（ListView クライアント座標系）が現在の仮想スクリーン範囲内に収まるか検証する（純粋関数）。
pub fn is_restore_coord_within_virtual_screen(
    x: i32,
    y: i32,
    lv_off_x: i32,
    lv_off_y: i32,
    virtual_screen: (i32, i32, i32, i32),
) -> bool {
    let (vx, vy, vw, vh) = virtual_screen;
    if vw <= 0 || vh <= 0 {
        return false;
    }
    let sx = i64::from(x) + i64::from(lv_off_x);
    let sy = i64::from(y) + i64::from(lv_off_y);
    let min_x = i64::from(vx);
    let max_x = i64::from(vx) + i64::from(vw);
    let min_y = i64::from(vy);
    let max_y = i64::from(vy) + i64::from(vh);
    sx >= min_x && sx < max_x && sy >= min_y && sy < max_y
}

/// 現在のアイコン一覧からスナップショットを生成する。
pub fn capture_snapshot(icons: &[DesktopIcon]) -> LayoutSnapshot {
    let entries = icons
        .iter()
        .map(|ic| IconPositionEntry {
            parsing_name: ic.parsing_name.clone(),
            display_name: ic.display_name.clone(),
            x: ic.x,
            y: ic.y,
        })
        .collect();
    LayoutSnapshot::from_entries(entries)
}

/// 現在のデスクトップ状態と設定から、全体整列の計画を作成する（副作用なし）。
pub fn build_full_align_plan(
    settings: &AppSettings,
    monitors: &[MonitorInfo],
    icons: &[DesktopIcon],
    view_info: &DesktopViewInfo,
) -> FullAlignPlan {
    let (lv_off_x, lv_off_y) = view_info
        .listview_rect
        .map(|(l, t, _, _)| (l, t))
        .unwrap_or((view_info.virtual_screen.0, view_info.virtual_screen.1));

    let regions: Vec<MonitorRegion> = monitors
        .iter()
        .map(|m| MonitorRegion {
            id: m.id.clone(),
            is_primary: m.is_primary,
            bounds_left: m.bounds.left,
            bounds_top: m.bounds.top,
            bounds_right: m.bounds.right,
            bounds_bottom: m.bounds.bottom,
            work_left: m.work_area.left,
            work_top: m.work_area.top,
            work_right: m.work_area.right,
            work_bottom: m.work_area.bottom,
        })
        .collect();

    let positioned: Vec<PositionedIcon<String>> = icons
        .iter()
        .map(|ic| PositionedIcon {
            id: ic.parsing_name.clone(),
            x: ic.x,
            y: ic.y,
        })
        .collect();

    let half_icon = (view_info.icon_size / 2).max(16);
    let grouped = assign_icons_to_monitors(
        &positioned,
        &regions,
        lv_off_x,
        lv_off_y,
        half_icon,
        half_icon,
    );

    // 除外アイコン照合（HashSet で O(1)、parsing_name のみで照合）
    let excluded_lower = settings.excluded_set();
    let mut excluded_parsing: HashSet<String> = HashSet::new();
    for ic in icons {
        if !ic.parsing_name.is_empty()
            && excluded_lower.contains(&ic.parsing_name.to_ascii_lowercase())
        {
            excluded_parsing.insert(ic.parsing_name.clone());
        }
    }

    let spacing_x = view_info.spacing_cx.max(48);
    let spacing_y = view_info.spacing_cy.max(48);

    let mut planned_monitors = Vec::new();
    for m in monitors {
        let mon_icons = grouped.get(&m.id).cloned().unwrap_or_default();
        let cfg = settings.monitor_settings(&m.id);

        let work_left_client = m.work_area.left - lv_off_x;
        let work_top_client = m.work_area.top - lv_off_y;
        let (metrics, grid) = compute_monitor_grid(
            work_left_client,
            work_top_client,
            m.work_area.width(),
            m.work_area.height(),
            spacing_x,
            spacing_y,
            view_info.icon_size,
            &mon_icons,
        );

        let plan = plan_monitor_alignment(
            &mon_icons,
            &excluded_parsing,
            grid,
            metrics,
            cfg.corner,
            cfg.direction,
        );

        planned_monitors.push(PlannedMonitor {
            monitor_id: m.id.clone(),
            display_name: m.display_name.clone(),
            corner: cfg.corner,
            direction: cfg.direction,
            grid,
            metrics,
            plan,
        });
    }

    FullAlignPlan {
        monitors: planned_monitors,
    }
}

/// スナップショットから現在のデスクトップ上のアイコン位置を復元する。
/// 仮想スクリーン範囲外の異常な座標はスキップし、スナップショットファイル自体は変更しない。
pub fn apply_snapshot_restore(snapshot: &LayoutSnapshot) -> Result<RestoreSummary, String> {
    let view_info = desktop::get_desktop_view_info()?;
    let (lv_off_x, lv_off_y) = view_info
        .listview_rect
        .map(|(l, t, _, _)| (l, t))
        .unwrap_or((view_info.virtual_screen.0, view_info.virtual_screen.1));

    let current = desktop::list_desktop_icons()?;
    let mut current_map = std::collections::HashMap::with_capacity(current.len());
    for ic in &current {
        if !ic.parsing_name.is_empty() {
            current_map.insert(ic.parsing_name.to_ascii_lowercase(), (ic.x, ic.y));
        }
    }

    let mut moves = Vec::new();
    let mut already_in_place = 0usize;
    let mut skipped_missing = 0usize;

    for entry in &snapshot.icons {
        if entry.parsing_name.is_empty()
            || !is_restore_coord_within_virtual_screen(
                entry.x,
                entry.y,
                lv_off_x,
                lv_off_y,
                view_info.virtual_screen,
            )
        {
            skipped_missing += 1;
            continue;
        }
        let key = entry.parsing_name.to_ascii_lowercase();
        if let Some(&(cur_x, cur_y)) = current_map.get(&key) {
            if cur_x == entry.x && cur_y == entry.y {
                already_in_place += 1;
            } else {
                moves.push((entry.parsing_name.clone(), entry.x, entry.y));
            }
        } else {
            skipped_missing += 1;
        }
    }

    let batch = desktop::set_icon_positions_batch(&moves)?;

    Ok(RestoreSummary {
        total_in_snapshot: snapshot.icons.len(),
        moved: batch.applied,
        already_in_place,
        skipped_missing: skipped_missing + batch.missing,
        used_batch_api: batch.used_batch_api,
    })
}

/// Windows の「アイコンの自動整列」がオンかを確認し、オンなら利用者の同意を得てオフにする。
/// 同意が得られなければ一時停止状態に切り替える。
pub fn ensure_auto_arrange_off(
    owner: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
) -> Result<AutoArrangeOutcome, String> {
    let info = desktop::get_desktop_view_info()?;
    if !info.auto_arrange {
        return Ok(AutoArrangeOutcome::Ready);
    }

    let agreed = ask_yes_no(
        owner,
        shared,
        "Windows の自動整列がオンになっています",
        "現在、Windows の「アイコンの自動整列」がオンになっています。\n\
         このままでは、IconCorner で並べ替えても Windows が自動で元の位置へ戻してしまいます。\n\n\
         Windows の「アイコンの自動整列」をオフにして続けますか？\n\
         （「いいえ」を選ぶと、IconCorner は一時停止します）",
    );

    if shared.borrow().pending_exit {
        return Ok(AutoArrangeOutcome::PausedByUser);
    }

    if !agreed {
        shared.borrow_mut().paused = true;
        show_info_message(
            owner,
            shared,
            "IconCorner を一時停止しました",
            "Windows の自動整列をそのままにするため、IconCorner を一時停止しました。\n\
             トレイアイコンのメニューからいつでも再開できます。",
        );
        return Ok(AutoArrangeOutcome::PausedByUser);
    }

    match desktop::set_auto_arrange(false) {
        Ok(true) => Ok(AutoArrangeOutcome::TurnedOff),
        Ok(false) | Err(_) => {
            shared.borrow_mut().paused = true;
            show_warning_message(
                owner,
                shared,
                "自動整列を自動でオフにできませんでした",
                "Windows の「アイコンの自動整列」を自動でオフにできませんでした。\n\
                 お手数ですが、次の手順でオフにしてから IconCorner を再開してください。\n\n\
                 1. デスクトップの何もない場所を右クリック\n\
                 2. 「表示」にカーソルを合わせる\n\
                 3. 「アイコンの自動整列」をクリックしてチェックを外す",
            );
            Ok(AutoArrangeOutcome::TurnOffFailed)
        }
    }
}

/// 全体整列を実行する。
pub fn execute_full_align(
    owner: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
    trigger: AlignTrigger,
) -> Result<AlignRunOutcome, String> {
    // 名前変更中のアイコンがある間は整列しない
    if desktop::get_desktop_edit_control().is_some() {
        if trigger == AlignTrigger::Manual {
            show_info_message(
                owner,
                shared,
                "名前の変更中です",
                "デスクトップ上でアイコンの名前を変更している途中です。\n\
                 名前の変更を確定してから、もう一度「今すぐ整列」を実行してください。",
            );
        }
        return Ok(AlignRunOutcome::SkippedEditing);
    }

    match ensure_auto_arrange_off(owner, shared)? {
        AutoArrangeOutcome::Ready | AutoArrangeOutcome::TurnedOff => {}
        AutoArrangeOutcome::PausedByUser => return Ok(AlignRunOutcome::PausedByUser),
        AutoArrangeOutcome::TurnOffFailed => return Ok(AlignRunOutcome::AutoArrangeFailed),
    }

    let view_info = desktop::get_desktop_view_info()?;
    let monitors = monitor::enumerate_monitors();
    let icons = desktop::list_desktop_icons()?;

    let (settings_clone, snapshot_path) = {
        let sh = shared.borrow();
        let snap_path = sh.paths.snapshot_path_for(sh.settings.storage_location);
        (sh.settings.clone(), snap_path)
    };

    let plan = build_full_align_plan(&settings_clone, &monitors, &icons, &view_info);
    log_debug(&plan.format_plan_log());

    let moves = plan.all_moves();
    let overflow_count = plan.total_overflow();

    if moves.is_empty() {
        if overflow_count > 0 {
            show_info_message(
                owner,
                shared,
                "画面に収まりきらないアイコンがあります",
                &format!(
                    "画面の空きが足りないため、{} 個のアイコンは動かさずにそのまま残しました。",
                    overflow_count
                ),
            );
        }
        return Ok(AlignRunOutcome::AlreadyAligned);
    }

    // 実際に移動する直前に全アイコンの配置を 1 世代だけ保存する（保存先が取得できた場合）
    if let Some(ref snap_path) = snapshot_path {
        let snapshot = capture_snapshot(&icons);
        save_snapshot(&snapshot, snap_path)?;
    }

    let batch = desktop::set_icon_positions_batch(&moves)?;

    if overflow_count > 0 {
        show_info_message(
            owner,
            shared,
            "画面に収まりきらないアイコンがあります",
            &format!(
                "画面の空きが足りないため、{} 個のアイコンは動かさずにそのまま残しました。",
                overflow_count
            ),
        );
    }

    Ok(AlignRunOutcome::Applied {
        batch,
        overflow_count,
    })
}

/// 直前の配置へ戻す。
pub fn execute_restore_last_layout(
    owner: HWND,
    shared: &Rc<RefCell<SharedAppState>>,
) -> Result<(), String> {
    if desktop::get_desktop_edit_control().is_some() {
        show_info_message(
            owner,
            shared,
            "名前の変更中です",
            "デスクトップ上でアイコンの名前を変更している途中です。\n\
             名前の変更を確定してから、もう一度実行してください。",
        );
        return Ok(());
    }

    let snapshot_path = {
        let sh = shared.borrow();
        sh.paths.snapshot_path_for(sh.settings.storage_location)
    };

    let Some(snap_path) = snapshot_path else {
        show_info_message(
            owner,
            shared,
            "直前の配置に戻す",
            "設定フォルダーを取得できないため、直前の配置を読み込めませんでした。",
        );
        return Ok(());
    };

    let Some(snapshot) = load_snapshot(&snap_path)? else {
        show_info_message(
            owner,
            shared,
            "直前の配置に戻す",
            "戻せる配置がまだ保存されていません。\n\
             一度「今すぐ整列」を実行すると、その直前の配置へ戻せるようになります。",
        );
        return Ok(());
    };

    match ensure_auto_arrange_off(owner, shared)? {
        AutoArrangeOutcome::Ready | AutoArrangeOutcome::TurnedOff => {}
        AutoArrangeOutcome::PausedByUser | AutoArrangeOutcome::TurnOffFailed => return Ok(()),
    }

    let summary = apply_snapshot_restore(&snapshot)?;
    log_debug(&format!(
        "[IconCorner] Restore finished: snapshot={} moved={} already={} missing={} batch={}",
        summary.total_in_snapshot,
        summary.moved,
        summary.already_in_place,
        summary.skipped_missing,
        summary.used_batch_api
    ));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_coord_validation_accepts_inside_and_rejects_outside() {
        let vs = (0, 0, 1920, 1080);
        assert!(is_restore_coord_within_virtual_screen(26, 2, 0, 0, vs));
        assert!(is_restore_coord_within_virtual_screen(1844, 911, 0, 0, vs));
        assert!(!is_restore_coord_within_virtual_screen(-10, 2, 0, 0, vs));
        assert!(!is_restore_coord_within_virtual_screen(1920, 2, 0, 0, vs));
        assert!(!is_restore_coord_within_virtual_screen(i32::MAX, 0, 0, 0, vs));

        // マルチモニターで左に拡張画面がある場合（virtual_screen.left = -1920, lv_off_x = -1920）
        let multi_vs = (-1920, 0, 3840, 1080);
        assert!(is_restore_coord_within_virtual_screen(26, 2, -1920, 0, multi_vs));
        assert!(is_restore_coord_within_virtual_screen(3800, 900, -1920, 0, multi_vs));
        assert!(!is_restore_coord_within_virtual_screen(3900, 900, -1920, 0, multi_vs));
    }
}
