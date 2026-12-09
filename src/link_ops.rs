use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use crate::win32_path::{to_wide, to_wide_api};

// --- Win32 FFI declarations ---

#[link(name = "kernel32")]
extern "system" {
    fn CreateSymbolicLinkW(
        symlink_file_name: *const u16,
        target_file_name: *const u16,
        flags: u32,
    ) -> u8;

    fn CreateHardLinkW(
        file_name: *const u16,
        existing_file_name: *const u16,
        security_attributes: *const u8,
    ) -> i32;

    fn GetLastError() -> u32;

    fn CreateDirectoryW(path_name: *const u16, security_attributes: *const u8) -> i32;

    fn DeviceIoControl(
        device: isize,
        control_code: u32,
        in_buffer: *const u8,
        in_buffer_size: u32,
        out_buffer: *mut u8,
        out_buffer_size: u32,
        bytes_returned: *mut u32,
        overlapped: *mut u8,
    ) -> i32;

    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const u8,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: isize,
    ) -> isize;

    fn CloseHandle(handle: isize) -> i32;

    fn RemoveDirectoryW(path_name: *const u16) -> i32;

    fn DeleteFileW(file_name: *const u16) -> i32;

    fn GetFileAttributesW(file_name: *const u16) -> u32;
}

const SYMBOLIC_LINK_FLAG_DIRECTORY: u32 = 0x1;
const SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE: u32 = 0x2;

const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFFFFFF;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

const GENERIC_WRITE: u32 = 0x40000000;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;

const FSCTL_SET_REPARSE_POINT: u32 = 0x000900A4;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA0000003;

const INVALID_HANDLE_VALUE: isize = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkType {
    SymbolicDir,
    SymbolicFile,
    HardLink,
    Junction,
}

impl LinkType {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkType::SymbolicDir => "symbolic_dir",
            LinkType::SymbolicFile => "symbolic_file",
            LinkType::HardLink => "hardlink",
            LinkType::Junction => "junction",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            LinkType::SymbolicDir => "符号链接(目录)",
            LinkType::SymbolicFile => "符号链接(文件)",
            LinkType::HardLink => "硬链接",
            LinkType::Junction => "Junction",
        }
    }

    pub fn from_str(s: &str) -> Option<LinkType> {
        match s {
            "symbolic_dir" => Some(LinkType::SymbolicDir),
            "symbolic_file" => Some(LinkType::SymbolicFile),
            "hardlink" => Some(LinkType::HardLink),
            "junction" => Some(LinkType::Junction),
            _ => None,
        }
    }
}

pub fn create_link(link_path: &str, target_path: &str, link_type: LinkType) -> io::Result<()> {
    match link_type {
        LinkType::SymbolicDir => create_symbolic_link(link_path, target_path, true),
        LinkType::SymbolicFile => create_symbolic_link(link_path, target_path, false),
        LinkType::HardLink => create_hard_link(link_path, target_path),
        LinkType::Junction => create_junction(link_path, target_path),
    }
}

fn create_symbolic_link(link_path: &str, target_path: &str, is_dir: bool) -> io::Result<()> {
    let link_w = to_wide_api(link_path);
    let target_w = to_wide(target_path);
    let mut flags = if is_dir {
        SYMBOLIC_LINK_FLAG_DIRECTORY
    } else {
        0
    };
    flags |= SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE;

    let result = unsafe { CreateSymbolicLinkW(link_w.as_ptr(), target_w.as_ptr(), flags) };
    if result == 0 {
        let err = unsafe { GetLastError() };
        if err == 87 {
            // ERROR_INVALID_PARAMETER — older Windows versions do not understand
            // SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE.
            let flags2 = if is_dir {
                SYMBOLIC_LINK_FLAG_DIRECTORY
            } else {
                0
            };
            let result2 =
                unsafe { CreateSymbolicLinkW(link_w.as_ptr(), target_w.as_ptr(), flags2) };
            if result2 == 0 {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    Ok(())
}

fn create_hard_link(link_path: &str, target_path: &str) -> io::Result<()> {
    let link_w = to_wide_api(link_path);
    let target_w = to_wide_api(target_path);
    let result =
        unsafe { CreateHardLinkW(link_w.as_ptr(), target_w.as_ptr(), std::ptr::null()) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn junction_target_names(target_path: &str) -> io::Result<(String, String)> {
    let target_canon = Path::new(target_path).canonicalize()?;
    let raw = target_canon.to_string_lossy();

    let print_name = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    };

    if print_name.starts_with(r"\\") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Junction target must be a local path, not a UNC network path",
        ));
    }

    let substitute_name = if let Some(rest) = raw.strip_prefix(r"\\?\") {
        format!(r"\??\{}", rest)
    } else if raw.starts_with(r"\??\") {
        raw.to_string()
    } else {
        format!(r"\??\{}", raw)
    };

    Ok((substitute_name, print_name))
}

fn create_junction(link_path: &str, target_path: &str) -> io::Result<()> {
    if path_exists(link_path) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "link path already exists",
        ));
    }

    let (substitute_name, print_name) = junction_target_names(target_path)?;
    let link_w = to_wide_api(link_path);
    let dir_result = unsafe { CreateDirectoryW(link_w.as_ptr(), std::ptr::null()) };
    if dir_result == 0 {
        return Err(io::Error::last_os_error());
    }

    let handle = unsafe {
        CreateFileW(
            link_w.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        unsafe { RemoveDirectoryW(link_w.as_ptr()); }
        return Err(err);
    }

    let result = set_junction_reparse_data(handle, &substitute_name, &print_name);
    unsafe { CloseHandle(handle); }
    if let Err(err) = result {
        unsafe { RemoveDirectoryW(link_w.as_ptr()); }
        return Err(err);
    }
    Ok(())
}

