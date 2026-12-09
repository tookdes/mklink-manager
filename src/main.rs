#![windows_subsystem = "windows"]

extern crate native_windows_gui as nwg;

mod dpi;
mod link_ops;
mod rules;
mod scanner;
mod store;
mod win32_path;

use dpi::s;
use link_ops::LinkType;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

// ============================================================
// Win32 helpers
// ============================================================

const WM_DROPFILES: u32 = 0x0233;
const WM_COPYGLOBALDATA: u32 = 0x0049;
const WM_COPYDATA: u32 = 0x004A;
const MSGFLT_ALLOW: u32 = 1;
const WS_EX_ACCEPTFILES: u32 = 0x10;
const GWLP_WNDPROC: i32 = -4;
const WM_SIZE: u32 = 0x0005;

#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(hdrop: isize, ifile: u32, file: *mut u16, cch: u32) -> u32;
    fn DragFinish(hdrop: isize);
    fn ShellExecuteW(
        hwnd: isize,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowLongPtrW(hwnd: isize, index: i32, new_long: isize) -> isize;
    fn CallWindowProcW(prev: isize, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn MoveWindow(hwnd: isize, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    fn GetClientRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
    fn InvalidateRect(hwnd: isize, rect: *const u8, erase: i32) -> i32;
    fn ChangeWindowMessageFilterEx(
        hwnd: isize,
        message: u32,
        action: u32,
        change_filter_struct: *mut u8,
    ) -> i32;
}

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static DROPPED_PATHS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static DROP_SENDER: Mutex<Option<nwg::NoticeSender>> = Mutex::new(None);
static RESIZE_SENDER: Mutex<Option<nwg::NoticeSender>> = Mutex::new(None);

unsafe extern "system" fn custom_wndproc(
    hwnd: isize,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    if msg == WM_DROPFILES {
        let hdrop = wparam as isize;
        let count = DragQueryFileW(hdrop, 0xFFFFFFFF, std::ptr::null_mut(), 0);
        let mut paths = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
            let mut buf = vec![0u16; (len + 1) as usize];
            DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
            paths.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        DragFinish(hdrop);
        if let Ok(mut v) = DROPPED_PATHS.lock() {
            v.extend(paths);
        }
        if let Ok(g) = DROP_SENDER.lock() {
            if let Some(s) = g.as_ref() {
                s.notice();
            }
        }
        return 0;
    }
    if msg == WM_SIZE {
        if let Ok(g) = RESIZE_SENDER.lock() {
            if let Some(s) = g.as_ref() {
                s.notice();
            }
        }
    }
    CallWindowProcW(
        ORIG_WNDPROC.load(Ordering::Relaxed),
        hwnd,
        msg,
        wparam,
        lparam,
    )
}

fn shell_open_dir(path: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let open: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let explorer: Vec<u16> = OsStr::new("explorer.exe")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let param_str = format!("/select,\"{}\"", path);
    let params: Vec<u16> = OsStr::new(&param_str)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        ShellExecuteW(
            0,
            open.as_ptr(),
            explorer.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            1,
        );
    }
}

#[allow(dead_code)]
fn shell_open_file(path: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let open: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = OsStr::new(path).encode_wide().chain(Some(0)).collect();
    unsafe {
        ShellExecuteW(
            0,
            open.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

fn hwnd_of(handle: &nwg::ControlHandle) -> isize {
    handle.hwnd().unwrap() as isize
}

fn move_ctrl(handle: &nwg::ControlHandle, x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        MoveWindow(hwnd_of(handle), x, y, w, h, 1);
    }
}

fn get_client_size(handle: &nwg::ControlHandle) -> (i32, i32) {
    let mut rect = [0i32; 4];
    unsafe {
        GetClientRect(hwnd_of(handle), &mut rect);
    }
    (rect[2], rect[3])
}

// ============================================================
// Tab names
// ============================================================

const TAB_NAMES: [&str; 3] = ["创建链接", "管理链接", "扫描链接"];

fn tab_btn_text(idx: usize, active: usize) -> String {
    if idx == active {
        format!("【{}】", TAB_NAMES[idx])
    } else {
        TAB_NAMES[idx].to_string()
    }
}

// ============================================================
// Controls
// ============================================================

#[allow(dead_code)]
struct Controls {
    window: nwg::Window,

    // Tab buttons
    btn_tab0: nwg::Button,
    btn_tab1: nwg::Button,
    btn_tab2: nwg::Button,

    // Frames (one per "tab page")
    frame_create: nwg::Frame,
    frame_manage: nwg::Frame,
    frame_scan: nwg::Frame,

    // Tab 1: Create — rule presets
    btn_load_rules: nwg::Button,
    combo_rule_cat: nwg::ComboBox<String>,
    combo_rule_item: nwg::ComboBox<String>,

    // Tab 1: Create — main fields
    lbl_source: nwg::Label,
    txt_source: nwg::TextInput,
    btn_browse_source: nwg::Button,
    lbl_target: nwg::Label,
    txt_target: nwg::TextInput,
    btn_browse_target: nwg::Button,
    lbl_type: nwg::Label,
    combo_type: nwg::ComboBox<String>,
    lbl_note: nwg::Label,
    txt_note: nwg::TextInput,
    btn_create: nwg::Button,
    lbl_create_status: nwg::Label,
    lbl_hints: nwg::Label,
    btn_open_rules_url: nwg::Button,

    // Tab 2: Manage
    list_manage: nwg::ListView,
    btn_refresh: nwg::Button,
    btn_delete: nwg::Button,
    btn_open_link: nwg::Button,
    btn_open_mapping: nwg::Button,
    btn_delete_link: nwg::Button,
    lbl_manage_status: nwg::Label,

    // Tab 3: Scan
    lbl_scan_path: nwg::Label,
    txt_scan_path: nwg::TextInput,
    btn_browse_scan: nwg::Button,
    chk_symlinks: nwg::CheckBox,
    chk_junctions: nwg::CheckBox,
    chk_hardlinks: nwg::CheckBox,
    btn_scan: nwg::Button,
    btn_scan_cancel: nwg::Button,
    list_scan: nwg::ListView,
    btn_import: nwg::Button,
    lbl_scan_status: nwg::Label,

    // Notices
    drop_notice: nwg::Notice,
    scan_notice: nwg::Notice,
    resize_notice: nwg::Notice,

    // State
    active_tab: Cell<usize>,
    loaded_rules: RefCell<Vec<rules::RuleEntry>>,
    rules_updating: Cell<bool>,
    scan_results: RefCell<Vec<scanner::ScanResult>>,
    scan_cancel: RefCell<Option<Arc<AtomicBool>>>,
    scan_receiver: RefCell<Option<std::sync::mpsc::Receiver<scanner::ScanMessage>>>,
    scanning: Cell<bool>,
    manage_sort_col: Cell<usize>,
    manage_sort_asc: Cell<bool>,
    scan_sort_col: Cell<usize>,
    scan_sort_asc: Cell<bool>,
}

struct Handles {
    btn_tab0: nwg::ControlHandle,
    btn_tab1: nwg::ControlHandle,
    btn_tab2: nwg::ControlHandle,
    btn_load_rules: nwg::ControlHandle,
    combo_rule_cat: nwg::ControlHandle,
    combo_rule_item: nwg::ControlHandle,
    btn_open_rules_url: nwg::ControlHandle,
    btn_browse_source: nwg::ControlHandle,
    btn_browse_target: nwg::ControlHandle,
    btn_create: nwg::ControlHandle,
    btn_refresh: nwg::ControlHandle,
    btn_delete: nwg::ControlHandle,
    btn_open_link: nwg::ControlHandle,
    btn_open_mapping: nwg::ControlHandle,
    btn_delete_link: nwg::ControlHandle,
    btn_browse_scan: nwg::ControlHandle,
    btn_scan: nwg::ControlHandle,
    btn_scan_cancel: nwg::ControlHandle,
    btn_import: nwg::ControlHandle,
    list_manage: nwg::ControlHandle,
    list_scan: nwg::ControlHandle,
    drop_notice: nwg::ControlHandle,
    scan_notice: nwg::ControlHandle,
    resize_notice: nwg::ControlHandle,
}

// ============================================================
// Main
// ============================================================

fn main() {
    nwg::init().expect("Failed to init NWG");

    let mut default_font = nwg::Font::default();
    nwg::Font::builder()
        .family("Microsoft YaHei UI")
        .size(s(16) as u32)
        .build(&mut default_font)
        .expect("Failed to build font");
    nwg::Font::set_global_default(Some(default_font));

    build_and_run();
}

const M: i32 = 10;
const BTN_W: i32 = 80;
const BTN_H: i32 = 28;
const INPUT_H: i32 = 26;
const LBL_H: i32 = 22;
const ROW_GAP: i32 = 8;
const TAB_BTN_H: i32 = 32;
const LIST_TEXT_CAPACITY: usize = 32768;

fn build_and_run() {
    let init_w = s(760);
    let init_h = s(540);

    let mut window = nwg::Window::default();
    nwg::Window::builder()
        .title("mklink-manager  链接管理器")
        .size((init_w, init_h))
        .center(true)
        .ex_flags(WS_EX_ACCEPTFILES)
        .build(&mut window)
        .unwrap();

    // --- Tab buttons (top bar) ---
    let mut btn_tab0 = nwg::Button::default();
    nwg::Button::builder()
        .text(&tab_btn_text(0, 0))
        .parent(&window)
        .build(&mut btn_tab0)
        .unwrap();

    let mut btn_tab1 = nwg::Button::default();
    nwg::Button::builder()
        .text(&tab_btn_text(1, 0))
        .parent(&window)
        .build(&mut btn_tab1)
        .unwrap();

    let mut btn_tab2 = nwg::Button::default();
    nwg::Button::builder()
        .text(&tab_btn_text(2, 0))
        .parent(&window)
        .build(&mut btn_tab2)
        .unwrap();

    // --- Frames ---
    let mut frame_create = nwg::Frame::default();
    nwg::Frame::builder()
        .parent(&window)
        .build(&mut frame_create)
        .unwrap();

    let mut frame_manage = nwg::Frame::default();
    nwg::Frame::builder()
        .parent(&window)
        .flags(nwg::FrameFlags::BORDER) // initially hidden
        .build(&mut frame_manage)
        .unwrap();

    let mut frame_scan = nwg::Frame::default();
    nwg::Frame::builder()
        .parent(&window)
        .flags(nwg::FrameFlags::BORDER)
        .build(&mut frame_scan)
        .unwrap();

    // ============ Frame 1: Create — rule presets ============
    let mut btn_load_rules = nwg::Button::default();
    nwg::Button::builder()
        .text("加载规则集...")
        .parent(&frame_create)
        .build(&mut btn_load_rules)
        .unwrap();

    let mut combo_rule_cat: nwg::ComboBox<String> = nwg::ComboBox::default();
    nwg::ComboBox::builder()
        .parent(&frame_create)
        .enabled(false)
        .build(&mut combo_rule_cat)
        .unwrap();

    let mut combo_rule_item: nwg::ComboBox<String> = nwg::ComboBox::default();
    nwg::ComboBox::builder()
        .parent(&frame_create)
        .enabled(false)
        .build(&mut combo_rule_item)
        .unwrap();

    // ============ Frame 1: Create — main fields ============
    let mut lbl_source = nwg::Label::default();
    nwg::Label::builder()
        .text("源路径 (链接将创建在此位置):")
        .parent(&frame_create)
        .build(&mut lbl_source)
        .unwrap();

    let mut txt_source = nwg::TextInput::default();
    nwg::TextInput::builder()
        .parent(&frame_create)
        .build(&mut txt_source)
        .unwrap();

    let mut btn_browse_source = nwg::Button::default();
    nwg::Button::builder()
        .text("浏览...")
        .parent(&frame_create)
        .build(&mut btn_browse_source)
        .unwrap();

    let mut lbl_target = nwg::Label::default();
    nwg::Label::builder()
        .text("目标路径 (实际文件/文件夹位置):")
        .parent(&frame_create)
        .build(&mut lbl_target)
        .unwrap();

    let mut txt_target = nwg::TextInput::default();
    nwg::TextInput::builder()
        .parent(&frame_create)
        .build(&mut txt_target)
        .unwrap();

    let mut btn_browse_target = nwg::Button::default();
    nwg::Button::builder()
        .text("浏览...")
        .parent(&frame_create)
        .build(&mut btn_browse_target)
        .unwrap();

    let mut lbl_type = nwg::Label::default();
    nwg::Label::builder()
        .text("链接类型:")
        .parent(&frame_create)
        .build(&mut lbl_type)
        .unwrap();

    let mut combo_type: nwg::ComboBox<String> = nwg::ComboBox::default();
    nwg::ComboBox::builder()
        .parent(&frame_create)
        .collection(vec![
            "符号链接(目录)".to_string(),
            "符号链接(文件)".to_string(),
            "Junction".to_string(),
            "硬链接".to_string(),
        ])
        .selected_index(Some(0))
        .build(&mut combo_type)
        .unwrap();

    let mut lbl_note = nwg::Label::default();
    nwg::Label::builder()
        .text("备注:")
        .parent(&frame_create)
        .build(&mut lbl_note)
        .unwrap();

    let mut txt_note = nwg::TextInput::default();
    nwg::TextInput::builder()
        .parent(&frame_create)
        .build(&mut txt_note)
        .unwrap();

    let mut btn_create = nwg::Button::default();
    nwg::Button::builder()
        .text("创建链接")
        .parent(&frame_create)
        .build(&mut btn_create)
        .unwrap();

    let mut lbl_create_status = nwg::Label::default();
    nwg::Label::builder()
        .text("拖放文件/文件夹到窗口可自动填充源路径")
        .parent(&frame_create)
        .build(&mut lbl_create_status)
        .unwrap();

    let mut lbl_hints = nwg::Label::default();
    nwg::Label::builder()
        .text(
            "说明：\r\n\
             • 符号链接 — 类似快捷方式但对程序透明，支持文件和目录，可跨卷（推荐）\r\n\
             • Junction — 将一个目录映射到另一个位置（仅目录，支持跨本地卷，不支持 UNC）\r\n\
             • 硬链接 — 同一文件的多个目录入口，仅限同一 NTFS 卷内的文件\r\n\
             • 规则集 — 加载第三方规则快速选择常见缓存/日志目录进行链接\r\n\r\n\
             创建的链接会自动记录到映射文件；映射文件默认位于 %APPDATA%，重装前请备份",
        )
        .parent(&frame_create)
        .build(&mut lbl_hints)
        .unwrap();

    let mut btn_open_rules_url = nwg::Button::default();
    nwg::Button::builder()
        .text("下载规则集")
        .parent(&frame_create)
        .build(&mut btn_open_rules_url)
        .unwrap();

    // ============ Frame 2: Manage ============
    let mut list_manage = nwg::ListView::default();
    nwg::ListView::builder()
        .parent(&frame_manage)
        .list_style(nwg::ListViewStyle::Detailed)
        .ex_flags(nwg::ListViewExFlags::GRID | nwg::ListViewExFlags::FULL_ROW_SELECT)
        .build(&mut list_manage)
        .unwrap();

    list_manage.set_headers_enabled(true);
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(0),
        fmt: None,
        width: Some(s(240)),
        text: Some("链接路径".to_string()),
    });
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(1),
        fmt: None,
        width: Some(s(240)),
        text: Some("目标路径".to_string()),
    });
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(2),
        fmt: None,
        width: Some(s(100)),
        text: Some("类型".to_string()),
    });
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(3),
        fmt: None,
        width: Some(s(70)),
        text: Some("状态".to_string()),
    });
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(4),
        fmt: None,
        width: Some(s(140)),
        text: Some("备注".to_string()),
    });
    list_manage.insert_column(nwg::InsertListViewColumn {
        index: Some(5),
        fmt: None,
        width: Some(s(150)),
        text: Some("创建时间".to_string()),
    });

    let mut btn_refresh = nwg::Button::default();
    nwg::Button::builder()
        .text("刷新")
        .parent(&frame_manage)
        .build(&mut btn_refresh)
        .unwrap();

    let mut btn_delete = nwg::Button::default();
    nwg::Button::builder()
        .text("删除记录")
        .parent(&frame_manage)
        .build(&mut btn_delete)
        .unwrap();

    let mut btn_open_link = nwg::Button::default();
    nwg::Button::builder()
        .text("打开链接")
        .parent(&frame_manage)
        .build(&mut btn_open_link)
        .unwrap();

    let mut btn_open_mapping = nwg::Button::default();
    nwg::Button::builder()
        .text("映射目录")
        .parent(&frame_manage)
        .build(&mut btn_open_mapping)
        .unwrap();

    let mut btn_delete_link = nwg::Button::default();
    nwg::Button::builder()
        .text("删除链接【慎！】")
        .parent(&frame_manage)
        .build(&mut btn_delete_link)
        .unwrap();

    let mut lbl_manage_status = nwg::Label::default();
    nwg::Label::builder()
        .text("")
        .parent(&frame_manage)
        .build(&mut lbl_manage_status)
        .unwrap();

    // ============ Frame 3: Scan ============
    let mut lbl_scan_path = nwg::Label::default();
    nwg::Label::builder()
        .text("扫描路径:")
        .parent(&frame_scan)
        .build(&mut lbl_scan_path)
        .unwrap();

    let mut txt_scan_path = nwg::TextInput::default();
    nwg::TextInput::builder()
        .parent(&frame_scan)
        .build(&mut txt_scan_path)
        .unwrap();

    let mut btn_browse_scan = nwg::Button::default();
    nwg::Button::builder()
        .text("浏览...")
        .parent(&frame_scan)
        .build(&mut btn_browse_scan)
        .unwrap();

    let mut chk_symlinks = nwg::CheckBox::default();
    nwg::CheckBox::builder()
        .text("符号链接")
        .parent(&frame_scan)
        .check_state(nwg::CheckBoxState::Checked)
        .build(&mut chk_symlinks)
        .unwrap();

    let mut chk_junctions = nwg::CheckBox::default();
    nwg::CheckBox::builder()
        .text("Junction")
        .parent(&frame_scan)
        .check_state(nwg::CheckBoxState::Checked)
        .build(&mut chk_junctions)
        .unwrap();

    let mut chk_hardlinks = nwg::CheckBox::default();
    nwg::CheckBox::builder()
        .text("硬链接")
        .parent(&frame_scan)
        .check_state(nwg::CheckBoxState::Unchecked)
        .build(&mut chk_hardlinks)
        .unwrap();

    let mut btn_scan = nwg::Button::default();
    nwg::Button::builder()
        .text("开始扫描")
        .parent(&frame_scan)
        .build(&mut btn_scan)
        .unwrap();

    let mut btn_scan_cancel = nwg::Button::default();
    nwg::Button::builder()
        .text("取消")
        .parent(&frame_scan)
        .build(&mut btn_scan_cancel)
        .unwrap();

    let mut list_scan = nwg::ListView::default();
    nwg::ListView::builder()
        .parent(&frame_scan)
        .list_style(nwg::ListViewStyle::Detailed)
        .ex_flags(nwg::ListViewExFlags::GRID | nwg::ListViewExFlags::FULL_ROW_SELECT)
        .build(&mut list_scan)
        .unwrap();

    list_scan.set_headers_enabled(true);
    list_scan.insert_column(nwg::InsertListViewColumn {
        index: Some(0),
        fmt: None,
        width: Some(s(280)),
        text: Some("链接路径".to_string()),
    });
    list_scan.insert_column(nwg::InsertListViewColumn {
        index: Some(1),
        fmt: None,
        width: Some(s(280)),
        text: Some("目标路径".to_string()),
    });
    list_scan.insert_column(nwg::InsertListViewColumn {
        index: Some(2),
        fmt: None,
        width: Some(s(100)),
        text: Some("类型".to_string()),
    });

    let mut btn_import = nwg::Button::default();
    nwg::Button::builder()
        .text("导入到管理")
        .parent(&frame_scan)
        .build(&mut btn_import)
        .unwrap();

    let mut lbl_scan_status = nwg::Label::default();
    nwg::Label::builder()
        .text("选择路径后点击「开始扫描」")
        .parent(&frame_scan)
        .build(&mut lbl_scan_status)
        .unwrap();

    // --- Notices ---
    let mut drop_notice = nwg::Notice::default();
    nwg::Notice::builder()
        .parent(&window)
        .build(&mut drop_notice)
        .unwrap();

    let mut scan_notice = nwg::Notice::default();
    nwg::Notice::builder()
        .parent(&window)
        .build(&mut scan_notice)
        .unwrap();

    let mut resize_notice = nwg::Notice::default();
    nwg::Notice::builder()
        .parent(&window)
        .build(&mut resize_notice)
        .unwrap();

    // --- Handles ---
    let handles = Handles {
        btn_tab0: btn_tab0.handle,
        btn_tab1: btn_tab1.handle,
        btn_tab2: btn_tab2.handle,
        btn_load_rules: btn_load_rules.handle,
        combo_rule_cat: combo_rule_cat.handle,
        combo_rule_item: combo_rule_item.handle,
        btn_open_rules_url: btn_open_rules_url.handle,
        btn_browse_source: btn_browse_source.handle,
        btn_browse_target: btn_browse_target.handle,
        btn_create: btn_create.handle,
        btn_refresh: btn_refresh.handle,
        btn_delete: btn_delete.handle,
        btn_open_link: btn_open_link.handle,
        btn_open_mapping: btn_open_mapping.handle,
        btn_delete_link: btn_delete_link.handle,
        btn_browse_scan: btn_browse_scan.handle,
        btn_scan: btn_scan.handle,
        btn_scan_cancel: btn_scan_cancel.handle,
        btn_import: btn_import.handle,
        list_manage: list_manage.handle,
        list_scan: list_scan.handle,
        drop_notice: drop_notice.handle,
        scan_notice: scan_notice.handle,
        resize_notice: resize_notice.handle,
    };

    let ctrl = Rc::new(Controls {
        window,
        btn_tab0,
        btn_tab1,
        btn_tab2,
        frame_create,
        frame_manage,
        frame_scan,
        btn_load_rules,
        combo_rule_cat,
        combo_rule_item,
        lbl_source,
        txt_source,
        btn_browse_source,
        lbl_target,
        txt_target,
        btn_browse_target,
        lbl_type,
        combo_type,
        lbl_note,
        txt_note,
        btn_create,
        lbl_create_status,
        lbl_hints,
        btn_open_rules_url,
        list_manage,
        btn_refresh,
        btn_delete,
        btn_open_link,
        btn_open_mapping,
        btn_delete_link,
        lbl_manage_status,
        lbl_scan_path,
        txt_scan_path,
        btn_browse_scan,
        chk_symlinks,
        chk_junctions,
        chk_hardlinks,
        btn_scan,
        btn_scan_cancel,
        list_scan,
        btn_import,
        lbl_scan_status,
        drop_notice,
        scan_notice,
        resize_notice,
        active_tab: Cell::new(0),
        loaded_rules: RefCell::new(Vec::new()),
        rules_updating: Cell::new(false),
        scan_results: RefCell::new(Vec::new()),
        scan_cancel: RefCell::new(None),
        scan_receiver: RefCell::new(None),
        scanning: Cell::new(false),
        manage_sort_col: Cell::new(0),
        manage_sort_asc: Cell::new(true),
        scan_sort_col: Cell::new(0),
        scan_sort_asc: Cell::new(true),
    });

    // --- Bind events ---
    let handler = nwg::full_bind_event_handler(&ctrl.window.handle, {
        let c = Rc::clone(&ctrl);
        let h = handles;
        move |evt, data, handle| match evt {
            nwg::Event::OnButtonClick => {
                if handle == h.btn_tab0 {
                    switch_tab(&c, 0);
                } else if handle == h.btn_tab1 {
                    switch_tab(&c, 1);
                } else if handle == h.btn_tab2 {
                    switch_tab(&c, 2);
                } else if handle == h.btn_load_rules {
                    on_load_rules(&c);
                } else if handle == h.btn_open_rules_url {
                    on_open_rules_url();
                } else if handle == h.btn_browse_source {
                    on_browse_source(&c);
                } else if handle == h.btn_browse_target {
                    on_browse_target(&c);
                } else if handle == h.btn_create {
                    on_create_link(&c);
                } else if handle == h.btn_refresh {
                    on_refresh_manage(&c);
                } else if handle == h.btn_delete {
                    on_remove_record(&c);
                } else if handle == h.btn_open_link {
                    on_open_link_dir(&c);
                } else if handle == h.btn_open_mapping {
                    on_open_mapping_dir();
                } else if handle == h.btn_delete_link {
                    on_delete_link_dangerous(&c);
                } else if handle == h.btn_browse_scan {
                    on_browse_scan(&c);
                } else if handle == h.btn_scan {
                    on_start_scan(&c);
                } else if handle == h.btn_scan_cancel {
                    on_cancel_scan(&c);
                } else if handle == h.btn_import {
                    on_import_scan(&c);
                }
            }
            nwg::Event::OnComboxBoxSelection => {
                if handle == h.combo_rule_cat {
                    on_rule_category_changed(&c);
                } else if handle == h.combo_rule_item {
                    on_rule_item_selected(&c);
                }
            }
            nwg::Event::OnNotice => {
                if handle == h.drop_notice {
                    on_drop_notice(&c);
                } else if handle == h.scan_notice {
                    on_scan_notice(&c);
                } else if handle == h.resize_notice {
                    do_layout(&c);
                }
            }
            nwg::Event::OnListViewColumnClick => {
                if let nwg::EventData::OnListViewItemIndex { column_index, .. } = data {
                    if handle == h.list_manage {
                        on_manage_sort(&c, column_index);
                    } else if handle == h.list_scan {
                        on_scan_sort(&c, column_index);
                    }
                }
            }
            nwg::Event::OnWindowClose => {
                if let Some(cancel) = c.scan_cancel.borrow().as_ref() {
                    cancel.store(true, Ordering::Relaxed);
                }
                nwg::stop_thread_dispatch();
            }
            _ => {}
        }
    });

    // Set up WndProc subclass (must be after full_bind_event_handler)
    {
        if let Ok(mut sender) = DROP_SENDER.lock() {
            *sender = Some(ctrl.drop_notice.sender());
        }
        if let Ok(mut sender) = RESIZE_SENDER.lock() {
            *sender = Some(ctrl.resize_notice.sender());
        }
        let hwnd = ctrl.window.handle.hwnd().unwrap() as isize;
        unsafe {
            for message in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
                ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, std::ptr::null_mut());
            }
            let orig =
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, custom_wndproc as *const () as isize);
            ORIG_WNDPROC.store(orig, Ordering::Relaxed);
        }
    }

    // Initial layout + tab visibility
    switch_tab(&ctrl, 0);
    do_layout(&ctrl);
    unsafe {
        InvalidateRect(ctrl.window.handle.hwnd().unwrap() as isize, std::ptr::null(), 1);
    }

    on_refresh_manage(&ctrl);

    nwg::dispatch_thread_events();

    let hwnd = ctrl.window.handle.hwnd().unwrap() as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ORIG_WNDPROC.load(Ordering::Relaxed));
    }
    nwg::unbind_event_handler(&handler);
}

