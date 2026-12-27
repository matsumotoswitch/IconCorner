use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::hash::Hash;

/// 整列の基準角
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];

    pub fn label_ja(self) -> &'static str {
        match self {
            Corner::TopLeft => "左上",
            Corner::TopRight => "右上",
            Corner::BottomLeft => "左下",
            Corner::BottomRight => "右下",
        }
    }

    /// X 軸方向が左→右なら true、右→左なら false
    pub fn x_ascending(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }

    /// Y 軸方向が上→下なら true、下→上なら false
    pub fn y_ascending(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }
}

/// 整列の進行方向
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Direction {
    /// 縦に進んでから横へ
    #[default]
    VerticalFirst,
    /// 横に進んでから縦へ
    HorizontalFirst,
}

impl Direction {
    pub fn label_ja(self) -> &'static str {
        match self {
            Direction::VerticalFirst => "縦に進んでから横へ",
            Direction::HorizontalFirst => "横に進んでから縦へ",
        }
    }
}

/// 格子のサイズ（列数×行数）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridSize {
    pub cols: usize,
    pub rows: usize,
}

/// 格子上のマス目（左上が (0, 0)）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GridCell {
    pub col: usize,
    pub row: usize,
}

/// ピクセル座標から格子マス目へスナップするための計測値
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridMetrics {
    pub origin_x: i32,
    pub origin_y: i32,
    pub cell_width: i32,
    pub cell_height: i32,
}

impl GridMetrics {
    /// ピクセル座標を最寄りの論理格子座標 `(col, row)` へ丸める（i64 演算でオーバーフロー防止）。
    /// cell_width / cell_height が 0 以下の場合は 1 として扱う。
    pub fn snap_to_cell(self, x: i32, y: i32) -> (i32, i32) {
        let cw = i64::from(self.cell_width.max(1));
        let ch = i64::from(self.cell_height.max(1));
        let dx = i64::from(x) - i64::from(self.origin_x) + cw / 2;
        let dy = i64::from(y) - i64::from(self.origin_y) + ch / 2;
        let col = dx.div_euclid(cw).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let row = dy.div_euclid(ch).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        (col, row)
    }

    /// 格子マス目から目標ピクセル座標 `(x, y)` を算出する（i64 演算で飽和丸め）。
    pub fn cell_to_pixel(self, cell: GridCell) -> (i32, i32) {
        let cw = i64::from(self.cell_width.max(1));
        let ch = i64::from(self.cell_height.max(1));
        let px = i64::from(self.origin_x)
            .saturating_add((cell.col as i64).saturating_mul(cw))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        let py = i64::from(self.origin_y)
            .saturating_add((cell.row as i64).saturating_mul(ch))
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        (px, py)
    }
}

/// 位置を持つアイコンの抽象表現
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionedIcon<T> {
    pub id: T,
    pub x: i32,
    pub y: i32,
}

/// モニターの座標領域（純粋データ表現、デスクトップ仮想スクリーン座標系）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorRegion {
    pub id: String,
    pub is_primary: bool,
    pub bounds_left: i32,
    pub bounds_top: i32,
    pub bounds_right: i32,
    pub bounds_bottom: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
}

impl MonitorRegion {
    pub fn work_width(&self) -> i32 {
        (i64::from(self.work_right) - i64::from(self.work_left))
            .clamp(0, i64::from(i32::MAX)) as i32
    }

    pub fn work_height(&self) -> i32 {
        (i64::from(self.work_bottom) - i64::from(self.work_top))
            .clamp(0, i64::from(i32::MAX)) as i32
    }
}

/// 1つのアイコンに対する移動計画
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlignPlanItem<T> {
    pub id: T,
    pub from_x: i32,
    pub from_y: i32,
    pub to_x: i32,
    pub to_y: i32,
    pub cell: GridCell,
}

/// 1モニター分の整列計画
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorAlignPlan<T> {
    /// 実際に位置が変わるアイコンとその移動先
    pub moves: Vec<AlignPlanItem<T>>,
    /// すでに目標位置にあり移動不要だったアイコン数
    pub unchanged_count: usize,
    /// 除外設定のため動かさなかったアイコン数
    pub excluded_count: usize,
    /// マス目が不足し画面に収まらなかったアイコン（動かさない）
    pub overflow_ids: Vec<T>,
}

