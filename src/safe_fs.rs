use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};

/// 設定・スナップショット JSON ファイルの読み込みサイズ上限（1 MiB）
pub const MAX_JSON_FILE_BYTES: u64 = 1024 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// `SHGetKnownFolderPath` でシステム既知フォルダーを取得する（エラー時も `CoTaskMemFree` を必ず解放）。
pub fn get_known_folder_path(rfid: &GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(rfid, KF_FLAG_DEFAULT, None).ok()?;
        let res = pwstr.to_string();
        CoTaskMemFree(Some(pwstr.0 as *const _));
        let s = res.ok()?;
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }
}

/// パスが存在し、シンボリックリンクまたはリパースポイント（ジャンクション等）であれば `true`。
pub fn is_symlink_or_reparse_point(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let is_sym = meta.file_type().is_symlink();
            let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
            Ok(is_sym || is_reparse)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("ファイル属性の確認に失敗しました: {}", e)),
    }
}

/// 指定パスが通常ファイル（リンクやディレクトリでない）として存在するか確認する。
pub fn is_regular_non_link_file(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let is_reparse = (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
            meta.file_type().is_file() && !meta.file_type().is_symlink() && !is_reparse
        }
        Err(_) => false,
    }
}

/// 対象ファイルおよびその直近親ディレクトリがシンボリックリンク／リパースポイントでないことを確認する。
pub fn verify_not_link(path: &Path) -> Result<(), String> {
    if is_symlink_or_reparse_point(path)? {
        return Err("リンク先のファイルには読み書きできません。".to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && is_symlink_or_reparse_point(parent)? {
            return Err("リンク先のフォルダーには読み書きできません。".to_string());
        }
    }
    Ok(())
}

/// サイズ上限付き・リンク拒否でテキストファイルを読み込む。
pub fn read_bounded_no_symlink(path: &Path, max_bytes: u64) -> Result<String, String> {
    verify_not_link(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("ファイルの情報を取得できませんでした: {}", e))?;
    if !meta.file_type().is_file() {
        return Err("通常のファイルではないため読み込めません。".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!(
            "ファイルサイズが上限（{} バイト）を超えています。",
            max_bytes
        ));
    }

    let file =
        fs::File::open(path).map_err(|e| format!("ファイルを開けませんでした: {}", e))?;
    let mut limited = file.take(max_bytes.saturating_add(1));
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| format!("ファイルの読み込みに失敗しました: {}", e))?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!(
            "ファイルサイズが上限（{} バイト）を超えています。",
            max_bytes
        ));
    }
    String::from_utf8(bytes).map_err(|e| format!("ファイルの文字コードが不正です: {}", e))
}

/// リンクでないことを確認した上で、同一フォルダーへの一時ファイル＋`MoveFileExW` で原子的に書き込む。
pub fn atomic_write_no_symlink(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| "保存先フォルダーを特定できませんでした。".to_string())?;

    if parent.exists() {
        if is_symlink_or_reparse_point(parent)? {
            return Err("リンク先のフォルダーには保存できません。".to_string());
        }
    } else {
        // 作成する親の親（例: %APPDATA%）がリンクでないか確認した上で作成
        if let Some(grand) = parent.parent() {
            if !grand.as_os_str().is_empty() && grand.exists() && is_symlink_or_reparse_point(grand)?
            {
                return Err("リンク先のフォルダーには保存できません。".to_string());
            }
        }
        fs::create_dir_all(parent)
            .map_err(|e| format!("保存フォルダーの作成に失敗しました: {}", e))?;
        if is_symlink_or_reparse_point(parent)? {
            return Err("リンク先のフォルダーには保存できません。".to_string());
        }
    }

    if is_symlink_or_reparse_point(path)? {
        return Err("リンク先のファイルには上書きできません。".to_string());
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".iconcorner_tmp_{}_{}_{}.tmp", std::process::id(), nanos, seq);
    let tmp_path = parent.join(tmp_name);

    // `create_new(true)` で既存リンク等への追随書き込みを防止
    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|e| format!("一時ファイルの作成に失敗しました: {}", e))?;

    let write_res = (|| -> Result<(), String> {
        tmp_file
            .write_all(data)
            .map_err(|e| format!("一時ファイルへの書き込みに失敗しました: {}", e))?;
        tmp_file
            .sync_all()
            .map_err(|e| format!("一時ファイルの同期に失敗しました: {}", e))?;
        Ok(())
    })();

    drop(tmp_file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    // 置換直前にも対象がリンクになっていないか再確認
    if is_symlink_or_reparse_point(path)? {
        let _ = fs::remove_file(&tmp_path);
        return Err("リンク先のファイルには上書きできません。".to_string());
    }

    let src_w: Vec<u16> = tmp_path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let moved = unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if let Err(e) = moved {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("ファイルの置き換えに失敗しました: {}", e));
    }
    Ok(())
}

/// リンクでない通常ファイルであれば削除する。存在しない場合は `Ok(())`。
pub fn remove_regular_file_if_exists(path: &Path) -> Result<(), String> {
    if !path.exists() && !is_symlink_or_reparse_point(path)? {
        return Ok(());
    }
    if is_symlink_or_reparse_point(path)? {
        return Err("リンクファイルは削除しませんでした。".to_string());
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("ファイルの削除に失敗しました: {}", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "iconcorner_safefs_{}_{}_{}",
            label,
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn atomic_write_and_bounded_read_roundtrip() {
        let root = temp_root("roundtrip");
        let file = root.join("sub").join("data.json");

        atomic_write_no_symlink(&file, b"hello").unwrap();
        assert_eq!(read_bounded_no_symlink(&file, 1024).unwrap(), "hello");

        // 既存ファイルの上書き置換も原子的に行えること
        atomic_write_no_symlink(&file, b"updated-content").unwrap();
        assert_eq!(
            read_bounded_no_symlink(&file, 1024).unwrap(),
            "updated-content"
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn bounded_read_rejects_oversized_files() {
        let root = temp_root("oversized");
        let file = root.join("big.json");
        let payload = vec![b'a'; 2048];
        atomic_write_no_symlink(&file, &payload).unwrap();

        assert!(read_bounded_no_symlink(&file, 1024).is_err());
        assert!(read_bounded_no_symlink(&file, 2048).is_ok());

        let _ = fs::remove_dir_all(root);
    }
}
