use crate::safe_fs::{
    atomic_write_no_symlink, read_bounded_no_symlink, remove_regular_file_if_exists,
    MAX_JSON_FILE_BYTES,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// スナップショットに含められるアイコン件数の上限
///
/// 複数モニター構成でも通常のデスクトップアイコン数を大きく上回る余裕を持たせつつ、
/// 巨大な細工 JSON によるメモリ枯渇や処理停滞を防ぐための上限。
pub const MAX_SNAPSHOT_ICONS: usize = 4_096;

/// 1つのアイコンの保存済み座標
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IconPositionEntry {
    pub parsing_name: String,
    pub display_name: String,
    pub x: i32,
    pub y: i32,
}

/// 全体整列直前の全アイコン配置（1世代保存）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutSnapshot {
    pub version: u32,
    pub saved_at_unix_secs: u64,
    pub icons: Vec<IconPositionEntry>,
}

impl LayoutSnapshot {
    pub fn from_entries(mut icons: Vec<IconPositionEntry>) -> Self {
        if icons.len() > MAX_SNAPSHOT_ICONS {
            icons.truncate(MAX_SNAPSHOT_ICONS);
        }
        let saved_at_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            version: 1,
            saved_at_unix_secs,
            icons,
        }
    }
}

/// 直前の配置を指定パスへ原子的に保存する（リンク拒否）。
pub fn save_snapshot(snapshot: &LayoutSnapshot, path: &Path) -> Result<(), String> {
    if snapshot.icons.len() > MAX_SNAPSHOT_ICONS {
        return Err(format!(
            "保存できるアイコン数の上限（{} 件）を超えています。",
            MAX_SNAPSHOT_ICONS
        ));
    }
    let json = serde_json::to_string_pretty(snapshot)
        .map_err(|e| format!("配置データの変換に失敗しました: {}", e))?;
    if json.len() as u64 > MAX_JSON_FILE_BYTES {
        return Err("配置データがサイズ上限を超えています。".to_string());
    }
    atomic_write_no_symlink(path, json.as_bytes())
        .map_err(|e| format!("直前の配置の保存に失敗しました: {}", e))
}

/// 保存済みの直前の配置を読み込む。ファイルが無ければ `Ok(None)` を返す。
/// サイズ上限・件数上限・リンク拒否を検証する。
pub fn load_snapshot(path: &Path) -> Result<Option<LayoutSnapshot>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = read_bounded_no_symlink(path, MAX_JSON_FILE_BYTES)
        .map_err(|e| format!("直前の配置ファイルの読み込みに失敗しました: {}", e))?;
    let snapshot: LayoutSnapshot = serde_json::from_str(&text)
        .map_err(|e| format!("直前の配置ファイルの解析に失敗しました: {}", e))?;
    if snapshot.icons.len() > MAX_SNAPSHOT_ICONS {
        return Err(format!(
            "直前の配置ファイルの件数が上限（{} 件）を超えています。",
            MAX_SNAPSHOT_ICONS
        ));
    }
    Ok(Some(snapshot))
}

/// 設定の保存先変更に合わせて、直前の配置ファイルがあれば新しいフォルダーへ安全に移す。
pub fn migrate_snapshot_file(from: &Path, to: &Path) -> Result<(), String> {
    if from == to || !from.exists() {
        return Ok(());
    }
    let Some(snapshot) = load_snapshot(from)? else {
        return Ok(());
    };
    save_snapshot(&snapshot, to)?;
    let _ = remove_regular_file_if_exists(from);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "iconcorner_snap_test_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn load_returns_none_when_file_missing() {
        let root = temp_dir("missing");
        let path = root.join("last_layout.json");
        assert_eq!(load_snapshot(&path).unwrap(), None);
    }

    #[test]
    fn save_and_reload_snapshot_roundtrip() {
        let root = temp_dir("roundtrip");
        let path = root.join("sub").join("last_layout.json");

        let snap = LayoutSnapshot::from_entries(vec![
            IconPositionEntry {
                parsing_name: "C:\\Users\\Test\\Desktop\\a.txt".into(),
                display_name: "a.txt".into(),
                x: 26,
                y: 2,
            },
            IconPositionEntry {
                parsing_name: "::{645FF040-5081-101B-9F08-00AA002F954E}".into(),
                display_name: "ごみ箱".into(),
                x: 26,
                y: 103,
            },
        ]);

        save_snapshot(&snap, &path).unwrap();
        let loaded = load_snapshot(&path).unwrap().expect("snapshot should exist");
        assert_eq!(loaded, snap);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migrate_snapshot_moves_file_to_new_folder() {
        let root = temp_dir("migrate");
        let from = root.join("old").join("last_layout.json");
        let to = root.join("new").join("last_layout.json");

        let snap = LayoutSnapshot::from_entries(vec![IconPositionEntry {
            parsing_name: "C:\\Desktop\\x.txt".into(),
            display_name: "x.txt".into(),
            x: 127,
            y: 204,
        }]);
        save_snapshot(&snap, &from).unwrap();
        assert!(from.exists());

        migrate_snapshot_file(&from, &to).unwrap();
        assert!(!from.exists());
        assert!(to.exists());
        assert_eq!(load_snapshot(&to).unwrap(), Some(snap));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn load_snapshot_rejects_excessive_item_count() {
        let root = temp_dir("toomany");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("last_layout.json");

        let many: Vec<IconPositionEntry> = (0..=MAX_SNAPSHOT_ICONS)
            .map(|i| IconPositionEntry {
                parsing_name: format!("C:\\d\\{}.txt", i),
                display_name: format!("{}", i),
                x: 0,
                y: 0,
            })
            .collect();
        let raw = serde_json::to_string(&LayoutSnapshot {
            version: 1,
            saved_at_unix_secs: 0,
            icons: many,
        })
        .unwrap();
        fs::write(&path, raw).unwrap();

        assert!(load_snapshot(&path).is_err());
        let _ = fs::remove_dir_all(root);
    }
}
