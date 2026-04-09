use std::sync::OnceLock;

static DPI_SCALE: OnceLock<f64> = OnceLock::new();

#[link(name = "user32")]
extern "system" {
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn GetDeviceCaps(hdc: isize, index: i32) -> i32;
}

const LOGPIXELSX: i32 = 88;

fn query_dpi_scale() -> f64 {
    unsafe {
        let hdc = GetDC(0);
        if hdc == 0 {
            return 1.0;
        }
        let dpi = GetDeviceCaps(hdc, LOGPIXELSX);
        ReleaseDC(0, hdc);
        if dpi <= 0 {
            1.0
        } else {
            dpi as f64 / 96.0
        }
    }
}

pub fn scale_factor() -> f64 {
    *DPI_SCALE.get_or_init(query_dpi_scale)
}

pub fn s(v: i32) -> i32 {
    (v as f64 * scale_factor()).round() as i32
}

#[allow(dead_code)]
pub fn sp(x: i32, y: i32) -> (i32, i32) {
    (s(x), s(y))
}

#[allow(dead_code)]
pub fn ss(w: i32, h: i32) -> (i32, i32) {
    (s(w), s(h))
}
