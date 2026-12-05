use crate::link_ops::{self, LinkType};
use crate::win32_path::{to_wide, to_wide_api};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

// --- Win32 FFI for directory traversal ---

#[repr(C)]
#[allow(non_snake_case)]
struct WIN32_FIND_DATAW {
    dwFileAttributes: u32,
    ftCreationTime: [u32; 2],
    ftLastAccessTime: [u32; 2],
    ftLastWriteTime: [u32; 2],
    nFileSizeHigh: u32,
    nFileSizeLow: u32,
    dwReserved0: u32,
    dwReserved1: u32,
    cFileName: [u16; 260],
    cAlternateFileName: [u16; 14],
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_snake_case)]
struct BY_HANDLE_FILE_INFORMATION {
    dwFileAttributes: u32,
    ftCreationTime: [u32; 2],
    ftLastAccessTime: [u32; 2],
    ftLastWriteTime: [u32; 2],
    dwVolumeSerialNumber: u32,
    nFileSizeHigh: u32,
    nFileSizeLow: u32,
    nNumberOfLinks: u32,
    nFileIndexHigh: u32,
    nFileIndexLow: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn FindFirstFileW(file_name: *const u16, find_data: *mut WIN32_FIND_DATAW) -> isize;
    fn FindNextFileW(handle: isize, find_data: *mut WIN32_FIND_DATAW) -> i32;
    fn FindClose(handle: isize) -> i32;
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const u8,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: isize,
    ) -> isize;
    fn GetFileInformationByHandle(
        file: isize,
        file_information: *mut BY_HANDLE_FILE_INFORMATION,
    ) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn GetVolumeInformationW(
        root_path_name: *const u16,
        volume_name_buffer: *mut u16,
        volume_name_size: u32,
        volume_serial_number: *mut u32,
        maximum_component_length: *mut u32,
        file_system_flags: *mut u32,
        file_system_name_buffer: *mut u16,
        file_system_name_size: u32,
    ) -> i32;
}

const INVALID_HANDLE_VALUE: isize = -1;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
const OPEN_EXISTING: u32 = 3;
const FILE_SHARE_ALL: u32 = 7;

