use crate::align::{self, log_debug};
use crate::desktop::{self, DesktopIcon, DesktopViewInfo};
use crate::layout::{
    assign_icons_to_monitors, compute_monitor_grid, find_first_free_cell, Corner, Direction,
    GridCell, GridMetrics, GridSize, MonitorRegion, PositionedIcon,
};
use crate::monitor::{self, MonitorInfo};
use crate::settings::{AppSettings, DragBehavior};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// 一時ファイル・ダウンロード中間ファイルとして自動配置を保留する拡張子一覧（小文字）
pub const TEMP_EXTENSIONS: &[&str] = &[
    ".tmp",
    ".temp",
    ".crdownload",
    ".part",
    ".partial",
    ".download",
    ".opdownload",
    ".!ut",
    ".!qb",
    ".filepart",
    ".aria2",
];

/// 一時ファイルとして自動配置を保留するファイル名接頭辞
pub const TEMP_PREFIXES: &[&str] = &["~$", ".~"];

/// 通常の新規ファイルが落ち着くまで待つ時間（ms）
///
/// - 短命な一時ファイルの消滅／改名と、右クリック新規作成直後の名前編集開始を待つため。
pub const NORMAL_SETTLE_MS: u64 = 500;

/// 名前編集（LVM_GETEDITCONTROL）終了後に確定を待つ猶予時間（ms）
pub const POST_EDIT_SETTLE_MS: u64 = 400;

/// 一時ファイル名のまま変化しなかった場合に保留を打ち切って基準へ取り込む上限時間（ms）
pub const TEMP_FILE_ABANDON_MS: u64 = 15_000;

/// ドラッグ解放からアイコン出現までをドラッグ由来とみなす時間窓（ms）
pub const DRAG_RELEASE_WINDOW_MS: u64 = 2_500;

/// 単なるクリックとドラッグを区別するための最小移動距離（px）
pub const DRAG_MIN_MOVE_PX: i32 = 12;

/// 同一座標での改名とみなす最大許容ズレ（px）
pub const RENAME_SAME_POS_TOLERANCE_PX: i32 = 16;

/// 空き満杯トレイ通知の最短再通知間隔（秒）
pub const FULL_NOTIFY_COOLDOWN_SECS: u64 = 60;

/// 保留中新規アイコンの上限件数（超過時は最古のエントリを動かさず基準へ取り込む）
pub const MAX_PENDING_ICONS: usize = 256;

/// 直近のフォルダー監視イベント追跡マップの上限件数
pub const MAX_RECENT_FS_TRACK: usize = 1_024;

/// ドラッグ配置の判別結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementKind {
    /// ドラッグ＆ドロップで置かれたと判定
    DragDrop,
    /// 新規作成・保存・貼り付け等で Windows 標準配置されたと判定
    CreateOrPaste,
    /// 判別不能（安全側：置いた場所のまま設定時は動かさない）
    Unknown,
}

/// 直近のマウスボタン操作履歴
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseButtonHistory {
    pub is_down: bool,
    pub ms_since_press: Option<u64>,
    pub ms_since_release: Option<u64>,
    pub drag_distance_px: Option<i32>,
    /// ボタン解放時点のカーソル座標（ListView クライアント座標系）
    pub release_cursor: Option<(i32, i32)>,
}

/// ドラッグ判別のための入力証拠
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementEvidence {
    /// アイコンが出現した座標（ListView クライアント座標系）
    pub icon_pos: (i32, i32),
    /// 検知時点のカーソル座標（ListView クライアント座標系）
    pub current_cursor: (i32, i32),
    /// アイコン 1 マスの幅・高さ（px）
    pub cell_size: (i32, i32),
    /// 直近のマウスボタン履歴
    pub mouse: MouseButtonHistory,
    /// Windows 標準の空きスロット候補座標一覧（同時複数作成時は先頭 N 件を含む）
    pub windows_default_slots: Vec<(i32, i32)>,
}

/// ドラッグ判別の詳細結果（ログ出力用）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementDecision {
    pub kind: PlacementKind,
    pub matches_default_slot: bool,
    pub dist_to_current_cursor: i32,
    pub dist_to_release_cursor: Option<i32>,
    pub reason: &'static str,
}

/// 基準集合と現在集合の差分分類結果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// 純粋に新しく現れたアイコン（parsing_name, x, y）
    pub added: Vec<(String, i32, i32)>,
    /// 消えたアイコンの正規化キー（小文字 parsing_name）
    pub removed_keys: Vec<String>,
    /// 改名と判定されたペア（old_key, new_parsing_name, x, y）
    pub renamed: Vec<(String, String, i32, i32)>,
}

/// 新規アイコンへの空きマス割り当て結果（1件）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIconPlacement {
    pub parsing_name: String,
    pub to_x: i32,
    pub to_y: i32,
    pub cell: GridCell,
}

/// 複数新規アイコンへの空きマス割り当て計画
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewIconsPlan {
    pub moves: Vec<NewIconPlacement>,
    pub already_in_slot: Vec<String>,
    pub overflow: Vec<String>,
}