// ============================================================
// Tab switching
// ============================================================

fn switch_tab(c: &Controls, idx: usize) {
    c.active_tab.set(idx);

    if idx == 1 {
        on_refresh_manage(c);
    }

    c.btn_tab0.set_text(&tab_btn_text(0, idx));
    c.btn_tab1.set_text(&tab_btn_text(1, idx));
    c.btn_tab2.set_text(&tab_btn_text(2, idx));

    c.frame_create.set_visible(idx == 0);
    c.frame_manage.set_visible(idx == 1);
    c.frame_scan.set_visible(idx == 2);
}

// ============================================================
// Layout
// ============================================================

fn do_layout(c: &Controls) {
    let (cw, ch) = get_client_size(&c.window.handle);
    if cw < 10 || ch < 10 {
        return;
    }

    let m = s(M);
    let btn_w = s(BTN_W);
    let btn_h = s(BTN_H);
    let input_h = s(INPUT_H);
    let lbl_h = s(LBL_H);
    let gap = s(ROW_GAP);
    let tab_btn_h = s(TAB_BTN_H);

    // Tab buttons across the top
    let tab_btn_w = cw / 3;
    move_ctrl(&c.btn_tab0.handle, 0, 0, tab_btn_w, tab_btn_h);
    move_ctrl(&c.btn_tab1.handle, tab_btn_w, 0, tab_btn_w, tab_btn_h);
    move_ctrl(&c.btn_tab2.handle, tab_btn_w * 2, 0, cw - tab_btn_w * 2, tab_btn_h);

    // Frames fill remaining area below tab buttons
    let frame_y = tab_btn_h;
    let frame_w = cw;
    let frame_h = ch - tab_btn_h;

    move_ctrl(&c.frame_create.handle, 0, frame_y, frame_w, frame_h);
    move_ctrl(&c.frame_manage.handle, 0, frame_y, frame_w, frame_h);
    move_ctrl(&c.frame_scan.handle, 0, frame_y, frame_w, frame_h);

    // Layout children within each frame (coordinates relative to frame)
    let fw = frame_w;
    let fh = frame_h;

    // ============ Create frame ============
    {
        let x = m;
        let content_w = fw - 2 * m;
        let input_w = content_w - btn_w - gap;
        let mut y = m;

        // Rule presets row — all controls use input_h for consistent visual height
        let dl_btn_w = s(80);
        let load_btn_w = s(110);
        let rule_cat_w = s(90);
        let combo_drop_h = input_h + s(200);
        let cat_x = x + dl_btn_w + gap + load_btn_w + gap;
        let item_x = cat_x + rule_cat_w + gap;
        let item_w = (x + content_w) - item_x;
        move_ctrl(&c.btn_open_rules_url.handle, x, y, dl_btn_w, input_h);
        move_ctrl(&c.btn_load_rules.handle, x + dl_btn_w + gap, y, load_btn_w, input_h);
        move_ctrl(&c.combo_rule_cat.handle, cat_x, y, rule_cat_w, combo_drop_h);
        move_ctrl(&c.combo_rule_item.handle, item_x, y, item_w.max(s(100)), combo_drop_h);
        y += input_h + gap + s(4);

        move_ctrl(&c.lbl_source.handle, x, y, content_w, lbl_h);
        y += lbl_h + s(2);
        move_ctrl(&c.txt_source.handle, x, y, input_w, input_h);
        move_ctrl(&c.btn_browse_source.handle, x + input_w + gap, y, btn_w, input_h);
        y += input_h + gap + s(4);

        move_ctrl(&c.lbl_target.handle, x, y, content_w, lbl_h);
        y += lbl_h + s(2);
        move_ctrl(&c.txt_target.handle, x, y, input_w, input_h);
        move_ctrl(&c.btn_browse_target.handle, x + input_w + gap, y, btn_w, input_h);
        y += input_h + gap + s(4);

        let type_lbl_w = s(70);
        let combo_w = s(140);
        let note_lbl_w = s(40);
        let note_x = x + type_lbl_w + combo_w + gap * 3 + note_lbl_w;
        let note_w = (x + content_w) - note_x;

        move_ctrl(&c.lbl_type.handle, x, y + s(2), type_lbl_w, lbl_h);
        move_ctrl(
            &c.combo_type.handle,
            x + type_lbl_w + gap,
            y,
            combo_w,
            combo_drop_h,
        );
        move_ctrl(
            &c.lbl_note.handle,
            note_x - note_lbl_w - gap,
            y + s(2),
            note_lbl_w,
            lbl_h,
        );
        move_ctrl(&c.txt_note.handle, note_x, y, note_w.max(s(80)), input_h);
        y += input_h + gap + s(4);

        let create_w = s(200);
        move_ctrl(
            &c.btn_create.handle,
            x + (content_w - create_w) / 2,
            y,
            create_w,
            btn_h + s(4),
        );
        y += btn_h + s(4) + gap;

        move_ctrl(&c.lbl_create_status.handle, x, y, content_w, lbl_h);
        y += lbl_h + gap;

        let hints_h = (fh - y - m).max(s(40));
        move_ctrl(&c.lbl_hints.handle, x, y, content_w, hints_h);
    }

    // ============ Manage frame ============
    {
        let x = m;
        let content_w = fw - 2 * m;
        let y_start = m;

        let btn_row_h = btn_h + gap;
        let status_h = lbl_h + gap;
        let list_h = (fh - y_start - btn_row_h - status_h - m * 2).max(s(60));

        move_ctrl(&c.list_manage.handle, x, y_start, content_w, list_h);
        let mut y = y_start + list_h + gap;

        let mgmt_gap = s(6);
        let mut bx = x;
        move_ctrl(&c.btn_refresh.handle, bx, y, s(55), btn_h);
        bx += s(55) + mgmt_gap;
        move_ctrl(&c.btn_delete.handle, bx, y, s(80), btn_h);
        bx += s(80) + mgmt_gap;
        move_ctrl(&c.btn_open_link.handle, bx, y, s(80), btn_h);
        bx += s(80) + mgmt_gap;
        move_ctrl(&c.btn_open_mapping.handle, bx, y, s(80), btn_h);
        bx += s(80) + mgmt_gap;
        move_ctrl(&c.btn_delete_link.handle, bx, y, s(130), btn_h);
        y += btn_h + gap;

        move_ctrl(&c.lbl_manage_status.handle, x, y, content_w, lbl_h);
    }

    // ============ Scan frame ============
    {
        let x = m;
        let content_w = fw - 2 * m;
        let mut y = m;

        let path_lbl_w = s(70);
        let scan_input_w = content_w - path_lbl_w - gap - btn_w - gap;
        move_ctrl(&c.lbl_scan_path.handle, x, y + s(2), path_lbl_w, lbl_h);
        move_ctrl(&c.txt_scan_path.handle, x + path_lbl_w + gap, y, scan_input_w, input_h);
        move_ctrl(
            &c.btn_browse_scan.handle,
            x + path_lbl_w + gap + scan_input_w + gap,
            y,
            btn_w,
            input_h,
        );
        y += input_h + gap;

        let chk_w = s(90);
        move_ctrl(&c.chk_symlinks.handle, x, y, chk_w, lbl_h);
        move_ctrl(&c.chk_junctions.handle, x + chk_w + gap, y, chk_w, lbl_h);
        move_ctrl(&c.chk_hardlinks.handle, x + (chk_w + gap) * 2, y, chk_w, lbl_h);

        let scan_btn_x = x + content_w - btn_w * 2 - gap;
        move_ctrl(&c.btn_scan.handle, scan_btn_x, y - s(2), btn_w, input_h);
        move_ctrl(&c.btn_scan_cancel.handle, scan_btn_x + btn_w + gap, y - s(2), btn_w, input_h);
        y += lbl_h + gap;

        let bottom_h = btn_h + gap + lbl_h + m;
        let list_h = (fh - y - bottom_h).max(s(60));
        move_ctrl(&c.list_scan.handle, x, y, content_w, list_h);
        y += list_h + gap;

        let import_w = s(110);
        move_ctrl(&c.btn_import.handle, x, y, import_w, btn_h);
        move_ctrl(
            &c.lbl_scan_status.handle,
            x + import_w + gap,
            y + s(4),
            content_w - import_w - gap,
            lbl_h,
        );
    }
}