/// Returns the filesystem name (e.g. "NTFS", "FAT32") for a given path's root volume
pub fn get_volume_fs_name(path: &str) -> Option<String> {
    // Extract root like "C:\"
    let root = if path.len() >= 2 && path.as_bytes()[1] == b':' {
        format!("{}\\", &path[..2])
    } else {
        return None;
    };
    let root_w = to_wide(&root);
    let mut fs_name = vec![0u16; 64];
    let result = unsafe {
        GetVolumeInformationW(
            root_w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if result == 0 {
        return None;
    }
    Some(wchar_to_string(&fs_name))
}

pub fn is_ntfs(path: &str) -> bool {
    get_volume_fs_name(path)
        .map(|name| name.eq_ignore_ascii_case("NTFS"))
        .unwrap_or(false)
}

fn drive_key(path: &str) -> Option<char> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

pub fn same_volume(a: &str, b: &str) -> bool {
    matches!((drive_key(a), drive_key(b)), (Some(x), Some(y)) if x == y)
}

fn wchar_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub link_path: String,
    pub target_path: String,
    pub link_type: LinkType,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum ScanMessage {
    Found(ScanResult),
    Progress(String),
    Done { count: usize, cancelled: bool },
    Error(String),
}

pub fn scan_directory<F>(
    root: &str,
    scan_symlinks: bool,
    scan_junctions: bool,
    scan_hardlinks: bool,
    sender: mpsc::Sender<ScanMessage>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    notify: F,
) where
    F: Fn(),
{
    let _ = sender.send(ScanMessage::Progress(format!("开始扫描: {}", root)));
    notify();
    let mut count = 0usize;
    let mut visited_dirs = 0usize;
    let mut visited = HashSet::new();
    let mut last_update = Instant::now();

    scan_recursive(
        Path::new(root),
        scan_symlinks,
        scan_junctions,
        scan_hardlinks,
        &sender,
        &cancel,
        &mut count,
        &mut visited_dirs,
        &mut visited,
        &mut last_update,
        &notify,
    );

    let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
    let _ = sender.send(ScanMessage::Done { count, cancelled });
    notify();
}

fn scan_recursive<F>(
    dir: &Path,
    scan_symlinks: bool,
    scan_junctions: bool,
    scan_hardlinks: bool,
    sender: &mpsc::Sender<ScanMessage>,
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    count: &mut usize,
    visited_dirs: &mut usize,
    visited: &mut HashSet<(u32, u64)>,
    last_update: &mut Instant,
    notify: &F,
) where
    F: Fn(),
{
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    let dir_string = dir.to_string_lossy();
    if let Some(id) = get_file_id(&dir_string) {
        if !visited.insert(id) {
            return;
        }
    }
    *visited_dirs += 1;

    let pattern = dir.join("*");
    let pattern_str = pattern.to_string_lossy().to_string();
    let pattern_w = to_wide_api(&pattern_str);

    let mut find_data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let handle = unsafe { FindFirstFileW(pattern_w.as_ptr(), &mut find_data) };
    if handle == INVALID_HANDLE_VALUE {
        return;
    }

    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }

        let name = wchar_to_string(&find_data.cFileName);
        if name == "." || name == ".." {
            if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
                break;
            }
            continue;
        }

        let full_path = dir.join(&name);
        let full_path_str = full_path.to_string_lossy().to_string();
        let is_dir = find_data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        let is_reparse = find_data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;

        if last_update.elapsed() >= Duration::from_millis(200) {
            let _ = sender.send(ScanMessage::Progress(format!(
                "正在扫描: {} (已扫描 {} 个目录，已发现 {} 个链接)",
                full_path_str, visited_dirs, count
            )));
            notify();
            *last_update = Instant::now();
        }

        if is_reparse {
            match link_ops::read_reparse_target(&full_path_str) {
                Ok((target, lt)) => {
                    let should_report = match lt {
                        LinkType::Junction => scan_junctions,
                        LinkType::SymbolicDir | LinkType::SymbolicFile => scan_symlinks,
                        _ => false,
                    };
                    if should_report {
                        *count += 1;
                        let _ = sender.send(ScanMessage::Found(ScanResult {
                            link_path: full_path_str.clone(),
                            target_path: target,
                            link_type: lt,
                        }));
                    }
                }
                Err(err) if is_dir && err.kind() == io::ErrorKind::Unsupported => {
                    scan_recursive(
                        &full_path,
                        scan_symlinks,
                        scan_junctions,
                        scan_hardlinks,
                        sender,
                        cancel,
                        count,
                        visited_dirs,
                        visited,
                        last_update,
                        notify,
                    );
                }
                Err(_) => {}
            }
        } else if is_dir {
            scan_recursive(
                &full_path,
                scan_symlinks,
                scan_junctions,
                scan_hardlinks,
                sender,
                cancel,
                count,
                visited_dirs,
                visited,
                last_update,
                notify,
            );
        } else if scan_hardlinks {
            if let Some(nlinks) = get_file_link_count(&full_path_str) {
                if nlinks > 1 {
                    *count += 1;
                    let _ = sender.send(ScanMessage::Found(ScanResult {
                        link_path: full_path_str.clone(),
                        target_path: format!("({} 个硬链接)", nlinks),
                        link_type: LinkType::HardLink,
                    }));
                }
            }
        }
            }
        }

        if unsafe { FindNextFileW(handle, &mut find_data) } == 0 {
            break;
        }
    }

    unsafe {
        FindClose(handle);
    }
}

fn get_file_info(path: &str) -> Option<BY_HANDLE_FILE_INFORMATION> {
    let w = to_wide_api(path);
    let handle = unsafe {
        CreateFileW(
            w.as_ptr(),
            0,
            FILE_SHARE_ALL,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    unsafe { CloseHandle(handle); }
    if ok == 0 { None } else { Some(info) }
}

fn get_file_link_count(path: &str) -> Option<u32> {
    get_file_info(path).map(|info| info.nNumberOfLinks)
}

fn get_file_id(path: &str) -> Option<(u32, u64)> {
    get_file_info(path).map(|info| {
        let file_index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
        (info.dwVolumeSerialNumber, file_index)
    })
}