fn set_junction_reparse_data(
    handle: isize,
    substitute_name: &str,
    print_name: &str,
) -> io::Result<()> {
    let substitute_w: Vec<u16> = OsStr::new(substitute_name).encode_wide().collect();
    let print_w: Vec<u16> = OsStr::new(print_name).encode_wide().collect();
    let substitute_byte_len = substitute_w.len() * 2;
    let print_name_offset = (substitute_w.len() + 1) * 2;
    let print_byte_len = print_w.len() * 2;
    let path_buffer_size = (substitute_w.len() + 1 + print_w.len() + 1) * 2;
    let reparse_data_length = 8 + path_buffer_size;

    if reparse_data_length > u16::MAX as usize
        || substitute_byte_len > u16::MAX as usize
        || print_name_offset > u16::MAX as usize
        || print_byte_len > u16::MAX as usize
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Junction target path is too long for a reparse buffer",
        ));
    }

    let total_size = 8 + reparse_data_length;
    let mut buffer = vec![0u8; total_size];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer[4..6].copy_from_slice(&(reparse_data_length as u16).to_le_bytes());
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes());
    buffer[10..12].copy_from_slice(&(substitute_byte_len as u16).to_le_bytes());
    buffer[12..14].copy_from_slice(&(print_name_offset as u16).to_le_bytes());
    buffer[14..16].copy_from_slice(&(print_byte_len as u16).to_le_bytes());

    let mut cursor = 16usize;
    for &wc in &substitute_w {
        buffer[cursor..cursor + 2].copy_from_slice(&wc.to_le_bytes());
        cursor += 2;
    }
    cursor += 2;
    for &wc in &print_w {
        buffer[cursor..cursor + 2].copy_from_slice(&wc.to_le_bytes());
        cursor += 2;
    }

    let mut bytes_returned: u32 = 0;
    let result = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr(),
            total_size as u32,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn delete_link(link_path: &str, link_type: LinkType) -> io::Result<()> {
    match link_type {
        LinkType::Junction | LinkType::SymbolicDir => delete_reparse_directory(link_path),
        LinkType::SymbolicFile => {
            let w = to_wide_api(link_path);
            let result = unsafe { DeleteFileW(w.as_ptr()) };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        LinkType::HardLink => {
            let w = to_wide_api(link_path);
            let result = unsafe { DeleteFileW(w.as_ptr()) };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

/// Return false only for a genuinely absent entry. Inspection and deletion
/// errors must keep the mapping so the operation can be retried.
pub fn delete_recorded_link(path: &str, expected: LinkType) -> io::Result<bool> {
    let w = to_wide_api(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::NotFound { Ok(false) } else { Err(err) };
    }
    let actual = if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        read_reparse_target(path)?.1
    } else if expected == LinkType::HardLink && attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
        // A hard link is a normal file name. It may be the last name; the
        // confirmation dialog explicitly warns about that case.
        LinkType::HardLink
    } else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "磁盘对象与记录类型不一致"));
    };
    if expected != actual {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "磁盘链接与记录类型不一致"));
    }
    delete_link(path, expected)?;
    Ok(true)
}