/// ファイル名がダウンロード中間ファイル等の一時ファイルパターンに該当するか判定する。
pub fn is_temporary_name(name_or_path: &str) -> bool {
    let file_name = name_or_path
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(name_or_path);
    let lower = file_name.to_ascii_lowercase();
    if TEMP_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    TEMP_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn euclidean_dist(a: (i32, i32), b: (i32, i32)) -> i32 {
    let dx = (i64::from(a.0) - i64::from(b.0)) as f64;
    let dy = (i64::from(a.1) - i64::from(b.1)) as f64;
    (dx * dx + dy * dy).sqrt().round().clamp(0.0, f64::from(i32::MAX)) as i32
}

/// 座標・カーソル・マウスボタン履歴・Windows 標準空きスロットから配置種別を判定する（純粋関数）。
pub fn classify_placement(ev: &PlacementEvidence) -> PlacementDecision {
    let cw = ev.cell_size.0.max(48);
    let ch = ev.cell_size.1.max(48);
    // アイコン左上座標とアイコン中心付近のカーソル差＋スナップ丸めを吸収する近接しきい値
    let near_threshold = (cw.max(ch) * 3) / 2;

    let icon_center = (
        ev.icon_pos.0.saturating_add(cw / 4),
        ev.icon_pos.1.saturating_add(ch / 4),
    );
    let dist_current = euclidean_dist(icon_center, ev.current_cursor);
    let dist_release = ev
        .mouse
        .release_cursor
        .map(|rc| euclidean_dist(icon_center, rc));

    let matches_default_slot = ev.windows_default_slots.iter().any(|&(sx, sy)| {
        (i64::from(ev.icon_pos.0) - i64::from(sx)).abs() <= i64::from(cw / 2)
            && (i64::from(ev.icon_pos.1) - i64::from(sy)).abs() <= i64::from(ch / 2)
    });

    let recent_release = ev
        .mouse
        .ms_since_release
        .is_some_and(|ms| ms <= DRAG_RELEASE_WINDOW_MS);
    let moved_as_drag = ev
        .mouse
        .drag_distance_px
        .is_some_and(|d| d >= DRAG_MIN_MOVE_PX);
    let released_near_icon = dist_release.is_some_and(|d| d <= near_threshold);
    let current_near_icon = dist_current <= near_threshold;

    // 1. 直近のドラッグ解放があり、その解放地点付近に出現した → ドラッグ配置
    if recent_release && moved_as_drag && (released_near_icon || current_near_icon) {
        return PlacementDecision {
            kind: PlacementKind::DragDrop,
            matches_default_slot,
            dist_to_current_cursor: dist_current,
            dist_to_release_cursor: dist_release,
            reason: "recent_drag_release_near_icon",
        };
    }

    // 2. 標準空きスロットと一致せず、かつ解放地点または現在カーソルが至近 → ドラッグ配置
    if !matches_default_slot
        && ((recent_release && released_near_icon) || current_near_icon)
    {
        return PlacementDecision {
            kind: PlacementKind::DragDrop,
            matches_default_slot,
            dist_to_current_cursor: dist_current,
            dist_to_release_cursor: dist_release,
            reason: "off_default_slot_and_cursor_near",
        };
    }

    // 3. Windows 標準の空きスロットと一致し、直近のドラッグ解放が近くに無い → 作成・保存・貼り付け
    if matches_default_slot && !(recent_release && moved_as_drag && released_near_icon) {
        return PlacementDecision {
            kind: PlacementKind::CreateOrPaste,
            matches_default_slot,
            dist_to_current_cursor: dist_current,
            dist_to_release_cursor: dist_release,
            reason: "matches_windows_default_slot",
        };
    }

    // 4. 標準空きスロット外だがドラッグ証拠も弱い → 不明（安全側）
    PlacementDecision {
        kind: PlacementKind::Unknown,
        matches_default_slot,
        dist_to_current_cursor: dist_current,
        dist_to_release_cursor: dist_release,
        reason: "off_default_slot_without_drag_evidence",
    }
}

/// 基準集合と現在のアイコン一覧から、新規・削除・改名を分類する（純粋関数）。
///
/// - `known_renamed_keys`: フォルダー監視の `FILE_ACTION_RENAMED_NEW_NAME` 等で改名先と確定している正規化キー集合。
/// - `known_added_keys`: フォルダー監視の `FILE_ACTION_ADDED` で新規追加と通知されている正規化キー集合
///   （削除直後に同じ空きスロットへ別ファイルが作られた場合に改名と誤認しないために用いる）。
/// - 同一スキャン内で消えたアイコンとほぼ同じ座標（許容誤差以内）に新しく現れたアイコンは、
///   明示的な新規追加でなければ改名とみなす。
pub fn diff_icon_snapshots(
    baseline: &HashMap<String, (i32, i32)>,
    current: &[(String, i32, i32)],
    known_renamed_keys: &HashSet<String>,
    known_added_keys: &HashSet<String>,
) -> SnapshotDiff {
    let mut current_keys: HashSet<String> = HashSet::with_capacity(current.len());
    let mut appeared: Vec<(String, String, i32, i32)> = Vec::new();

    for (name, x, y) in current {
        let key = name.to_ascii_lowercase();
        current_keys.insert(key.clone());
        if !baseline.contains_key(&key) {
            appeared.push((key, name.clone(), *x, *y));
        }
    }

    let mut disappeared: Vec<(String, i32, i32)> = baseline
        .iter()
        .filter(|(k, _)| !current_keys.contains(*k))
        .map(|(k, &(x, y))| (k.clone(), x, y))
        .collect();

    let mut renamed = Vec::new();
    let mut added = Vec::new();
    let mut matched_disappeared: HashSet<String> = HashSet::new();

    for (new_key, new_name, nx, ny) in appeared {
        // 1. フォルダー監視等で改名先として明示通知されている場合は改名扱い（動かさない）
        if known_renamed_keys.contains(&new_key) {
            let same_pos_idx = disappeared
                .iter()
                .enumerate()
                .filter(|(_, (dk, _, _))| !matched_disappeared.contains(dk))
                .filter(|(_, (_, dx, dy))| {
                    (dx - nx).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                        && (dy - ny).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                })
                .min_by_key(|(_, (_, dx, dy))| (dx - nx).abs() + (dy - ny).abs())
                .map(|(idx, _)| idx);
            let old_key = if let Some(idx) = same_pos_idx {
                let k = disappeared[idx].0.clone();
                matched_disappeared.insert(k.clone());
                k
            } else {
                String::new()
            };
            renamed.push((old_key, new_name, nx, ny));
            continue;
        }

        // 2. 明示的な新規作成通知が無い場合、同一スキャン内で同座標から消えたアイコンがあれば改名とみなす
        if !known_added_keys.contains(&new_key) {
            let same_pos_idx = disappeared
                .iter()
                .enumerate()
                .filter(|(_, (dk, _, _))| !matched_disappeared.contains(dk))
                .filter(|(_, (_, dx, dy))| {
                    (dx - nx).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                        && (dy - ny).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                })
                .min_by_key(|(_, (_, dx, dy))| (dx - nx).abs() + (dy - ny).abs())
                .map(|(idx, _)| idx);

            if let Some(idx) = same_pos_idx {
                let (old_key, _, _) = &disappeared[idx];
                matched_disappeared.insert(old_key.clone());
                renamed.push((old_key.clone(), new_name, nx, ny));
                continue;
            }
        }

        added.push((new_name, nx, ny));
    }

    disappeared.retain(|(k, _, _)| !matched_disappeared.contains(k));
    let removed_keys = disappeared.into_iter().map(|(k, _, _)| k).collect();

    SnapshotDiff {
        added,
        removed_keys,
        renamed,
    }
}

/// 複数の新規アイコンに対し、対象モニター上の空きマス目を現れた順に割り当てる（純粋関数）。
///
/// - `existing_on_target`: 対象モニター上に存在する既存アイコン（除外アイコン含む、今回移動させる新規アイコンは除く）。
/// - `new_icons`: 現れた順の `(parsing_name, current_x, current_y)`。
/// - 同じマス目に 2 個割り当てない。空きが尽きた分は `overflow` に残して動かさない。
pub fn plan_new_icon_placements(
    existing_on_target: &[(i32, i32)],
    new_icons: &[(String, i32, i32)],
    grid: GridSize,
    metrics: GridMetrics,
    corner: Corner,
    direction: Direction,
) -> NewIconsPlan {
    let mut occupied: HashSet<GridCell> = HashSet::with_capacity(existing_on_target.len());
    for &(x, y) in existing_on_target {
        let (col, row) = metrics.snap_to_cell(x, y);
        if col >= 0 && row >= 0 && (col as usize) < grid.cols && (row as usize) < grid.rows {
            occupied.insert(GridCell {
                col: col as usize,
                row: row as usize,
            });
        }
    }

    let mut moves = Vec::new();
    let mut already_in_slot = Vec::new();
    let mut overflow = Vec::new();

    for (name, cur_x, cur_y) in new_icons {
        if let Some(cell) = find_first_free_cell(grid, corner, direction, &occupied) {
            occupied.insert(cell);
            let (to_x, to_y) = metrics.cell_to_pixel(cell);
            if *cur_x == to_x && *cur_y == to_y {
                already_in_slot.push(name.clone());
            } else {
                moves.push(NewIconPlacement {
                    parsing_name: name.clone(),
                    to_x,
                    to_y,
                    cell,
                });
            }
        } else {
            overflow.push(name.clone());
        }
    }

    NewIconsPlan {
        moves,
        already_in_slot,
        overflow,
    }
}

/// Windows 標準の空きスロット（プライマリモニター左上・縦優先）を先頭 `count` 個列挙する。
pub fn predict_windows_default_slots(
    existing_on_primary: &[(i32, i32)],
    grid: GridSize,
    metrics: GridMetrics,
    count: usize,
) -> Vec<(i32, i32)> {
    let mut occupied: HashSet<GridCell> = HashSet::with_capacity(existing_on_primary.len());
    for &(x, y) in existing_on_primary {
        let (col, row) = metrics.snap_to_cell(x, y);
        if col >= 0 && row >= 0 && (col as usize) < grid.cols && (row as usize) < grid.rows {
            occupied.insert(GridCell {
                col: col as usize,
                row: row as usize,
            });
        }
    }
    let mut slots = Vec::with_capacity(count);
    for _ in 0..count {
        if let Some(cell) =
            find_first_free_cell(grid, Corner::TopLeft, Direction::VerticalFirst, &occupied)
        {
            occupied.insert(cell);
            slots.push(metrics.cell_to_pixel(cell));
        } else {
            break;
        }
    }
    slots
}

/// 保留中の新規アイコン候補
#[derive(Debug, Clone)]
struct PendingIcon {
    parsing_name: String,
    first_seen: Instant,
    last_pos: (i32, i32),
    evidence: PlacementEvidence,
    was_temporary: bool,
    order_seq: u64,
}

/// トレイ側へ返す通知イベント
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatcherNotification {
    /// 空きマス目が無く配置できなかった
    NoFreeSlot { overflow_count: usize },
    /// Windows の自動整列がオンだったため自動一時停止した
    AutoArrangePaused,
}

/// 1回の監視ティックの結果
#[derive(Debug, Clone, Default)]
pub struct WatcherTickOutcome {
    pub placed_count: usize,
    pub skipped_drag_or_unknown: usize,
    pub overflow_count: usize,
    pub has_pending: bool,
    pub auto_paused_by_windows: bool,
    pub notifications: Vec<WatcherNotification>,
    pub decision_logs: Vec<String>,
}

/// 新規アイコン監視の状態マシン
pub struct NewIconWatcher {
    baseline: HashMap<String, (i32, i32)>,
    initialized: bool,
    needs_rebaseline: bool,
    last_listview_hwnd: Option<isize>,
    pending: HashMap<String, PendingIcon>,
    next_seq: u64,
    /// フォルダー監視から届いた改名先（小文字 parsing_name -> 受信時刻）
    recent_fs_renames: HashMap<String, Instant>,
    /// フォルダー監視から届いた新規作成（小文字 parsing_name -> 受信時刻）
    recent_fs_added: HashMap<String, Instant>,
    /// 直近のインライン名前編集終了時刻
    last_edit_ended: Option<Instant>,
    was_editing: bool,
    /// 満杯通知のクールダウン
    last_full_notify: Option<Instant>,
    /// 自動整列による自動一時停止を通知済みか
    auto_arrange_notified: bool,
    /// 前回のアイテム数（アイドル時スキップ最適化用）
    last_item_count: Option<i32>,
    idle_poll_counter: u32,
}

impl Default for NewIconWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl NewIconWatcher {
    pub fn new() -> Self {
        Self {
            baseline: HashMap::new(),
            initialized: false,
            needs_rebaseline: true,
            last_listview_hwnd: None,
            pending: HashMap::new(),
            next_seq: 1,
            recent_fs_renames: HashMap::new(),
            recent_fs_added: HashMap::new(),
            last_edit_ended: None,
            was_editing: false,
            last_full_notify: None,
            auto_arrange_notified: false,
            last_item_count: None,
            idle_poll_counter: 0,
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Explorer 再起動（TaskbarCreated 等）を通知し、次回接続時に基準を取り直すようにする。
    pub fn notify_explorer_restarted(&mut self) {
        log_debug("[IconCorner][Watch] Explorer restart detected; marking for rebaseline.");
        self.needs_rebaseline = true;
        self.pending.clear();
        self.last_item_count = None;
    }

    /// フォルダー監視から改名先フルパスを登録する（上限超過時は最古エントリを破棄）。
    pub fn record_fs_rename(&mut self, new_full_path: &str) {
        let key = new_full_path.to_ascii_lowercase();
        self.recent_fs_added.remove(&key);
        enforce_timestamp_map_limit(&mut self.recent_fs_renames, MAX_RECENT_FS_TRACK);
        self.recent_fs_renames.insert(key, Instant::now());
    }

    /// フォルダー監視から新規追加フルパスを登録する（上限超過時は最古エントリを破棄）。
    pub fn record_fs_added(&mut self, full_path: &str) {
        let key = full_path.to_ascii_lowercase();
        if !self.recent_fs_renames.contains_key(&key) {
            enforce_timestamp_map_limit(&mut self.recent_fs_added, MAX_RECENT_FS_TRACK);
            self.recent_fs_added.insert(key, Instant::now());
        }
    }

    /// ユーザーが手動で「再開」した際などに、自動整列通知フラグをリセットし基準を取り直す。
    pub fn reset_after_resume(&mut self) {
        self.auto_arrange_notified = false;
        self.needs_rebaseline = true;
        self.pending.clear();
        self.last_item_count = None;
    }

    /// 全体整列や復元の直後に現在の全アイコンを基準へ同期する。
    pub fn sync_baseline_now(&mut self) -> Result<usize, String> {
        let view_info = desktop::get_desktop_view_info()?;
        let icons = desktop::list_desktop_icons()?;
        self.apply_baseline(&icons, &view_info);
        Ok(icons.len())
    }

    fn apply_baseline(&mut self, icons: &[DesktopIcon], view_info: &DesktopViewInfo) {
        self.baseline.clear();
        for ic in icons {
            self.baseline
                .insert(ic.parsing_name.to_ascii_lowercase(), (ic.x, ic.y));
        }
        self.initialized = true;
        self.needs_rebaseline = false;
        self.last_listview_hwnd = view_info.listview_hwnd;
        self.last_item_count = Some(view_info.item_count);
        self.pending.clear();
    }

    fn prune_recent_renames(&mut self, now: Instant) {
        self.recent_fs_renames
            .retain(|_, ts| now.saturating_duration_since(*ts) <= Duration::from_secs(6));
        self.recent_fs_added
            .retain(|_, ts| now.saturating_duration_since(*ts) <= Duration::from_secs(6));
    }

    /// 監視を 1 ティック進める。
    ///
    /// - `force_full_scan`: フォルダー監視イベント直後・アクティブ監視中など、フル差分を行う場合 `true`。
    /// - `paused`: 一時停止中の場合は配置せず、何も動かさない。
    pub fn tick(
        &mut self,
        settings: &AppSettings,
        paused: bool,
        force_full_scan: bool,
        cursor_screen: (i32, i32),
        mouse_history_screen: MouseButtonHistory,
    ) -> WatcherTickOutcome {
        let mut outcome = WatcherTickOutcome::default();
        if paused {
            return outcome;
        }

        let now = Instant::now();
        self.prune_recent_renames(now);

        let view_info = match desktop::get_desktop_view_info() {
            Ok(v) => v,
            Err(e) => {
                // Explorer 再起動中などハンドル取得失敗時は再接続・基準再取得モードへ
                if !self.needs_rebaseline {
                    log_debug(&format!(
                        "[IconCorner][Watch] Desktop handle unavailable ({}); waiting to reconnect.",
                        e
                    ));
                }
                self.needs_rebaseline = true;
                self.pending.clear();
                return outcome;
            }
        };

        // ListView HWND が変化していたら Explorer 再起動と判断し、基準を取り直す
        if self.initialized
            && self.last_listview_hwnd.is_some()
            && view_info.listview_hwnd != self.last_listview_hwnd
        {
            log_debug("[IconCorner][Watch] ListView HWND changed; rebaselining without moving icons.");
            self.needs_rebaseline = true;
            self.pending.clear();
        }

        // Windows の自動整列がオンの間は配置を試みず、1 回だけ通知して自動一時停止とする
        if view_info.auto_arrange {
            if let Ok(icons) = desktop::list_desktop_icons() {
                self.apply_baseline(&icons, &view_info);
            }
            outcome.auto_paused_by_windows = true;
            if !self.auto_arrange_notified {
                self.auto_arrange_notified = true;
                outcome
                    .notifications
                    .push(WatcherNotification::AutoArrangePaused);
                log_debug(
                    "[IconCorner][Watch] Windows auto-arrange is ON; auto-pausing without moving icons.",
                );
            }
            return outcome;
        } else {
            self.auto_arrange_notified = false;
        }

        // アイドル時の負荷軽減：保留・再基準・強制スキャン・件数変化がいずれも無い場合は
        // 3 回に 2 回は軽量な件数確認だけで抜ける（6 秒ごとにフル照合して位置変化を追随）
        self.idle_poll_counter = self.idle_poll_counter.wrapping_add(1);
        let count_changed = self.last_item_count != Some(view_info.item_count);
        if !self.needs_rebaseline
            && self.initialized
            && !force_full_scan
            && self.pending.is_empty()
            && !count_changed
            && (self.idle_poll_counter % 3 != 0)
        {
            return outcome;
        }

        let icons = match desktop::list_desktop_icons() {
            Ok(v) => v,
            Err(e) => {
                log_debug(&format!(
                    "[IconCorner][Watch] list_desktop_icons failed ({}); marking for rebaseline.",
                    e
                ));
                self.needs_rebaseline = true;
                self.pending.clear();
                return outcome;
            }
        };

        // 初期化・再接続直後は全アイコンを基準へ取り込むだけで絶対に動かさない
        if !self.initialized || self.needs_rebaseline {
            self.apply_baseline(&icons, &view_info);
            log_debug(&format!(
                "[IconCorner][Watch] Baseline synchronized ({} icons).",
                icons.len()
            ));
            return outcome;
        }

        self.last_item_count = Some(view_info.item_count);

        // 名前編集中（LVM_GETEDITCONTROL）の状態遷移を追跡
        let is_editing = desktop::get_desktop_edit_control().is_some();
        if self.was_editing && !is_editing {
            self.last_edit_ended = Some(now);
            log_debug("[IconCorner][Watch] Inline rename edit ended; waiting brief settle.");
        }
        self.was_editing = is_editing;

        let current_tuples: Vec<(String, i32, i32)> = icons
            .iter()
            .map(|ic| (ic.parsing_name.clone(), ic.x, ic.y))
            .collect();
        let current_map: HashMap<String, (i32, i32)> = icons
            .iter()
            .map(|ic| (ic.parsing_name.to_ascii_lowercase(), (ic.x, ic.y)))
            .collect();

        // 既に保留中のアイテムの生存・位置・改名更新をチェック
        let existing_pending_keys: HashSet<String> = self.pending.keys().cloned().collect();
        let mut stale_pending = Vec::new();
        let mut pending_renames: Vec<(String, PendingIcon)> = Vec::new();
        for (pkey, pitem) in self.pending.iter_mut() {
            if let Some(&pos) = current_map.get(pkey) {
                pitem.last_pos = pos;
                if pitem.was_temporary && !is_temporary_name(&pitem.parsing_name) {
                    pitem.was_temporary = false;
                    pitem.first_seen = now;
                }
            } else {
                // 保留中アイテムが消えた：同座標に別名が現れていれば保留を引き継ぐ（例: .crdownload -> .pdf や右クリック新規作成の名前確定）
                let replacement = current_tuples.iter().find(|(name, x, y)| {
                    let k = name.to_ascii_lowercase();
                    !self.baseline.contains_key(&k)
                        && !existing_pending_keys.contains(&k)
                        && (x - pitem.last_pos.0).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                        && (y - pitem.last_pos.1).abs() <= RENAME_SAME_POS_TOLERANCE_PX
                });
                if let Some((new_name, nx, ny)) = replacement {
                    let mut updated = pitem.clone();
                    updated.parsing_name = new_name.clone();
                    updated.last_pos = (*nx, *ny);
                    updated.was_temporary = is_temporary_name(new_name);
                    updated.first_seen = now;
                    log_debug(&format!(
                        "[IconCorner][Watch] Pending icon renamed in place: {} -> {} at ({},{})",
                        pitem.parsing_name, new_name, nx, ny
                    ));
                    pending_renames.push((new_name.to_ascii_lowercase(), updated));
                }
                stale_pending.push(pkey.clone());
            }
        }
        for k in stale_pending {
            self.pending.remove(&k);
        }
        for (k, v) in pending_renames {
            self.pending.insert(k, v);
        }

        // 基準集合と現在集合（保留中を除く）の差分を計算
        let known_renamed: HashSet<String> = self.recent_fs_renames.keys().cloned().collect();
        let known_added: HashSet<String> = self.recent_fs_added.keys().cloned().collect();
        let non_pending_current: Vec<(String, i32, i32)> = current_tuples
            .iter()
            .filter(|(name, _, _)| !self.pending.contains_key(&name.to_ascii_lowercase()))
            .cloned()
            .collect();
        let diff =
            diff_icon_snapshots(&self.baseline, &non_pending_current, &known_renamed, &known_added);

        // 削除されたアイコンは基準から外す
        for rk in &diff.removed_keys {
            self.baseline.remove(rk);
        }

        // 改名と判定された既存アイコンは動かさず、基準のキーだけ差し替える
        for (old_key, new_name, x, y) in &diff.renamed {
            if !old_key.is_empty() {
                self.baseline.remove(old_key);
            }
            self.baseline
                .insert(new_name.to_ascii_lowercase(), (*x, *y));
            log_debug(&format!(
                "[IconCorner][Watch] Detected rename (kept in place): '{}' -> '{}' at ({},{})",
                old_key, new_name, x, y
            ));
        }

        // 既存アイコンの現在位置（手動移動など）を基準に反映
        for (name, x, y) in &current_tuples {
            let k = name.to_ascii_lowercase();
            if let Some(pos) = self.baseline.get_mut(&k) {
                *pos = (*x, *y);
            }
        }

        // 新規に現れたアイコンを保留キューへ追加（証拠をこの瞬間に記録）
        let monitors = monitor::enumerate_monitors();
        let (lv_off_x, lv_off_y) = view_info
            .listview_rect
            .map(|(l, t, _, _)| (l, t))
            .unwrap_or((view_info.virtual_screen.0, view_info.virtual_screen.1));

        if !diff.added.is_empty() {
            let default_slots = compute_primary_default_slots(
                &monitors,
                &icons,
                &view_info,
                &self.baseline,
                diff.added.len().max(1) + self.pending.len(),
            );
            let cursor_client = (cursor_screen.0 - lv_off_x, cursor_screen.1 - lv_off_y);
            let mut mouse_client = mouse_history_screen;
            if let Some((rx, ry)) = mouse_client.release_cursor {
                mouse_client.release_cursor = Some((rx - lv_off_x, ry - lv_off_y));
            }
            let cell_size = (view_info.spacing_cx.max(48), view_info.spacing_cy.max(48));

            for (name, x, y) in diff.added {
                let key = name.to_ascii_lowercase();
                if self.pending.contains_key(&key) {
                    continue;
                }
                let is_temp = is_temporary_name(&name);
                let evidence = PlacementEvidence {
                    icon_pos: (x, y),
                    current_cursor: cursor_client,
                    cell_size,
                    mouse: mouse_client,
                    windows_default_slots: default_slots.clone(),
                };
                let seq = self.next_seq;
                self.next_seq += 1;
                log_debug(&format!(
                    "[IconCorner][Watch] New icon detected: '{}' pos=({},{}) temp={} cursor=({},{}) ms_rel={:?} drag_dist={:?} rel_cur={:?} default_slots={:?}",
                    name,
                    x,
                    y,
                    is_temp,
                    cursor_client.0,
                    cursor_client.1,
                    mouse_client.ms_since_release,
                    mouse_client.drag_distance_px,
                    mouse_client.release_cursor,
                    &default_slots[..default_slots.len().min(3)],
                ));
                // 保留キュー上限チェック：上限を超える場合は最も古い保留を動かさず基準へ取り込む
                if self.pending.len() >= MAX_PENDING_ICONS {
                    if let Some(oldest_key) = self
                        .pending
                        .iter()
                        .min_by_key(|(_, p)| p.order_seq)
                        .map(|(k, _)| k.clone())
                    {
                        if let Some(evicted) = self.pending.remove(&oldest_key) {
                            self.baseline.insert(oldest_key, evicted.last_pos);
                        }
                    }
                }
                self.pending.insert(
                    key,
                    PendingIcon {
                        parsing_name: name,
                        first_seen: now,
                        last_pos: (x, y),
                        evidence,
                        was_temporary: is_temp,
                        order_seq: seq,
                    },
                );
            }
        }

        // 名前編集中、または編集終了直後の猶予中は配置を保留する
        let post_edit_waiting = self
            .last_edit_ended
            .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(POST_EDIT_SETTLE_MS));
        if is_editing || post_edit_waiting {
            outcome.has_pending = !self.pending.is_empty();
            return outcome;
        }

        // 落ち着き条件を満たした保留アイテムを抽出（現れた順）
        let mut ready_keys: Vec<(u64, String)> = Vec::new();
        let mut abandoned_temp_keys: Vec<String> = Vec::new();
        for (k, p) in &self.pending {
            let elapsed_ms = now.saturating_duration_since(p.first_seen).as_millis() as u64;
            if p.was_temporary {
                if elapsed_ms >= TEMP_FILE_ABANDON_MS {
                    abandoned_temp_keys.push(k.clone());
                }
                continue;
            }
            if elapsed_ms >= NORMAL_SETTLE_MS {
                ready_keys.push((p.order_seq, k.clone()));
            }
        }

        // 長時間そのままの一時ファイルは動かさず基準へ取り込む
        for k in abandoned_temp_keys {
            if let Some(p) = self.pending.remove(&k) {
                log_debug(&format!(
                    "[IconCorner][Watch] Temp-pattern file '{}' persisted for {}ms; adopting into baseline without moving.",
                    p.parsing_name, TEMP_FILE_ABANDON_MS
                ));
                self.baseline.insert(k, p.last_pos);
            }
        }

        ready_keys.sort_by_key(|(seq, _)| *seq);
        if ready_keys.is_empty() {
            outcome.has_pending = !self.pending.is_empty();
            return outcome;
        }

        // ドラッグ判別を行い、今回実際に空きマスへ配置するリストを選別する
        let mut to_place: Vec<(String, i32, i32)> = Vec::new();
        for (_, key) in ready_keys {
            let Some(p) = self.pending.remove(&key) else {
                continue;
            };
            // 最新位置を取り直し（消えていればスキップ）
            let Some(&latest_pos) = current_map.get(&key) else {
                continue;
            };

            let decision = classify_placement(&p.evidence);
            let should_move = match settings.drag_behavior {
                DragBehavior::MoveToFreeSlot => true,
                DragBehavior::KeepPosition => decision.kind == PlacementKind::CreateOrPaste,
            };

            let log_line = format!(
                "[IconCorner][Watch] Classify '{}': appear=({},{}) cur=({},{}) kind={:?} reason={} default_match={} dist_cur={} dist_rel={:?} default_slots={:?} -> move={}",
                p.parsing_name,
                p.evidence.icon_pos.0,
                p.evidence.icon_pos.1,
                p.evidence.current_cursor.0,
                p.evidence.current_cursor.1,
                decision.kind,
                decision.reason,
                decision.matches_default_slot,
                decision.dist_to_current_cursor,
                decision.dist_to_release_cursor,
                &p.evidence.windows_default_slots[..p.evidence.windows_default_slots.len().min(3)],
                should_move
            );
            log_debug(&log_line);
            outcome.decision_logs.push(log_line);

            if should_move {
                to_place.push((p.parsing_name, latest_pos.0, latest_pos.1));
            } else {
                outcome.skipped_drag_or_unknown += 1;
                self.baseline.insert(key, latest_pos);
            }
        }

        if !to_place.is_empty() {
            let placed_res = self.place_new_icons_on_target_monitor(
                settings,
                &monitors,
                &icons,
                &view_info,
                &to_place,
                now,
            );
            outcome.placed_count = placed_res.0;
            outcome.overflow_count = placed_res.1;
            if let Some(notif) = placed_res.2 {
                outcome.notifications.push(notif);
            }
        }

        outcome.has_pending = !self.pending.is_empty();
        outcome
    }

    fn place_new_icons_on_target_monitor(
        &mut self,
        settings: &AppSettings,
        monitors: &[MonitorInfo],
        all_icons: &[DesktopIcon],
        view_info: &DesktopViewInfo,
        to_place: &[(String, i32, i32)],
        now: Instant,
    ) -> (usize, usize, Option<WatcherNotification>) {
        let Some(target_mon) = resolve_target_monitor(settings, monitors) else {
            for (name, x, y) in to_place {
                self.baseline.insert(name.to_ascii_lowercase(), (*x, *y));
            }
            return (0, 0, None);
        };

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

        let moving_keys: HashSet<String> = to_place
            .iter()
            .map(|(n, _, _)| n.to_ascii_lowercase())
            .collect();

        // 既存アイコン（今回動かす新規アイコンを除く、除外アイコンは含む）を対象モニターで抽出
        let existing_positioned: Vec<PositionedIcon<String>> = all_icons
            .iter()
            .filter(|ic| !moving_keys.contains(&ic.parsing_name.to_ascii_lowercase()))
            .map(|ic| PositionedIcon {
                id: ic.parsing_name.clone(),
                x: ic.x,
                y: ic.y,
            })
            .collect();

        let half_icon = (view_info.icon_size / 2).max(16);
        let grouped = assign_icons_to_monitors(
            &existing_positioned,
            &regions,
            lv_off_x,
            lv_off_y,
            half_icon,
            half_icon,
        );
        let existing_on_target = grouped.get(&target_mon.id).cloned().unwrap_or_default();

        let spacing_x = view_info.spacing_cx.max(48);
        let spacing_y = view_info.spacing_cy.max(48);
        let work_left_client = target_mon.work_area.left - lv_off_x;
        let work_top_client = target_mon.work_area.top - lv_off_y;

        let (metrics, grid) = compute_monitor_grid(
            work_left_client,
            work_top_client,
            target_mon.work_area.width(),
            target_mon.work_area.height(),
            spacing_x,
            spacing_y,
            view_info.icon_size,
            &existing_on_target,
        );

        let mon_cfg = settings.monitor_settings(&target_mon.id);
        let existing_coords: Vec<(i32, i32)> =
            existing_on_target.iter().map(|i| (i.x, i.y)).collect();

        let plan = plan_new_icon_placements(
            &existing_coords,
            to_place,
            grid,
            metrics,
            mon_cfg.corner,
            mon_cfg.direction,
        );

        let moves: Vec<(String, i32, i32)> = plan
            .moves
            .iter()
            .map(|m| (m.parsing_name.clone(), m.to_x, m.to_y))
            .collect();

        let mut placed_count = 0usize;
        if !moves.is_empty() {
            // 新規配置では直前の配置（last_layout.json）を絶対に上書きしない
            match desktop::set_icon_positions_batch(&moves) {
                Ok(res) => {
                    placed_count = res.applied;
                    for m in &plan.moves {
                        log_debug(&format!(
                            "[IconCorner][Watch] Placed '{}' -> ({},{}) [cell {},{}] on '{}'",
                            m.parsing_name,
                            m.to_x,
                            m.to_y,
                            m.cell.col,
                            m.cell.row,
                            target_mon.display_name
                        ));
                        self.baseline
                            .insert(m.parsing_name.to_ascii_lowercase(), (m.to_x, m.to_y));
                    }
                }
                Err(e) => {
                    log_debug(&format!(
                        "[IconCorner][Watch] Failed to place new icons: {}",
                        e
                    ));
                    for (name, x, y) in to_place {
                        self.baseline.insert(name.to_ascii_lowercase(), (*x, *y));
                    }
                }
            }
        }

        for name in &plan.already_in_slot {
            if let Some((_, x, y)) = to_place
                .iter()
                .find(|(n, _, _)| n.eq_ignore_ascii_case(name))
            {
                self.baseline.insert(name.to_ascii_lowercase(), (*x, *y));
            }
        }

        let overflow_count = plan.overflow.len();
        let mut notif = None;
        if overflow_count > 0 {
            for name in &plan.overflow {
                if let Some((_, x, y)) = to_place
                    .iter()
                    .find(|(n, _, _)| n.eq_ignore_ascii_case(name))
                {
                    log_debug(&format!(
                        "[IconCorner][Watch] No free slot on '{}' for '{}'; left at ({},{})",
                        target_mon.display_name, name, x, y
                    ));
                    self.baseline.insert(name.to_ascii_lowercase(), (*x, *y));
                }
            }
            let can_notify = self.last_full_notify.is_none_or(|t| {
                now.saturating_duration_since(t) >= Duration::from_secs(FULL_NOTIFY_COOLDOWN_SECS)
            });
            if can_notify {
                self.last_full_notify = Some(now);
                notif = Some(WatcherNotification::NoFreeSlot { overflow_count });
            }
        } else {
            // 空きがあって配置できたので満杯通知クールダウンを解除
            self.last_full_notify = None;
        }

        // 念のため配置後の最新位置で基準を更新しておく（Explorer のグリッドスナップ差分吸収）
        if placed_count > 0 {
            if let Ok(after) = desktop::list_desktop_icons() {
                for ic in after {
                    let k = ic.parsing_name.to_ascii_lowercase();
                    if moving_keys.contains(&k) {
                        self.baseline.insert(k, (ic.x, ic.y));
                    }
                }
            }
        }

        let _ = align::AlignTrigger::Manual; // keep align module linkage clean
        (placed_count, overflow_count, notif)
    }
}

fn enforce_timestamp_map_limit(map: &mut HashMap<String, Instant>, max_len: usize) {
    if map.len() < max_len {
        return;
    }
    if let Some(oldest_key) = map
        .iter()
        .min_by_key(|(_, ts)| *ts)
        .map(|(k, _)| k.clone())
    {
        map.remove(&oldest_key);
    }
}

fn resolve_target_monitor<'a>(
    settings: &AppSettings,
    monitors: &'a [MonitorInfo],
) -> Option<&'a MonitorInfo> {
    if let Some(ref id) = settings.new_file_monitor {
        if let Some(m) = monitors.iter().find(|m| m.id == *id) {
            return Some(m);
        }
    }
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
}

