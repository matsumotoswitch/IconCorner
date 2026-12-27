use crate::layout::{Corner, Direction};
use crate::safe_fs::{
    atomic_write_no_symlink, get_known_folder_path, is_regular_non_link_file,
    read_bounded_no_symlink, remove_regular_file_if_exists, MAX_JSON_FILE_BYTES,
};
use crate::snapshot::migrate_snapshot_file;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use windows::Win32::UI::Shell::FOLDERID_RoamingAppData;

/// ポータブル保存が明示的に選択されていることを示すマーカーファイル名
pub const PORTABLE_MARKER_FILENAME: &str = "portable.txt";

/// モニター設定エントリの上限
pub const MAX_MONITOR_SETTINGS: usize = 64;

/// 除外アイコン指定件数の上限
pub const MAX_EXCLUDED_ICONS: usize = 2_048;

/// モニターごとの整列設定
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MonitorAlignSettings {
    pub corner: Corner,
    pub direction: Direction,
}

/// ドラッグしてデスクトップに置いたファイルの扱い
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DragBehavior {
    /// 置いた場所のまま（初期値）
    #[default]
    KeepPosition,
    /// 空き場所へ入れる
    MoveToFreeSlot,
}

/// 設定の保存先
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StorageLocation {
    /// このPCのユーザー設定（Roaming AppData 配下）
    #[default]
    UserProfile,
    /// プログラムと同じフォルダー（明示マーカー `portable.txt` 併用）
    Portable,
}

/// アプリケーション全体の設定
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub version: u32,
    pub monitors: BTreeMap<String, MonitorAlignSettings>,
    /// 新しいファイルを入れる画面のモニターID（None の場合はメインモニター）
    pub new_file_monitor: Option<String>,
    pub drag_behavior: DragBehavior,
    /// 動かさないアイコンの識別子一覧（parsing_name のみ）
    pub excluded_icons: Vec<String>,
    /// Windows の起動時に自動で始める（初期オン）
    pub auto_start: bool,
    pub storage_location: StorageLocation,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            monitors: BTreeMap::new(),
            new_file_monitor: None,
            drag_behavior: DragBehavior::KeepPosition,
            excluded_icons: Vec::new(),
            auto_start: true,
            storage_location: StorageLocation::UserProfile,
        }
    }
}

impl AppSettings {
    pub fn monitor_settings(&self, monitor_id: &str) -> MonitorAlignSettings {
        self.monitors.get(monitor_id).copied().unwrap_or_default()
    }

    pub fn set_monitor_settings(&mut self, monitor_id: &str, cfg: MonitorAlignSettings) {
        if !self.monitors.contains_key(monitor_id) && self.monitors.len() >= MAX_MONITOR_SETTINGS {
            return;
        }
        self.monitors.insert(monitor_id.to_string(), cfg);
    }

    /// 除外アイコンの正規化キー（小文字 `parsing_name`）の HashSet を構築する（O(1) 照合用）。
    pub fn excluded_set(&self) -> HashSet<String> {
        self.excluded_icons
            .iter()
            .take(MAX_EXCLUDED_ICONS)
            .map(|s| s.to_ascii_lowercase())
            .collect()
    }

    pub fn is_excluded(&self, parsing_name: &str) -> bool {
        self.excluded_icons
            .iter()
            .any(|s| s.eq_ignore_ascii_case(parsing_name))
    }

    pub fn set_excluded(&mut self, parsing_name: &str, excluded: bool) {
        if excluded {
            if !self.is_excluded(parsing_name) && self.excluded_icons.len() < MAX_EXCLUDED_ICONS {
                self.excluded_icons.push(parsing_name.to_string());
            }
        } else {
            self.excluded_icons
                .retain(|s| !s.eq_ignore_ascii_case(parsing_name));
        }
    }

    /// 読み込み直後の件数上限チェック・正規化を行う。
    pub fn validate_limits(&self) -> Result<(), String> {
        if self.monitors.len() > MAX_MONITOR_SETTINGS {
            return Err(format!(
                "モニター設定数が上限（{} 件）を超えています。",
                MAX_MONITOR_SETTINGS
            ));
        }
        if self.excluded_icons.len() > MAX_EXCLUDED_ICONS {
            return Err(format!(
                "動かさないアイコンの指定件数が上限（{} 件）を超えています。",
                MAX_EXCLUDED_ICONS
            ));
        }
        Ok(())
    }
}