// ============================================================
// Event Handlers — Tab 1: Create
// ============================================================

fn on_browse_source(c: &Controls) {
    let mut dialog = nwg::FileDialog::default();
    nwg::FileDialog::builder()
        .title("选择或输入要创建的链接路径")
        .action(nwg::FileDialogAction::Save)
        .build(&mut dialog)
        .unwrap();
    if dialog.run(Some(&c.window)) {
        if let Ok(path) = dialog.get_selected_item() {
            c.txt_source.set_text(&path.to_string_lossy());
        }
    }
}

fn on_browse_target(c: &Controls) {
    let action = match selected_link_type(c) {
        LinkType::SymbolicFile | LinkType::HardLink => nwg::FileDialogAction::Open,
        LinkType::SymbolicDir | LinkType::Junction => nwg::FileDialogAction::OpenDirectory,
    };
    let mut dialog = nwg::FileDialog::default();
    nwg::FileDialog::builder()
        .title("选择实际目标位置")
        .action(action)
        .build(&mut dialog)
        .unwrap();
    if dialog.run(Some(&c.window)) {
        if let Ok(path) = dialog.get_selected_item() {
            c.txt_target.set_text(&path.to_string_lossy());
        }
    }
}

fn selected_link_type(c: &Controls) -> LinkType {
    match c.combo_type.selection() {
        Some(0) => LinkType::SymbolicDir,
        Some(1) => LinkType::SymbolicFile,
        Some(2) => LinkType::Junction,
        Some(3) => LinkType::HardLink,
        _ => LinkType::SymbolicDir,
    }
}