fn compute_primary_default_slots(
    monitors: &[MonitorInfo],
    all_icons: &[DesktopIcon],
    view_info: &DesktopViewInfo,
    baseline: &HashMap<String, (i32, i32)>,
    count: usize,
) -> Vec<(i32, i32)> {
    let Some(primary) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    else {
        return Vec::new();
    };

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

    // 基準（既存アイコンのみ）から Windows 標準空きスロットを予測する
    let existing_only: Vec<PositionedIcon<String>> = all_icons
        .iter()
        .filter(|ic| baseline.contains_key(&ic.parsing_name.to_ascii_lowercase()))
        .map(|ic| PositionedIcon {
            id: ic.parsing_name.clone(),
            x: ic.x,
            y: ic.y,
        })
        .collect();

    let half_icon = (view_info.icon_size / 2).max(16);
    let grouped = assign_icons_to_monitors(
        &existing_only,
        &regions,
        lv_off_x,
        lv_off_y,
        half_icon,
        half_icon,
    );
    let on_primary = grouped.get(&primary.id).cloned().unwrap_or_default();

    let (metrics, grid) = compute_monitor_grid(
        primary.work_area.left - lv_off_x,
        primary.work_area.top - lv_off_y,
        primary.work_area.width(),
        primary.work_area.height(),
        view_info.spacing_cx.max(48),
        view_info.spacing_cy.max(48),
        view_info.icon_size,
        &on_primary,
    );

    let coords: Vec<(i32, i32)> = on_primary.iter().map(|i| (i.x, i.y)).collect();
    predict_windows_default_slots(&coords, grid, metrics, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_separates_added_removed_and_renamed() {
        let mut baseline = HashMap::new();
        baseline.insert("c:\\desk\\keep.txt".into(), (26, 2));
        baseline.insert("c:\\desk\\old_name.txt".into(), (26, 103));
        baseline.insert("c:\\desk\\deleted.txt".into(), (26, 204));
        baseline.insert("c:\\desk\\fs_ren_old.txt".into(), (127, 2));

        let current = vec![
            ("C:\\Desk\\keep.txt".into(), 26, 2),
            // 同じ位置で別名 → 改名
            ("C:\\Desk\\new_name.txt".into(), 26, 103),
            // 新しい場所に新規ファイル → 新規
            ("C:\\Desk\\brand_new.txt".into(), 127, 103),
            // 座標が少し動いたがフォルダー監視で改名通知済み → 改名
            ("C:\\Desk\\fs_ren_new.txt".into(), 228, 2),
        ];

        let mut known_renames = HashSet::new();
        known_renames.insert("c:\\desk\\fs_ren_new.txt".into());

        let known_added = HashSet::new();
        let diff = diff_icon_snapshots(&baseline, &current, &known_renames, &known_added);

        assert_eq!(
            diff.added,
            vec![("C:\\Desk\\brand_new.txt".to_string(), 127, 103)]
        );
        assert!(diff.removed_keys.contains(&"c:\\desk\\deleted.txt".to_string()));
        assert!(!diff.removed_keys.contains(&"c:\\desk\\old_name.txt".to_string()));
        assert_eq!(diff.renamed.len(), 2);
        assert!(diff
            .renamed
            .iter()
            .any(|(old, new_n, _, _)| old == "c:\\desk\\old_name.txt" && new_n == "C:\\Desk\\new_name.txt"));
        assert!(diff
            .renamed
            .iter()
            .any(|(_, new_n, _, _)| new_n == "C:\\Desk\\fs_ren_new.txt"));
    }

    #[test]
    fn temp_file_patterns_are_detected() {
        assert!(is_temporary_name("C:\\Users\\a\\Desktop\\file.crdownload"));
        assert!(is_temporary_name("C:\\Users\\a\\Desktop\\archive.zip.part"));
        assert!(is_temporary_name("C:\\Users\\a\\Desktop\\~$report.docx"));
        assert!(is_temporary_name("C:\\Users\\a\\Desktop\\save.TMP"));
        assert!(!is_temporary_name("C:\\Users\\a\\Desktop\\report.docx"));
        assert!(!is_temporary_name("C:\\Users\\a\\Desktop\\photo.png"));
    }

    #[test]
    fn plan_new_icons_allocates_distinct_free_cells_and_handles_full_grid() {
        let grid = GridSize { cols: 2, rows: 2 }; // 4 マス
        let metrics = GridMetrics {
            origin_x: 26,
            origin_y: 2,
            cell_width: 101,
            cell_height: 101,
        };

        // 右上角 (1,0) は除外/既存アイコンが占有済み
        let existing = vec![metrics.cell_to_pixel(GridCell { col: 1, row: 0 })];

        // 4個の新規アイコンを追加 → 空きは3マスしかないので3個割り当て、4個目は overflow
        let new_icons = vec![
            ("n1".to_string(), 26, 2),
            ("n2".to_string(), 26, 103),
            ("n3".to_string(), 26, 204),
            ("n4".to_string(), 26, 305),
        ];

        let plan = plan_new_icon_placements(
            &existing,
            &new_icons,
            grid,
            metrics,
            Corner::TopRight,
            Direction::VerticalFirst,
        );

        // 右上・縦優先の順は (1,0)[占有], (1,1), (0,0), (0,1)
        assert_eq!(plan.overflow, vec!["n4".to_string()]);
        // n1 -> (1,1), n2 -> (0,0), n3 -> (0,1)
        // なお n2 は現在 (26,103)=(0,1) なので移動あり、n1 は (0,0)->(1,1) 移動あり、n3 も移動あり
        assert_eq!(plan.moves.len(), 3);
        assert_eq!(plan.moves[0].parsing_name, "n1");
        assert_eq!(plan.moves[0].cell, GridCell { col: 1, row: 1 });
        assert_eq!(plan.moves[1].parsing_name, "n2");
        assert_eq!(plan.moves[1].cell, GridCell { col: 0, row: 0 });
        assert_eq!(plan.moves[2].parsing_name, "n3");
        assert_eq!(plan.moves[2].cell, GridCell { col: 0, row: 1 });

        // 同じマス目に 2 個割り当てていないこと
        let unique_cells: HashSet<_> = plan.moves.iter().map(|m| m.cell).collect();
        assert_eq!(unique_cells.len(), 3);
        assert!(!unique_cells.contains(&GridCell { col: 1, row: 0 }));
    }

    #[test]
    fn classify_placement_distinguishes_drag_create_and_unknown() {
        let cell = (101, 101);
        let default_slots = vec![(733, 911), (834, 2)];

        // 1. 作成・コピー：標準空きスロットに一致、カーソルは遠くドラッグ解放も無し
        let create_ev = PlacementEvidence {
            icon_pos: (733, 911),
            current_cursor: (100, 100),
            cell_size: cell,
            mouse: MouseButtonHistory {
                is_down: false,
                ms_since_press: Some(8000),
                ms_since_release: Some(7900),
                drag_distance_px: Some(2),
                release_cursor: Some((100, 100)),
            },
            windows_default_slots: default_slots.clone(),
        };
        assert_eq!(classify_placement(&create_ev).kind, PlacementKind::CreateOrPaste);

        // 2. ドラッグ配置：直近で 300px ドラッグ解放し、その近くの任意座標に出現
        let drag_ev = PlacementEvidence {
            icon_pos: (1440, 507),
            current_cursor: (1465, 530),
            cell_size: cell,
            mouse: MouseButtonHistory {
                is_down: false,
                ms_since_press: Some(900),
                ms_since_release: Some(220),
                drag_distance_px: Some(320),
                release_cursor: Some((1460, 525)),
            },
            windows_default_slots: default_slots.clone(),
        };
        assert_eq!(classify_placement(&drag_ev).kind, PlacementKind::DragDrop);

        // 3. たまたま標準空きスロット付近へ明確にドラッグドロップした場合も DragDrop（安全側）
        let drag_onto_default = PlacementEvidence {
            icon_pos: (733, 911),
            current_cursor: (760, 930),
            cell_size: cell,
            mouse: MouseButtonHistory {
                is_down: false,
                ms_since_press: Some(1100),
                ms_since_release: Some(180),
                drag_distance_px: Some(240),
                release_cursor: Some((755, 928)),
            },
            windows_default_slots: default_slots.clone(),
        };
        assert_eq!(classify_placement(&drag_onto_default).kind, PlacementKind::DragDrop);

        // 4. 不明：標準空きスロット外だがカーソルも遠く直近のドラッグ解放も無い
        let unknown_ev = PlacementEvidence {
            icon_pos: (1440, 507),
            current_cursor: (120, 120),
            cell_size: cell,
            mouse: MouseButtonHistory {
                is_down: false,
                ms_since_press: Some(12_000),
                ms_since_release: Some(11_800),
                drag_distance_px: Some(0),
                release_cursor: Some((120, 120)),
            },
            windows_default_slots: default_slots.clone(),
        };
        assert_eq!(classify_placement(&unknown_ev).kind, PlacementKind::Unknown);

        // 5. 複数連続作成時の 2 番目標準スロットも CreateOrPaste になること
        let second_slot_ev = PlacementEvidence {
            icon_pos: (834, 2),
            current_cursor: (200, 300),
            cell_size: cell,
            mouse: MouseButtonHistory::default(),
            windows_default_slots: default_slots,
        };
        assert_eq!(
            classify_placement(&second_slot_ev).kind,
            PlacementKind::CreateOrPaste
        );
    }

    #[test]
    fn diff_does_not_misclassify_delete_then_create_at_same_slot_when_fs_added() {
        let mut baseline = HashMap::new();
        baseline.insert("c:\\desk\\old_deleted.txt".into(), (1844, 2));

        let current = vec![("C:\\Desk\\new_created.txt".into(), 1844, 2)];
        let known_renames = HashSet::new();
        let mut known_added = HashSet::new();
        known_added.insert("c:\\desk\\new_created.txt".into());

        let diff = diff_icon_snapshots(&baseline, &current, &known_renames, &known_added);
        assert_eq!(
            diff.added,
            vec![("C:\\Desk\\new_created.txt".to_string(), 1844, 2)]
        );
        assert_eq!(diff.removed_keys, vec!["c:\\desk\\old_deleted.txt"]);
        assert!(diff.renamed.is_empty());
    }

    #[test]
    fn recent_fs_tracking_maps_enforce_upper_bound() {
        let mut w = NewIconWatcher::new();
        for i in 0..(MAX_RECENT_FS_TRACK + 25) {
            w.record_fs_added(&format!("C:\\Desk\\f{}.txt", i));
            w.record_fs_rename(&format!("C:\\Desk\\r{}.txt", i));
        }
        assert!(w.recent_fs_added.len() <= MAX_RECENT_FS_TRACK);
        assert!(w.recent_fs_renames.len() <= MAX_RECENT_FS_TRACK);
    }
}
