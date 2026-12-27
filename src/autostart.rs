use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY, REG_OPTION_NON_VOLATILE,
    REG_SZ, REG_VALUE_TYPE,
};

pub const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
pub const STARTUP_APPROVED_SUBKEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
pub const RUN_VALUE_NAME: &str = "IconCorner";

/// 現在の Windows レジストリ上の自動起動登録状態
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoStartStatus {
    /// Run キーに登録があり、Windows 側のスタートアップ無効化もされていない（有効）
    Enabled { command: String },
    /// Run キーに登録はあるが、タスクマネージャー等で無効化されている
    DisabledByWindows { command: String },
    /// Run キーに登録がない（無効）
    Disabled,
}

impl AutoStartStatus {
    pub fn is_effectively_enabled(&self) -> bool {
        matches!(self, AutoStartStatus::Enabled { .. })
    }
}

/// 実行ファイルのパスから `Run` キー用の引用符付きコマンド文字列を組み立てる（純粋関数）。
pub fn format_run_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    let trimmed = raw.trim().trim_matches('"');
    format!("\"{}\"", trimmed)
}

/// `Run` キーの登録文字列から実行ファイルパス部分を取り出す（純粋関数）。
pub fn extract_exe_path_from_run_value(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            let inner = rest[..end].trim();
            return if inner.is_empty() {
                None
            } else {
                Some(inner.to_string())
            };
        }
        let inner = rest.trim();
        return if inner.is_empty() {
            None
        } else {
            Some(inner.to_string())
        };
    }
    // 引用符無しの場合、最初の空白まで、あるいは全体（パスに空白がある場合もあるため .exe まで優先）
    if let Some(idx) = s.to_ascii_lowercase().find(".exe") {
        return Some(s[..idx + 4].trim().to_string());
    }
    s.split_whitespace().next().map(|v| v.to_string())
}

/// `StartupApproved\Run` のバイナリ値から、Windows 側で無効化されているか判定する（純粋関数）。
///
/// Windows 10/11 では 12 バイトのバイナリ値の先頭バイトが偶数（`0x02`, `0x00`, `0x06` 等）なら有効、
/// 奇数（`0x03`, `0x01`, `0x05`, `0x07` 等）ならタスクマネージャーや Windows 設定で無効化されている。
pub fn is_startup_approved_disabled(data: &[u8]) -> bool {
    data.first().is_some_and(|&b| (b & 0x01) != 0)
}

/// 起動時に自動起動の登録パスを現在の exe へ付け替えるべきか判定する（純粋関数）。
///
/// 登録先ファイルが既に存在する場合は（別フォルダーのコピーを起動したケース等を考慮し）
/// 無条件に上書きせず `false` を返す。登録先ファイルが存在しない場合のみ `true` を返す。
pub fn should_repair_registered_path(
    registered_cmd: &str,
    current_exe: &Path,
    registered_target_exists: bool,
) -> bool {
    if is_registered_for_exe(registered_cmd, current_exe) {
        return false;
    }
    !registered_target_exists
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct RegKeyGuard(HKEY);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn read_reg_string(subkey: &str, value_name: &str) -> Result<Option<String>, String> {
    unsafe {
        let sub = wide(subkey);
        let mut hkey = HKEY::default();
        let open_err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if open_err == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if open_err != WIN32_ERROR(0) {
            return Err(format!("レジストリキーを開けませんでした: {:?}", open_err));
        }
        let _guard = RegKeyGuard(hkey);

        let name = wide(value_name);
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        let err = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        );
        if err == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if err != WIN32_ERROR(0) {
            return Err(format!("レジストリ値のサイズ取得に失敗しました: {:?}", err));
        }
        if byte_len == 0 {
            return Ok(Some(String::new()));
        }

        let mut buf = vec![0u8; byte_len as usize];
        let err2 = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        );
        if err2 != WIN32_ERROR(0) {
            return Err(format!("レジストリ値の読み込みに失敗しました: {:?}", err2));
        }

        let u16_len = (byte_len as usize) / 2;
        let mut u16s = Vec::with_capacity(u16_len);
        for chunk in buf[..u16_len * 2].chunks_exact(2) {
            u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        while u16s.last() == Some(&0) {
            u16s.pop();
        }
        Ok(Some(String::from_utf16_lossy(&u16s)))
    }
}