fn on_create_link(c: &Controls) {
    let source_text = c.txt_source.text();
    let target_text = c.txt_target.text();
    let source = source_text.trim();
    let target = target_text.trim();

    if source.is_empty() || target.is_empty() {
        c.lbl_create_status.set_text("错误：请填写源路径和目标路径");
        return;
    }

    let lt = selected_link_type(c);
    let target_for_check = match lt {
        LinkType::SymbolicDir | LinkType::SymbolicFile => link_ops::symlink_target_path(source, target),
        _ => std::path::PathBuf::from(target),
    };
    let target_for_check = target_for_check.to_string_lossy();
    if !link_ops::path_exists(&target_for_check) {
        c.lbl_create_status.set_text("错误：目标路径不存在");
        return;
    }

    match lt {
        LinkType::SymbolicDir | LinkType::Junction if !link_ops::is_directory(&target_for_check) => {
            c.lbl_create_status.set_text("错误：当前链接类型要求目标是目录");
            return;
        }
        LinkType::SymbolicFile | LinkType::HardLink if link_ops::is_directory(&target_for_check) => {
            c.lbl_create_status.set_text("错误：当前链接类型要求目标是文件");
            return;
        }
        _ => {}
    }

    if lt == LinkType::HardLink {
        if !scanner::is_ntfs(target) {
            c.lbl_create_status.set_text("错误：硬链接目标必须位于 NTFS 卷");
            return;
        }
        if !scanner::same_volume(source, target) {
            c.lbl_create_status.set_text("错误：硬链接的链接路径与目标文件必须位于同一卷");
            return;
        }
    }

    if link_ops::path_exists(source) {
        c.lbl_create_status.set_text("错误：源路径已存在。为避免覆盖现有目录/链接，请先手动清理后再创建");
        return;
    }

    match link_ops::create_link(source, target, lt) {
        Ok(()) => {
            let note = c.txt_note.text();
            let mut entry = store::LinkEntry::new(source, target, lt);
            entry.note = note;
            match store::add_entry(entry) {
                Ok(()) => {
                    c.lbl_create_status.set_text(&format!(
                        "成功创建 {} 并已保存到映射文件",
                        lt.display_name()
                    ));
                    on_refresh_manage(c);
                }
                Err(e) => c.lbl_create_status.set_text(&format!("链接已创建，但保存映射失败: {}", e)),
            }
            c.txt_source.set_text("");
            c.txt_target.set_text("");
            c.txt_note.set_text("");
        }
        Err(e) => c.lbl_create_status.set_text(&format!("创建失败: {}", e)),
    }
}

