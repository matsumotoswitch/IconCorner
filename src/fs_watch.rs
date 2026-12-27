use crate::safe_fs::get_known_folder_path;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE, HWND, LPARAM, WAIT_OBJECT_0,
    WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ACTION_ADDED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// フォルダー監視イベントキューの上限件数（超過時は古いイベントから破棄する）
pub const MAX_FS_WATCH_EVENTS: usize = 1_024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsWatchEvent {
    Added(String),
    Removed(String),
    RenamedNew(String),
}

/// ユーザーデスクトップとパブリックデスクトップを `ReadDirectoryChangesW` で監視する。
/// 待機中は `WaitForMultipleObjects` でブロックし、アイドル時の CPU 負荷をほぼ 0 に保つ。
pub struct DesktopFolderWatcher {
    stop_event: isize,
    events: Arc<Mutex<VecDeque<FsWatchEvent>>>,
    threads: Vec<JoinHandle<()>>,
}

impl DesktopFolderWatcher {
    pub fn start(notify_hwnd: Option<HWND>, notify_msg: u32) -> Result<Self, String> {
        let stop_handle = unsafe {
            CreateEventW(None, true, false, PCWSTR::null())
                .map_err(|e| format!("停止イベントの作成に失敗しました: {}", e))?
        };
        let stop_raw = stop_handle.0 as isize;
        let hwnd_raw = notify_hwnd.map(|h| h.0 as isize).unwrap_or(0);
        let events = Arc::new(Mutex::new(VecDeque::new()));

        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(p) = get_known_folder_path(&FOLDERID_Desktop) {
            dirs.push(p);
        }
        if let Some(p) = get_known_folder_path(&FOLDERID_PublicDesktop) {
            if !dirs
                .iter()
                .any(|d| d.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy()))
            {
                dirs.push(p);
            }
        }

        let mut threads = Vec::new();
        for dir in dirs {
            let ev_arc = Arc::clone(&events);
            let handle = thread::spawn(move || {
                watch_directory_loop(dir, stop_raw, hwnd_raw, notify_msg, ev_arc);
            });
            threads.push(handle);
        }

        Ok(Self {
            stop_event: stop_raw,
            events,
            threads,
        })
    }

    pub fn drain_events(&self) -> Vec<FsWatchEvent> {
        let mut guard = self.events.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain(..).collect()
    }
}

impl Drop for DesktopFolderWatcher {
    fn drop(&mut self) {
        unsafe {
            let stop_h = HANDLE(self.stop_event as *mut _);
            let _ = SetEvent(stop_h);
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        unsafe {
            let stop_h = HANDLE(self.stop_event as *mut _);
            let _ = CloseHandle(stop_h);
        }
    }
}

fn push_bounded_events(queue: &mut VecDeque<FsWatchEvent>, incoming: Vec<FsWatchEvent>) {
    for ev in incoming {
        if queue.len() >= MAX_FS_WATCH_EVENTS {
            queue.pop_front();
        }
        queue.push_back(ev);
    }
}

/// `ReadDirectoryChangesW` が書き込んだバッファを厳密な境界チェック付きで解析する（純粋関数）。
pub fn parse_notify_buffer(dir: &Path, buf: &[u8]) -> Vec<FsWatchEvent> {
    let mut parsed = Vec::new();
    let header_name_offset = std::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName);
    let mut offset = 0usize;

    while offset <= buf.len() && buf.len() - offset >= header_name_offset {
        let next_entry_offset = u32::from_le_bytes([
            buf[offset],
            buf[offset + 1],
            buf[offset + 2],
            buf[offset + 3],
        ]) as usize;
        let action = u32::from_le_bytes([
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ]);
        let file_name_len_bytes = u32::from_le_bytes([
            buf[offset + 8],
            buf[offset + 9],
            buf[offset + 10],
            buf[offset + 11],
        ]) as usize;

        let name_start = match offset.checked_add(header_name_offset) {
            Some(v) => v,
            None => break,
        };
        let _name_end = match name_start.checked_add(file_name_len_bytes) {
            Some(v) if v <= buf.len() => v,
            _ => break,
        };

        let even_len = file_name_len_bytes & !1;
        let mut utf16 = Vec::with_capacity(even_len / 2);
        for chunk in buf[name_start..name_start + even_len].chunks_exact(2) {
            utf16.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let rel_name = String::from_utf16_lossy(&utf16);
        if !rel_name.is_empty() {
            let full_path = dir.join(&rel_name).to_string_lossy().to_string();
            if action == FILE_ACTION_ADDED.0 {
                parsed.push(FsWatchEvent::Added(full_path));
            } else if action == FILE_ACTION_REMOVED.0 {
                parsed.push(FsWatchEvent::Removed(full_path));
            } else if action == FILE_ACTION_RENAMED_NEW_NAME.0 {
                parsed.push(FsWatchEvent::RenamedNew(full_path));
            } else if action == FILE_ACTION_RENAMED_OLD_NAME.0 {
                // ignore old name
            }
        }

        if next_entry_offset == 0 {
            break;
        }
        // `next_entry_offset` が進捗し、かつバッファ範囲内であることを検証
        let Some(next) = offset.checked_add(next_entry_offset) else {
            break;
        };
        if next <= offset || next >= buf.len() {
            break;
        }
        offset = next;
    }

    parsed
}

unsafe fn cancel_and_wait_io(dir_handle: HANDLE, overlapped: &mut OVERLAPPED) {
    let _ = CancelIoEx(dir_handle, Some(overlapped));
    let mut dummy = 0u32;
    // `bWait = true` でカーネルがバッファおよび OVERLAPPED の使用を完全に終えるまで待機する
    let _ = GetOverlappedResult(dir_handle, overlapped, &mut dummy, true);
}

fn watch_directory_loop(
    dir: PathBuf,
    stop_raw: isize,
    hwnd_raw: isize,
    notify_msg: u32,
    events: Arc<Mutex<VecDeque<FsWatchEvent>>>,
) {
    let dir_wide: Vec<u16> = dir
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dir_handle = unsafe {
        CreateFileW(
            PCWSTR(dir_wide.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            HANDLE::default(),
        )
    };
    let Ok(dir_handle) = dir_handle else {
        return;
    };

    let io_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) => h,
        Err(_) => {
            unsafe {
                let _ = CloseHandle(dir_handle);
            }
            return;
        }
    };