fn read_reg_binary(subkey: &str, value_name: &str) -> Result<Option<Vec<u8>>, String> {
    unsafe {
        let sub = wide(subkey);
        let mut hkey = HKEY::default();
        let open_err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        );
        if open_err == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if open_err != WIN32_ERROR(0) {
            return Err(format!("レジストリキーを開けませんでした: {:?}", open_err));
        }
        let _guard = RegKeyGuard(hkey);

        let name = wide(value_name);
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        let err = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        );
        if err == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if err != WIN32_ERROR(0) {
            return Err(format!("レジストリ値のサイズ取得に失敗しました: {:?}", err));
        }
        if reg_type != REG_BINARY || byte_len == 0 {
            return Ok(None);
        }

        let mut buf = vec![0u8; byte_len as usize];
        let err2 = RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        );
        if err2 != WIN32_ERROR(0) {
            return Err(format!("レジストリ値の読み込みに失敗しました: {:?}", err2));
        }
        buf.truncate(byte_len as usize);
        Ok(Some(buf))
    }
}

fn write_reg_string(subkey: &str, value_name: &str, value: &str) -> Result<(), String> {
    unsafe {
        let sub = wide(subkey);
        let mut hkey = HKEY::default();
        let err = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if err != WIN32_ERROR(0) {
            return Err(format!("レジストリキーの作成に失敗しました: {:?}", err));
        }
        let _guard = RegKeyGuard(hkey);

        let name = wide(value_name);
        let data_u16 = wide(value);
        let data_bytes: &[u8] = std::slice::from_raw_parts(
            data_u16.as_ptr() as *const u8,
            data_u16.len() * std::mem::size_of::<u16>(),
        );
        let set_err = RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(data_bytes));
        if set_err != WIN32_ERROR(0) {
            return Err(format!("レジストリ値の書き込みに失敗しました: {:?}", set_err));
        }
        Ok(())
    }
}

fn delete_reg_value(subkey: &str, value_name: &str) -> Result<(), String> {
    unsafe {
        let sub = wide(subkey);
        let mut hkey = HKEY::default();
        let open_err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if open_err == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if open_err != WIN32_ERROR(0) {
            return Err(format!("レジストリキーを開けませんでした: {:?}", open_err));
        }
        let _guard = RegKeyGuard(hkey);

        let name = wide(value_name);
        let del_err = RegDeleteValueW(hkey, PCWSTR(name.as_ptr()));
        if del_err == ERROR_FILE_NOT_FOUND || del_err == WIN32_ERROR(0) {
            Ok(())
        } else {
            Err(format!("レジストリ値の削除に失敗しました: {:?}", del_err))
        }
    }
}

/// 実際の Windows 自動起動登録状態を取得する。
pub fn query_autostart_status() -> AutoStartStatus {
    let Ok(Some(cmd)) = read_reg_string(RUN_SUBKEY, RUN_VALUE_NAME) else {
        return AutoStartStatus::Disabled;
    };
    if cmd.trim().is_empty() {
        return AutoStartStatus::Disabled;
    }

    if let Ok(Some(approved)) = read_reg_binary(STARTUP_APPROVED_SUBKEY, RUN_VALUE_NAME) {
        if is_startup_approved_disabled(&approved) {
            return AutoStartStatus::DisabledByWindows { command: cmd };
        }
    }

    AutoStartStatus::Enabled { command: cmd }
}

/// 現在の実行ファイルに対して自動起動をオン／オフ設定する。
///
/// - `enabled == true` の場合：`Run` へ引用符付き現在パスを登録し、タスクマネージャー等での
///   無効化記録（`StartupApproved\Run`）があれば削除して確実に有効化する。
/// - `enabled == false` の場合：`Run` および `StartupApproved\Run` のエントリを削除する。
pub fn set_autostart_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        let exe = std::env::current_exe()
            .map_err(|e| format!("実行ファイルの場所を取得できませんでした: {}", e))?;
        let cmd = format_run_command(&exe);
        write_reg_string(RUN_SUBKEY, RUN_VALUE_NAME, &cmd)?;
        // Windows 側で無効化されていた場合も、利用者が明示的にオンにしたため無効化記録を外す
        let _ = delete_reg_value(STARTUP_APPROVED_SUBKEY, RUN_VALUE_NAME);
        Ok(())
    } else {
        delete_reg_value(RUN_SUBKEY, RUN_VALUE_NAME)?;
        let _ = delete_reg_value(STARTUP_APPROVED_SUBKEY, RUN_VALUE_NAME);
        Ok(())
    }
}

/// 登録済みコマンドが現在の実行ファイルパスと一致しているか判定する（純粋関数）。
pub fn is_registered_for_exe(registered_cmd: &str, current_exe: &Path) -> bool {
    let Some(reg_path) = extract_exe_path_from_run_value(registered_cmd) else {
        return false;
    };
    let cur = current_exe.to_string_lossy();
    reg_path.eq_ignore_ascii_case(cur.trim())
}

