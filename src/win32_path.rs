use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

#[link(name = "kernel32")]
extern "system" {
    fn GetFullPathNameW(
        file_name: *const u16,
        buffer_length: u32,
        buffer: *mut u16,
        file_part: *mut *mut u16,
    ) -> u32;
}

pub fn to_wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn normalize_absolute_path(path: &str) -> Option<String> {
    let input = to_wide(path);
    let mut capacity = 512usize;

    loop {
        let mut buffer = vec![0u16; capacity];
        let len = unsafe {
            GetFullPathNameW(
                input.as_ptr(),
                capacity as u32,
                buffer.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if len == 0 {
            return None;
        }

        let len = len as usize;
        if len < capacity {
            return Some(String::from_utf16_lossy(&buffer[..len]));
        }

        capacity = len.saturating_add(1);
        if capacity > u32::MAX as usize {
            return None;
        }
    }
}

pub fn extended_api_path(path: &str) -> String {
    let path = path.replace('/', "\\");

    if path.starts_with(r"\\?\") || path.starts_with(r"\??\") {
        return path;
    }

    if !Path::new(&path).is_absolute() {
        return path;
    }

    let normalized = normalize_absolute_path(&path).unwrap_or(path);
    if let Some(rest) = normalized.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{}", rest)
    } else {
        format!(r"\\?\{}", normalized)
    }
}

pub fn to_wide_api(path: &str) -> Vec<u16> {
    to_wide(&extended_api_path(path))
}

#[cfg(test)]
mod tests {
    use super::extended_api_path;

    #[test]
    fn normalizes_forward_slashes_before_extended_prefix() {
        assert_eq!(
            extended_api_path("C:/foo/bar"),
            r"\\?\C:\foo\bar"
        );
    }

    #[test]
    fn resolves_dot_segments_before_extended_prefix() {
        assert_eq!(
            extended_api_path(r"C:\foo\..\bar\.\baz"),
            r"\\?\C:\bar\baz"
        );
    }

    #[test]
    fn keeps_relative_paths_relative() {
        assert_eq!(extended_api_path(r"..\foo\.\bar"), r"..\foo\.\bar");
    }
}