/// 基準角×方向の 8 通りについて、格子のマス目を並び順にすべて列挙する。
pub fn enumerate_cells(grid: GridSize, corner: Corner, direction: Direction) -> Vec<GridCell> {
    if grid.cols == 0 || grid.rows == 0 {
        return Vec::new();
    }

    let cols: Vec<usize> = if corner.x_ascending() {
        (0..grid.cols).collect()
    } else {
        (0..grid.cols).rev().collect()
    };

    let rows: Vec<usize> = if corner.y_ascending() {
        (0..grid.rows).collect()
    } else {
        (0..grid.rows).rev().collect()
    };

    let mut result = Vec::with_capacity(grid.cols * grid.rows);
    match direction {
        Direction::VerticalFirst => {
            for &col in &cols {
                for &row in &rows {
                    result.push(GridCell { col, row });
                }
            }
        }
        Direction::HorizontalFirst => {
            for &row in &rows {
                for &col in &cols {
                    result.push(GridCell { col, row });
                }
            }
        }
    }
    result
}

/// 占有済みのマス目集合を与えられたとき、指定の並び順で一番早い空き場所を返す。
/// すべて埋まっている場合や格子が空の場合は `None` を返す。
pub fn find_first_free_cell(
    grid: GridSize,
    corner: Corner,
    direction: Direction,
    occupied: &HashSet<GridCell>,
) -> Option<GridCell> {
    enumerate_cells(grid, corner, direction)
        .into_iter()
        .find(|cell| !occupied.contains(cell))
}

/// 現在のアイコン位置の集合を、指定した基準角・方向に沿って読み取った順序に並べ替える。
///
/// 1〜数ピクセルの微小なズレを吸収するため `metrics` で最寄りの格子マス目に量子化して
/// 主軸→副軸の順に比較し、同じマス目内では実座標の進行順で比較する。
/// 完全に同じ位置にあるアイコンは元の入力順を維持する（安定ソート）。
pub fn sort_icons_by_position<T: Clone>(
    icons: &[PositionedIcon<T>],
    corner: Corner,
    direction: Direction,
    metrics: GridMetrics,
) -> Vec<PositionedIcon<T>> {
    let mut result = icons.to_vec();
    result.sort_by(|a, b| {
        let ka = sort_key(a.x, a.y, corner, direction, metrics);
        let kb = sort_key(b.x, b.y, corner, direction, metrics);
        ka.cmp(&kb)
    });
    result
}

fn sort_key(
    x: i32,
    y: i32,
    corner: Corner,
    direction: Direction,
    metrics: GridMetrics,
) -> (i64, i64, i64, i64) {
    let (col, row) = metrics.snap_to_cell(x, y);
    let col_key = if corner.x_ascending() {
        col as i64
    } else {
        -(col as i64)
    };
    let row_key = if corner.y_ascending() {
        row as i64
    } else {
        -(row as i64)
    };
    let raw_x_key = if corner.x_ascending() {
        x as i64
    } else {
        -(x as i64)
    };
    let raw_y_key = if corner.y_ascending() {
        y as i64
    } else {
        -(y as i64)
    };

    match direction {
        Direction::VerticalFirst => (col_key, row_key, raw_x_key, raw_y_key),
        Direction::HorizontalFirst => (row_key, col_key, raw_y_key, raw_x_key),
    }
}