fn on_drop_notice(c: &Controls) {
    if let Ok(mut paths) = DROPPED_PATHS.lock() {
        match c.active_tab.get() {
            0 => {
                if let Some(first) = paths.first() {
                    c.txt_source.set_text(first);
                    if paths.len() > 1 {
                        c.txt_target.set_text(&paths[1]);
                    }
                }
            }
            1 => c.lbl_manage_status.set_text("管理链接页不处理拖放；请切换到创建或扫描页"),
            2 => {
                if let Some(first) = paths.first() {
                    if link_ops::is_directory(first) {
                        c.txt_scan_path.set_text(first);
                    } else {
                        c.lbl_scan_status.set_text("扫描路径必须是目录");
                    }
                }
            }
            _ => {}
        }
        paths.clear();
    }
}

// ============================================================
// Event Handlers — Rule presets
// ============================================================

fn on_load_rules(c: &Controls) {
    let mut dialog = nwg::FileDialog::default();
    nwg::FileDialog::builder()
        .title("选择规则集文件夹")
        .action(nwg::FileDialogAction::OpenDirectory)
        .build(&mut dialog)
        .unwrap();
    if !dialog.run(Some(&c.window)) {
        return;
    }
    let dir = match dialog.get_selected_item() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(_) => return,
    };

    match rules::load_rules_from_dir(&dir) {
        Ok(loaded) => {
            if loaded.is_empty() {
                c.lbl_create_status
                    .set_text("未在所选文件夹中找到有效的规则文件");
                return;
            }
            let count = loaded.len();
            let cats = rules::categories(&loaded);
            *c.loaded_rules.borrow_mut() = loaded;

            c.rules_updating.set(true);
            c.combo_rule_cat.set_collection(cats);
            c.combo_rule_cat.set_selection(Some(0));
            c.combo_rule_cat.set_enabled(true);
            c.rules_updating.set(false);

            repopulate_rule_items(c);
            c.combo_rule_item.set_enabled(true);
            on_rule_item_selected(c);

            c.btn_load_rules
                .set_text(&format!("已加载 {} 条", count));
            c.lbl_create_status
                .set_text(&format!("规则集已加载，本机匹配 {} 条可用规则", count));
        }
        Err(e) => {
            c.lbl_create_status
                .set_text(&format!("加载规则集失败: {}", e));
        }
    }
}