    let stop_handle = HANDLE(stop_raw as *mut _);
    let mut buffer = vec![0u8; 16 * 1024];

    loop {
        unsafe {
            let _ = ResetEvent(io_event);
        }
        let mut overlapped = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };

        let call_res = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buffer.as_mut_ptr() as *mut _,
                buffer.len() as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                None,
                Some(&mut overlapped),
                None,
            )
        };

        if let Err(err) = call_res {
            if err.code() != ERROR_IO_PENDING.to_hresult() {
                break;
            }
        }

        let wait_handles = [stop_handle, io_event];
        let wait_res = unsafe { WaitForMultipleObjects(&wait_handles, false, INFINITE) };
        if wait_res == WAIT_OBJECT_0 {
            // 停止要求：キャンセル後に必ず完了を待ってからバッファと OVERLAPPED を解放する
            unsafe {
                cancel_and_wait_io(dir_handle, &mut overlapped);
            }
            break;
        }
        if wait_res.0 != WAIT_OBJECT_0.0 + 1 {
            // 予期しない待機エラー：進行中 I/O をキャンセル＋完了待ちしてから終了する
            unsafe {
                cancel_and_wait_io(dir_handle, &mut overlapped);
            }
            break;
        }

        let mut bytes_transferred = 0u32;
        let ov_res =
            unsafe { GetOverlappedResult(dir_handle, &overlapped, &mut bytes_transferred, false) };
        if let Err(err) = ov_res {
            if err.code() != ERROR_OPERATION_ABORTED.to_hresult() {
                unsafe {
                    cancel_and_wait_io(dir_handle, &mut overlapped);
                }
            }
            break;
        }

        let valid_len = (bytes_transferred as usize).min(buffer.len());
        if valid_len == 0 {
            continue;
        }

        let parsed = parse_notify_buffer(&dir, &buffer[..valid_len]);
        if !parsed.is_empty() {
            if let Ok(mut guard) = events.lock() {
                push_bounded_events(&mut guard, parsed);
            }
            if hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        notify_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    unsafe {
        let _ = CloseHandle(io_event);
        let _ = CloseHandle(dir_handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_entry(next_offset: u32, action: u32, name: &str) -> Vec<u8> {
        let utf16: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = (utf16.len() * 2) as u32;
        let mut v = Vec::new();
        v.extend_from_slice(&next_offset.to_le_bytes());
        v.extend_from_slice(&action.to_le_bytes());
        v.extend_from_slice(&name_bytes.to_le_bytes());
        for ch in utf16 {
            v.extend_from_slice(&ch.to_le_bytes());
        }
        v
    }

    #[test]
    fn parse_notify_buffer_reads_multiple_valid_entries() {
        let dir = Path::new(r"C:\Users\Test\Desktop");
        let mut e1 = build_entry(0, FILE_ACTION_ADDED.0, "a.txt");
        // 4バイト境界へパディングし NextEntryOffset を設定
        while e1.len() % 4 != 0 {
            e1.push(0);
        }
        let next = e1.len() as u32;
        e1[0..4].copy_from_slice(&next.to_le_bytes());

        let e2 = build_entry(0, FILE_ACTION_RENAMED_NEW_NAME.0, "b.txt");
        let mut buf = e1;
        buf.extend_from_slice(&e2);

        let parsed = parse_notify_buffer(dir, &buf);
        assert_eq!(
            parsed,
            vec![
                FsWatchEvent::Added(r"C:\Users\Test\Desktop\a.txt".into()),
                FsWatchEvent::RenamedNew(r"C:\Users\Test\Desktop\b.txt".into()),
            ]
        );
    }

    #[test]
    fn parse_notify_buffer_stops_safely_on_out_of_bounds_lengths() {
        let dir = Path::new(r"C:\Desk");
        // FileNameLength がバッファ超過
        let mut bad_len = Vec::new();
        bad_len.extend_from_slice(&0u32.to_le_bytes());
        bad_len.extend_from_slice(&FILE_ACTION_ADDED.0.to_le_bytes());
        bad_len.extend_from_slice(&9999u32.to_le_bytes());
        bad_len.extend_from_slice(&[b'a', 0]);
        assert!(parse_notify_buffer(dir, &bad_len).is_empty());

        // NextEntryOffset がバッファ超過でもパニックせず最初の有効エントリのみ返す
        let bad_next = build_entry(9999, FILE_ACTION_ADDED.0, "ok.txt");
        assert_eq!(
            parse_notify_buffer(dir, &bad_next),
            vec![FsWatchEvent::Added(r"C:\Desk\ok.txt".into())]
        );
    }

    #[test]
    fn bounded_event_queue_drops_oldest_on_overflow() {
        let mut q = VecDeque::new();
        let incoming: Vec<_> = (0..(MAX_FS_WATCH_EVENTS + 10))
            .map(|i| FsWatchEvent::Added(format!("f{}", i)))
            .collect();
        push_bounded_events(&mut q, incoming);
        assert_eq!(q.len(), MAX_FS_WATCH_EVENTS);
        assert_eq!(q.front(), Some(&FsWatchEvent::Added("f10".into())));
    }
}