/// 設定ファイル候補のパス一式
#[derive(Debug, Clone)]
pub struct StoragePaths {
    /// `FOLDERID_RoamingAppData\IconCorner\settings.json`（取得不可時は `None`、カレントディレクトリへフォールバックしない）
    pub user_file: Option<PathBuf>,
    /// `<exe_dir>\settings.json`
    pub portable_file: Option<PathBuf>,
    /// `<exe_dir>\portable.txt`（ポータブルモード有効化の明示マーカー）
    pub portable_marker: Option<PathBuf>,
}

impl StoragePaths {
    pub fn default_paths() -> Self {
        let user_file = get_known_folder_path(&FOLDERID_RoamingAppData)
            .map(|base| base.join("IconCorner").join("settings.json"));

        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let portable_file = exe_dir.as_ref().map(|d| d.join("settings.json"));
        let portable_marker = exe_dir.as_ref().map(|d| d.join(PORTABLE_MARKER_FILENAME));

        Self {
            user_file,
            portable_file,
            portable_marker,
        }
    }

    pub fn path_for(&self, location: StorageLocation) -> Option<&Path> {
        match location {
            StorageLocation::UserProfile => self.user_file.as_deref(),
            StorageLocation::Portable => self.portable_file.as_deref(),
        }
    }

    /// 明示的マーカー `portable.txt` が通常ファイルとして存在する場合のみポータブル有効とみなす。
    pub fn is_portable_enabled(&self) -> bool {
        self.portable_marker
            .as_deref()
            .is_some_and(is_regular_non_link_file)
    }

    /// 直前の配置スナップショットの保存パス（設定ファイルと同じフォルダー内）
    pub fn snapshot_path_for(&self, location: StorageLocation) -> Option<PathBuf> {
        let settings_path = self.path_for(location)?;
        let dir = settings_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())?;
        Some(dir.join("last_layout.json"))
    }
}

/// 設定読み込み結果
#[derive(Debug, Clone)]
pub struct LoadedSettings {
    pub settings: AppSettings,
    pub is_first_run: bool,
    pub loaded_from: Option<PathBuf>,
}

/// 明示的なポータブルマーカー（`portable.txt`）がある場合のみポータブル設定を読み込み、
/// 無い場合はユーザー設定（Roaming AppData）を読み込む。
/// サイズ超過・破損・取得不能時は既定値で起動する。
pub fn load_settings(paths: &StoragePaths) -> LoadedSettings {
    if paths.is_portable_enabled() {
        if let Some(ref pfile) = paths.portable_file {
            if pfile.exists() {
                if let Ok(mut settings) = read_json_file(pfile) {
                    settings.storage_location = StorageLocation::Portable;
                    return LoadedSettings {
                        settings,
                        is_first_run: false,
                        loaded_from: Some(pfile.clone()),
                    };
                }
            }
        }
    }

    if let Some(ref ufile) = paths.user_file {
        if ufile.exists() {
            if let Ok(mut settings) = read_json_file(ufile) {
                settings.storage_location = StorageLocation::UserProfile;
                return LoadedSettings {
                    settings,
                    is_first_run: false,
                    loaded_from: Some(ufile.clone()),
                };
            }
        }
    }

    LoadedSettings {
        settings: AppSettings::default(),
        is_first_run: true,
        loaded_from: None,
    }
}