/// モニターの作業領域（ListView クライアント座標系）と格子間隔・アイコンサイズ・既存アイコン位置から、
/// Windows 標準格子に一致する原点 (`GridMetrics`) とマス目数 (`GridSize`) を求める。
///
/// Windows Explorer のデスクトップ ListView では、`GetItemPosition` が返す X 座標はセル内で
/// アイコン画像を中央寄せしたオフセット `(spacing_x - icon_size) / 2` を含み、Y 座標は上余白
/// （標準環境で 2px）を含む。既存アイコンがある場合は作業領域左上からの剰余の最頻値を優先し、
/// 環境差による半マスずれを防ぐ。
pub fn compute_monitor_grid<T>(
    work_left: i32,
    work_top: i32,
    work_width: i32,
    work_height: i32,
    spacing_x: i32,
    spacing_y: i32,
    icon_size: i32,
    existing_icons: &[PositionedIcon<T>],
) -> (GridMetrics, GridSize) {
    let sx = spacing_x.max(1);
    let sy = spacing_y.max(1);

    let default_offset_x = if icon_size > 0 && sx > icon_size {
        (sx - icon_size) / 2
    } else {
        0
    };
    let default_offset_y = 2.min(sy - 1);

    let (offset_x, offset_y) = if existing_icons.is_empty() {
        (default_offset_x, default_offset_y)
    } else {
        let mut x_counts: BTreeMap<i32, usize> = BTreeMap::new();
        let mut y_counts: BTreeMap<i32, usize> = BTreeMap::new();
        for ic in existing_icons {
            let rx = (i64::from(ic.x) - i64::from(work_left)).rem_euclid(i64::from(sx)) as i32;
            let ry = (i64::from(ic.y) - i64::from(work_top)).rem_euclid(i64::from(sy)) as i32;
            *x_counts.entry(rx).or_default() += 1;
            *y_counts.entry(ry).or_default() += 1;
        }
        let best_x = x_counts
            .into_iter()
            .max_by(|(v1, c1), (v2, c2)| {
                c1.cmp(c2).then_with(|| {
                    (i64::from(*v2) - i64::from(default_offset_x))
                        .abs()
                        .cmp(&(i64::from(*v1) - i64::from(default_offset_x)).abs())
                })
            })
            .map(|(v, _)| v)
            .unwrap_or(default_offset_x);
        let best_y = y_counts
            .into_iter()
            .max_by(|(v1, c1), (v2, c2)| {
                c1.cmp(c2).then_with(|| {
                    (i64::from(*v2) - i64::from(default_offset_y))
                        .abs()
                        .cmp(&(i64::from(*v1) - i64::from(default_offset_y)).abs())
                })
            })
            .map(|(v, _)| v)
            .unwrap_or(default_offset_y);
        (best_x, best_y)
    };

    let origin_x = work_left.saturating_add(offset_x);
    let origin_y = work_top.saturating_add(offset_y);

    let mut cols = (work_width.max(0) / sx) as usize;
    let mut rows = (work_height.max(0) / sy) as usize;

    // 最後の列・行のアイコン画像が作業領域をはみ出さないように確認（i64 演算）
    let check_icon_w = i64::from(icon_size.clamp(0, sx));
    let check_icon_h = i64::from(icon_size.clamp(0, sy));
    let work_right_64 = i64::from(work_left) + i64::from(work_width.max(0));
    let work_bottom_64 = i64::from(work_top) + i64::from(work_height.max(0));
    while cols > 1
        && i64::from(origin_x) + (cols as i64 - 1) * i64::from(sx) + check_icon_w > work_right_64
    {
        cols -= 1;
    }
    while rows > 1
        && i64::from(origin_y) + (rows as i64 - 1) * i64::from(sy) + check_icon_h > work_bottom_64
    {
        rows -= 1;
    }

    (
        GridMetrics {
            origin_x,
            origin_y,
            cell_width: sx,
            cell_height: sy,
        },
        GridSize { cols, rows },
    )
}