fn delete_reparse_directory(link_path: &str) -> io::Result<()> {
    let link_w = to_wide_api(link_path);
    let result = unsafe { RemoveDirectoryW(link_w.as_ptr()) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Check if a path exists and is a reparse point
pub fn is_reparse_point(path: &str) -> bool {
    let w = to_wide_api(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return false;
    }
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Check if a path is a directory
pub fn is_directory(path: &str) -> bool {
    let w = to_wide_api(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return false;
    }
    attrs & FILE_ATTRIBUTE_DIRECTORY != 0
}

/// Check if a path exists at all
pub fn path_exists(path: &str) -> bool {
    let w = to_wide_api(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES
}

/// A relative symlink target is interpreted from the link's parent, not
/// from the application's current working directory.
pub fn symlink_target_path(link_path: &str, target_path: &str) -> std::path::PathBuf {
    Path::new(link_path)
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .join(target_path)
}

pub fn target_exists_for_link(link_path: &str, target_path: &str) -> bool {
    path_exists(&symlink_target_path(link_path, target_path).to_string_lossy())
}

#[cfg(test)]
mod target_tests {
    use super::*;

    #[test]
    fn non_link_file_is_preserved_for_a_stale_symlink_record() {
        let temp = std::env::temp_dir().join(format!("mklink-stale-{}", std::process::id()));
        let _file = std::fs::OpenOptions::new().create_new(true).write(true).open(&temp).unwrap();
        let path = temp.to_str().unwrap();
        assert_eq!(delete_recorded_link(path, LinkType::SymbolicFile).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert!(temp.is_file());
        drop(_file);
        std::fs::remove_file(temp.clone()).unwrap();
        assert!(!delete_recorded_link(path, LinkType::SymbolicFile).unwrap());
    }

    #[test]
    fn relative_target_is_checked_from_link_parent() {
        let p = symlink_target_path(r"D:\work\project\config", r"..\shared");
        assert_eq!(p, Path::new(r"D:\work\project\..\shared"));
        assert_eq!(symlink_target_path(r"D:\work\link", r"E:\shared"), Path::new(r"E:\shared"));
    }
}

/// Read the reparse point target of a junction or symbolic link directory
pub fn read_reparse_target(path: &str) -> io::Result<(String, LinkType)> {
    let w = to_wide_api(path);
    let handle = unsafe {
        CreateFileW(
            w.as_ptr(),
            0, // no access needed to read reparse data via FSCTL
            7, // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    const FSCTL_GET_REPARSE_POINT: u32 = 0x000900A8;
    let mut buffer = vec![0u8; 16384];
    let mut bytes_returned: u32 = 0;

    let result = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            &mut bytes_returned,
            std::ptr::null_mut(),
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    if result == 0 {
        return Err(io::Error::last_os_error());
    }

    let used = bytes_returned as usize;
    if used < 8 || used > buffer.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid reparse buffer length"));
    }

    let data_length = u16::from_le_bytes([buffer[4], buffer[5]]) as usize;
    let declared_end = 8usize
        .checked_add(data_length)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid reparse length"))?;
    if declared_end > used {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Truncated reparse buffer"));
    }

    fn decode_substitute_name(buffer: &[u8], used: usize, path_base: usize) -> io::Result<String> {
        if used < path_base || used < 12 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Reparse buffer is too short"));
        }
        let sub_offset = u16::from_le_bytes([buffer[8], buffer[9]]) as usize;
        let sub_length = u16::from_le_bytes([buffer[10], buffer[11]]) as usize;
        if sub_length % 2 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Reparse target has an odd UTF-16 byte length",
            ));
        }
        let path_start = path_base
            .checked_add(sub_offset)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid reparse offset"))?;
        let path_end = path_start
            .checked_add(sub_length)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid reparse length"))?;
        let bytes = buffer
            .get(..used)
            .and_then(|valid| valid.get(path_start..path_end))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Reparse target is out of bounds")
            })?;
        let wchars: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&wchars))
    }

    let reparse_tag = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000000C;

    match reparse_tag {
        IO_REPARSE_TAG_MOUNT_POINT => {
            if declared_end < 16 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Mount-point reparse buffer is too short"));
            }
            let target = decode_substitute_name(&buffer, declared_end, 16)?;
            let target = target.strip_prefix(r"\??\").unwrap_or(&target).to_string();
            Ok((target, LinkType::Junction))
        }
        IO_REPARSE_TAG_SYMLINK => {
            if declared_end < 20 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Symlink reparse buffer is too short"));
            }
            let target = decode_substitute_name(&buffer, declared_end, 20)?;
            let target = target.strip_prefix(r"\??\").unwrap_or(&target).to_string();
            let attrs_w = to_wide_api(path);
            let attrs = unsafe { GetFileAttributesW(attrs_w.as_ptr()) };
            let is_dir = attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY != 0);
            let lt = if is_dir { LinkType::SymbolicDir } else { LinkType::SymbolicFile };
            Ok((target, lt))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("Unsupported reparse tag: 0x{:08X}", reparse_tag),
        )),
    }
}