fn repopulate_rule_items(c: &Controls) {
    let rules = c.loaded_rules.borrow();
    let cat = c
        .combo_rule_cat
        .selection()
        .and_then(|i| c.combo_rule_cat.collection().get(i).cloned())
        .unwrap_or_default();

    let filtered = rules::filter_by_category(&rules, &cat);
    let labels: Vec<String> = filtered.iter().map(|r| r.name.clone()).collect();

    c.rules_updating.set(true);
    c.combo_rule_item.set_collection(labels);
    if c.combo_rule_item.len() > 0 {
        c.combo_rule_item.set_selection(Some(0));
    }
    c.rules_updating.set(false);
}

fn on_rule_category_changed(c: &Controls) {
    if c.rules_updating.get() {
        return;
    }
    repopulate_rule_items(c);
    on_rule_item_selected(c);
}

fn on_rule_item_selected(c: &Controls) {
    if c.rules_updating.get() {
        return;
    }

    let rules = c.loaded_rules.borrow();
    let cat = c
        .combo_rule_cat
        .selection()
        .and_then(|i| c.combo_rule_cat.collection().get(i).cloned())
        .unwrap_or_default();
    let filtered = rules::filter_by_category(&rules, &cat);

    if let Some(idx) = c.combo_rule_item.selection() {
        if let Some(rule) = filtered.get(idx) {
            let expanded = rule.expanded_path();
            c.txt_source.set_text(&expanded);
            c.txt_note.set_text(&rule.description);

            match rule.entry_type.as_str() {
                "dir" => c.combo_type.set_selection(Some(0)),
                "file" => c.combo_type.set_selection(Some(1)),
                _ => {}
            }

            c.lbl_create_status
                .set_text(&format!("已选择: {} → {}", rule.name, expanded));
        }
    }
}

fn on_open_rules_url() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let open: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let url: Vec<u16> = OsStr::new("https://github.com/Kiowx/c_cleaner_plus/tree/main/config")
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        ShellExecuteW(
            0,
            open.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

// ============================================================
// Event Handlers — Tab 2: Manage
// ============================================================

fn entry_status(entry: &store::LinkEntry) -> &'static str {
    let Some(expected) = entry.parsed_link_type() else {
        return "未知类型";
    };

    match expected {
        LinkType::HardLink => {
            if !link_ops::path_exists(&entry.link_path) {
                "断裂"
            } else if link_ops::is_reparse_point(&entry.link_path) || link_ops::is_directory(&entry.link_path) {
                "类型不符"
            } else {
                "有效"
            }
        }
        LinkType::Junction | LinkType::SymbolicDir | LinkType::SymbolicFile => {
            if !link_ops::is_reparse_point(&entry.link_path) {
                return if link_ops::path_exists(&entry.link_path) { "类型不符" } else { "断裂" };
            }
            match link_ops::read_reparse_target(&entry.link_path) {
                Ok((_target, actual)) if actual != expected => "类型不符",
                Ok((target, _)) => {
                    if link_ops::target_exists_for_link(&entry.link_path, &target) { "有效" } else { "目标丢失" }
                }
                Err(_) => "读取失败",
            }
        }
    }
}

fn insert_manage_row_with_status(
    c: &Controls,
    index: usize,
    entry: &store::LinkEntry,
    status: &str,
) {
    let type_name = entry.parsed_link_type().map(|t| t.display_name()).unwrap_or("未知");
    let values = [
        entry.link_path.clone(),
        entry.target_path.clone(),
        type_name.to_string(),
        status.to_string(),
        entry.note.clone(),
        entry.created_at.clone(),
    ];
    for (column, text) in values.into_iter().enumerate() {
        c.list_manage.insert_item(nwg::InsertListViewItem {
            index: Some(index as i32),
            column_index: column as i32,
            text: Some(text),
            image: None,
        });
    }
}