/// 全デスクトップアイコンを現在属しているモニターごとに振り分ける。
/// モニターをまたいで移動しないようにするため、各アイコンは中心座標が含まれるモニターへ割り当てる。
/// どのモニターの領域にも含まれない場合は、最も近いモニター（同距離時はプライマリ優先）に割り当てる。
pub fn assign_icons_to_monitors<T: Clone>(
    icons: &[PositionedIcon<T>],
    monitors: &[MonitorRegion],
    lv_offset_x: i32,
    lv_offset_y: i32,
    icon_half_w: i32,
    icon_half_h: i32,
) -> BTreeMap<String, Vec<PositionedIcon<T>>> {
    let mut grouped: BTreeMap<String, Vec<PositionedIcon<T>>> = BTreeMap::new();
    for m in monitors {
        grouped.insert(m.id.clone(), Vec::new());
    }
    if monitors.is_empty() {
        return grouped;
    }

    for ic in icons {
        let sx = i64::from(ic.x) + i64::from(lv_offset_x) + i64::from(icon_half_w);
        let sy = i64::from(ic.y) + i64::from(lv_offset_y) + i64::from(icon_half_h);

        let target = monitors
            .iter()
            .find(|m| {
                sx >= i64::from(m.bounds_left)
                    && sx < i64::from(m.bounds_right)
                    && sy >= i64::from(m.bounds_top)
                    && sy < i64::from(m.bounds_bottom)
            })
            .or_else(|| {
                monitors.iter().min_by_key(|m| {
                    let dx = if sx < i64::from(m.bounds_left) {
                        i64::from(m.bounds_left) - sx
                    } else if sx >= i64::from(m.bounds_right) {
                        sx - i64::from(m.bounds_right) + 1
                    } else {
                        0
                    };
                    let dy = if sy < i64::from(m.bounds_top) {
                        i64::from(m.bounds_top) - sy
                    } else if sy >= i64::from(m.bounds_bottom) {
                        sy - i64::from(m.bounds_bottom) + 1
                    } else {
                        0
                    };
                    (
                        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)),
                        !m.is_primary,
                    )
                })
            });

        if let Some(m) = target {
            grouped.entry(m.id.clone()).or_default().push(ic.clone());
        }
    }

    grouped
}