/// 現在の `storage_location` に従って設定を原子的に保存する（リンク拒否）。
///
/// - `Portable` の場合：マーカー `portable.txt` と `settings.json` を書き込む。
/// - `UserProfile` の場合：ユーザー領域へ書き込み、ポータブルのマーカー `portable.txt` と古い `settings.json` を削除する。
pub fn save_settings(settings: &AppSettings, paths: &StoragePaths) -> Result<PathBuf, String> {
    settings.validate_limits()?;

    let target = paths
        .path_for(settings.storage_location)
        .ok_or_else(|| "設定の保存先フォルダーを取得できませんでした。".to_string())?;

    if settings.storage_location == StorageLocation::Portable {
        let marker = paths
            .portable_marker
            .as_deref()
            .ok_or_else(|| "ポータブル設定のマーカー先を取得できませんでした。".to_string())?;
        atomic_write_no_symlink(marker, b"")
            .map_err(|e| format!("ポータブル設定のマーカーを作成できませんでした: {}", e))?;
    }

    write_json_file(target, settings)?;

    let other_location = match settings.storage_location {
        StorageLocation::UserProfile => StorageLocation::Portable,
        StorageLocation::Portable => StorageLocation::UserProfile,
    };
    if let (Some(old_snap), Some(new_snap)) = (
        paths.snapshot_path_for(other_location),
        paths.snapshot_path_for(settings.storage_location),
    ) {
        if old_snap.exists() {
            let _ = migrate_snapshot_file(&old_snap, &new_snap);
        }
    }

    if settings.storage_location == StorageLocation::UserProfile {
        if let Some(ref marker) = paths.portable_marker {
            remove_regular_file_if_exists(marker).map_err(|e| {
                format!(
                    "プログラムと同じフォルダー内のポータブル設定マーカーを削除できませんでした: {}",
                    e
                )
            })?;
        }
        if let Some(ref pfile) = paths.portable_file {
            if is_regular_non_link_file(pfile) {
                remove_regular_file_if_exists(pfile).map_err(|e| {
                    format!(
                        "プログラムと同じフォルダー内の古い設定ファイルを削除できませんでした: {}",
                        e
                    )
                })?;
            }
        }
    }

    Ok(target.to_path_buf())
}

fn read_json_file(path: &Path) -> Result<AppSettings, String> {
    let text = read_bounded_no_symlink(path, MAX_JSON_FILE_BYTES)
        .map_err(|e| format!("設定ファイルの読み込みに失敗しました: {}", e))?;
    let settings: AppSettings = serde_json::from_str(&text)
        .map_err(|e| format!("設定ファイルの解析に失敗しました: {}", e))?;
    settings.validate_limits()?;
    Ok(settings)
}