fn insert_manage_row(c: &Controls, index: usize, entry: &store::LinkEntry) {
    let status = entry_status(entry);
    insert_manage_row_with_status(c, index, entry, status);
}

fn on_refresh_manage(c: &Controls) {
    c.list_manage.clear();
    match store::load() {
        Ok(store) => {
            for (i, entry) in store.link.iter().enumerate() {
                insert_manage_row(c, i, entry);
            }
            c.lbl_manage_status.set_text(&format!(
                "共 {} 条记录  |  映射文件: {}",
                store.link.len(),
                store::store_file_path()
            ));
        }
        Err(e) => c.lbl_manage_status.set_text(&format!("加载映射文件失败: {}", e)),
    }
}

fn get_selected_manage_row(c: &Controls) -> Option<usize> {
    let count = c.list_manage.len();
    for i in 0..count {
        if c.list_manage
            .item(i, 0, LIST_TEXT_CAPACITY)
            .map(|it| it.selected)
            .unwrap_or(false)
        {
            return Some(i);
        }
    }
    None
}

/// "删除记录" — only remove from TOML mapping file, link stays on disk
fn on_remove_record(c: &Controls) {
    let row = match get_selected_manage_row(c) {
        Some(r) => r,
        None => {
            c.lbl_manage_status.set_text("请先选择要删除的条目");
            return;
        }
    };

    let link_path = match c.list_manage.item(row, 0, LIST_TEXT_CAPACITY) {
        Some(item) => item.text,
        None => return,
    };

    match store::remove_entry(&link_path) {
        Ok(()) => {
            c.lbl_manage_status
                .set_text(&format!("已从映射中移除记录（链接未改动）: {}", link_path));
            on_refresh_manage(c);
        }
        Err(e) => {
            c.lbl_manage_status
                .set_text(&format!("移除记录失败: {}", e));
        }
    }
}

fn on_open_link_dir(c: &Controls) {
    if let Some(row) = get_selected_manage_row(c) {
        if let Some(item) = c.list_manage.item(row, 0, LIST_TEXT_CAPACITY) {
            shell_open_dir(&item.text);
        }
    }
}

/// "映射目录" — open explorer with links.toml selected
fn on_open_mapping_dir() {
    let path = store::store_file_path();
    shell_open_dir(&path);
}

/// "删除链接【慎！】" — actually delete the link from disk AND remove the record, with confirmation
fn on_delete_link_dangerous(c: &Controls) {
    let row = match get_selected_manage_row(c) {
        Some(r) => r,
        None => {
            c.lbl_manage_status.set_text("请先选择要删除的条目");
            return;
        }
    };

    let link_path = match c.list_manage.item(row, 0, LIST_TEXT_CAPACITY) {
        Some(item) => item.text,
        None => return,
    };

    let target_path = c
        .list_manage
        .item(row, 1, LIST_TEXT_CAPACITY)
        .map(|it| it.text)
        .unwrap_or_default();

    let mut msg = format!(
        "⚠ 确定要删除这个链接吗？\n\n\
         链接: {}\n\
         目标: {}\n\n\
         此操作将：\n\
         1. 从磁盘上删除链接本身\n\
         2. 从映射文件中移除记录\n\n\
         目标文件/文件夹不会受影响。",
        link_path, target_path
    );

    if let Ok(store_data) = store::load() {
        if let Some(entry) = store_data.link.iter().find(|e| e.link_path == link_path) {
            if entry.parsed_link_type() == Some(LinkType::HardLink) {
                msg.push_str(
                    "\n\n⚠ 注意：硬链接删除的是“当前路径对应的文件目录项”，\
                     若这是最后一个链接，文件数据会被真正删除。",
                );
            }
        }
    }

    let params = nwg::MessageParams {
        title: "确认删除链接",
        content: &msg,
        buttons: nwg::MessageButtons::YesNo,
        icons: nwg::MessageIcons::Warning,
    };
    if nwg::message(&params) != nwg::MessageChoice::Yes {
        return;
    }

    // Actually delete the link from disk, but only when the runtime type matches record type.
    if let Ok(store_data) = store::load() {
        if let Some(entry) = store_data.link.iter().find(|e| e.link_path == link_path) {
            if let Some(lt) = entry.parsed_link_type() {
                if link_ops::path_exists(&link_path) {
                    match lt {
                        LinkType::Junction | LinkType::SymbolicDir | LinkType::SymbolicFile => {
                            if !link_ops::is_reparse_point(&link_path) {
                                c.lbl_manage_status.set_text(
                                    "已拒绝删除：记录类型是链接，但磁盘对象不是重解析点，疑似类型漂移",
                                );
                                return;
                            }
                            match link_ops::read_reparse_target(&link_path) {
                                Ok((_target, actual_lt)) if actual_lt == lt => {}
                                Ok((_target, actual_lt)) => {
                                    c.lbl_manage_status.set_text(&format!(
                                        "已拒绝删除：记录类型({}) 与实际类型({})不一致",
                                        lt.display_name(),
                                        actual_lt.display_name()
                                    ));
                                    return;
                                }
                                Err(e) => {
                                    c.lbl_manage_status
                                        .set_text(&format!("已拒绝删除：无法读取重解析点信息: {}", e));
                                    return;
                                }
                            }
                        }
                        LinkType::HardLink => {}
                    }

                    match link_ops::delete_link(&link_path, lt) {
                        Ok(()) => {}
                        Err(e) => {
                            c.lbl_manage_status
                                .set_text(&format!("删除链接失败: {}", e));
                            return;
                        }
                    }
                }
            }
        }
    }

    match store::remove_entry(&link_path) {
        Ok(()) => {
            c.lbl_manage_status
                .set_text(&format!("已删除链接并移除记录: {}", link_path));
            on_refresh_manage(c);
        }
        Err(e) => {
            c.lbl_manage_status
                .set_text(&format!("链接已删除，但移除记录失败: {}", e));
        }
    }
}

fn on_manage_sort(c: &Controls, col: usize) {
    let prev_col = c.manage_sort_col.get();
    if prev_col == col {
        c.manage_sort_asc.set(!c.manage_sort_asc.get());
    } else {
        c.manage_sort_col.set(col);
        c.manage_sort_asc.set(true);
    }
    let asc = c.manage_sort_asc.get();

    let store_data = match store::load() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut entries: Vec<_> = store_data
        .link
        .iter()
        .map(|entry| (entry, entry_status(entry)))
        .collect();
    entries.sort_by(|(a, a_status), (b, b_status)| {
        let cmp = match col {
            0 => a.link_path.to_lowercase().cmp(&b.link_path.to_lowercase()),
            1 => a.target_path.to_lowercase().cmp(&b.target_path.to_lowercase()),
            2 => a.link_type.cmp(&b.link_type),
            3 => a_status.cmp(b_status),
            4 => a.note.to_lowercase().cmp(&b.note.to_lowercase()),
            5 => a.created_at.cmp(&b.created_at),
            _ => std::cmp::Ordering::Equal,
        };
        if asc { cmp } else { cmp.reverse() }
    });

    c.list_manage.clear();
    for (i, (entry, status)) in entries.into_iter().enumerate() {
        insert_manage_row_with_status(c, i, entry, status);
    }
}

// ============================================================
// Event Handlers — Tab 3: Scan
// ============================================================