/// 1モニター分の全体整列計画を算出する（純粋関数）。
///
/// - 除外アイコンは動かさず、その現在位置に対応するマス目を占有済みとして予約する。
/// - 残りのアイコンは、現在の位置順を指定された基準角・方向に沿って読み取った順のまま、
///   空きマス目の先頭から順に詰める。
/// - すでに目標座標にいるアイコンは `moves` に含めない。
/// - マス目数を超えて収まらないアイコンは動かさず、`overflow_ids` に記録する。
pub fn plan_monitor_alignment<T: Clone + Eq + Hash>(
    icons: &[PositionedIcon<T>],
    excluded_ids: &HashSet<T>,
    grid: GridSize,
    metrics: GridMetrics,
    corner: Corner,
    direction: Direction,
) -> MonitorAlignPlan<T> {
    let mut occupied: HashSet<GridCell> = HashSet::new();
    let mut movable: Vec<PositionedIcon<T>> = Vec::new();
    let mut excluded_count = 0usize;

    for ic in icons {
        if excluded_ids.contains(&ic.id) {
            excluded_count += 1;
            let (col, row) = metrics.snap_to_cell(ic.x, ic.y);
            if col >= 0 && row >= 0 && (col as usize) < grid.cols && (row as usize) < grid.rows {
                occupied.insert(GridCell {
                    col: col as usize,
                    row: row as usize,
                });
            }
        } else {
            movable.push(ic.clone());
        }
    }

    let ordered_movable = sort_icons_by_position(&movable, corner, direction, metrics);
    let mut free_cells = enumerate_cells(grid, corner, direction)
        .into_iter()
        .filter(|cell| !occupied.contains(cell));

    let mut moves = Vec::new();
    let mut unchanged_count = 0usize;
    let mut overflow_ids = Vec::new();

    for ic in ordered_movable {
        if let Some(cell) = free_cells.next() {
            let (to_x, to_y) = metrics.cell_to_pixel(cell);
            if ic.x == to_x && ic.y == to_y {
                unchanged_count += 1;
            } else {
                moves.push(AlignPlanItem {
                    id: ic.id,
                    from_x: ic.x,
                    from_y: ic.y,
                    to_x,
                    to_y,
                    cell,
                });
            }
        } else {
            overflow_ids.push(ic.id);
        }
    }

    MonitorAlignPlan {
        moves,
        unchanged_count,
        excluded_count,
        overflow_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(col: usize, row: usize) -> GridCell {
        GridCell { col, row }
    }

    #[test]
    fn enumerate_all_eight_patterns_on_3x2_grid() {
        let grid = GridSize { cols: 3, rows: 2 };

        assert_eq!(
            enumerate_cells(grid, Corner::TopLeft, Direction::VerticalFirst),
            vec![c(0, 0), c(0, 1), c(1, 0), c(1, 1), c(2, 0), c(2, 1)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::TopLeft, Direction::HorizontalFirst),
            vec![c(0, 0), c(1, 0), c(2, 0), c(0, 1), c(1, 1), c(2, 1)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::TopRight, Direction::VerticalFirst),
            vec![c(2, 0), c(2, 1), c(1, 0), c(1, 1), c(0, 0), c(0, 1)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::TopRight, Direction::HorizontalFirst),
            vec![c(2, 0), c(1, 0), c(0, 0), c(2, 1), c(1, 1), c(0, 1)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::BottomLeft, Direction::VerticalFirst),
            vec![c(0, 1), c(0, 0), c(1, 1), c(1, 0), c(2, 1), c(2, 0)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::BottomLeft, Direction::HorizontalFirst),
            vec![c(0, 1), c(1, 1), c(2, 1), c(0, 0), c(1, 0), c(2, 0)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::BottomRight, Direction::VerticalFirst),
            vec![c(2, 1), c(2, 0), c(1, 1), c(1, 0), c(0, 1), c(0, 0)]
        );
        assert_eq!(
            enumerate_cells(grid, Corner::BottomRight, Direction::HorizontalFirst),
            vec![c(2, 1), c(1, 1), c(0, 1), c(2, 0), c(1, 0), c(0, 0)]
        );
    }

    #[test]
    fn enumerate_empty_grid_returns_empty() {
        assert!(enumerate_cells(
            GridSize { cols: 0, rows: 5 },
            Corner::TopLeft,
            Direction::VerticalFirst
        )
        .is_empty());
        assert!(enumerate_cells(
            GridSize { cols: 5, rows: 0 },
            Corner::BottomRight,
            Direction::HorizontalFirst
        )
        .is_empty());
    }

    #[test]
    fn enumerate_covers_every_cell_exactly_once() {
        let grid = GridSize { cols: 4, rows: 5 };
        for corner in Corner::ALL {
            for dir in [Direction::VerticalFirst, Direction::HorizontalFirst] {
                let cells = enumerate_cells(grid, corner, dir);
                assert_eq!(cells.len(), 20);
                let unique: HashSet<_> = cells.into_iter().collect();
                assert_eq!(unique.len(), 20);
            }
        }
    }

    #[test]
    fn find_first_free_cell_respects_order_and_holes() {
        let grid = GridSize { cols: 3, rows: 2 };

        let empty = HashSet::new();
        assert_eq!(
            find_first_free_cell(grid, Corner::TopRight, Direction::VerticalFirst, &empty),
            Some(c(2, 0))
        );

        let occupied: HashSet<_> = [c(2, 0), c(1, 0)].into_iter().collect();
        assert_eq!(
            find_first_free_cell(grid, Corner::TopRight, Direction::VerticalFirst, &occupied),
            Some(c(2, 1))
        );

        assert_eq!(
            find_first_free_cell(grid, Corner::TopRight, Direction::HorizontalFirst, &occupied),
            Some(c(0, 0))
        );

        let out_of_bounds: HashSet<_> = [c(99, 99)].into_iter().collect();
        assert_eq!(
            find_first_free_cell(
                grid,
                Corner::BottomLeft,
                Direction::HorizontalFirst,
                &out_of_bounds
            ),
            Some(c(0, 1))
        );
    }

    #[test]
    fn find_first_free_cell_returns_none_when_full() {
        let grid = GridSize { cols: 2, rows: 2 };
        let full: HashSet<_> = [c(0, 0), c(0, 1), c(1, 0), c(1, 1)].into_iter().collect();
        for corner in Corner::ALL {
            for dir in [Direction::VerticalFirst, Direction::HorizontalFirst] {
                assert_eq!(find_first_free_cell(grid, corner, dir, &full), None);
            }
        }
    }

    #[test]
    fn sort_icons_preserves_reading_order_for_all_eight_patterns() {
        let metrics = GridMetrics {
            origin_x: 20,
            origin_y: 10,
            cell_width: 80,
            cell_height: 100,
        };

        let icons = vec![
            PositionedIcon { id: "D", x: 100, y: 110 },
            PositionedIcon { id: "B", x: 100, y: 10 },
            PositionedIcon { id: "C", x: 20, y: 110 },
            PositionedIcon { id: "A", x: 20, y: 10 },
        ];

        let ids = |corner, dir| -> Vec<&str> {
            sort_icons_by_position(&icons, corner, dir, metrics)
                .into_iter()
                .map(|i| i.id)
                .collect()
        };

        assert_eq!(ids(Corner::TopLeft, Direction::VerticalFirst), vec!["A", "C", "B", "D"]);
        assert_eq!(ids(Corner::TopLeft, Direction::HorizontalFirst), vec!["A", "B", "C", "D"]);
        assert_eq!(ids(Corner::TopRight, Direction::VerticalFirst), vec!["B", "D", "A", "C"]);
        assert_eq!(ids(Corner::TopRight, Direction::HorizontalFirst), vec!["B", "A", "D", "C"]);
        assert_eq!(ids(Corner::BottomLeft, Direction::VerticalFirst), vec!["C", "A", "D", "B"]);
        assert_eq!(ids(Corner::BottomLeft, Direction::HorizontalFirst), vec!["C", "D", "A", "B"]);
        assert_eq!(ids(Corner::BottomRight, Direction::VerticalFirst), vec!["D", "B", "C", "A"]);
        assert_eq!(ids(Corner::BottomRight, Direction::HorizontalFirst), vec!["D", "C", "B", "A"]);
    }

    #[test]
    fn sort_icons_tolerates_small_pixel_jitter_within_cell() {
        let metrics = GridMetrics {
            origin_x: 0,
            origin_y: 0,
            cell_width: 80,
            cell_height: 100,
        };

        let icons = vec![
            PositionedIcon { id: "row1", x: 3, y: 102 },
            PositionedIcon { id: "row0", x: 7, y: 4 },
            PositionedIcon { id: "col1_row0", x: 79, y: 0 },
        ];

        let sorted: Vec<_> = sort_icons_by_position(
            &icons,
            Corner::TopLeft,
            Direction::VerticalFirst,
            metrics,
        )
        .into_iter()
        .map(|i| i.id)
        .collect();

        assert_eq!(sorted, vec!["row0", "row1", "col1_row0"]);
    }

    #[test]
    fn sort_icons_is_stable_for_identical_coordinates() {
        let metrics = GridMetrics {
            origin_x: 0,
            origin_y: 0,
            cell_width: 80,
            cell_height: 100,
        };

        let icons = vec![
            PositionedIcon { id: "first", x: 10, y: 10 },
            PositionedIcon { id: "second", x: 10, y: 10 },
            PositionedIcon { id: "third", x: 10, y: 10 },
        ];

        let sorted: Vec<_> = sort_icons_by_position(
            &icons,
            Corner::BottomRight,
            Direction::HorizontalFirst,
            metrics,
        )
        .into_iter()
        .map(|i| i.id)
        .collect();

        assert_eq!(sorted, vec!["first", "second", "third"]);
    }

    #[test]
    fn plan_packs_from_corner_preserving_order_for_all_eight_patterns() {
        let grid = GridSize { cols: 4, rows: 3 };
        let metrics = GridMetrics {
            origin_x: 26,
            origin_y: 2,
            cell_width: 101,
            cell_height: 101,
        };
        let empty_excl: HashSet<&str> = HashSet::new();

        // 4x3 の格子上に散らばった 4 つのアイコン（(1,0), (2,1), (0,2), (3,2)）
        let mk = |id: &'static str, col: usize, row: usize| {
            let (x, y) = metrics.cell_to_pixel(c(col, row));
            PositionedIcon { id, x, y }
        };
        let icons = vec![
            mk("P", 1, 0),
            mk("Q", 2, 1),
            mk("R", 0, 2),
            mk("S", 3, 2),
        ];

        for corner in Corner::ALL {
            for dir in [Direction::VerticalFirst, Direction::HorizontalFirst] {
                let expected_order: Vec<&str> =
                    sort_icons_by_position(&icons, corner, dir, metrics)
                        .into_iter()
                        .map(|i| i.id)
                        .collect();
                let expected_cells: Vec<GridCell> =
                    enumerate_cells(grid, corner, dir).into_iter().take(4).collect();

                let plan = plan_monitor_alignment(&icons, &empty_excl, grid, metrics, corner, dir);
                assert!(plan.overflow_ids.is_empty());
                assert_eq!(plan.excluded_count, 0);

                // 計画適用後の各アイコン位置を復元して検証
                let mut final_pos: BTreeMap<&str, GridCell> = icons
                    .iter()
                    .map(|ic| {
                        let (col, row) = metrics.snap_to_cell(ic.x, ic.y);
                        (ic.id, c(col as usize, row as usize))
                    })
                    .collect();
                for mv in &plan.moves {
                    assert_eq!((mv.to_x, mv.to_y), metrics.cell_to_pixel(mv.cell));
                    final_pos.insert(mv.id, mv.cell);
                }

                for (id, expected_cell) in expected_order.iter().zip(expected_cells.iter()) {
                    assert_eq!(
                        final_pos.get(id),
                        Some(expected_cell),
                        "Mismatch for corner={:?}, dir={:?}, id={}",
                        corner,
                        dir,
                        id
                    );
                }
            }
        }
    }

    #[test]
    fn plan_avoids_excluded_icon_cells() {
        let grid = GridSize { cols: 3, rows: 2 };
        let metrics = GridMetrics {
            origin_x: 26,
            origin_y: 2,
            cell_width: 101,
            cell_height: 101,
        };

        let mk = |id: &'static str, col: usize, row: usize| {
            let (x, y) = metrics.cell_to_pixel(c(col, row));
            PositionedIcon { id, x, y }
        };

        // 右上角 (2,0) に除外アイコン "PIN" を固定配置
        let icons = vec![
            mk("PIN", 2, 0),
            mk("A", 1, 0),
            mk("B", 0, 1),
        ];
        let excluded: HashSet<&str> = ["PIN"].into_iter().collect();

        let plan = plan_monitor_alignment(
            &icons,
            &excluded,
            grid,
            metrics,
            Corner::TopRight,
            Direction::VerticalFirst,
        );

        assert_eq!(plan.excluded_count, 1);
        assert!(plan.overflow_ids.is_empty());
        // PIN は移動対象に含まれない
        assert!(!plan.moves.iter().any(|m| m.id == "PIN"));

        // 右上・縦優先の順は (2,0)[除外], (2,1), (1,0)...
        // A(1,0) が先、B(0,1) が後なので A -> (2,1), B -> (1,0)
        assert_eq!(plan.moves.len(), 2);
        assert_eq!(plan.moves[0].id, "A");
        assert_eq!(plan.moves[0].cell, c(2, 1));
        assert_eq!(plan.moves[1].id, "B");
        assert_eq!(plan.moves[1].cell, c(1, 0));
    }

    #[test]
    fn plan_leaves_overflow_icons_unmoved_when_grid_is_full() {
        let grid = GridSize { cols: 2, rows: 2 }; // 4 マス
        let metrics = GridMetrics {
            origin_x: 0,
            origin_y: 0,
            cell_width: 100,
            cell_height: 100,
        };
        let excluded: HashSet<&str> = ["EX"].into_iter().collect(); // 1マス占有 → 空き3マス

        // 除外1 + 可動4 = 計5アイコン（1つ収まらない）
        let icons = vec![
            PositionedIcon { id: "EX", x: 0, y: 0 },
            PositionedIcon { id: "I1", x: 100, y: 0 },
            PositionedIcon { id: "I2", x: 200, y: 0 },
            PositionedIcon { id: "I3", x: 300, y: 0 },
            PositionedIcon { id: "I4", x: 400, y: 0 },
        ];

        let plan = plan_monitor_alignment(
            &icons,
            &excluded,
            grid,
            metrics,
            Corner::TopLeft,
            Direction::VerticalFirst,
        );

        assert_eq!(plan.excluded_count, 1);
        assert_eq!(plan.moves.len() + plan.unchanged_count, 3);
        assert_eq!(plan.overflow_ids, vec!["I4"]);
        assert!(!plan.moves.iter().any(|m| m.id == "I4"));
    }

    #[test]
    fn plan_produces_no_moves_when_already_aligned() {
        let grid = GridSize { cols: 3, rows: 2 };
        let metrics = GridMetrics {
            origin_x: 26,
            origin_y: 2,
            cell_width: 101,
            cell_height: 101,
        };
        let empty_excl: HashSet<&str> = HashSet::new();

        // 右下・横優先の先頭3マス: (2,1), (1,1), (0,1)
        let order = enumerate_cells(grid, Corner::BottomRight, Direction::HorizontalFirst);
        let icons: Vec<_> = ["A", "B", "C"]
            .into_iter()
            .zip(order.into_iter())
            .map(|(id, cell)| {
                let (x, y) = metrics.cell_to_pixel(cell);
                PositionedIcon { id, x, y }
            })
            .collect();

        let plan = plan_monitor_alignment(
            &icons,
            &empty_excl,
            grid,
            metrics,
            Corner::BottomRight,
            Direction::HorizontalFirst,
        );

        assert!(plan.moves.is_empty());
        assert_eq!(plan.unchanged_count, 3);
        assert!(plan.overflow_ids.is_empty());
    }

    #[test]
    fn compute_monitor_grid_matches_windows_desktop_metrics() {
        let existing = vec![
            PositionedIcon { id: "a", x: 26, y: 2 },
            PositionedIcon { id: "b", x: 26, y: 103 },
            PositionedIcon { id: "c", x: 127, y: 204 },
        ];
        let (metrics, grid) = compute_monitor_grid(0, 0, 1920, 1040, 101, 101, 48, &existing);
        assert_eq!(metrics.origin_x, 26);
        assert_eq!(metrics.origin_y, 2);
        assert_eq!(metrics.cell_width, 101);
        assert_eq!(metrics.cell_height, 101);
        assert_eq!(grid, GridSize { cols: 19, rows: 10 });

        // 既存アイコンが空でも理論値から同じ原点・マス目が得られること
        let (metrics_empty, grid_empty) =
            compute_monitor_grid::<&str>(0, 0, 1920, 1040, 101, 101, 48, &[]);
        assert_eq!(metrics_empty, metrics);
        assert_eq!(grid_empty, grid);
    }

    #[test]
    fn assign_icons_keeps_each_icon_on_its_own_monitor() {
        let monitors = vec![
            MonitorRegion {
                id: "M1".into(),
                is_primary: true,
                bounds_left: 0,
                bounds_top: 0,
                bounds_right: 1920,
                bounds_bottom: 1080,
                work_left: 0,
                work_top: 0,
                work_right: 1920,
                work_bottom: 1040,
            },
            MonitorRegion {
                id: "M2".into(),
                is_primary: false,
                bounds_left: 1920,
                bounds_top: 0,
                bounds_right: 3840,
                bounds_bottom: 1080,
                work_left: 1920,
                work_top: 0,
                work_right: 3840,
                work_bottom: 1040,
            },
        ];
        let icons = vec![
            PositionedIcon { id: "left_icon", x: 100, y: 100 },
            PositionedIcon { id: "right_icon", x: 2050, y: 100 },
        ];
        let grouped = assign_icons_to_monitors(&icons, &monitors, 0, 0, 24, 24);
        assert_eq!(grouped["M1"].len(), 1);
        assert_eq!(grouped["M1"][0].id, "left_icon");
        assert_eq!(grouped["M2"].len(), 1);
        assert_eq!(grouped["M2"][0].id, "right_icon");
    }

    #[test]
    fn coordinate_math_does_not_overflow_on_extreme_values() {
        let m = GridMetrics {
            origin_x: i32::MIN + 10,
            origin_y: i32::MAX - 10,
            cell_width: 101,
            cell_height: 101,
        };
        let _ = m.snap_to_cell(i32::MAX, i32::MIN);
        let _ = m.cell_to_pixel(GridCell {
            col: usize::MAX / 2,
            row: usize::MAX / 2,
        });
    }
}
