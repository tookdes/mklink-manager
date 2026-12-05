use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub fn to_wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn extended_api_path(path: &str) -> String {
    if path.starts_with(r"\\?\") || path.starts_with(r"\??\") {
        return path.to_string();
    }
    if let Some(rest) = path.strip_prefix(r"\\") {
        return format!(r"\\?\UNC\{}", rest);
    }
    if Path::new(path).is_absolute() {
        format!(r"\\?\{}", path)
    } else {
        path.to_string()
    }
}

pub fn to_wide_api(path: &str) -> Vec<u16> {
    to_wide(&extended_api_path(path))
}