fn write_json_file(path: &Path, settings: &AppSettings) -> Result<(), String> {
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("設定の変換に失敗しました: {}", e))?;
    if json.len() as u64 > MAX_JSON_FILE_BYTES {
        return Err("設定データがサイズ上限を超えています。".to_string());
    }
    atomic_write_no_symlink(path, json.as_bytes())
        .map_err(|e| format!("設定ファイルの書き込みに失敗しました: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_test_paths(label: &str) -> (PathBuf, StoragePaths) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "iconcorner_test_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ));
        let portable_dir = root.join("portable");
        let paths = StoragePaths {
            user_file: Some(root.join("user").join("IconCorner").join("settings.json")),
            portable_file: Some(portable_dir.join("settings.json")),
            portable_marker: Some(portable_dir.join(PORTABLE_MARKER_FILENAME)),
        };
        (root, paths)
    }

    #[test]
    fn first_run_returns_defaults() {
        let (root, paths) = temp_test_paths("first_run");
        let loaded = load_settings(&paths);
        assert!(loaded.is_first_run);
        assert_eq!(loaded.settings.auto_start, true);
        assert_eq!(loaded.settings.drag_behavior, DragBehavior::KeepPosition);
        assert_eq!(loaded.settings.storage_location, StorageLocation::UserProfile);
        assert_eq!(
            loaded.settings.monitor_settings("DISPLAY1"),
            MonitorAlignSettings {
                corner: Corner::TopLeft,
                direction: Direction::VerticalFirst
            }
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn save_load_and_switch_storage_location() {
        let (root, paths) = temp_test_paths("switch");
        let ufile = paths.user_file.as_ref().unwrap();
        let pfile = paths.portable_file.as_ref().unwrap();
        let pmarker = paths.portable_marker.as_ref().unwrap();

        let mut cfg = AppSettings::default();
        cfg.set_monitor_settings(
            "\\\\.\\DISPLAY1",
            MonitorAlignSettings {
                corner: Corner::TopRight,
                direction: Direction::HorizontalFirst,
            },
        );
        cfg.drag_behavior = DragBehavior::MoveToFreeSlot;
        cfg.auto_start = false;
        cfg.set_excluded("C:\\Users\\Test\\Desktop\\memo.txt", true);

        // 1. ユーザー設定へ保存
        save_settings(&cfg, &paths).unwrap();
        assert!(ufile.exists());
        assert!(!pfile.exists());
        assert!(!pmarker.exists());

        let loaded = load_settings(&paths);
        assert!(!loaded.is_first_run);
        assert_eq!(loaded.settings, cfg);

        // 2. ポータブルへ切り替え（マーカーと設定ファイル両方が作成される）
        cfg.storage_location = StorageLocation::Portable;
        cfg.set_monitor_settings(
            "\\\\.\\DISPLAY1",
            MonitorAlignSettings {
                corner: Corner::BottomRight,
                direction: Direction::VerticalFirst,
            },
        );
        save_settings(&cfg, &paths).unwrap();
        assert!(pfile.exists());
        assert!(pmarker.exists());

        let loaded2 = load_settings(&paths);
        assert_eq!(loaded2.settings.storage_location, StorageLocation::Portable);
        assert_eq!(
            loaded2.settings.monitor_settings("\\\\.\\DISPLAY1").corner,
            Corner::BottomRight
        );

        // 3. 再びユーザー設定へ切り替え（マーカーとポータブル側が削除されること）
        cfg.storage_location = StorageLocation::UserProfile;
        save_settings(&cfg, &paths).unwrap();
        assert!(ufile.exists());
        assert!(!pmarker.exists());
        assert!(!pfile.exists());

        let loaded3 = load_settings(&paths);
        assert_eq!(loaded3.settings.storage_location, StorageLocation::UserProfile);
        assert_eq!(
            loaded3.settings.monitor_settings("\\\\.\\DISPLAY1").corner,
            Corner::BottomRight
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn unmarked_adjacent_settings_is_ignored() {
        let (root, paths) = temp_test_paths("unmarked_portable");
        let pfile = paths.portable_file.as_ref().unwrap();
        fs::create_dir_all(pfile.parent().unwrap()).unwrap();

        // マーカー無しで exe 隣接に細工した settings.json を配置
        let mut forged = AppSettings::default();
        forged.set_monitor_settings(
            "\\\\.\\DISPLAY1",
            MonitorAlignSettings {
                corner: Corner::BottomRight,
                direction: Direction::HorizontalFirst,
            },
        );
        fs::write(pfile, serde_json::to_string(&forged).unwrap()).unwrap();

        let loaded = load_settings(&paths);
        // マーカーが無いため読み込まれず、初回デフォルト扱いになること
        assert!(loaded.is_first_run);
        assert_eq!(loaded.settings.storage_location, StorageLocation::UserProfile);
        assert_eq!(
            loaded.settings.monitor_settings("\\\\.\\DISPLAY1").corner,
            Corner::TopLeft
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn oversized_settings_json_falls_back_to_defaults() {
        let (root, paths) = temp_test_paths("oversized_settings");
        let ufile = paths.user_file.as_ref().unwrap();
        fs::create_dir_all(ufile.parent().unwrap()).unwrap();

        // 1 MiB 超の巨大ファイルを配置
        let huge = " ".repeat((MAX_JSON_FILE_BYTES as usize) + 1024);
        fs::write(ufile, huge).unwrap();

        let loaded = load_settings(&paths);
        assert!(loaded.is_first_run);
        assert_eq!(loaded.settings, AppSettings::default());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn missing_user_folder_runs_with_defaults_and_refuses_save() {
        let paths = StoragePaths {
            user_file: None,
            portable_file: None,
            portable_marker: None,
        };
        let loaded = load_settings(&paths);
        assert!(loaded.is_first_run);
        assert_eq!(loaded.settings, AppSettings::default());
        assert!(save_settings(&loaded.settings, &paths).is_err());
    }
}