/// 起動時の自動起動パス修復。
///
/// 現在実際に自動起動が有効（`AutoStartStatus::Enabled`）であっても、登録先ファイルが
/// 現存する場合は別コピーの起動で乗っ取られないよう上書きしない。
/// 登録先ファイルが存在しない場合（移動・リネーム後など）のみ現在の exe パスへ修復する。
pub fn sync_autostart_path_on_startup() -> AutoStartStatus {
    let status = query_autostart_status();
    if let AutoStartStatus::Enabled { ref command } = status {
        if let Ok(exe) = std::env::current_exe() {
            let target_exists = extract_exe_path_from_run_value(command)
                .map(|p| Path::new(&p).is_file())
                .unwrap_or(false);
            if should_repair_registered_path(command, &exe, target_exists) {
                let new_cmd = format_run_command(&exe);
                if write_reg_string(RUN_SUBKEY, RUN_VALUE_NAME, &new_cmd).is_ok() {
                    return AutoStartStatus::Enabled { command: new_cmd };
                }
            }
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn format_run_command_quotes_path_safely() {
        let p = PathBuf::from(r"C:\Users\Test User\AppData\Local\Programs\IconCorner\iconcorner.exe");
        assert_eq!(
            format_run_command(&p),
            r#""C:\Users\Test User\AppData\Local\Programs\IconCorner\iconcorner.exe""#
        );

        // すでに引用符が付いていても二重にならないこと
        let quoted = PathBuf::from(r#""C:\IconCorner\iconcorner.exe""#);
        assert_eq!(
            format_run_command(&quoted),
            r#""C:\IconCorner\iconcorner.exe""#
        );
    }

    #[test]
    fn extract_exe_path_handles_quoted_unquoted_and_args() {
        assert_eq!(
            extract_exe_path_from_run_value(r#""C:\Program Files\IconCorner\iconcorner.exe""#),
            Some(r"C:\Program Files\IconCorner\iconcorner.exe".to_string())
        );
        assert_eq!(
            extract_exe_path_from_run_value(r#""C:\IconCorner\iconcorner.exe" --minimized"#),
            Some(r"C:\IconCorner\iconcorner.exe".to_string())
        );
        assert_eq!(
            extract_exe_path_from_run_value(r"C:\IconCorner\iconcorner.exe"),
            Some(r"C:\IconCorner\iconcorner.exe".to_string())
        );
        assert_eq!(extract_exe_path_from_run_value("   "), None);
    }

    #[test]
    fn is_registered_for_exe_matches_case_insensitively() {
        let exe = PathBuf::from(r"C:\Users\Aki\AppData\Local\Programs\IconCorner\iconcorner.exe");
        assert!(is_registered_for_exe(
            r#""c:\users\aki\appdata\local\programs\iconcorner\iconcorner.exe""#,
            &exe
        ));
        assert!(!is_registered_for_exe(
            r#""D:\OldFolder\iconcorner.exe""#,
            &exe
        ));
    }

    #[test]
    fn startup_approved_binary_flags_are_interpreted_correctly() {
        // Windows の有効値（先頭バイト 0x02 など偶数）
        assert!(!is_startup_approved_disabled(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!is_startup_approved_disabled(&[0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        // タスクマネージャーで無効化（先頭バイト 0x03 など奇数）
        assert!(is_startup_approved_disabled(&[0x03, 0, 0, 0, 0x10, 0x20, 0, 0, 0, 0, 0, 0]));
        assert!(is_startup_approved_disabled(&[0x07, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!is_startup_approved_disabled(&[]));
    }

    #[test]
    fn repair_path_only_when_registered_target_is_missing() {
        let cur = PathBuf::from(r"C:\Users\Aki\Downloads\iconcorner.exe");
        let installed = r#""C:\Users\Aki\AppData\Local\Programs\IconCorner\iconcorner.exe""#;

        // 登録先ファイルが実在する場合は、別コピーを起動しても付け替えない
        assert!(!should_repair_registered_path(installed, &cur, true));

        // 登録先ファイルが存在しない（移動・削除された）場合のみ付け替える
        assert!(should_repair_registered_path(installed, &cur, false));

        // 既に現在の exe と一致していれば付け替え不要
        let same = r#""C:\Users\Aki\Downloads\iconcorner.exe""#;
        assert!(!should_repair_registered_path(same, &cur, false));
        assert!(!should_repair_registered_path(same, &cur, true));
    }
}
