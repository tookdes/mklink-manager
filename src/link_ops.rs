use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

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
const FSCTL_DELETE_REPARSE_POINT: u32 = 0x000900AC;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA0000003;

const INVALID_HANDLE_VALUE: isize = -1;

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn to_wide_path(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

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
    let link_w = to_wide(link_path);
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
        if err == 1314 {
            // ERROR_PRIVILEGE_NOT_HELD — retry without unprivileged flag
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
    let link_w = to_wide(link_path);
    let target_w = to_wide(target_path);
    let result =
        unsafe { CreateHardLinkW(link_w.as_ptr(), target_w.as_ptr(), std::ptr::null()) };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn create_junction(link_path: &str, target_path: &str) -> io::Result<()> {
    // Safety guard: never repurpose an existing directory into a junction.
    if path_exists(link_path) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "link path already exists",
        ));
    }

    let target_canon = Path::new(target_path)
        .canonicalize()
        .unwrap_or_else(|_| Path::new(target_path).to_path_buf());
    let nt_target = format!("\\??\\{}", target_canon.display());

    // Create the directory for the junction point
    let link_w = to_wide(link_path);
    let dir_result = unsafe { CreateDirectoryW(link_w.as_ptr(), std::ptr::null()) };
    if dir_result == 0 {
        let err = unsafe { GetLastError() };
        return Err(io::Error::from_raw_os_error(err as i32));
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
        return Err(io::Error::last_os_error());
    }

    let result = set_junction_reparse_data(handle, &nt_target);
    unsafe {
        CloseHandle(handle);
    }
    result
}

fn set_junction_reparse_data(handle: isize, nt_target: &str) -> io::Result<()> {
    let target_w: Vec<u16> = OsStr::new(nt_target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target_byte_len = (target_w.len() - 1) * 2; // exclude null terminator for SubstituteNameLength
    let print_name_offset = target_w.len() * 2; // after substitute name including null

    // REPARSE_DATA_BUFFER layout for mount points:
    //   ReparseTag: u32
    //   ReparseDataLength: u16
    //   Reserved: u16
    //   SubstituteNameOffset: u16
    //   SubstituteNameLength: u16
    //   PrintNameOffset: u16
    //   PrintNameLength: u16
    //   PathBuffer: [u16; ...]
    let path_buffer_size = (target_w.len() + 1) * 2; // substitute + null + print (empty) + null
    let reparse_data_length = 8 + path_buffer_size; // 4 x u16 header + path buffer
    let total_size = 8 + reparse_data_length; // ReparseTag + ReparseDataLength + Reserved + data

    let mut buffer = vec![0u8; total_size];

    // ReparseTag
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    // ReparseDataLength
    buffer[4..6].copy_from_slice(&(reparse_data_length as u16).to_le_bytes());
    // Reserved = 0 (already zero)
    // SubstituteNameOffset = 0
    buffer[8..10].copy_from_slice(&0u16.to_le_bytes());
    // SubstituteNameLength
    buffer[10..12].copy_from_slice(&(target_byte_len as u16).to_le_bytes());
    // PrintNameOffset
    buffer[12..14].copy_from_slice(&(print_name_offset as u16).to_le_bytes());
    // PrintNameLength = 0
    buffer[14..16].copy_from_slice(&0u16.to_le_bytes());

    // PathBuffer: write substitute name
    let path_start = 16;
    for (i, &wc) in target_w.iter().enumerate() {
        let offset = path_start + i * 2;
        buffer[offset..offset + 2].copy_from_slice(&wc.to_le_bytes());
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
            let w = to_wide(link_path);
            let result = unsafe { DeleteFileW(w.as_ptr()) };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
        LinkType::HardLink => {
            let w = to_wide(link_path);
            let result = unsafe { DeleteFileW(w.as_ptr()) };
            if result == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

fn delete_reparse_directory(link_path: &str) -> io::Result<()> {
    let link_w = to_wide(link_path);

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
        return Err(io::Error::last_os_error());
    }

    // Minimal REPARSE_GUID_DATA_BUFFER for deletion
    let mut buffer = [0u8; 8];
    buffer[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());

    let mut bytes_returned: u32 = 0;
    let result = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_DELETE_REPARSE_POINT,
            buffer.as_ptr(),
            8,
            std::ptr::null_mut(),
            0,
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

    // Remove the now-empty directory
    let result = unsafe { RemoveDirectoryW(link_w.as_ptr()) };
    if result == 0 {
        // Not fatal — directory may not be empty
        let _ = io::Error::last_os_error();
    }
    Ok(())
}

/// Check if a path exists and is a reparse point
pub fn is_reparse_point(path: &str) -> bool {
    let w = to_wide(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return false;
    }
    attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Check if a path is a directory
#[allow(dead_code)]
pub fn is_directory(path: &str) -> bool {
    let w = to_wide(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return false;
    }
    attrs & FILE_ATTRIBUTE_DIRECTORY != 0
}

/// Check if a path exists at all
pub fn path_exists(path: &str) -> bool {
    let w = to_wide(path);
    let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
    attrs != INVALID_FILE_ATTRIBUTES
}

/// Read the reparse point target of a junction or symbolic link directory
pub fn read_reparse_target(path: &str) -> io::Result<(String, LinkType)> {
    let w = to_wide(path);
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

    let reparse_tag = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]);

    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000000C;

    match reparse_tag {
        IO_REPARSE_TAG_MOUNT_POINT => {
            // SubstituteNameOffset at offset 8, SubstituteNameLength at offset 10
            let sub_offset =
                u16::from_le_bytes([buffer[8], buffer[9]]) as usize;
            let sub_length =
                u16::from_le_bytes([buffer[10], buffer[11]]) as usize;
            let path_start = 16 + sub_offset;
            let path_end = path_start + sub_length;
            let wchars: Vec<u16> = buffer[path_start..path_end]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let target = String::from_utf16_lossy(&wchars);
            let target = target
                .strip_prefix("\\??\\")
                .unwrap_or(&target)
                .to_string();
            Ok((target, LinkType::Junction))
        }
        IO_REPARSE_TAG_SYMLINK => {
            // SubstituteNameOffset at offset 8, SubstituteNameLength at offset 10
            // Flags at offset 16
            let sub_offset =
                u16::from_le_bytes([buffer[8], buffer[9]]) as usize;
            let sub_length =
                u16::from_le_bytes([buffer[10], buffer[11]]) as usize;
            let path_start = 20 + sub_offset; // symlink has Flags field at 16..20
            let path_end = path_start + sub_length;
            let wchars: Vec<u16> = buffer[path_start..path_end]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let target = String::from_utf16_lossy(&wchars);
            let target = target
                .strip_prefix("\\??\\")
                .unwrap_or(&target)
                .to_string();

            let attrs = unsafe { GetFileAttributesW(to_wide_path(Path::new(path)).as_ptr()) };
            let is_dir = attrs != INVALID_FILE_ATTRIBUTES
                && (attrs & FILE_ATTRIBUTE_DIRECTORY != 0);
            let lt = if is_dir {
                LinkType::SymbolicDir
            } else {
                LinkType::SymbolicFile
            };
            Ok((target, lt))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::Other,
            format!("Unknown reparse tag: 0x{:08X}", reparse_tag),
        )),
    }
}