fn on_browse_scan(c: &Controls) {
    let mut dialog = nwg::FileDialog::default();
    nwg::FileDialog::builder()
        .title("选择要扫描的目录")
        .action(nwg::FileDialogAction::OpenDirectory)
        .build(&mut dialog)
        .unwrap();
    if dialog.run(Some(&c.window)) {
        if let Ok(path) = dialog.get_selected_item() {
            c.txt_scan_path.set_text(&path.to_string_lossy());
        }
    }
}

fn on_start_scan(c: &Controls) {
    if c.scanning.get() {
        c.lbl_scan_status.set_text("扫描已在进行中...");
        return;
    }

    let scan_path = c.txt_scan_path.text();
    if scan_path.trim().is_empty() {
        c.lbl_scan_status.set_text("请先选择扫描路径");
        return;
    }

    if !scanner::is_ntfs(scan_path.trim()) {
        let fs_name = scanner::get_volume_fs_name(scan_path.trim()).unwrap_or_else(|| "未知".to_string());
        let params = nwg::MessageParams {
            title: "非 NTFS 卷",
            content: &format!(
                "路径 {} 所在卷的文件系统为 {}，不是 NTFS。\n\n\
                 符号链接、硬链接、Junction 仅在 NTFS 卷上存在。\n\
                 是否仍然继续扫描？",
                scan_path.trim(),
                fs_name
            ),
            buttons: nwg::MessageButtons::YesNo,
            icons: nwg::MessageIcons::Warning,
        };
        if nwg::message(&params) != nwg::MessageChoice::Yes {
            return;
        }
    }

    c.scanning.set(true);
    let cancel = Arc::new(AtomicBool::new(false));
    *c.scan_cancel.borrow_mut() = Some(Arc::clone(&cancel));
    c.list_scan.clear();
    c.scan_results.borrow_mut().clear();
    c.lbl_scan_status.set_text("正在扫描...");

    let scan_symlinks = c.chk_symlinks.check_state() == nwg::CheckBoxState::Checked;
    let scan_junctions = c.chk_junctions.check_state() == nwg::CheckBoxState::Checked;
    let scan_hardlinks = c.chk_hardlinks.check_state() == nwg::CheckBoxState::Checked;

    let (tx, rx) = std::sync::mpsc::channel();
    *c.scan_receiver.borrow_mut() = Some(rx);

    let notice = c.scan_notice.sender();
    let path = scan_path.trim().to_string();
    std::thread::spawn(move || {
        scanner::scan_directory(
            &path,
            scan_symlinks,
            scan_junctions,
            scan_hardlinks,
            tx,
            cancel,
            move || notice.notice(),
        );
    });
}

fn on_cancel_scan(c: &Controls) {
    if !c.scanning.get() {
        return;
    }
    if let Some(cancel) = c.scan_cancel.borrow().as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
    let count = c.scan_results.borrow().len();
    c.lbl_scan_status.set_text(&format!("正在取消扫描...（已发现 {} 个链接）", count));
}

fn on_scan_notice(c: &Controls) {
    const MAX_MESSAGES_PER_TICK: usize = 200;
    let mut processed = 0usize;

    {
        let rx_ref = c.scan_receiver.borrow();
        if let Some(rx) = rx_ref.as_ref() {
            while processed < MAX_MESSAGES_PER_TICK {
                let msg = match rx.try_recv() {
                    Ok(msg) => msg,
                    Err(_) => break,
                };
                processed += 1;

                match msg {
                    scanner::ScanMessage::Found(result) => {
                        let idx = c.scan_results.borrow().len();
                        let type_name = result.link_type.display_name();
                        c.list_scan.insert_item(nwg::InsertListViewItem {
                            index: Some(idx as i32),
                            column_index: 0,
                            text: Some(result.link_path.clone()),
                            image: None,
                        });
                        c.list_scan.insert_item(nwg::InsertListViewItem {
                            index: Some(idx as i32),
                            column_index: 1,
                            text: Some(result.target_path.clone()),
                            image: None,
                        });
                        c.list_scan.insert_item(nwg::InsertListViewItem {
                            index: Some(idx as i32),
                            column_index: 2,
                            text: Some(type_name.to_string()),
                            image: None,
                        });
                        c.scan_results.borrow_mut().push(result);
                    }
                    scanner::ScanMessage::Progress(msg) => c.lbl_scan_status.set_text(&msg),
                    scanner::ScanMessage::Done { count, cancelled } => {
                        c.scanning.set(false);
                        c.scan_cancel.borrow_mut().take();
                        if cancelled {
                            c.lbl_scan_status.set_text(&format!("已取消扫描（共发现 {} 个链接）", count));
                        } else {
                            c.lbl_scan_status.set_text(&format!("扫描完成，共发现 {} 个链接", count));
                        }
                    }
                    scanner::ScanMessage::Error(msg) => {
                        c.scanning.set(false);
                        c.scan_cancel.borrow_mut().take();
                        c.lbl_scan_status.set_text(&format!("扫描错误: {}", msg));
                    }
                }
            }
        }
    }

    if processed == MAX_MESSAGES_PER_TICK {
        c.scan_notice.sender().notice();
    }
}

fn on_import_scan(c: &Controls) {
    let results = c.scan_results.borrow();
    if results.is_empty() {
        c.lbl_scan_status.set_text("没有可导入的扫描结果");
        return;
    }

    // Only import selected rows
    let mut selected: Vec<&scanner::ScanResult> = Vec::new();
    let count = c.list_scan.len();
    for i in 0..count {
        if c.list_scan
            .item(i, 0, LIST_TEXT_CAPACITY)
            .map(|it| it.selected)
            .unwrap_or(false)
        {
            if let Some(r) = results.get(i) {
                selected.push(r);
            }
        }
    }

    if selected.is_empty() {
        c.lbl_scan_status
            .set_text("请先在列表中选择要导入的条目");
        return;
    }

    let selected_owned: Vec<scanner::ScanResult> = selected.into_iter().cloned().collect();
    match store::merge_scan_results(&selected_owned) {
        Ok(added) => {
            c.lbl_scan_status.set_text(&format!(
                "已导入 {} 条记录到映射文件（跳过已存在的）",
                added
            ));
            on_refresh_manage(c);
        }
        Err(e) => {
            c.lbl_scan_status
                .set_text(&format!("导入失败: {}", e));
        }
    }
}

fn on_scan_sort(c: &Controls, col: usize) {
    let prev_col = c.scan_sort_col.get();
    if prev_col == col {
        c.scan_sort_asc.set(!c.scan_sort_asc.get());
    } else {
        c.scan_sort_col.set(col);
        c.scan_sort_asc.set(true);
    }
    let asc = c.scan_sort_asc.get();

    let mut results = c.scan_results.borrow_mut();
    results.sort_by(|a, b| {
        let cmp = match col {
            0 => a.link_path.to_lowercase().cmp(&b.link_path.to_lowercase()),
            1 => a.target_path.to_lowercase().cmp(&b.target_path.to_lowercase()),
            2 => a.link_type.as_str().cmp(b.link_type.as_str()),
            _ => std::cmp::Ordering::Equal,
        };
        if asc { cmp } else { cmp.reverse() }
    });

    c.list_scan.clear();
    for (i, result) in results.iter().enumerate() {
        let type_name = result.link_type.display_name();
        c.list_scan.insert_item(nwg::InsertListViewItem {
            index: Some(i as i32),
            column_index: 0,
            text: Some(result.link_path.clone()),
            image: None,
        });
        c.list_scan.insert_item(nwg::InsertListViewItem {
            index: Some(i as i32),
            column_index: 1,
            text: Some(result.target_path.clone()),
            image: None,
        });
        c.list_scan.insert_item(nwg::InsertListViewItem {
            index: Some(i as i32),
            column_index: 2,
            text: Some(type_name.to_string()),
            image: None,
        });
    }
}
