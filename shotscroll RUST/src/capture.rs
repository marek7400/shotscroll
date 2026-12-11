use anyhow::Result;
use enigo::{Enigo, Settings};
use image::{DynamicImage, GrayImage, RgbaImage};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};
use xcap::Window;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollDirection {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CustomKey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub vk: i32,
    pub name: String,
}

impl CustomKey {
    pub fn new(ctrl: bool, alt: bool, shift: bool, vk: i32, name: impl Into<String>) -> Self {
        Self { ctrl, alt, shift, vk, name: name.into() }
    }

    pub fn is_empty(&self) -> bool {
        self.vk == 0
    }

    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl { parts.push("Ctrl"); }
        if self.alt { parts.push("Alt"); }
        if self.shift { parts.push("Shift"); }
        let base: &str = match self.vk {
            0x10 => "Shift",
            0x11 => "Ctrl",
            0x12 => "Alt",
            _ => self.name.as_str(),
        };
        if !base.is_empty() && !parts.contains(&base) {
            parts.push(base);
        }
        if parts.is_empty() { "(brak)".to_string() } else { parts.join("+") }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ScrollMode {
    Auto,
    Wheel,
    Drag,
    ArrowsHorizontal,
    ArrowsVertical,
    PageKeys,
    ShiftSpace,
    Space,
    ShiftWheel,
    AltArrowsHorizontal,
    AltArrowsVertical,
    CtrlArrowsHorizontal,
    CtrlArrowsVertical,
    Custom { forward: CustomKey, backward: CustomKey },
    ScrollIsZoom,
}

impl Default for ScrollMode {
    fn default() -> Self { Self::Auto }
}

impl ScrollMode {
    pub fn is_auto(&self) -> bool { matches!(self, Self::Auto) }
    pub fn is_scroll_is_zoom(&self) -> bool { matches!(self, Self::ScrollIsZoom) }

    pub fn from_id(id: u8, forward: CustomKey, backward: CustomKey) -> Self {
        match id {
            1 => Self::Wheel,
            2 => Self::Drag,
            3 => Self::ArrowsHorizontal,
            4 => Self::ArrowsVertical,
            5 => Self::PageKeys,
            6 => Self::ShiftSpace,
            7 => Self::Space,
            8 => Self::ShiftWheel,
            9 => Self::AltArrowsHorizontal,
            10 => Self::AltArrowsVertical,
            11 => Self::CtrlArrowsHorizontal,
            12 => Self::CtrlArrowsVertical,
            13 => Self::Custom { forward, backward },
            14 => Self::ScrollIsZoom,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub title: String,
    pub app_name: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

pub struct DesktopSnapshot {
    pub mx: i32,
    pub my: i32,
    pub img: RgbaImage,
}

#[derive(Clone, Debug)]
pub struct WebSelection {
    pub doc_title: String,
    pub tag: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub dpr: f32,
    pub inner_w: f32,
    pub inner_h: f32,
    pub sb_vx: Option<f32>,
    pub sb_vy: Option<f32>,
    pub sb_hx: Option<f32>,
    pub sb_hy: Option<f32>,
}

pub struct ResolvedWebSelection {
    pub rect: Rect,
    pub win_title: Option<String>,
    pub sb_vert: (i32, i32),
    pub sb_horiz: (i32, i32),
}

#[derive(Default)]
pub struct WebBridgeState {
    pub pick_requested: bool,
    pub pick_requested_at: Option<Instant>,
    pub pick_cancelled: bool,
    pub selected: Option<WebSelection>,
    pub selected_tab_id: Option<String>,
    pub scroll_step_css: Option<f32>,
    pub scroll_dir: Option<ScrollDirection>,
    pub scroll_reply: Option<(bool, bool)>,
    pub active_capture: bool,
    pub zoom_mode: bool,
}

#[inline]
fn save_slice_if_enabled(prefix: Option<&str>, idx: usize, img: &DynamicImage) {
    if let Some(p) = prefix {
        let _ = img.save(format!("{}_slice_{}.png", p, idx));
    }
}

#[cfg(target_os = "windows")]
fn activate_hwnd_with_cmd(
    hwnd: windows::Win32::Foundation::HWND,
    show_cmd: windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD,
) -> bool {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId,
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
        SetForegroundWindow, SetWindowPos, ShowWindow,
    };
    unsafe {
        if hwnd.0.is_null() { return false; }
        let _ = ShowWindow(hwnd, show_cmd);
        let fg = GetForegroundWindow();
        if fg != hwnd {
            let fg_thread = GetWindowThreadProcessId(fg, None);
            let cur_thread = GetCurrentThreadId();
            let _ = AttachThreadInput(cur_thread, fg_thread, true);
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
            let _ = AttachThreadInput(cur_thread, fg_thread, false);
        } else {
            let _ = SetForegroundWindow(hwnd);
        }
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        true
    }
}

#[cfg(target_os = "windows")]
fn activate_hwnd(hwnd: windows::Win32::Foundation::HWND, maximize: bool) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_RESTORE, SW_SHOW};
    let cmd = if maximize {
        SW_MAXIMIZE
    } else if unsafe { IsIconic(hwnd.0 as isize) != 0 } {
        SW_RESTORE
    } else {
        SW_SHOW
    };
    activate_hwnd_with_cmd(hwnd, cmd)
}

#[cfg(target_os = "windows")]
#[link(name = "user32")]
extern "system" {
    fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
    fn IsIconic(hwnd: isize) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
    fn ShowWindowAsync(hwnd: isize, n_cmd_show: i32) -> i32;
    fn EnumWindows(
        lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
        l_param: isize,
    ) -> i32;
    fn EnumChildWindows(
        hwnd_parent: isize,
        lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
        l_param: isize,
    ) -> i32;
    fn GetScrollBarInfo(hwnd: isize, id_object: i32, psbi: *mut SCROLLBARINFO) -> i32;
    fn GetWindowRect(hwnd: isize, rect: *mut RECT) -> i32;
    fn GetClientRect(hwnd: isize, rect: *mut RECT) -> i32;
    fn ClientToScreen(hwnd: isize, point: *mut POINT) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn GetAncestor(hwnd: isize, ga_flags: u32) -> isize;
    fn GetParent(hwnd: isize) -> isize;
    fn GetWindowLongW(hwnd: isize, n_index: i32) -> i32;
    fn GetClassNameW(hwnd: isize, lp_class_name: *mut u16, n_max_count: i32) -> i32;
    fn GetWindowTextW(hwnd: isize, lp_string: *mut u16, n_max_count: i32) -> i32;
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut core::ffi::c_void,
        f_win_ini: u32,
    ) -> i32;
    fn mouse_event(dw_flags: u32, dx: i32, dy: i32, dw_data: i32, dw_extra_info: usize);
    fn PostMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
    fn BlockInput(f_block_it: i32) -> i32;
    fn ShowCursor(b_show: i32) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
    fn ClipCursor(lp_rect: *const RECT) -> i32;
    fn SetWindowsHookExW(
        id_hook: i32,
        lpfn: Option<unsafe extern "system" fn(i32, usize, isize) -> isize>,
        hmod: isize,
        dw_thread_id: u32,
    ) -> isize;
    fn UnhookWindowsHookEx(hhk: isize) -> i32;
    fn CallNextHookEx(hhk: isize, n_code: i32, w_param: usize, l_param: isize) -> isize;
    fn GetMessageW(lp_msg: *mut MSG, hwnd: isize, w_msg_filter_min: u32, w_msg_filter_max: u32) -> i32;
    fn PeekMessageW(
        lp_msg: *mut MSG,
        hwnd: isize,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
        w_remove_msg: u32,
    ) -> i32;
    fn PostThreadMessageW(id_thread: u32, msg: u32, w_param: usize, l_param: isize) -> i32;
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct RECT { left: i32, top: i32, right: i32, bottom: i32 }

#[cfg(target_os = "windows")]
#[repr(C)]
struct POINT { x: i32, y: i32 }

#[cfg(target_os = "windows")]
#[repr(C)]
struct SCROLLBARINFO {
    cb_size: u32,
    rc_scroll_bar: RECT,
    dxy_line_button: i32,
    xy_thumb_top: i32,
    xy_thumb_bottom: i32,
    reserved: i32,
    rgstate: [u32; 6],
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct MSG {
    hwnd: isize,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt: POINT,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct MSLLHOOKSTRUCT {
    pt: POINT,
    mouse_data: u32,
    flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[cfg(target_os = "windows")]
pub fn get_work_area_rect() -> Option<Rect> {
    const SPI_GETWORKAREA: u32 = 0x0030;
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut core::ffi::c_void, 0)
    };
    if ok != 0 {
        Some(Rect {
            x: r.left,
            y: r.top,
            w: (r.right - r.left).max(320) as u32,
            h: (r.bottom - r.top).max(240) as u32,
        })
    } else {
        None
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_work_area_rect() -> Option<Rect> { None }

#[cfg(target_os = "windows")]
fn dismiss_tooltips_for_rect(rect: Rect) {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;

    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    let target_root = unsafe {
        let child = WindowFromPoint(WPOINT { x: cx, y: cy });
        if child.0.is_null() { 0 } else { GetAncestor(child.0 as isize, GA_ROOT) }
    };

    struct TtCtx {
        target_root: isize,
        hid_any: bool,
    }
    unsafe extern "system" fn enum_tt_proc(hwnd: isize, l_param: isize) -> i32 {
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_TOPMOST: u32 = 0x0000_0008;
        const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
        const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
        const TTM_POP: u32 = 0x041C;
        const SW_HIDE: i32 = 0;

        let ctx = &mut *(l_param as *mut TtCtx);
        if hwnd == 0 || hwnd == ctx.target_root || IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut buf = [0u16; 96];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let cls = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
            if cls == "tooltips_class32" {
                let _ = PostMessageW(hwnd, TTM_POP, 0, 0);
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
                ctx.hid_any = true;
                return 1;
            }
            if cls == "tasklistthumbnailwnd"
                || cls == "tasklistoverlaywnd"
                || cls.contains("tooltip")
            {
                let _ = ShowWindowAsync(hwnd, SW_HIDE);
                ctx.hid_any = true;
                return 1;
            }
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & (WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW))
            == (WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
        {
            let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(hwnd, &mut wr) != 0 {
                let w = wr.right - wr.left;
                let h = wr.bottom - wr.top;
                if w > 0 && h > 0 && w <= 650 && h <= 220 {
                    let _ = ShowWindowAsync(hwnd, SW_HIDE);
                    ctx.hid_any = true;
                }
            }
        }
        1
    }

    let mut ctx = TtCtx { target_root, hid_any: false };
    unsafe { let _ = EnumWindows(enum_tt_proc, &mut ctx as *mut TtCtx as isize); }
    if ctx.hid_any {
        sleep(Duration::from_millis(20));
    }
}

#[cfg(not(target_os = "windows"))]
fn dismiss_tooltips_for_rect(_rect: Rect) {}

fn capture_without_tooltips<F>(rect: Rect, capture_fn: &F) -> Result<DynamicImage>
where
    F: Fn() -> Result<DynamicImage>,
{
    dismiss_tooltips_for_rect(rect);
    capture_fn()
}

#[cfg(target_os = "windows")]
static MOUSE_LOCK_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "windows")]
unsafe extern "system" fn low_level_mouse_proc(n_code: i32, w_param: usize, l_param: isize) -> isize {
    const WM_MOUSEMOVE: usize = 0x0200;
    const WM_LBUTTONDOWN: usize = 0x0201;
    const WM_LBUTTONUP: usize = 0x0202;
    const WM_RBUTTONDOWN: usize = 0x0204;
    const WM_RBUTTONUP: usize = 0x0205;
    const WM_MBUTTONDOWN: usize = 0x0207;
    const WM_MBUTTONUP: usize = 0x0208;
    const WM_MOUSEWHEEL: usize = 0x020A;
    const WM_XBUTTONDOWN: usize = 0x020B;
    const WM_XBUTTONUP: usize = 0x020C;
    const WM_MOUSEHWHEEL: usize = 0x020E;
    const LLMHF_INJECTED: u32 = 0x0000_0001;

    if n_code >= 0 && MOUSE_LOCK_ACTIVE.load(Ordering::Relaxed) {
        if is_global_esc_pressed() {
            MOUSE_LOCK_ACTIVE.store(false, Ordering::SeqCst);
        } else if l_param != 0 {
            let info = &*(l_param as *const MSLLHOOKSTRUCT);
            if (info.flags & LLMHF_INJECTED) == 0
                && matches!(
                    w_param,
                    WM_MOUSEMOVE
                        | WM_LBUTTONDOWN
                        | WM_LBUTTONUP
                        | WM_RBUTTONDOWN
                        | WM_RBUTTONUP
                        | WM_MBUTTONDOWN
                        | WM_MBUTTONUP
                        | WM_MOUSEWHEEL
                        | WM_XBUTTONDOWN
                        | WM_XBUTTONUP
                        | WM_MOUSEHWHEEL
                )
            {
                return 1;
            }
        }
    }
    CallNextHookEx(0, n_code, w_param, l_param)
}

#[cfg(target_os = "windows")]
fn clip_cursor_at(x: i32, y: i32) {
    let r = RECT { left: x, top: y, right: x + 1, bottom: y + 1 };
    unsafe { let _ = ClipCursor(&r); }
}

#[cfg(target_os = "windows")]
pub fn lock_mouse_at(x: i32, y: i32) {
    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    unsafe {
        let _ = ClipCursor(std::ptr::null());
        SetCursorPos(x, y);
        mouse_event(MOUSEEVENTF_MOVE, 0, 0, 0, 0);
        ShowCursor(0);
        BlockInput(1);
    }
    clip_cursor_at(x, y);
}

#[cfg(not(target_os = "windows"))]
pub fn lock_mouse_at(_x: i32, _y: i32) {}

#[cfg(target_os = "windows")]
pub fn move_cursor_to(x: i32, y: i32) {
    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    if MOUSE_LOCK_ACTIVE.load(Ordering::Relaxed) {
        unsafe { let _ = ClipCursor(std::ptr::null()); }
    }
    unsafe {
        SetCursorPos(x, y);
        mouse_event(MOUSEEVENTF_MOVE, 0, 0, 0, 0);
    }
    if MOUSE_LOCK_ACTIVE.load(Ordering::Relaxed) {
        clip_cursor_at(x, y);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn move_cursor_to(_x: i32, _y: i32) {}

#[cfg(target_os = "windows")]
pub fn unlock_mouse() {
    MOUSE_LOCK_ACTIVE.store(false, Ordering::SeqCst);
    unsafe {
        let _ = ClipCursor(std::ptr::null());
        BlockInput(0);
        ShowCursor(1);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn unlock_mouse() {}

#[cfg(target_os = "windows")]
fn current_cursor_pos() -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 { Some((pt.x, pt.y)) } else { None }
    }
}

#[cfg(not(target_os = "windows"))]
fn current_cursor_pos() -> Option<(i32, i32)> { None }

#[cfg(target_os = "windows")]
fn set_long_hover_timeout() -> Option<u32> {
    const SPI_GETMOUSEHOVERTIME: u32 = 0x0062;
    const SPI_SETMOUSEHOVERTIME: u32 = 0x0063;
    let mut cur_hover: u32 = 0;
    unsafe {
        if SystemParametersInfoW(
            SPI_GETMOUSEHOVERTIME,
            0,
            &mut cur_hover as *mut u32 as *mut core::ffi::c_void,
            0,
        ) != 0
            && SystemParametersInfoW(SPI_SETMOUSEHOVERTIME, 60000, std::ptr::null_mut(), 0) != 0
        {
            Some(cur_hover)
        } else {
            None
        }
    }
}

#[cfg(target_os = "windows")]
pub struct MouseLockGuard {
    hook_tid: Option<u32>,
    hook_thread: Option<std::thread::JoinHandle<()>>,
    locked: bool,
    saved_pos: Option<(i32, i32)>,
    saved_hover_ms: Option<u32>,
}

#[cfg(not(target_os = "windows"))]
pub struct MouseLockGuard;

#[cfg(target_os = "windows")]
impl MouseLockGuard {
    fn spawn_mouse_hook() -> (Option<u32>, Option<std::thread::JoinHandle<()>>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            const WH_MOUSE_LL: i32 = 14;
            const PM_NOREMOVE: u32 = 0x0000;
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                let _ = PeekMessageW(&mut msg, 0, 0, 0, PM_NOREMOVE);
                let hmod = GetModuleHandleW(std::ptr::null());
                let hhook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0);
                let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                let _ = tx.send(tid);
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {}
                if hhook != 0 { let _ = UnhookWindowsHookEx(hhook); }
            }
        });
        (rx.recv().ok(), Some(handle))
    }

    pub fn at(x: i32, y: i32) -> Self {
        MOUSE_LOCK_ACTIVE.store(true, Ordering::SeqCst);
        let saved_hover_ms = set_long_hover_timeout();
        let saved_pos = current_cursor_pos();
        lock_mouse_at(x, y);
        let (hook_tid, hook_thread) = Self::spawn_mouse_hook();
        Self { hook_tid, hook_thread, locked: true, saved_pos, saved_hover_ms }
    }

    pub fn hook_only() -> Self {
        MOUSE_LOCK_ACTIVE.store(true, Ordering::SeqCst);
        let saved_hover_ms = set_long_hover_timeout();
        let (hook_tid, hook_thread) = Self::spawn_mouse_hook();
        Self { hook_tid, hook_thread, locked: false, saved_pos: None, saved_hover_ms }
    }
}

#[cfg(not(target_os = "windows"))]
impl MouseLockGuard {
    pub fn at(_x: i32, _y: i32) -> Self { Self }
    pub fn hook_only() -> Self { Self }
}

#[cfg(target_os = "windows")]
impl Drop for MouseLockGuard {
    fn drop(&mut self) {
        const SPI_SETMOUSEHOVERTIME: u32 = 0x0063;
        MOUSE_LOCK_ACTIVE.store(false, Ordering::SeqCst);
        if let Some(tid) = self.hook_tid.take() {
            unsafe { let _ = PostThreadMessageW(tid, 0x0012, 0, 0); }
        }
        if let Some(handle) = self.hook_thread.take() {
            let _ = handle.join();
        }
        if self.locked {
            unlock_mouse();
            if let Some((sx, sy)) = self.saved_pos.take() {
                unsafe { let _ = SetCursorPos(sx, sy); }
            }
        } else {
            unsafe { let _ = ClipCursor(std::ptr::null()); }
        }
        if let Some(ms) = self.saved_hover_ms.take() {
            unsafe { let _ = SystemParametersInfoW(SPI_SETMOUSEHOVERTIME, ms, std::ptr::null_mut(), 0); }
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl Drop for MouseLockGuard {
    fn drop(&mut self) {}
}

#[cfg(target_os = "windows")]
pub fn clear_global_esc() {
    unsafe { let _ = GetAsyncKeyState(0x1B); }
}

#[cfg(not(target_os = "windows"))]
pub fn clear_global_esc() {}

#[cfg(target_os = "windows")]
pub fn is_global_esc_pressed() -> bool {
    unsafe {
        let state = GetAsyncKeyState(0x1B) as u16;
        (state & 0x8000) != 0 || (state & 0x0001) != 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_global_esc_pressed() -> bool { false }

#[cfg(target_os = "windows")]
pub fn is_global_hotkey_down(ctrl: bool, alt: bool, shift: bool, vk: i32) -> bool {
    if vk == 0 { return false; }
    unsafe {
        let key_down = (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        if !key_down { return false; }
        let ctrl_down = (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0;
        let alt_down = (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0;
        let shift_down = (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0;
        ctrl_down == ctrl && alt_down == alt && shift_down == shift
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_global_hotkey_down(_ctrl: bool, _alt: bool, _shift: bool, _vk: i32) -> bool { false }

#[cfg(target_os = "windows")]
fn wait_modifiers_released(cancel: &AtomicBool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(450) {
        let ctrl = unsafe { (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0 };
        let alt = unsafe { (GetAsyncKeyState(0x12) as u16 & 0x8000) != 0 };
        let shift = unsafe { (GetAsyncKeyState(0x10) as u16 & 0x8000) != 0 };
        if !ctrl && !alt && !shift { break; }
        if sleep_cancellable(20, cancel) { return true; }
    }
    false
}

#[cfg(not(target_os = "windows"))]
fn wait_modifiers_released(_cancel: &AtomicBool) -> bool { false }

pub fn sleep_cancellable(ms: u64, cancel: &AtomicBool) -> bool {
    let mut elapsed = 0u64;
    while elapsed < ms {
        if cancel.load(Ordering::Relaxed) { return true; }
        if is_global_esc_pressed() {
            cancel.store(true, Ordering::SeqCst);
            return true;
        }
        let step = (ms - elapsed).min(25);
        sleep(Duration::from_millis(step));
        elapsed += step;
    }
    if is_global_esc_pressed() {
        cancel.store(true, Ordering::SeqCst);
        return true;
    }
    cancel.load(Ordering::Relaxed)
}

pub fn get_screen_resolution_at(rect: Rect) -> (u32, u32) {
    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    if let Ok(mon) = xcap::Monitor::from_point(cx, cy).or_else(|_| {
        xcap::Monitor::all()?.into_iter().next().ok_or_else(|| anyhow::anyhow!("No monitor"))
    }) {
        return (mon.width().unwrap_or(0), mon.height().unwrap_or(0));
    }
    (0, 0)
}

#[cfg(target_os = "windows")]
pub fn get_window_info_for_rect(rect: Rect) -> Option<WindowInfo> {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    unsafe {
        let child = WindowFromPoint(WPOINT { x: cx, y: cy });
        if child.0.is_null() { return None; }
        let root = GetAncestor(child.0 as isize, GA_ROOT);
        let target = if root != 0 { root } else { child.0 as isize };
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(target, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 { return None; }
        let root_title = String::from_utf16_lossy(&buf[..len as usize]);
        let all = list_windows();
        if let Some(found) = all.into_iter().find(|w| w.title == root_title) {
            return Some(found);
        }
        Some(WindowInfo {
            title: root_title,
            app_name: String::new(),
            x: rect.x,
            y: rect.y,
            w: rect.w,
            h: rect.h,
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_window_info_for_rect(_rect: Rect) -> Option<WindowInfo> { None }

#[cfg(target_os = "windows")]
fn root_window_rect_at(x: i32, y: i32) -> Option<Rect> {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    unsafe {
        let child = WindowFromPoint(WPOINT { x, y });
        if child.0.is_null() { return None; }
        let root = GetAncestor(child.0 as isize, GA_ROOT);
        let target = if root != 0 { root } else { child.0 as isize };
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(target, &mut r) == 0 { return None; }
        Some(Rect {
            x: r.left,
            y: r.top,
            w: (r.right - r.left).max(1) as u32,
            h: (r.bottom - r.top).max(1) as u32,
        })
    }
}

#[cfg(not(target_os = "windows"))]
fn root_window_rect_at(_x: i32, _y: i32) -> Option<Rect> { None }

#[cfg(target_os = "windows")]
fn root_class_at(x: i32, y: i32) -> String {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    unsafe {
        let child = WindowFromPoint(WPOINT { x, y });
        if child.0.is_null() { return String::new(); }
        let root = GetAncestor(child.0 as isize, GA_ROOT);
        let target = if root != 0 { root } else { child.0 as isize };
        let mut buf = [0u16; 64];
        let len = GetClassNameW(target, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..len as usize]) }
    }
}

#[cfg(not(target_os = "windows"))]
fn root_class_at(_x: i32, _y: i32) -> String { String::new() }

#[cfg(target_os = "windows")]
fn direct_class_at(x: i32, y: i32) -> String {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    unsafe {
        let child = WindowFromPoint(WPOINT { x, y });
        if child.0.is_null() { return String::new(); }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(child.0 as isize, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 { String::new() } else { String::from_utf16_lossy(&buf[..len as usize]) }
    }
}

#[cfg(not(target_os = "windows"))]
fn direct_class_at(_x: i32, _y: i32) -> String { String::new() }

fn is_point_on_desktop(x: i32, y: i32) -> bool {
    let cls = root_class_at(x, y);
    cls == "Progman" || cls == "WorkerW"
}

fn is_point_on_taskbar(x: i32, y: i32) -> bool {
    let cls = root_class_at(x, y);
    cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd"
}

#[inline]
fn point_in_rect(x: i32, y: i32, r: Rect) -> bool {
    x >= r.x && x < r.x + r.w as i32 && y >= r.y && y < r.y + r.h as i32
}

fn best_outside_on_bounds(
    avoid: Rect,
    must_avoid: Rect,
    bx: i32,
    by: i32,
    bw: i32,
    bh: i32,
    min_gap: i32,
) -> Option<(i32, i32)> {
    let rx1 = avoid.x;
    let ry1 = avoid.y;
    let rx2 = avoid.x + avoid.w as i32;
    let ry2 = avoid.y + avoid.h as i32;

    let mid_x = ((rx1 + rx2) / 2).clamp(bx, bx + bw - 1);
    let mid_y = ((ry1 + ry2) / 2).clamp(by, by + bh - 1);

    let gap_r = (bx + bw) - rx2;
    let gap_l = rx1 - bx;
    let gap_t = ry1 - by;
    let gap_b = (by + bh) - ry2;

    let mut candidates: [(i32, (i32, i32)); 4] = [
        (gap_r, ((rx2 + (gap_r / 2).clamp(2, 24)).min(bx + bw - 1), mid_y)),
        (gap_l, ((rx1 - (gap_l / 2).clamp(2, 24)).max(bx), mid_y)),
        (gap_t, (mid_x, (ry1 - (gap_t / 2).clamp(2, 24)).max(by))),
        (gap_b, (mid_x, (ry2 + (gap_b / 2).clamp(2, 24)).min(by + bh - 1))),
    ];
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (gap, (px, py)) in candidates {
        if gap >= min_gap
            && !point_in_rect(px, py, must_avoid)
            && !point_in_rect(px, py, avoid)
            && !is_point_on_taskbar(px, py)
        {
            return Some((px, py));
        }
    }
    None
}

fn outside_park_pos(rect: Rect) -> (i32, i32) {
    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    let win_rect = root_window_rect_at(cx, cy);

    if let Ok(mon) = xcap::Monitor::from_point(cx, cy) {
        let mx = mon.x().unwrap_or(0);
        let my = mon.y().unwrap_or(0);
        let mw = mon.width().unwrap_or(1920) as i32;
        let mh = mon.height().unwrap_or(1080) as i32;

        // Ogranicz obszar roboczy, żeby nie parkować na pasku zadań (unikamy tooltipów i miniatur)
        let (wx, wy, ww, wh) = if let Some(wa) = get_work_area_rect() {
            if wa.x >= mx && wa.y >= my && wa.x < mx + mw && wa.y < my + mh {
                (wa.x, wa.y, wa.w as i32, wa.h as i32)
            } else {
                (mx, my, mw, mh)
            }
        } else {
            (mx, my, mw, mh)
        };

        if let Some(wr) = win_rect {
            if let Some((px, py)) = best_outside_on_bounds(wr, rect, wx, wy, ww, wh, 12) {
                if is_point_on_desktop(px, py) {
                    return (px, py);
                }
            }
            if let Some(pos) = best_outside_on_bounds(wr, rect, wx, wy, ww, wh, 12) {
                return pos;
            }
        }

        if let Ok(all_mons) = xcap::Monitor::all() {
            for m in all_mons {
                let omx = m.x().unwrap_or(0);
                let omy = m.y().unwrap_or(0);
                let omw = m.width().unwrap_or(0) as i32;
                let omh = m.height().unwrap_or(0) as i32;
                if omw <= 0 || omh <= 0 { continue; }
                let px = omx + (omw * 3) / 4;
                let py = omy + omh / 2;
                let in_win = win_rect.map(|wr| point_in_rect(px, py, wr)).unwrap_or(false);
                if !point_in_rect(px, py, rect) && !in_win && !is_point_on_taskbar(px, py) {
                    return (px, py);
                }
            }
        }

        if let Some(pos) = best_outside_on_bounds(rect, rect, wx, wy, ww, wh, 28) {
            return pos;
        }
        if let Some(pos) = best_outside_on_bounds(rect, rect, wx, wy, ww, wh, 4) {
            return pos;
        }

        // Ostateczność (1 monitor, okno zmaksymalizowane na cały obszar roboczy):
        // szukaj pustego tła paska zadań (klasa bezpośrednia == Shell_TrayWnd), bez przycisków/ikon
        if wh < mh {
            let tb_y = wy + wh + ((my + mh - (wy + wh)) / 2).max(2);
            for frac in [65, 72, 58, 78, 50, 82] {
                let tb_x = mx + (mw * frac) / 100;
                if !point_in_rect(tb_x, tb_y, rect) && direct_class_at(tb_x, tb_y) == "Shell_TrayWnd" {
                    return (tb_x, tb_y);
                }
            }
        }

        return (mx + mw / 2, (my + mh - 2).max(my));
    }
    ((rect.x - 24).max(0), rect.y)
}

fn lock_mouse_preserving_pos_outside(rect: Rect) -> MouseLockGuard {
    if let Some((cx, cy)) = current_cursor_pos() {
        if !point_in_rect(cx, cy, rect) && !is_point_on_taskbar(cx, cy) {
            return MouseLockGuard::hook_only();
        }
    }
    let (px, py) = outside_park_pos(rect);
    MouseLockGuard::at(px, py)
}

pub fn detect_static_footer_extent(a: &DynamicImage, b: &DynamicImage, dir: ScrollDirection) -> u32 {
    let ga = a.to_luma8();
    let gb = b.to_luma8();
    let w = ga.width().min(gb.width());
    let h = ga.height().min(gb.height());

    match dir {
        ScrollDirection::Vertical => {
            let max_check = (h * 38 / 100).min(h.saturating_sub(60));
            if max_check < 10 || w < 40 { return 0; }
            let x0 = (w * 6) / 100;
            let x1 = ((w * 94) / 100).max(x0 + 1);
            let mut static_h = 0u32;
            let mut mismatch_streak = 0u32;
            for offset in 1..=max_check {
                let y = h - offset;
                let mut diff_sum = 0u64;
                let mut n = 0u32;
                let mut x = x0;
                while x < x1 {
                    diff_sum += ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    n += 1;
                    x += 4;
                }
                let avg = if n == 0 { 999.0 } else { diff_sum as f32 / n as f32 };
                if avg < 3.5 {
                    static_h = offset;
                    mismatch_streak = 0;
                } else {
                    mismatch_streak += 1;
                    if mismatch_streak >= 8 { break; }
                }
            }
            if static_h >= 10 { (static_h + 8).min(max_check) } else { 0 }
        }
        ScrollDirection::Horizontal => {
            let max_check = (w * 35 / 100).min(w.saturating_sub(60));
            if max_check < 10 || h < 40 { return 0; }
            let y0 = (h * 6) / 100;
            let y1 = ((h * 94) / 100).max(y0 + 1);
            let mut static_w = 0u32;
            let mut mismatch_streak = 0u32;
            for offset in 1..=max_check {
                let x = w - offset;
                let mut diff_sum = 0u64;
                let mut n = 0u32;
                let mut y = y0;
                while y < y1 {
                    diff_sum += ga.get_pixel(x, y)[0].abs_diff(gb.get_pixel(x, y)[0]) as u64;
                    n += 1;
                    y += 4;
                }
                let avg = if n == 0 { 999.0 } else { diff_sum as f32 / n as f32 };
                if avg < 3.5 {
                    static_w = offset;
                    mismatch_streak = 0;
                } else {
                    mismatch_streak += 1;
                    if mismatch_streak >= 8 { break; }
                }
            }
            if static_w >= 10 { (static_w + 6).min(max_check) } else { 0 }
        }
    }
}

#[cfg(target_os = "windows")]
fn is_same_root_window(ax: i32, ay: i32, bx: i32, by: i32) -> bool {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    unsafe {
        let ha = WindowFromPoint(WPOINT { x: ax, y: ay });
        let hb = WindowFromPoint(WPOINT { x: bx, y: by });
        if ha.0.is_null() || hb.0.is_null() { return false; }
        let ra = GetAncestor(ha.0 as isize, GA_ROOT);
        let rb = GetAncestor(hb.0 as isize, GA_ROOT);
        ra != 0 && ra == rb
    }
}

#[cfg(not(target_os = "windows"))]
fn is_same_root_window(_ax: i32, _ay: i32, _bx: i32, _by: i32) -> bool { false }

#[cfg(target_os = "windows")]
fn hwnd_chain_at_max(x: i32, y: i32, max_depth: usize) -> Vec<isize> {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    let mut out = Vec::new();
    unsafe {
        let child = WindowFromPoint(WPOINT { x, y });
        if child.0.is_null() { return out; }
        let root = GetAncestor(child.0 as isize, GA_ROOT);
        let mut cur = child.0 as isize;
        for _ in 0..max_depth {
            if cur == 0 { break; }
            if !out.contains(&cur) { out.push(cur); }
            if cur == root { break; }
            cur = GetParent(cur);
        }
        if root != 0 && !out.contains(&root) { out.push(root); }
    }
    out
}

#[cfg(not(target_os = "windows"))]
fn hwnd_chain_at_max(_x: i32, _y: i32, _max_depth: usize) -> Vec<isize> { Vec::new() }

fn hwnd_chain_at(x: i32, y: i32) -> Vec<isize> {
    hwnd_chain_at_max(x, y, 4)
}

#[cfg(target_os = "windows")]
fn win32_scroll_candidates(rect: Rect, x: i32, y: i32, dir: ScrollDirection) -> Vec<(isize, isize)> {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    const GWL_STYLE: i32 = -16;
    const WS_VSCROLL: u32 = 0x0020_0000;
    const WS_HSCROLL: u32 = 0x0010_0000;
    let style_flag = match dir {
        ScrollDirection::Vertical => WS_VSCROLL,
        ScrollDirection::Horizontal => WS_HSCROLL,
    };
    let mut out: Vec<(isize, isize)> = Vec::new();
    let mut push_unique = |h: isize, ctl: isize| {
        if h != 0 && !out.iter().any(|&(eh, ec)| eh == h && ec == ctl) {
            out.push((h, ctl));
        }
    };
    unsafe {
        let probe_pts = match dir {
            ScrollDirection::Vertical => [
                (rect.x + rect.w as i32 - 16, y),
                (rect.x + rect.w as i32 - 8, y),
                (rect.x + rect.w as i32 - 4, y),
                (rect.x + rect.w as i32 + 4, y),
                (rect.x + rect.w as i32 + 12, y),
                (rect.x + rect.w as i32 + 20, y),
            ],
            ScrollDirection::Horizontal => [
                (x, rect.y + rect.h as i32 - 16),
                (x, rect.y + rect.h as i32 - 8),
                (x, rect.y + rect.h as i32 - 4),
                (x, rect.y + rect.h as i32 + 4),
                (x, rect.y + rect.h as i32 + 12),
                (x, rect.y + rect.h as i32 + 20),
            ],
        };
        for (px, py) in probe_pts {
            let h = WindowFromPoint(WPOINT { x: px, y: py });
            if !h.0.is_null() {
                let mut buf = [0u16; 64];
                let len = GetClassNameW(h.0 as isize, buf.as_mut_ptr(), buf.len() as i32);
                if len > 0 && String::from_utf16_lossy(&buf[..len as usize]).eq_ignore_ascii_case("ScrollBar") {
                    push_unique(GetParent(h.0 as isize), h.0 as isize);
                }
            }
        }
        let child = WindowFromPoint(WPOINT { x, y });
        if !child.0.is_null() {
            let root_hwnd = GetAncestor(child.0 as isize, GA_ROOT);
            let mut chain = Vec::new();
            let mut cur = child.0 as isize;
            for _ in 0..8 {
                if cur == 0 { break; }
                chain.push(cur);
                if (GetWindowLongW(cur, GWL_STYLE) as u32 & style_flag) != 0 {
                    push_unique(cur, 0);
                }
                if cur == root_hwnd { break; }
                cur = GetParent(cur);
            }
            for &h in chain.iter().take(4) { push_unique(h, 0); }
        }
    }
    out.truncate(8);
    out
}

#[cfg(not(target_os = "windows"))]
fn win32_scroll_candidates(_rect: Rect, _x: i32, _y: i32, _dir: ScrollDirection) -> Vec<(isize, isize)> { Vec::new() }

#[cfg(target_os = "windows")]
fn post_scrollbar_cmd(hwnd: isize, sb_ctl: isize, dir: ScrollDirection, cmd: usize, count: usize, cancel: &AtomicBool) -> bool {
    if hwnd == 0 { return false; }
    let msg = match dir {
        ScrollDirection::Vertical => 0x0115,
        ScrollDirection::Horizontal => 0x0114,
    };
    for _ in 0..count {
        if sleep_cancellable(15, cancel) { return false; }
        unsafe { let _ = PostMessageW(hwnd, msg, cmd, sb_ctl); }
    }
    let _ = sleep_cancellable(140, cancel);
    true
}

#[cfg(not(target_os = "windows"))]
fn post_scrollbar_cmd(_hwnd: isize, _sb_ctl: isize, _dir: ScrollDirection, _cmd: usize, _count: usize, _cancel: &AtomicBool) -> bool { false }

#[cfg(target_os = "windows")]
fn post_scroll_hwnd(
    hwnd: isize,
    x: i32,
    y: i32,
    dir: ScrollDirection,
    mod_key: Option<enigo::Key>,
    force_vwheel: bool,
    sign: i32,
    notches: usize,
    cancel: &AtomicBool,
) -> bool {
    use enigo::{Direction, Keyboard};
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_MOUSEHWHEEL: u32 = 0x020E;
    const WHEEL_DELTA: i32 = 120;
    if hwnd == 0 { return false; }

    let mut enigo_opt = if mod_key.is_some() { Enigo::new(&Settings::default()).ok() } else { None };
    if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
        let _ = enigo.key(k, Direction::Press);
        let _ = sleep_cancellable(25, cancel);
    }
    let key_flags = match mod_key {
        Some(enigo::Key::Shift) => 0x0004,
        Some(enigo::Key::Control) => 0x0008,
        _ => 0,
    };
    let (msg, delta) = if force_vwheel || dir == ScrollDirection::Vertical {
        (WM_MOUSEWHEEL, -WHEEL_DELTA * sign)
    } else {
        (WM_MOUSEHWHEEL, WHEEL_DELTA * sign)
    };
    let w_param = (((delta as i16 as u16) as usize) << 16) | key_flags;
    let l_param = ((((y as i16 as u16) as u32) << 16) | ((x as i16 as u16) as u32)) as i32 as isize;

    for _ in 0..notches {
        if sleep_cancellable(20, cancel) {
            if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
                let _ = enigo.key(k, Direction::Release);
            }
            return false;
        }
        unsafe { let _ = PostMessageW(hwnd, msg, w_param, l_param); }
    }
    if mod_key.is_some() {
        let _ = sleep_cancellable(45, cancel);
        if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
            let _ = enigo.key(k, Direction::Release);
        }
    }
    let _ = sleep_cancellable(140, cancel);
    true
}

#[cfg(not(target_os = "windows"))]
fn post_scroll_hwnd(_hwnd: isize, _x: i32, _y: i32, _dir: ScrollDirection, _mod_key: Option<enigo::Key>, _force_vwheel: bool, _sign: i32, _notches: usize, _cancel: &AtomicBool) -> bool { false }

#[cfg(target_os = "windows")]
fn wheel_with_mod_raw(
    dir: ScrollDirection,
    mod_key: Option<enigo::Key>,
    reverse: bool,
    force_vwheel: bool,
    notches: usize,
    cancel: &AtomicBool,
) {
    use enigo::{Direction, Keyboard};
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const MOUSEEVENTF_HWHEEL: u32 = 0x01000;
    const WHEEL_DELTA: i32 = 120;

    let mut enigo_opt = if mod_key.is_some() { Enigo::new(&Settings::default()).ok() } else { None };
    if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
        let _ = enigo.key(k, Direction::Press);
        let _ = sleep_cancellable(25, cancel);
    }
    let (flags, delta) = if force_vwheel || dir == ScrollDirection::Vertical {
        (MOUSEEVENTF_WHEEL, if reverse { WHEEL_DELTA } else { -WHEEL_DELTA })
    } else {
        (MOUSEEVENTF_HWHEEL, if reverse { -WHEEL_DELTA } else { WHEEL_DELTA })
    };
    for _ in 0..notches {
        if sleep_cancellable(25, cancel) {
            if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
                let _ = enigo.key(k, Direction::Release);
            }
            return;
        }
        unsafe { mouse_event(flags, 0, 0, delta, 0); }
    }
    if let (Some(k), Some(ref mut enigo)) = (mod_key, &mut enigo_opt) {
        let _ = sleep_cancellable(45, cancel);
        let _ = enigo.key(k, Direction::Release);
    }
}

#[cfg(not(target_os = "windows"))]
fn wheel_with_mod_raw(_dir: ScrollDirection, _mod_key: Option<enigo::Key>, _reverse: bool, _force_vwheel: bool, _notches: usize, _cancel: &AtomicBool) {}

fn wheel_and_park(
    wheel_x: i32,
    wheel_y: i32,
    park_x: i32,
    park_y: i32,
    dir: ScrollDirection,
    mod_key: Option<enigo::Key>,
    reverse: bool,
    force_vwheel: bool,
    notches: usize,
    cancel: &AtomicBool,
) {
    move_cursor_to(wheel_x, wheel_y);
    if sleep_cancellable(15, cancel) {
        move_cursor_to(park_x, park_y);
        return;
    }
    wheel_with_mod_raw(dir, mod_key, reverse, force_vwheel, notches, cancel);
    let _ = sleep_cancellable(20, cancel);
    move_cursor_to(park_x, park_y);
    let _ = sleep_cancellable(140, cancel);
}

pub fn vk_to_enigo_key(vk: i32) -> Option<enigo::Key> {
    use enigo::Key;
    Some(match vk {
        0x08 => Key::Backspace, 0x09 => Key::Tab, 0x0D => Key::Return,
        0x10 => Key::Shift, 0x11 => Key::Control, 0x12 => Key::Alt,
        0x1B => Key::Escape, 0x20 => Key::Space, 0x21 => Key::PageUp,
        0x22 => Key::PageDown, 0x23 => Key::End, 0x24 => Key::Home,
        0x25 => Key::LeftArrow, 0x26 => Key::UpArrow, 0x27 => Key::RightArrow,
        0x28 => Key::DownArrow, 0x2E => Key::Delete,
        0x70 => Key::F1, 0x71 => Key::F2, 0x72 => Key::F3, 0x73 => Key::F4,
        0x74 => Key::F5, 0x75 => Key::F6, 0x76 => Key::F7, 0x77 => Key::F8,
        0x78 => Key::F9, 0x79 => Key::F10, 0x7A => Key::F11, 0x7B => Key::F12,
        _ => Key::Other(vk as u32),
    })
}

fn press_enigo_key_with_mods(key: enigo::Key, ctrl: bool, alt: bool, shift: bool, cancel: &AtomicBool) -> Result<()> {
    use enigo::{Direction, Keyboard};
    let mut mods = Vec::new();
    if ctrl && !matches!(key, enigo::Key::Control) { mods.push(enigo::Key::Control); }
    if alt && !matches!(key, enigo::Key::Alt) { mods.push(enigo::Key::Alt); }
    if shift && !matches!(key, enigo::Key::Shift) { mods.push(enigo::Key::Shift); }
    let mut enigo = Enigo::new(&Settings::default())?;
    for m in &mods { enigo.key(*m, Direction::Press)?; }
    if sleep_cancellable(10, cancel) {
        for m in mods.iter().rev() { let _ = enigo.key(*m, Direction::Release); }
        return Ok(());
    }
    let _ = enigo.key(key, Direction::Click);
    for m in mods.iter().rev() { let _ = enigo.key(*m, Direction::Release); }
    Ok(())
}

fn press_custom_key(combo: &CustomKey, cancel: &AtomicBool) -> Result<()> {
    if combo.is_empty() { return Ok(()); }
    let Some(key) = vk_to_enigo_key(combo.vk) else { return Ok(()); };
    press_enigo_key_with_mods(key, combo.ctrl, combo.alt, combo.shift, cancel)
}

fn drag_scroll_step_with(
    rect: Rect,
    tx: i32,
    ty: i32,
    dir: ScrollDirection,
    forward: bool,
    park_x: i32,
    park_y: i32,
    button: enigo::Button,
    hold_space: bool,
    cancel: &AtomicBool,
) -> Result<()> {
    use enigo::{Coordinate, Direction, Key, Keyboard, Mouse};
    let extent = match dir { ScrollDirection::Vertical => rect.h as i32, ScrollDirection::Horizontal => rect.w as i32 };
    let drag_px = ((extent as f32 * 0.32).max(80.0) as i32).min(extent.max(1));
    let (ex, ey) = match (dir, forward) {
        (ScrollDirection::Vertical, true) => (tx, ty - drag_px),
        (ScrollDirection::Vertical, false) => (tx, ty + drag_px),
        (ScrollDirection::Horizontal, true) => (tx - drag_px, ty),
        (ScrollDirection::Horizontal, false) => (tx + drag_px, ty),
    };
    let mut enigo = Enigo::new(&Settings::default())?;
    let _ = enigo.move_mouse(tx, ty, Coordinate::Abs);
    if sleep_cancellable(30, cancel) { return Ok(()); }
    if hold_space {
        let _ = enigo.key(Key::Space, Direction::Press);
        if sleep_cancellable(20, cancel) {
            let _ = enigo.key(Key::Space, Direction::Release);
            return Ok(());
        }
    }
    enigo.button(button, Direction::Press)?;
    for i in 1..=12 {
        if sleep_cancellable(12, cancel) {
            let _ = enigo.button(button, Direction::Release);
            if hold_space { let _ = enigo.key(Key::Space, Direction::Release); }
            return Ok(());
        }
        let _ = enigo.move_mouse(tx + (ex - tx) * i / 12, ty + (ey - ty) * i / 12, Coordinate::Abs);
    }
    if sleep_cancellable(40, cancel) {
        let _ = enigo.button(button, Direction::Release);
        if hold_space { let _ = enigo.key(Key::Space, Direction::Release); }
        return Ok(());
    }
    enigo.button(button, Direction::Release)?;
    if hold_space { let _ = enigo.key(Key::Space, Direction::Release); }
    let _ = enigo.move_mouse(park_x, park_y, Coordinate::Abs);
    let _ = sleep_cancellable(60, cancel);
    Ok(())
}

fn drag_scroll_step(rect: Rect, tx: i32, ty: i32, dir: ScrollDirection, forward: bool, park_x: i32, park_y: i32, cancel: &AtomicBool) -> Result<()> {
    drag_scroll_step_with(rect, tx, ty, dir, forward, park_x, park_y, enigo::Button::Left, false, cancel)
}

fn forced_single_action(
    mode: &ScrollMode,
    rect: Rect,
    tx: i32,
    ty: i32,
    park_x: i32,
    park_y: i32,
    dir: ScrollDirection,
    forward: bool,
    cancel: &AtomicBool,
) -> Result<()> {
    use enigo::Key;
    match mode {
        ScrollMode::Auto | ScrollMode::ScrollIsZoom => Ok(()),
        ScrollMode::Wheel => { wheel_and_park(tx, ty, park_x, park_y, dir, None, !forward, false, 1, cancel); Ok(()) }
        ScrollMode::ShiftWheel => { wheel_and_park(tx, ty, park_x, park_y, dir, Some(Key::Shift), !forward, true, 1, cancel); Ok(()) }
        ScrollMode::Drag => drag_scroll_step(rect, tx, ty, dir, forward, park_x, park_y, cancel),
        ScrollMode::ArrowsHorizontal => press_enigo_key_with_mods(if forward { Key::RightArrow } else { Key::LeftArrow }, false, false, false, cancel),
        ScrollMode::ArrowsVertical => press_enigo_key_with_mods(if forward { Key::DownArrow } else { Key::UpArrow }, false, false, false, cancel),
        ScrollMode::PageKeys => press_enigo_key_with_mods(if forward { Key::PageDown } else { Key::PageUp }, false, false, false, cancel),
        ScrollMode::ShiftSpace => press_enigo_key_with_mods(Key::Space, false, false, forward, cancel),
        ScrollMode::Space => press_enigo_key_with_mods(Key::Space, false, false, !forward, cancel),
        ScrollMode::AltArrowsHorizontal => press_enigo_key_with_mods(if forward { Key::RightArrow } else { Key::LeftArrow }, false, true, false, cancel),
        ScrollMode::AltArrowsVertical => press_enigo_key_with_mods(if forward { Key::DownArrow } else { Key::UpArrow }, false, true, false, cancel),
        ScrollMode::CtrlArrowsHorizontal => press_enigo_key_with_mods(if forward { Key::RightArrow } else { Key::LeftArrow }, true, false, false, cancel),
        ScrollMode::CtrlArrowsVertical => press_enigo_key_with_mods(if forward { Key::DownArrow } else { Key::UpArrow }, true, false, false, cancel),
        ScrollMode::Custom { forward: fwd, backward: bwd } => press_custom_key(if forward { fwd } else { bwd }, cancel),
    }
}

fn capture_with_forced_scroll<F>(
    rect: Rect,
    target_x: i32,
    target_y: i32,
    rect_extent: u32,
    max_slices: usize,
    delay_ms: u64,
    slice_prefix: Option<&str>,
    dir: ScrollDirection,
    mode: &ScrollMode,
    cancel: &AtomicBool,
    capture_fn: F,
    skip_footer_crop: bool,
) -> Result<Vec<DynamicImage>>
where
    F: Fn() -> Result<DynamicImage>,
{
    let (park_x, park_y) = outside_park_pos(rect);
    let _guard = if matches!(mode, ScrollMode::Drag) { MouseLockGuard::hook_only() } else { lock_mouse_preserving_pos_outside(rect) };
    if sleep_cancellable(100, cancel) { return Ok(Vec::new()); }

    let cap = || capture_without_tooltips(rect, &capture_fn);

    let mut slices = Vec::new();
    let first = cap()?;
    save_slice_if_enabled(slice_prefix, 0, &first);
    slices.push(first);
    if max_slices == 0 || cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
        return Ok(slices);
    }

    forced_single_action(mode, rect, target_x, target_y, park_x, park_y, dir, true, cancel)?;
    if sleep_cancellable(delay_ms, cancel) { return Ok(slices); }
    let probe_img = cap()?;
    if crate::stitch::stitch_two_is_same(&slices[0], &probe_img, dir) { return Ok(slices); }
    let Some(probe_shift) = crate::stitch::measure_shift(&slices[0], &probe_img, dir) else { return Ok(slices); };
    if probe_shift < 6 { return Ok(slices); }
    save_slice_if_enabled(slice_prefix, 1, &probe_img);
    slices.push(probe_img);

    let target_px = (rect_extent as f32 * 0.32).max(80.0);
    let mut step_repeats: usize = match mode {
        ScrollMode::Drag | ScrollMode::PageKeys | ScrollMode::ShiftSpace | ScrollMode::Space => 1,
        ScrollMode::Wheel | ScrollMode::ShiftWheel => (target_px / (probe_shift as f32).max(10.0)).round().clamp(1.0, 8.0) as usize,
        _ => (target_px / (probe_shift as f32).max(4.0)).round().clamp(1.0, 32.0) as usize,
    };

    let do_step = |repeats: usize, forward: bool| -> Result<()> {
        for r in 0..repeats {
            forced_single_action(mode, rect, target_x, target_y, park_x, park_y, dir, forward, cancel)?;
            if r + 1 < repeats && sleep_cancellable(20, cancel) { break; }
        }
        Ok(())
    };

    let mut tail: Option<DynamicImage> = None;
    let mut tail_streak = 0u32;
    let mut failed = 0;
    for _ in 1..max_slices {
        if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
            cancel.store(true, Ordering::SeqCst);
            break;
        }
        do_step(step_repeats, true)?;
        if sleep_cancellable(delay_ms, cancel) { break; }
        let mut next = cap()?;
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same(last, &next, dir) {
                do_step(step_repeats, true)?;
                if sleep_cancellable(delay_ms, cancel) { break; }
                next = cap()?;
            }
        }
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same(last, &next, dir) {
                failed += 1;
                if failed >= 2 { break; } else { continue; }
            }
            let shift_opt = crate::stitch::measure_shift(last, &next, dir);
            if matches!(shift_opt, Some(sh) if sh < 24) {
                tail = Some(next);
                tail_streak += 1;
                if tail_streak >= 2 {
                    let ogon = tail.take().unwrap();
                    save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
                    slices.push(ogon);
                    break;
                }
                continue;
            }
            tail = None;
            tail_streak = 0;
            let too_far = match shift_opt { Some(s) => s > (rect_extent * 60 / 100), None => true };
            if too_far && step_repeats > 1 {
                do_step(step_repeats, false)?;
                step_repeats = (step_repeats / 2).max(1);
                if !sleep_cancellable(delay_ms, cancel) {
                    do_step(step_repeats, true)?;
                    if !sleep_cancellable(delay_ms, cancel) { next = cap()?; }
                }
            }
        }
        failed = 0;
        save_slice_if_enabled(slice_prefix, slices.len(), &next);
        slices.push(next);
    }

    if let Some(ogon) = tail {
        save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
        slices.push(ogon);
    }
    if slices.len() >= 2 && !skip_footer_crop {
        let footer_crop = detect_static_footer_extent(&slices[0], &slices[1], dir);
        if footer_crop > 0 {
            for s in &mut slices {
                match dir {
                    ScrollDirection::Vertical => if s.height() > footer_crop + 40 { *s = s.crop_imm(0, 0, s.width(), s.height() - footer_crop); },
                    ScrollDirection::Horizontal => if s.width() > footer_crop + 40 { *s = s.crop_imm(0, 0, s.width() - footer_crop, s.height()); },
                }
            }
        }
    }
    Ok(slices)
}

enum ZoomProbeOutcome {
    Moved(DynamicImage, u32),
    ChangedNoShift,
    NoChange,
}

fn eval_zoom_probe(base: &DynamicImage, cand: DynamicImage, dir: ScrollDirection) -> ZoomProbeOutcome {
    if crate::stitch::stitch_two_is_same_zoom(base, &cand, dir) {
        return ZoomProbeOutcome::NoChange;
    }
    if let Some(shift) = crate::stitch::measure_shift_zoom_probe(base, &cand, dir) {
        if shift >= 6 { return ZoomProbeOutcome::Moved(cand, shift); }
    }
    ZoomProbeOutcome::ChangedNoShift
}

fn probe_zoom_1_or_3<F, S>(
    base: &DynamicImage,
    dir: ScrollDirection,
    delay_ms: u64,
    cancel: &AtomicBool,
    capture_fn: &F,
    send: S,
) -> Result<Option<(usize, DynamicImage, u32)>>
where
    F: Fn() -> Result<DynamicImage>,
    S: Fn(i32, usize),
{
    send(1, 1);
    if sleep_cancellable(delay_ms, cancel) { return Ok(None); }
    match eval_zoom_probe(base, capture_fn()?, dir) {
        ZoomProbeOutcome::Moved(img, shift) => return Ok(Some((1, img, shift))),
        ZoomProbeOutcome::ChangedNoShift => {
            send(-1, 1);
            let _ = sleep_cancellable(delay_ms, cancel);
            return Ok(None);
        }
        ZoomProbeOutcome::NoChange => {}
    }
    send(1, 2);
    if sleep_cancellable(delay_ms, cancel) { return Ok(None); }
    if let ZoomProbeOutcome::Moved(img, shift) = eval_zoom_probe(base, capture_fn()?, dir) {
        return Ok(Some((3, img, shift)));
    }
    send(-1, 3);
    let _ = sleep_cancellable(delay_ms, cancel);
    Ok(None)
}

fn is_plausible_scrollbar(sb: Rect, dir: ScrollDirection) -> bool {
    match dir {
        ScrollDirection::Vertical => sb.w >= 4 && sb.w <= 64 && sb.h >= 36 && sb.h > sb.w,
        ScrollDirection::Horizontal => sb.h >= 4 && sb.h <= 64 && sb.w >= 36 && sb.w > sb.h,
    }
}

fn scrollbar_matches_rect(sb: Rect, rect: Rect, win_rect: Option<Rect>, dir: ScrollDirection) -> bool {
    if !is_plausible_scrollbar(sb, dir) {
        return false;
    }
    let rx2 = rect.x + rect.w as i32;
    let ry2 = rect.y + rect.h as i32;
    let touches_win_right = win_rect.map(|w| rx2 >= (w.x + w.w as i32) - 28).unwrap_or(false);
    let touches_win_bot = win_rect.map(|w| ry2 >= (w.y + w.h as i32) - 28).unwrap_or(false);

    match dir {
        ScrollDirection::Vertical => {
            let perp_overlap = sb.y + sb.h as i32 > rect.y && sb.y < ry2;
            let min_left = if touches_win_right { rx2 - 28 } else { rx2 - 4 };
            perp_overlap && sb.x >= min_left
        }
        ScrollDirection::Horizontal => {
            let perp_overlap = sb.x + sb.w as i32 > rect.x && sb.x < rx2;
            let min_top = if touches_win_bot { ry2 - 28 } else { ry2 - 4 };
            perp_overlap && sb.y >= min_top
        }
    }
}

fn push_sb_unique(out: &mut Vec<Rect>, sb: Rect, rect: Rect, win_rect: Option<Rect>, dir: ScrollDirection) {
    if !scrollbar_matches_rect(sb, rect, win_rect, dir) {
        return;
    }
    let cx = sb.x + (sb.w / 2) as i32;
    let cy = sb.y + (sb.h / 2) as i32;
    if !out.iter().any(|r| {
        let rcx = r.x + (r.w / 2) as i32;
        let rcy = r.y + (r.h / 2) as i32;
        (cx - rcx).abs() <= 4 && (cy - rcy).abs() <= 4
    }) {
        out.push(sb);
    }
}

#[cfg(target_os = "windows")]
struct ComInitGuard {
    should_uninit: bool,
}

#[cfg(target_os = "windows")]
impl ComInitGuard {
    fn new() -> Self {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self { should_uninit: hr.is_ok() }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { windows::Win32::System::Com::CoUninitialize(); }
        }
    }
}

#[cfg(target_os = "windows")]
fn uia_find_scrollbars_and_patterns(
    rect: Rect,
    win_rect: Option<Rect>,
    dir: ScrollDirection,
) -> (
    Vec<Rect>,
    Vec<windows::Win32::UI::Accessibility::IUIAutomationScrollPattern>,
) {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationScrollPattern,
        OrientationType_Horizontal, OrientationType_Vertical, UIA_ScrollBarControlTypeId,
        UIA_ScrollPatternId,
    };

    let mut sbs = Vec::new();
    let mut patterns: Vec<IUIAutomationScrollPattern> = Vec::new();

    let Ok(uia) = (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }) else {
        return (sbs, patterns);
    };
    let Ok(walker) = (unsafe { uia.ControlViewWalker() }) else {
        return (sbs, patterns);
    };

    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    let rx2 = rect.x + rect.w as i32;
    let ry2 = rect.y + rect.h as i32;

    let check_sb_el = |el: &IUIAutomationElement, out: &mut Vec<Rect>| {
        if unsafe { el.CurrentControlType() } != Ok(UIA_ScrollBarControlTypeId) {
            return;
        }
        let Ok(br) = (unsafe { el.CurrentBoundingRectangle() }) else {
            return;
        };
        if br.right <= br.left || br.bottom <= br.top {
            return;
        }
        let bw = (br.right - br.left) as u32;
        let bh = (br.bottom - br.top) as u32;
        let dir_ok = match (dir, unsafe { el.CurrentOrientation() }) {
            (ScrollDirection::Vertical, Ok(o)) if o == OrientationType_Vertical => true,
            (ScrollDirection::Horizontal, Ok(o)) if o == OrientationType_Horizontal => true,
            (_, Ok(o)) if o == OrientationType_Vertical || o == OrientationType_Horizontal => false,
            _ => match dir {
                ScrollDirection::Vertical => bh > bw,
                ScrollDirection::Horizontal => bw > bh,
            },
        };
        if dir_ok {
            push_sb_unique(out, Rect { x: br.left, y: br.top, w: bw, h: bh }, rect, win_rect, dir);
        }
    };

    let mut probe_pts = vec![
        (cx, cy),
        (rect.x + (rect.w / 4) as i32, rect.y + (rect.h / 4) as i32),
        (rect.x + (rect.w * 3 / 4) as i32, rect.y + (rect.h * 3 / 4) as i32),
    ];
    match dir {
        ScrollDirection::Vertical => {
            for dx in [2, 8, 16, 26] {
                probe_pts.push((rx2 + dx, cy));
            }
            if let Some(wr) = win_rect {
                let wrx2 = wr.x + wr.w as i32;
                for off in [8, 14, 22, 32] {
                    if wrx2 - off >= rx2 - 24 {
                        probe_pts.push((wrx2 - off, cy));
                    }
                }
            }
        }
        ScrollDirection::Horizontal => {
            for dy in [2, 8, 16, 26] {
                probe_pts.push((cx, ry2 + dy));
            }
            if let Some(wr) = win_rect {
                let wry2 = wr.y + wr.h as i32;
                for off in [8, 14, 22, 32] {
                    if wry2 - off >= ry2 - 24 {
                        probe_pts.push((cx, wry2 - off));
                    }
                }
            }
        }
    }

    let mut containers: Vec<IUIAutomationElement> = Vec::new();
    for &(px, py) in &probe_pts {
        let Ok(start_el) = (unsafe { uia.ElementFromPoint(WPOINT { x: px, y: py }) }) else {
            continue;
        };
        let mut cur_opt = Some(start_el);
        for _ in 0..20 {
            let Some(cur) = cur_opt.take() else { break; };
            check_sb_el(&cur, &mut sbs);

            let already_c = containers.iter().any(|c| {
                windows::core::Interface::as_raw(c) == windows::core::Interface::as_raw(&cur)
            });
            if !already_c && containers.len() < 40 {
                containers.push(cur.clone());
            }

            if let Ok(sp) = unsafe { cur.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) } {
                let scrollable = match dir {
                    ScrollDirection::Vertical => unsafe { sp.CurrentVerticallyScrollable() }
                        .map(|b| b.as_bool())
                        .unwrap_or(false),
                    ScrollDirection::Horizontal => unsafe { sp.CurrentHorizontallyScrollable() }
                        .map(|b| b.as_bool())
                        .unwrap_or(false),
                };
                if scrollable {
                    let already = patterns.iter().any(|existing| {
                        windows::core::Interface::as_raw(existing) == windows::core::Interface::as_raw(&sp)
                    });
                    if !already {
                        patterns.push(sp);
                    }
                }
            }
            cur_opt = unsafe { walker.GetParentElement(&cur) }.ok();
        }
    }

    for cont in &containers {
        let mut ch_opt = unsafe { walker.GetFirstChildElement(cont) }.ok();
        for _ in 0..48 {
            let Some(ch) = ch_opt.take() else { break; };
            check_sb_el(&ch, &mut sbs);
            let mut gch_opt = unsafe { walker.GetFirstChildElement(&ch) }.ok();
            for _ in 0..16 {
                let Some(gch) = gch_opt.take() else { break; };
                check_sb_el(&gch, &mut sbs);
                gch_opt = unsafe { walker.GetNextSiblingElement(&gch) }.ok();
            }
            ch_opt = unsafe { walker.GetNextSiblingElement(&ch) }.ok();
        }
    }

    (sbs, patterns)
}

#[cfg(target_os = "windows")]
fn win32_find_scrollbars(
    rect: Rect,
    win_rect: Option<Rect>,
    target_x: i32,
    target_y: i32,
    dir: ScrollDirection,
) -> Vec<Rect> {
    use windows::Win32::Foundation::POINT as WPOINT;
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    const OBJID_VSCROLL: i32 = -5;
    const OBJID_HSCROLL: i32 = -6;
    const STATE_SYSTEM_INVISIBLE: u32 = 0x0000_8000;
    const STATE_SYSTEM_UNAVAILABLE: u32 = 0x0000_0001;

    let mut out = Vec::new();
    let obj_id = match dir {
        ScrollDirection::Vertical => OBJID_VSCROLL,
        ScrollDirection::Horizontal => OBJID_HSCROLL,
    };

    for hwnd in hwnd_chain_at_max(target_x, target_y, 12) {
        let mut sbi = SCROLLBARINFO {
            cb_size: std::mem::size_of::<SCROLLBARINFO>() as u32,
            rc_scroll_bar: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            dxy_line_button: 0,
            xy_thumb_top: 0,
            xy_thumb_bottom: 0,
            reserved: 0,
            rgstate: [0; 6],
        };
        if unsafe { GetScrollBarInfo(hwnd, obj_id, &mut sbi) } != 0
            && (sbi.rgstate[0] & (STATE_SYSTEM_INVISIBLE | STATE_SYSTEM_UNAVAILABLE)) == 0
        {
            let r = sbi.rc_scroll_bar;
            if r.right > r.left && r.bottom > r.top {
                push_sb_unique(
                    &mut out,
                    Rect { x: r.left, y: r.top, w: (r.right - r.left) as u32, h: (r.bottom - r.top) as u32 },
                    rect,
                    win_rect,
                    dir,
                );
            }
        }
    }

    let root_hwnd = unsafe {
        let child = WindowFromPoint(WPOINT { x: target_x, y: target_y });
        if child.0.is_null() { 0 } else { GetAncestor(child.0 as isize, GA_ROOT) }
    };
    if root_hwnd != 0 {
        struct EnumSbCtx {
            rect: Rect,
            win_rect: Option<Rect>,
            dir: ScrollDirection,
            out: Vec<Rect>,
        }
        unsafe extern "system" fn enum_sb_proc(hwnd: isize, l_param: isize) -> i32 {
            let ctx = &mut *(l_param as *mut EnumSbCtx);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let mut buf = [0u16; 64];
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len <= 0 || !String::from_utf16_lossy(&buf[..len as usize]).eq_ignore_ascii_case("ScrollBar") {
                return 1;
            }
            let mut wr = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if GetWindowRect(hwnd, &mut wr) == 0 || wr.right <= wr.left || wr.bottom <= wr.top {
                return 1;
            }
            push_sb_unique(
                &mut ctx.out,
                Rect {
                    x: wr.left,
                    y: wr.top,
                    w: (wr.right - wr.left) as u32,
                    h: (wr.bottom - wr.top) as u32,
                },
                ctx.rect,
                ctx.win_rect,
                ctx.dir,
            );
            1
        }
        let mut ctx = EnumSbCtx { rect, win_rect, dir, out: Vec::new() };
        let _ = unsafe { EnumChildWindows(root_hwnd, enum_sb_proc, &mut ctx as *mut EnumSbCtx as isize) };
        for r in ctx.out {
            push_sb_unique(&mut out, r, rect, win_rect, dir);
        }
    }

    out
}

#[cfg(not(target_os = "windows"))]
fn win32_find_scrollbars(_rect: Rect, _win_rect: Option<Rect>, _target_x: i32, _target_y: i32, _dir: ScrollDirection) -> Vec<Rect> { Vec::new() }

fn scan_scrollbar_bands_in_luma(g: &GrayImage, allow_edge_only: bool) -> Vec<(u32, u32)> {
    let w = g.width();
    let h = g.height();
    let mut bands = Vec::new();
    if w < 60 || h < 6 {
        return bands;
    }
    let x0 = (w * 8) / 100;
    let x1 = ((w * 92) / 100).max(x0 + 24).min(w);

    let mut row_flat = vec![false; h as usize];
    let mut row_mean = vec![0i32; h as usize];
    let mut row_range = vec![0u8; h as usize];

    for ry in 0..h {
        let mut flat = 0u32;
        let mut tot = 0u32;
        let mut sum = 0u32;
        let mut prev_v = g.get_pixel(x0, ry)[0];
        let mut min_v = prev_v;
        let mut max_v = prev_v;
        let mut x = x0 + 2;
        while x < x1 {
            let v = g.get_pixel(x, ry)[0];
            min_v = min_v.min(v);
            max_v = max_v.max(v);
            sum += v as u32;
            if v.abs_diff(prev_v) <= 3 {
                flat += 1;
            }
            tot += 1;
            prev_v = v;
            x += 2;
        }
        if tot >= 12 && (flat * 100 / tot) >= 86 {
            row_flat[ry as usize] = true;
            row_mean[ry as usize] = (sum / tot) as i32;
            row_range[ry as usize] = max_v.saturating_sub(min_v);
        }
    }

    let mut cur_start: Option<u32> = None;
    for ry in 0..=h {
        let is_f = ry < h && row_flat[ry as usize];
        let same_tone = if let Some(st) = cur_start {
            is_f && (row_mean[ry as usize] - row_mean[st as usize]).abs() <= 14
        } else {
            false
        };

        if is_f && (cur_start.is_none() || same_tone) {
            if cur_start.is_none() {
                cur_start = Some(ry);
            }
        } else {
            if let Some(st) = cur_start.take() {
                let len = ry - st;
                if (6..=28).contains(&len) {
                    let has_thumb = (st..ry).any(|y| row_range[y as usize] >= 6);
                    let mid = ((st + ry) / 2) as usize;
                    let left_edge = st.checked_sub(2).map(|y| (row_mean[mid] - row_mean[y as usize]).abs() >= 6).unwrap_or(false);
                    let right_edge = (ry + 1 < h).then(|| (row_mean[mid] - row_mean[(ry + 1) as usize]).abs() >= 6).unwrap_or(false);
                    if has_thumb || (allow_edge_only && left_edge && right_edge) {
                        bands.push((st, ry));
                    }
                }
            }
            if is_f {
                cur_start = Some(ry);
            }
        }
    }
    bands
}

fn visual_find_scrollbars(
    rect: Rect,
    win_rect: Option<Rect>,
    target_x: i32,
    target_y: i32,
    dir: ScrollDirection,
) -> Vec<Rect> {
    let mut out = Vec::new();
    let rx2 = rect.x + rect.w as i32;
    let ry2 = rect.y + rect.h as i32;

    let strips: Vec<(Rect, bool)> = match dir {
        ScrollDirection::Vertical => {
            let touches_win_right = win_rect.map(|w| rx2 >= (w.x + w.w as i32) - 28).unwrap_or(false);
            let x_start = if touches_win_right { (rx2 - 28).max(rect.x) } else { rx2 };
            let x_end = win_rect.map(|w| w.x + w.w as i32).unwrap_or(rx2 + 400).max(x_start + 40);
            let w_span = (x_end - x_start).min(1920) as u32;
            let mut v = vec![(Rect { x: x_start, y: rect.y, w: w_span, h: rect.h }, true)];
            if let Some(wr) = win_rect {
                let wy0 = (wr.y + 40).min(rect.y);
                let wy1 = (wr.y + wr.h as i32 - 12).max(ry2);
                if wy1 > wy0 + 80 && (wy0 != rect.y || wy1 != ry2) {
                    v.push((Rect { x: x_start, y: wy0, w: w_span, h: (wy1 - wy0) as u32 }, false));
                }
            }
            v
        }
        ScrollDirection::Horizontal => {
            let touches_win_bot = win_rect.map(|w| ry2 >= (w.y + w.h as i32) - 28).unwrap_or(false);
            let y_start = if touches_win_bot { (ry2 - 28).max(rect.y) } else { ry2 };
            let y_end = win_rect.map(|w| w.y + w.h as i32).unwrap_or(ry2 + 400).max(y_start + 40);
            let h_span = (y_end - y_start).min(1080) as u32;
            let mut v = vec![(Rect { x: rect.x, y: y_start, w: rect.w, h: h_span }, true)];
            if let Some(wr) = win_rect {
                let wx0 = (wr.x + 12).min(rect.x);
                let wx1 = (wr.x + wr.w as i32 - 12).max(rx2);
                if wx1 > wx0 + 80 && (wx0 != rect.x || wx1 != rx2) {
                    v.push((Rect { x: wx0, y: y_start, w: (wx1 - wx0) as u32, h: h_span }, false));
                }
            }
            v
        }
    };

    for (strip, allow_edge_only) in strips {
        if strip.w < 6 || strip.h < 6 {
            continue;
        }
        let Ok(img) = capture_rect(strip) else { continue; };
        let luma = img.to_luma8();
        let norm = match dir {
            ScrollDirection::Horizontal => luma,
            ScrollDirection::Vertical => {
                let w = luma.width() as usize;
                let h = luma.height() as usize;
                let src = luma.as_raw();
                let mut dst = vec![0u8; w * h];
                for y in 0..h {
                    for x in 0..w {
                        dst[x * h + y] = src[y * w + x];
                    }
                }
                let Some(t) = GrayImage::from_raw(h as u32, w as u32, dst) else { continue; };
                t
            }
        };
        for (a, b) in scan_scrollbar_bands_in_luma(&norm, allow_edge_only) {
            let sb = match dir {
                ScrollDirection::Vertical => Rect {
                    x: strip.x + a as i32,
                    y: strip.y,
                    w: b - a,
                    h: strip.h,
                },
                ScrollDirection::Horizontal => Rect {
                    x: strip.x,
                    y: strip.y + a as i32,
                    w: strip.w,
                    h: b - a,
                },
            };
            let mx = sb.x + (sb.w / 2) as i32;
            let my = sb.y + (sb.h / 2) as i32;
            if is_same_root_window(target_x, target_y, mx, my) {
                push_sb_unique(&mut out, sb, rect, win_rect, dir);
            }
        }
    }
    out
}

struct ZoomScrollbarScan {
    sbs: Vec<Rect>,
    #[cfg(target_os = "windows")]
    uia_patterns: Vec<windows::Win32::UI::Accessibility::IUIAutomationScrollPattern>,
}

fn find_scrollbars_for_zoom(
    rect: Rect,
    target_x: i32,
    target_y: i32,
    dir: ScrollDirection,
) -> ZoomScrollbarScan {
    let win_rect = root_window_rect_at(target_x, target_y);

    #[cfg(target_os = "windows")]
    let (mut sbs, uia_patterns) = uia_find_scrollbars_and_patterns(rect, win_rect, dir);
    #[cfg(not(target_os = "windows"))]
    let mut sbs: Vec<Rect> = Vec::new();

    for r in win32_find_scrollbars(rect, win_rect, target_x, target_y, dir) {
        push_sb_unique(&mut sbs, r, rect, win_rect, dir);
    }
    for r in visual_find_scrollbars(rect, win_rect, target_x, target_y, dir) {
        push_sb_unique(&mut sbs, r, rect, win_rect, dir);
    }

    let rx2 = rect.x + rect.w as i32;
    let ry2 = rect.y + rect.h as i32;
    sbs.sort_by_key(|sb| match dir {
        ScrollDirection::Vertical => {
            let outside_rank = if sb.x >= rx2 { 0i32 } else { 1i32 };
            (outside_rank, (sb.x - rx2).abs())
        }
        ScrollDirection::Horizontal => {
            let outside_rank = if sb.y >= ry2 { 0i32 } else { 1i32 };
            (outside_rank, (sb.y - ry2).abs())
        }
    });

    ZoomScrollbarScan {
        sbs,
        #[cfg(target_os = "windows")]
        uia_patterns,
    }
}

fn scrollbar_edge_points(sb: Rect, rect: Rect, dir: ScrollDirection) -> Vec<(i32, i32)> {
    let mut pts = Vec::new();
    match dir {
        ScrollDirection::Vertical => {
            let mid_y = if sb.h > 48 {
                (rect.y + (rect.h / 2) as i32).clamp(sb.y + 20, sb.y + sb.h as i32 - 21)
            } else {
                sb.y + (sb.h / 2) as i32
            };
            let x_max = sb.x + sb.w as i32 - 1;
            for dx in [1, 3, (sb.w / 2) as i32] {
                let px = (sb.x + dx).min(x_max).max(sb.x);
                if !pts.contains(&(px, mid_y)) {
                    pts.push((px, mid_y));
                }
            }
        }
        ScrollDirection::Horizontal => {
            let mid_x = if sb.w > 48 {
                (rect.x + (rect.w / 2) as i32).clamp(sb.x + 20, sb.x + sb.w as i32 - 21)
            } else {
                sb.x + (sb.w / 2) as i32
            };
            let y_max = sb.y + sb.h as i32 - 1;
            for off in [2, 4, (sb.h / 2) as i32] {
                let py = (sb.y + sb.h as i32 - off).max(sb.y).min(y_max);
                if !pts.contains(&(mid_x, py)) {
                    pts.push((mid_x, py));
                }
            }
        }
    }
    pts
}

#[cfg(target_os = "windows")]
fn uia_scroll_step(
    sp: &windows::Win32::UI::Accessibility::IUIAutomationScrollPattern,
    dir: ScrollDirection,
    large: bool,
    forward: bool,
    units: usize,
    cancel: &AtomicBool,
) -> bool {
    use windows::Win32::UI::Accessibility::{
        ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement,
    };
    let amt = match (large, forward) {
        (true, true) => ScrollAmount_LargeIncrement,
        (true, false) => ScrollAmount_LargeDecrement,
        (false, true) => ScrollAmount_SmallIncrement,
        (false, false) => ScrollAmount_SmallDecrement,
    };
    let (h_amt, v_amt) = match dir {
        ScrollDirection::Vertical => (ScrollAmount_NoAmount, amt),
        ScrollDirection::Horizontal => (amt, ScrollAmount_NoAmount),
    };
    let mut any_ok = false;
    for _ in 0..units {
        if sleep_cancellable(15, cancel) { return any_ok; }
        if unsafe { sp.Scroll(h_amt, v_amt) }.is_ok() {
            any_ok = true;
        } else {
            break;
        }
    }
    if any_ok {
        let _ = sleep_cancellable(120, cancel);
    }
    any_ok
}

pub fn capture_scroll_is_zoom<F>(
    rect: Rect,
    target_x: i32,
    target_y: i32,
    rect_extent: u32,
    max_slices: usize,
    delay_ms: u64,
    slice_prefix: Option<&str>,
    dir: ScrollDirection,
    cancel: &AtomicBool,
    capture_fn: F,
) -> Result<Vec<DynamicImage>>
where
    F: Fn() -> Result<DynamicImage>,
{
    use enigo::Key;

    #[derive(Clone, Copy, PartialEq)]
    enum ZoomKeyKind { PageKey, ArrowVertical, ArrowHorizontal }

    #[derive(Clone, Copy, PartialEq)]
    enum ZoomMethod {
        ScrollbarWheel(i32, i32, Option<Key>, bool),
        Win32ScrollLine(isize, isize),
        Win32ScrollPage(isize, isize),
        #[cfg(target_os = "windows")]
        UiaScrollSmall(usize),
        #[cfg(target_os = "windows")]
        UiaScrollLarge(usize),
        KeyStep(ZoomKeyKind),
    }

    const SB_LINEUP: usize = 0;
    const SB_LINEDOWN: usize = 1;
    const SB_PAGEUP: usize = 2;
    const SB_PAGEDOWN: usize = 3;

    #[cfg(target_os = "windows")]
    let _com_guard = ComInitGuard::new();

    if wait_modifiers_released(cancel) || sleep_cancellable(80, cancel) {
        return Ok(Vec::new());
    }

    let cap = || capture_without_tooltips(rect, &capture_fn);

    let mut slices = Vec::new();
    let first = cap()?;
    save_slice_if_enabled(slice_prefix, 0, &first);
    slices.push(first);
    if max_slices == 0 || cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
        return Ok(slices);
    }

    let scan = find_scrollbars_for_zoom(rect, target_x, target_y, dir);
    let sb_rects = scan.sbs;
    #[cfg(target_os = "windows")]
    let uia_patterns = scan.uia_patterns;

    let mut sb_pts: Vec<(i32, i32)> = Vec::new();
    for sb in sb_rects {
        for pt in scrollbar_edge_points(sb, rect, dir) {
            if !sb_pts.contains(&pt) {
                sb_pts.push(pt);
            }
        }
    }

    let _guard = if let Some(&(sx, sy)) = sb_pts.first() {
        MouseLockGuard::at(sx, sy)
    } else {
        lock_mouse_preserving_pos_outside(rect)
    };
    if sleep_cancellable(80, cancel) {
        return Ok(slices);
    }

    let mut chosen: Option<(ZoomMethod, usize, DynamicImage, u32)> = None;

    let wheel_variants: &[(Option<Key>, bool)] = match dir {
        ScrollDirection::Vertical => &[(None, true)],
        ScrollDirection::Horizontal => &[(None, true), (None, false), (Some(Key::Shift), true)],
    };

    'sb_loop: for &(sb_x, sb_y) in &sb_pts {
        if cancel.load(Ordering::Relaxed) { break; }
        move_cursor_to(sb_x, sb_y);
        if sleep_cancellable(40, cancel) { break; }

        for &(mod_k, force_vw) in wheel_variants {
            if cancel.load(Ordering::Relaxed) { break 'sb_loop; }
            if let Some((u, img, shift)) = probe_zoom_1_or_3(&slices[0], dir, delay_ms, cancel, &cap, |sign, n| {
                move_cursor_to(sb_x, sb_y);
                if !sleep_cancellable(15, cancel) {
                    wheel_with_mod_raw(dir, mod_k, sign < 0, force_vw, n, cancel);
                }
            })? {
                chosen = Some((ZoomMethod::ScrollbarWheel(sb_x, sb_y, mod_k, force_vw), u, img, shift));
                break 'sb_loop;
            }
        }
    }

    if chosen.is_none() && !cancel.load(Ordering::Relaxed) {
        for &(hwnd, ctl) in &win32_scroll_candidates(rect, target_x, target_y, dir) {
            if cancel.load(Ordering::Relaxed) { break; }
            let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEDOWN, 8, cancel);
            if sleep_cancellable(delay_ms, cancel) { break; }
            match eval_zoom_probe(&slices[0], cap()?, dir) {
                ZoomProbeOutcome::Moved(img, shift) => {
                    chosen = Some((ZoomMethod::Win32ScrollLine(hwnd, ctl), 8, img, shift));
                    break;
                }
                ZoomProbeOutcome::NoChange => {
                    let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_PAGEDOWN, 1, cancel);
                    if sleep_cancellable(delay_ms, cancel) { break; }
                    if let ZoomProbeOutcome::Moved(img, shift) = eval_zoom_probe(&slices[0], cap()?, dir) {
                        chosen = Some((ZoomMethod::Win32ScrollPage(hwnd, ctl), 1, img, shift));
                        break;
                    }
                    let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_PAGEUP, 1, cancel);
                    let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEUP, 8, cancel);
                    let _ = sleep_cancellable(delay_ms, cancel);
                }
                ZoomProbeOutcome::ChangedNoShift => {
                    let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEUP, 8, cancel);
                    let _ = sleep_cancellable(delay_ms, cancel);
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    if chosen.is_none() && !cancel.load(Ordering::Relaxed) {
        for (idx, sp) in uia_patterns.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) { break; }
            if uia_scroll_step(sp, dir, false, true, 4, cancel) {
                if sleep_cancellable(delay_ms, cancel) { break; }
                match eval_zoom_probe(&slices[0], cap()?, dir) {
                    ZoomProbeOutcome::Moved(img, shift) => {
                        chosen = Some((ZoomMethod::UiaScrollSmall(idx), 4, img, shift));
                        break;
                    }
                    ZoomProbeOutcome::NoChange => {
                        if uia_scroll_step(sp, dir, true, true, 1, cancel) {
                            if sleep_cancellable(delay_ms, cancel) { break; }
                            if let ZoomProbeOutcome::Moved(img, shift) = eval_zoom_probe(&slices[0], cap()?, dir) {
                                chosen = Some((ZoomMethod::UiaScrollLarge(idx), 1, img, shift));
                                break;
                            }
                            let _ = uia_scroll_step(sp, dir, true, false, 1, cancel);
                        }
                        let _ = uia_scroll_step(sp, dir, false, false, 4, cancel);
                        let _ = sleep_cancellable(delay_ms, cancel);
                    }
                    ZoomProbeOutcome::ChangedNoShift => {
                        let _ = uia_scroll_step(sp, dir, false, false, 4, cancel);
                        let _ = sleep_cancellable(delay_ms, cancel);
                    }
                }
            }
        }
    }

    if chosen.is_none() && !cancel.load(Ordering::Relaxed) {
        let key_modes: &[ZoomKeyKind] = match dir {
            ScrollDirection::Vertical => &[ZoomKeyKind::PageKey, ZoomKeyKind::ArrowVertical],
            ScrollDirection::Horizontal => &[ZoomKeyKind::ArrowHorizontal],
        };
        for &km in key_modes {
            if cancel.load(Ordering::Relaxed) { break; }
            let (fwd_k, bwd_k, cnt) = match km {
                ZoomKeyKind::PageKey => (Key::PageDown, Key::PageUp, 1usize),
                ZoomKeyKind::ArrowVertical => (Key::DownArrow, Key::UpArrow, 16usize),
                ZoomKeyKind::ArrowHorizontal => (Key::RightArrow, Key::LeftArrow, 16usize),
            };
            for _ in 0..cnt {
                let _ = press_enigo_key_with_mods(fwd_k, false, false, false, cancel);
                let _ = sleep_cancellable(15, cancel);
            }
            if sleep_cancellable(delay_ms, cancel) { break; }
            match eval_zoom_probe(&slices[0], cap()?, dir) {
                ZoomProbeOutcome::Moved(img, shift_px) => {
                    chosen = Some((ZoomMethod::KeyStep(km), cnt, img, shift_px));
                    break;
                }
                ZoomProbeOutcome::ChangedNoShift | ZoomProbeOutcome::NoChange => {
                    for _ in 0..cnt {
                        let _ = press_enigo_key_with_mods(bwd_k, false, false, false, cancel);
                        let _ = sleep_cancellable(15, cancel);
                    }
                    let _ = sleep_cancellable(delay_ms, cancel);
                }
            }
        }
    }

    let Some((method, probe_units, probe_img, probe_shift)) = chosen else {
        return Ok(slices);
    };

    save_slice_if_enabled(slice_prefix, 1, &probe_img);
    slices.push(probe_img);

    let target_px = (rect_extent as f32 * 0.30).max(80.0);
    let mut step_units = match method {
        ZoomMethod::Win32ScrollPage(_, _) | ZoomMethod::KeyStep(ZoomKeyKind::PageKey) => 1,
        #[cfg(target_os = "windows")]
        ZoomMethod::UiaScrollLarge(_) => 1,
        #[cfg(target_os = "windows")]
        ZoomMethod::UiaScrollSmall(_) => {
            (target_px / (probe_shift as f32 / probe_units.max(1) as f32).max(4.0))
                .round()
                .clamp(1.0, 16.0) as usize
        }
        ZoomMethod::Win32ScrollLine(_, _) | ZoomMethod::KeyStep(_) => {
            (target_px / (probe_shift as f32 / probe_units.max(1) as f32).max(4.0))
                .round()
                .clamp(1.0, 24.0) as usize
        }
        ZoomMethod::ScrollbarWheel(_, _, _, _) => {
            (target_px / (probe_shift as f32 / probe_units.max(1) as f32).max(10.0))
                .round()
                .clamp(1.0, 8.0) as usize
        }
    };

    let send_step = |units: usize, forward: bool| match method {
        ZoomMethod::ScrollbarWheel(sb_x, sb_y, mod_k, force_vw) => {
            move_cursor_to(sb_x, sb_y);
            if !sleep_cancellable(10, cancel) {
                wheel_with_mod_raw(dir, mod_k, !forward, force_vw, units, cancel);
            }
        }
        ZoomMethod::Win32ScrollLine(h, ctl) => {
            let _ = post_scrollbar_cmd(h, ctl, dir, if forward { SB_LINEDOWN } else { SB_LINEUP }, units, cancel);
        }
        ZoomMethod::Win32ScrollPage(h, ctl) => {
            let _ = post_scrollbar_cmd(h, ctl, dir, if forward { SB_PAGEDOWN } else { SB_PAGEUP }, units, cancel);
        }
        #[cfg(target_os = "windows")]
        ZoomMethod::UiaScrollSmall(idx) => {
            let _ = uia_scroll_step(&uia_patterns[idx], dir, false, forward, units, cancel);
        }
        #[cfg(target_os = "windows")]
        ZoomMethod::UiaScrollLarge(idx) => {
            let _ = uia_scroll_step(&uia_patterns[idx], dir, true, forward, units, cancel);
        }
        ZoomMethod::KeyStep(km) => {
            let k = match (km, forward) {
                (ZoomKeyKind::PageKey, true) => Key::PageDown,
                (ZoomKeyKind::PageKey, false) => Key::PageUp,
                (ZoomKeyKind::ArrowVertical, true) => Key::DownArrow,
                (ZoomKeyKind::ArrowVertical, false) => Key::UpArrow,
                (ZoomKeyKind::ArrowHorizontal, true) => Key::RightArrow,
                (ZoomKeyKind::ArrowHorizontal, false) => Key::LeftArrow,
            };
            for _ in 0..units {
                let _ = press_enigo_key_with_mods(k, false, false, false, cancel);
                let _ = sleep_cancellable(15, cancel);
            }
        }
    };

    let mut tail: Option<DynamicImage> = None;
    let mut tail_streak = 0u32;
    let mut failed = 0;

    for _ in 1..max_slices {
        if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
            cancel.store(true, Ordering::SeqCst);
            break;
        }
        send_step(step_units, true);
        if sleep_cancellable(delay_ms, cancel) { break; }
        let mut next = cap()?;
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same_zoom(last, &next, dir) {
                send_step(step_units, true);
                if sleep_cancellable(delay_ms, cancel) { break; }
                next = cap()?;
            }
        }
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same_zoom(last, &next, dir) {
                failed += 1;
                if failed >= 2 { break; } else { continue; }
            }
            let shift_opt = crate::stitch::measure_shift_zoom(last, &next, dir);
            if matches!(shift_opt, Some(sh) if sh < 16) {
                tail = Some(next);
                tail_streak += 1;
                if tail_streak >= 2 {
                    let ogon = tail.take().unwrap();
                    save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
                    slices.push(ogon);
                    break;
                }
                continue;
            }
            tail = None;
            tail_streak = 0;
            let too_far = match shift_opt { Some(s) => s > (rect_extent * 65 / 100), None => true };
            if too_far && step_units > 1 {
                send_step(step_units, false);
                step_units = (step_units / 2).max(1);
                if !sleep_cancellable(delay_ms, cancel) {
                    send_step(step_units, true);
                    if !sleep_cancellable(delay_ms, cancel) { next = cap()?; }
                }
            }
        }
        failed = 0;
        save_slice_if_enabled(slice_prefix, slices.len(), &next);
        slices.push(next);
    }

    if let Some(ogon) = tail {
        save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
        slices.push(ogon);
    }
    Ok(slices)
}

#[cfg(target_os = "windows")]
fn get_window_dpi(title: &str) -> u32 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return 96; }
        let dpi = GetDpiForWindow(HWND(raw as *mut core::ffi::c_void));
        if dpi == 0 { 96 } else { dpi }
    }
}

#[cfg(not(target_os = "windows"))]
fn get_window_dpi(_title: &str) -> u32 { 96 }

#[cfg(target_os = "windows")]
fn get_window_physical_rect(title: &str) -> Option<Rect> {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return None; }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(raw, &mut r) == 0 { return None; }
        Some(Rect { x: r.left, y: r.top, w: (r.right - r.left).max(1) as u32, h: (r.bottom - r.top).max(1) as u32 })
    }
}

#[cfg(not(target_os = "windows"))]
fn get_window_physical_rect(_title: &str) -> Option<Rect> { None }

#[cfg(target_os = "windows")]
fn get_window_client_rect(title: &str) -> Option<Rect> {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return None; }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        if GetClientRect(raw, &mut r) == 0 { return None; }
        let mut pt = POINT { x: 0, y: 0 };
        if ClientToScreen(raw, &mut pt) == 0 { return None; }
        Some(Rect { x: pt.x, y: pt.y, w: (r.right - r.left).max(1) as u32, h: (r.bottom - r.top).max(1) as u32 })
    }
}

#[cfg(not(target_os = "windows"))]
fn get_window_client_rect(_title: &str) -> Option<Rect> { None }

#[cfg(target_os = "windows")]
pub fn activate_window_by_title(title: &str) -> bool {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return false; }
        activate_hwnd(windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void), true)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn activate_window_by_title(_title: &str) -> bool { false }

#[cfg(target_os = "windows")]
pub fn activate_browser_for_pick(title: &str) -> bool {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return false; }
        activate_hwnd(windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void), false)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn activate_browser_for_pick(_title: &str) -> bool { false }

#[cfg(target_os = "windows")]
pub fn focus_scrollshot_window() -> bool {
    let wide: Vec<u16> = "ScrollShot".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let raw = FindWindowW(std::ptr::null(), wide.as_ptr());
        if raw == 0 { return false; }
        activate_hwnd(windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void), false)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn focus_scrollshot_window() -> bool { false }

#[cfg(target_os = "windows")]
pub fn activate_window_for_rect(rect: Rect) -> bool {
    use windows::Win32::Foundation::{HWND, POINT as WPOINT};
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    const GA_ROOT: u32 = 2;
    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    unsafe {
        let child = WindowFromPoint(WPOINT { x: cx, y: cy });
        if child.0.is_null() { return false; }
        let root_raw = GetAncestor(child.0 as isize, GA_ROOT);
        let target = if root_raw != 0 { HWND(root_raw as *mut core::ffi::c_void) } else { child };
        activate_hwnd(target, false)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn activate_window_for_rect(_rect: Rect) -> bool { false }

pub fn is_browser_app(app_name: &str) -> bool {
    let app = app_name.to_lowercase();
    app.contains("opera") || app.contains("chrome") || app.contains("edge")
        || app.contains("firefox") || app.contains("brave") || app.contains("vivaldi")
}

fn is_browser_window(title: &str) -> bool {
    for w in Window::all().unwrap_or_default() {
        if w.title().unwrap_or_default() == title {
            return is_browser_app(&w.app_name().unwrap_or_default());
        }
    }
    false
}

pub fn find_first_browser_window() -> Option<String> {
    list_windows().into_iter().find(|w| is_browser_app(&w.app_name)).map(|w| w.title)
}

pub fn resolve_web_selection(sel: &WebSelection) -> ResolvedWebSelection {
    let mut matched: Option<WindowInfo> = None;
    let all = list_windows();
    if !sel.doc_title.trim().is_empty() {
        matched = all.iter().find(|w| is_browser_app(&w.app_name) && w.title.contains(&sel.doc_title)).cloned();
    }
    if matched.is_none() {
        matched = all.into_iter().find(|w| is_browser_app(&w.app_name));
    }
    let (client, win_title) = if let Some(w) = matched {
        (get_window_client_rect(&w.title).unwrap_or(Rect { x: w.x, y: w.y, w: w.w, h: w.h }), Some(w.title))
    } else {
        (Rect { x: 0, y: 0, w: 1920, h: 1040 }, None)
    };
    let vp_x = client.x + (client.w as i32 - (sel.inner_w * sel.dpr).round() as i32).max(0);
    let vp_y = client.y + (client.h as i32 - (sel.inner_h * sel.dpr).round() as i32).max(0);
    let el_x = (vp_x + (sel.left * sel.dpr).round() as i32).clamp(client.x, client.x + client.w as i32 - 1);
    let el_y = (vp_y + (sel.top * sel.dpr).round() as i32).clamp(client.y, client.y + client.h as i32 - 1);
    let el_w = ((sel.width * sel.dpr).round().max(24.0) as u32).min((client.x + client.w as i32 - el_x).max(1) as u32);
    let el_h = ((sel.height * sel.dpr).round().max(24.0) as u32).min((client.y + client.h as i32 - el_y).max(1) as u32);
    let rect = Rect { x: el_x, y: el_y, w: el_w, h: el_h };

    let c_x_min = client.x;
    let c_x_max = client.x + client.w.max(1) as i32 - 1;
    let c_y_min = client.y;
    let c_y_max = client.y + client.h.max(1) as i32 - 1;
    let sb_vert = match (sel.sb_vx, sel.sb_vy) {
        (Some(vx), Some(vy)) => ((vp_x + (vx * sel.dpr).floor() as i32).clamp(c_x_min, c_x_max), (vp_y + (vy * sel.dpr).floor() as i32).clamp(c_y_min, c_y_max)),
        _ => (c_x_max, (el_y + (el_h / 2) as i32).clamp(c_y_min, c_y_max)),
    };
    let sb_horiz = match (sel.sb_hx, sel.sb_hy) {
        (Some(hx), Some(hy)) => ((vp_x + (hx * sel.dpr).floor() as i32).clamp(c_x_min, c_x_max), (vp_y + (hy * sel.dpr).floor() as i32).clamp(c_y_min, c_y_max)),
        _ => ((el_x + (el_w / 2) as i32).clamp(c_x_min, c_x_max), c_y_max),
    };
    ResolvedWebSelection { rect, win_title, sb_vert, sb_horiz }
}

pub fn capture_monitor_at(cx: i32, cy: i32) -> Result<DesktopSnapshot> {
    let monitor = xcap::Monitor::from_point(cx, cy).or_else(|_| {
        xcap::Monitor::all()?.into_iter().next().ok_or_else(|| anyhow::anyhow!("No monitor found"))
    })?;
    Ok(DesktopSnapshot { mx: monitor.x().unwrap_or(0), my: monitor.y().unwrap_or(0), img: monitor.capture_image()? })
}

pub fn capture_window_by_title(title: &str) -> Result<DynamicImage> {
    if let Some(client) = get_window_client_rect(title) {
        if is_browser_window(title) {
            let dpi = get_window_dpi(title);
            let top_crop = (135 * dpi / 96).max(100);
            let right_crop = (18 * dpi / 96).max(16);
            if client.h > top_crop + 150 && client.w > right_crop + 200 {
                return capture_rect(Rect { x: client.x, y: client.y + top_crop as i32, w: client.w - right_crop, h: client.h - top_crop });
            }
        }
        return capture_rect(client);
    }
    if let Some(rect) = get_window_physical_rect(title) {
        return capture_rect(rect);
    }
    for w in Window::all().unwrap_or_default() {
        if w.title().unwrap_or_default() == title {
            return Ok(DynamicImage::ImageRgba8(w.capture_image()?));
        }
    }
    Err(anyhow::anyhow!("Window not found: {}", title))
}

fn capture_browser_window_settled(title: &str, dir: ScrollDirection, cancel: &AtomicBool) -> Result<DynamicImage> {
    let mut img = capture_window_by_title(title)?;
    for _ in 0..6 {
        if sleep_cancellable(150, cancel) { break; }
        let next = capture_window_by_title(title)?;
        let same = crate::stitch::stitch_two_is_same(&img, &next, dir);
        img = next;
        if same { break; }
    }
    Ok(img)
}

fn scroll_down_step(cancel: &AtomicBool) -> Result<()> {
    use enigo::{Direction, Key, Keyboard};
    let mut enigo = Enigo::new(&Settings::default())?;
    for _ in 0..16 {
        if sleep_cancellable(16, cancel) { return Ok(()); }
        enigo.key(Key::DownArrow, Direction::Click)?;
    }
    let _ = sleep_cancellable(150, cancel);
    Ok(())
}

fn scroll_pagedown_step(cancel: &AtomicBool) -> Result<()> {
    use enigo::{Direction, Key, Keyboard};
    let mut enigo = Enigo::new(&Settings::default())?;
    enigo.key(Key::PageDown, Direction::Click)?;
    let _ = sleep_cancellable(200, cancel);
    Ok(())
}

fn scroll_right_step(cancel: &AtomicBool) -> Result<()> {
    use enigo::{Direction, Key, Keyboard};
    let mut enigo = Enigo::new(&Settings::default())?;
    for _ in 0..12 {
        if sleep_cancellable(16, cancel) { return Ok(()); }
        enigo.key(Key::RightArrow, Direction::Click)?;
    }
    let _ = sleep_cancellable(150, cancel);
    Ok(())
}

enum ProbeOutcome {
    Moved(DynamicImage, u32),
    ChangedNoShift,
    NoChange,
}

fn eval_probe(base: &DynamicImage, cand: DynamicImage, dir: ScrollDirection) -> ProbeOutcome {
    if crate::stitch::stitch_two_is_same(base, &cand, dir) {
        return ProbeOutcome::NoChange;
    }
    if let Some(shift) = crate::stitch::measure_shift(base, &cand, dir) {
        if shift >= 6 { return ProbeOutcome::Moved(cand, shift); }
    }
    ProbeOutcome::ChangedNoShift
}

fn capture_with_adaptive_scroll<F>(
    rect: Rect,
    target_x: i32,
    target_y: i32,
    rect_extent: u32,
    max_slices: usize,
    delay_ms: u64,
    slice_prefix: Option<&str>,
    dir: ScrollDirection,
    mode: ScrollMode,
    cancel: &AtomicBool,
    capture_fn: F,
    skip_footer_crop: bool,
) -> Result<Vec<DynamicImage>>
where
    F: Fn() -> Result<DynamicImage>,
{
    if mode.is_scroll_is_zoom() {
        return capture_scroll_is_zoom(rect, target_x, target_y, rect_extent, max_slices, delay_ms, slice_prefix, dir, cancel, capture_fn);
    }
    if !mode.is_auto() {
        return capture_with_forced_scroll(rect, target_x, target_y, rect_extent, max_slices, delay_ms, slice_prefix, dir, &mode, cancel, capture_fn, skip_footer_crop);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum ScrollMethod {
        Win32ScrollLine(isize, isize),
        Win32ScrollPage(isize, isize),
        PostMessage(isize, Option<enigo::Key>, bool),
        OutsideWheelAndPark(i32, i32, Option<enigo::Key>, bool),
    }

    const SB_LINEUP: usize = 0;
    const SB_LINEDOWN: usize = 1;
    const SB_PAGEUP: usize = 2;
    const SB_PAGEDOWN: usize = 3;

    let (park_x, park_y) = outside_park_pos(rect);
    let _mouse_guard = lock_mouse_preserving_pos_outside(rect);
    if sleep_cancellable(100, cancel) { return Ok(Vec::new()); }

    let cap = || capture_without_tooltips(rect, &capture_fn);

    let mut slices = Vec::new();
    let first = cap()?;
    save_slice_if_enabled(slice_prefix, 0, &first);
    slices.push(first);
    if max_slices == 0 || cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
        return Ok(slices);
    }

    let mut chosen: Option<(ScrollMethod, usize, DynamicImage, u32)> = None;
    for &(hwnd, ctl) in &win32_scroll_candidates(rect, target_x, target_y, dir) {
        if cancel.load(Ordering::Relaxed) { break; }
        let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEDOWN, 4, cancel);
        if sleep_cancellable(delay_ms, cancel) { break; }
        match eval_probe(&slices[0], cap()?, dir) {
            ProbeOutcome::Moved(img, shift) => { chosen = Some((ScrollMethod::Win32ScrollLine(hwnd, ctl), 4, img, shift)); break; }
            ProbeOutcome::NoChange => {
                let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_PAGEDOWN, 1, cancel);
                if sleep_cancellable(delay_ms, cancel) { break; }
                if let ProbeOutcome::Moved(img, shift) = eval_probe(&slices[0], cap()?, dir) {
                    chosen = Some((ScrollMethod::Win32ScrollPage(hwnd, ctl), 1, img, shift));
                    break;
                }
                let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_PAGEUP, 1, cancel);
                let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEUP, 4, cancel);
                let _ = sleep_cancellable(delay_ms, cancel);
            }
            ProbeOutcome::ChangedNoShift => {
                let _ = post_scrollbar_cmd(hwnd, ctl, dir, SB_LINEUP, 4, cancel);
                let _ = sleep_cancellable(delay_ms, cancel);
            }
        }
    }

    let mut plain_wheel_is_zoom = false;
    if chosen.is_none() && !cancel.load(Ordering::Relaxed) {
        let candidate_pts = match dir {
            ScrollDirection::Horizontal => [(target_x, target_y), (target_x, rect.y + rect.h as i32 - 40)],
            ScrollDirection::Vertical => [(target_x, target_y), (target_x, rect.y + 40)],
        };
        let mut variants: Vec<(Option<enigo::Key>, bool)> = Vec::new();
        variants.push((None, false));
        if dir == ScrollDirection::Horizontal { variants.push((None, true)); }
        variants.push((Some(enigo::Key::Shift), true));
        variants.push((Some(enigo::Key::Control), true));
        if dir == ScrollDirection::Horizontal { variants.push((Some(enigo::Key::Control), false)); }

        'ext_loop: for (ex, ey) in candidate_pts {
            if !is_same_root_window(target_x, target_y, ex, ey) { continue; }
            for &(mod_k, force_vw) in &variants {
                if mod_k.is_none() && plain_wheel_is_zoom { continue; }
                if cancel.load(Ordering::Relaxed) { break 'ext_loop; }
                wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, false, force_vw, 1, cancel);
                if sleep_cancellable(delay_ms, cancel) { break 'ext_loop; }
                match eval_probe(&slices[0], cap()?, dir) {
                    ProbeOutcome::Moved(img, shift) => { chosen = Some((ScrollMethod::OutsideWheelAndPark(ex, ey, mod_k, force_vw), 1, img, shift)); break 'ext_loop; }
                    ProbeOutcome::ChangedNoShift => {
                        if mod_k.is_none() { plain_wheel_is_zoom = true; }
                        wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, true, force_vw, 1, cancel);
                        let _ = sleep_cancellable(delay_ms, cancel);
                    }
                    ProbeOutcome::NoChange => {
                        wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, false, force_vw, 2, cancel);
                        if sleep_cancellable(delay_ms, cancel) { break 'ext_loop; }
                        match eval_probe(&slices[0], cap()?, dir) {
                            ProbeOutcome::Moved(img, shift) => { chosen = Some((ScrollMethod::OutsideWheelAndPark(ex, ey, mod_k, force_vw), 3, img, shift)); break 'ext_loop; }
                            ProbeOutcome::ChangedNoShift => {
                                if mod_k.is_none() { plain_wheel_is_zoom = true; }
                                wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, true, force_vw, 3, cancel);
                                let _ = sleep_cancellable(delay_ms, cancel);
                            }
                            ProbeOutcome::NoChange => {
                                wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, true, force_vw, 3, cancel);
                                let _ = sleep_cancellable(delay_ms, cancel);
                            }
                        }
                    }
                }
            }
        }
    }

    if chosen.is_none() && !cancel.load(Ordering::Relaxed) {
        let hwnds = hwnd_chain_at(target_x, target_y);
        let mut variants: Vec<(Option<enigo::Key>, bool)> = vec![(None, false)];
        if dir == ScrollDirection::Horizontal { variants.push((None, true)); }
        variants.push((Some(enigo::Key::Shift), true));
        variants.push((Some(enigo::Key::Control), true));
        if dir == ScrollDirection::Horizontal { variants.push((Some(enigo::Key::Control), false)); }

        'pm_loop: for &(mod_k, force_vw) in &variants {
            if mod_k.is_none() && plain_wheel_is_zoom { continue; }
            for &hwnd in hwnds.iter().take(2) {
                if cancel.load(Ordering::Relaxed) { break 'pm_loop; }
                let _ = post_scroll_hwnd(hwnd, target_x, target_y, dir, mod_k, force_vw, 1, 1, cancel);
                if sleep_cancellable(delay_ms, cancel) { break 'pm_loop; }
                match eval_probe(&slices[0], cap()?, dir) {
                    ProbeOutcome::Moved(img, shift) => { chosen = Some((ScrollMethod::PostMessage(hwnd, mod_k, force_vw), 1, img, shift)); break 'pm_loop; }
                    ProbeOutcome::ChangedNoShift => {
                        if mod_k.is_none() { plain_wheel_is_zoom = true; }
                        let _ = post_scroll_hwnd(hwnd, target_x, target_y, dir, mod_k, force_vw, -1, 1, cancel);
                        let _ = sleep_cancellable(delay_ms, cancel);
                        break;
                    }
                    ProbeOutcome::NoChange => {
                        let _ = post_scroll_hwnd(hwnd, target_x, target_y, dir, mod_k, force_vw, 1, 2, cancel);
                        if sleep_cancellable(delay_ms, cancel) { break 'pm_loop; }
                        match eval_probe(&slices[0], cap()?, dir) {
                            ProbeOutcome::Moved(img, shift) => { chosen = Some((ScrollMethod::PostMessage(hwnd, mod_k, force_vw), 3, img, shift)); break 'pm_loop; }
                            ProbeOutcome::ChangedNoShift => {
                                if mod_k.is_none() { plain_wheel_is_zoom = true; }
                                let _ = post_scroll_hwnd(hwnd, target_x, target_y, dir, mod_k, force_vw, -1, 3, cancel);
                                let _ = sleep_cancellable(delay_ms, cancel);
                                break;
                            }
                            ProbeOutcome::NoChange => {
                                let _ = post_scroll_hwnd(hwnd, target_x, target_y, dir, mod_k, force_vw, -1, 3, cancel);
                                let _ = sleep_cancellable(delay_ms, cancel);
                            }
                        }
                    }
                }
            }
        }
    }

    let Some((method, probe_units, probe_img, probe_shift)) = chosen else { return Ok(slices); };
    save_slice_if_enabled(slice_prefix, 1, &probe_img);
    slices.push(probe_img);

    let target_px = (rect_extent as f32 * 0.32).max(80.0);
    let mut step_units = match method {
        ScrollMethod::Win32ScrollPage(_, _) => 1,
        ScrollMethod::Win32ScrollLine(_, _) => (target_px / (probe_shift as f32 / probe_units.max(1) as f32).max(4.0)).round().clamp(1.0, 24.0) as usize,
        _ => (target_px / (probe_shift as f32 / probe_units.max(1) as f32).max(10.0)).round().clamp(1.0, 8.0) as usize,
    };

    let send_scroll = |units: usize| match method {
        ScrollMethod::Win32ScrollLine(h, ctl) => { let _ = post_scrollbar_cmd(h, ctl, dir, SB_LINEDOWN, units, cancel); }
        ScrollMethod::Win32ScrollPage(h, ctl) => { let _ = post_scrollbar_cmd(h, ctl, dir, SB_PAGEDOWN, units, cancel); }
        ScrollMethod::PostMessage(h, mod_k, force_vw) => { let _ = post_scroll_hwnd(h, target_x, target_y, dir, mod_k, force_vw, 1, units, cancel); }
        ScrollMethod::OutsideWheelAndPark(ex, ey, mod_k, force_vw) => { wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, false, force_vw, units, cancel); }
    };

    let send_scroll_reverse = |units: usize| match method {
        ScrollMethod::Win32ScrollLine(h, ctl) => { let _ = post_scrollbar_cmd(h, ctl, dir, SB_LINEUP, units, cancel); }
        ScrollMethod::Win32ScrollPage(h, ctl) => { let _ = post_scrollbar_cmd(h, ctl, dir, SB_PAGEUP, units, cancel); }
        ScrollMethod::PostMessage(h, mod_k, force_vw) => { let _ = post_scroll_hwnd(h, target_x, target_y, dir, mod_k, force_vw, -1, units, cancel); }
        ScrollMethod::OutsideWheelAndPark(ex, ey, mod_k, force_vw) => { wheel_and_park(ex, ey, park_x, park_y, dir, mod_k, true, force_vw, units, cancel); }
    };

    let mut tail: Option<DynamicImage> = None;
    let mut tail_streak = 0u32;
    let mut failed = 0;
    for _ in 1..max_slices {
        if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
            cancel.store(true, Ordering::SeqCst);
            break;
        }
        send_scroll(step_units);
        if sleep_cancellable(delay_ms, cancel) { break; }
        let mut next = cap()?;
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same(last, &next, dir) {
                send_scroll(step_units);
                if sleep_cancellable(delay_ms, cancel) { break; }
                next = cap()?;
            }
        }
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same(last, &next, dir) {
                failed += 1;
                if failed >= 2 { break; } else { continue; }
            }
            let shift_opt = crate::stitch::measure_shift(last, &next, dir);
            if matches!(shift_opt, Some(sh) if sh < 24) {
                tail = Some(next);
                tail_streak += 1;
                if tail_streak >= 2 {
                    let ogon = tail.take().unwrap();
                    save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
                    slices.push(ogon);
                    break;
                }
                continue;
            }
            tail = None;
            tail_streak = 0;
            let too_far = match shift_opt { Some(s) => s > (rect_extent * 60 / 100), None => true };
            if too_far && step_units > 1 {
                send_scroll_reverse(step_units);
                step_units = (step_units / 2).max(1);
                if !sleep_cancellable(delay_ms, cancel) {
                    send_scroll(step_units);
                    if !sleep_cancellable(delay_ms, cancel) { next = cap()?; }
                }
            }
        }
        failed = 0;
        save_slice_if_enabled(slice_prefix, slices.len(), &next);
        slices.push(next);
    }

    if let Some(ogon) = tail {
        save_slice_if_enabled(slice_prefix, slices.len(), &ogon);
        slices.push(ogon);
    }
    if slices.len() >= 2 && !skip_footer_crop {
        let footer_crop = detect_static_footer_extent(&slices[0], &slices[1], dir);
        if footer_crop > 0 {
            for s in &mut slices {
                match dir {
                    ScrollDirection::Vertical => if s.height() > footer_crop + 40 { *s = s.crop_imm(0, 0, s.width(), s.height() - footer_crop); },
                    ScrollDirection::Horizontal => if s.width() > footer_crop + 40 { *s = s.crop_imm(0, 0, s.width() - footer_crop, s.height()); },
                }
            }
        }
    }
    Ok(slices)
}

pub fn capture_scrolling_window(
    title: &str,
    rect: Rect,
    max_slices: usize,
    delay_ms: u64,
    _step_ratio: f32,
    dir: ScrollDirection,
    mode: ScrollMode,
    slice_prefix: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<DynamicImage>> {
    let browser = is_browser_window(title);
    let effective_rect = get_window_client_rect(title).unwrap_or(rect);
    let dpi = get_window_dpi(title);

    if !browser {
        let tx = effective_rect.x + (effective_rect.w * 55 / 100) as i32;
        let (ty, extent) = match dir {
            ScrollDirection::Vertical => (effective_rect.y + (effective_rect.h / 2) as i32, effective_rect.h),
            ScrollDirection::Horizontal => (effective_rect.y + (effective_rect.h * 60 / 100) as i32, effective_rect.w),
        };
        return capture_with_adaptive_scroll(effective_rect, tx, ty, extent, max_slices, delay_ms, slice_prefix, dir, mode, cancel, || capture_window_by_title(title), true);
    }

    let top_crop = ((135 * dpi / 96).max(100)).min(effective_rect.h / 3);
    let msg_x = effective_rect.x + (effective_rect.w / 2) as i32;
    let msg_y = effective_rect.y + top_crop as i32 + ((effective_rect.h.saturating_sub(top_crop)) / 2) as i32;

    if mode.is_scroll_is_zoom() {
        let extent = match dir { ScrollDirection::Vertical => effective_rect.h, ScrollDirection::Horizontal => effective_rect.w };
        return capture_scroll_is_zoom(effective_rect, msg_x, msg_y, extent, max_slices, delay_ms, slice_prefix, dir, cancel, || capture_browser_window_settled(title, dir, cancel));
    }
    if !mode.is_auto() {
        let extent = match dir { ScrollDirection::Vertical => effective_rect.h, ScrollDirection::Horizontal => effective_rect.w };
        return capture_with_forced_scroll(effective_rect, msg_x, msg_y, extent, max_slices, delay_ms, slice_prefix, dir, &mode, cancel, || capture_browser_window_settled(title, dir, cancel), true);
    }

    let _mouse_guard = lock_mouse_preserving_pos_outside(effective_rect);
    if sleep_cancellable(80, cancel) { return Ok(Vec::new()); }

    let cap_browser = || {
        dismiss_tooltips_for_rect(effective_rect);
        capture_browser_window_settled(title, dir, cancel)
    };

    let msg_hwnds = hwnd_chain_at(msg_x, msg_y);
    let msg_hwnd = msg_hwnds.first().copied().unwrap_or(0);
    let mut slices = Vec::new();
    let first = cap_browser()?;
    save_slice_if_enabled(slice_prefix, 0, &first);
    slices.push(first);

    if dir == ScrollDirection::Horizontal {
        #[derive(Clone, Copy, PartialEq)]
        enum HorizMethod { RightArrow, PostMessage(isize, Option<enigo::Key>, bool) }
        let mut method = HorizMethod::RightArrow;
        let mut failed = 0;

        for _ in 0..max_slices {
            if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() { cancel.store(true, Ordering::SeqCst); break; }
            match method {
                HorizMethod::RightArrow => scroll_right_step(cancel)?,
                HorizMethod::PostMessage(h, mod_k, fv) => { let _ = post_scroll_hwnd(h, msg_x, msg_y, dir, mod_k, fv, 1, 3, cancel); }
            }
            if sleep_cancellable(delay_ms, cancel) { break; }
            let mut next = cap_browser()?;
            if let Some(last) = slices.last() {
                if crate::stitch::stitch_two_is_same(last, &next, dir) && matches!(method, HorizMethod::RightArrow) {
                    'b_pm: for &(mod_k, fv) in &[(None, false), (Some(enigo::Key::Shift), true)] {
                        for &h in msg_hwnds.iter().take(2) {
                            let _ = post_scroll_hwnd(h, msg_x, msg_y, dir, mod_k, fv, 1, 3, cancel);
                            if sleep_cancellable(delay_ms, cancel) { break 'b_pm; }
                            let pm_next = cap_browser()?;
                            if !crate::stitch::stitch_two_is_same(last, &pm_next, dir) && crate::stitch::measure_shift(last, &pm_next, dir).is_some() {
                                next = pm_next;
                                method = HorizMethod::PostMessage(h, mod_k, fv);
                                break 'b_pm;
                            }
                        }
                    }
                }
            }
            if let Some(last) = slices.last() {
                if crate::stitch::stitch_two_is_same(last, &next, dir) {
                    failed += 1;
                    if failed >= 2 { break; } else { continue; }
                }
                if let Some(sh) = crate::stitch::measure_shift(last, &next, dir) {
                    if sh < 24 { failed += 1; if failed >= 2 { break; } else { continue; } }
                }
            }
            failed = 0;
            save_slice_if_enabled(slice_prefix, slices.len(), &next);
            slices.push(next);
        }
    } else {
        #[derive(Clone, Copy, PartialEq)]
        enum VertMethod { Keys, PostMessage(isize) }
        let mut v_method = VertMethod::Keys;
        let mut failed = 0;

        for _ in 0..max_slices {
            if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() { cancel.store(true, Ordering::SeqCst); break; }
            match v_method {
                VertMethod::Keys => scroll_down_step(cancel)?,
                VertMethod::PostMessage(h) => { let _ = post_scroll_hwnd(h, msg_x, msg_y, dir, None, false, 1, 3, cancel); }
            }
            if sleep_cancellable(delay_ms, cancel) { break; }
            let mut next = cap_browser()?;
            if let Some(last) = slices.last() {
                if crate::stitch::stitch_two_is_same(last, &next, dir) && matches!(v_method, VertMethod::Keys) {
                    let _ = scroll_pagedown_step(cancel);
                    if sleep_cancellable(delay_ms, cancel) { break; }
                    next = cap_browser()?;
                    if crate::stitch::stitch_two_is_same(last, &next, dir) && msg_hwnd != 0 {
                        let _ = post_scroll_hwnd(msg_hwnd, msg_x, msg_y, dir, None, false, 1, 3, cancel);
                        if sleep_cancellable(delay_ms, cancel) { break; }
                        let pm_next = cap_browser()?;
                        if !crate::stitch::stitch_two_is_same(last, &pm_next, dir) && crate::stitch::measure_shift(last, &pm_next, dir).is_some() {
                            next = pm_next;
                            v_method = VertMethod::PostMessage(msg_hwnd);
                        }
                    }
                }
            }
            if let Some(last) = slices.last() {
                if crate::stitch::stitch_two_is_same(last, &next, dir) {
                    failed += 1;
                    if failed >= 2 { break; } else { continue; }
                }
                if let Some(sh) = crate::stitch::measure_shift(last, &next, dir) {
                    if sh < 24 { failed += 1; if failed >= 2 { break; } else { continue; } }
                }
            }
            failed = 0;
            save_slice_if_enabled(slice_prefix, slices.len(), &next);
            slices.push(next);
        }
    }
    Ok(slices)
}

pub fn capture_web_scrolling(
    rect: Rect,
    dpr: f32,
    _sb_pos: Option<(i32, i32)>,
    max_slices: usize,
    delay_ms: u64,
    dir: ScrollDirection,
    slice_prefix: Option<&str>,
    bridge: &Arc<Mutex<WebBridgeState>>,
    cancel: &AtomicBool,
) -> Result<Vec<DynamicImage>> {
    let _mouse_guard = lock_mouse_preserving_pos_outside(rect);
    if sleep_cancellable(80, cancel) { return Ok(Vec::new()); }

    {
        let mut st = bridge.lock().unwrap();
        st.active_capture = true;
        st.scroll_step_css = None;
        st.scroll_dir = None;
        st.scroll_reply = None;
    }

    let mut slices = Vec::new();
    dismiss_tooltips_for_rect(rect);
    let first = capture_rect(rect)?;
    save_slice_if_enabled(slice_prefix, 0, &first);
    slices.push(first);

    let extent = match dir { ScrollDirection::Vertical => rect.h, ScrollDirection::Horizontal => rect.w };
    let step_css = ((extent as f32 / dpr.max(0.5)) * 0.40).max(30.0);

    for _ in 0..max_slices {
        if cancel.load(Ordering::Relaxed) || is_global_esc_pressed() {
            cancel.store(true, Ordering::SeqCst);
            break;
        }
        {
            let mut st = bridge.lock().unwrap();
            st.scroll_reply = None;
            st.scroll_dir = Some(dir);
            st.scroll_step_css = Some(step_css);
        }
        let mut reply: Option<(bool, bool)> = None;
        let mut waited = 0u64;
        while waited < 2500 {
            if sleep_cancellable(20, cancel) { break; }
            waited += 20;
            if let Some(got) = bridge.lock().unwrap().scroll_reply.take() { reply = Some(got); break; }
        }
        if cancel.load(Ordering::Relaxed) { break; }
        let Some((moved, at_end)) = reply else { break; };
        if !moved || sleep_cancellable(delay_ms, cancel) { break; }

        dismiss_tooltips_for_rect(rect);
        let next = capture_rect(rect)?;
        if let Some(last) = slices.last() {
            if crate::stitch::stitch_two_is_same(last, &next, dir) { break; }
        }
        save_slice_if_enabled(slice_prefix, slices.len(), &next);
        slices.push(next);
        if at_end { break; }
    }

    {
        let mut st = bridge.lock().unwrap();
        st.active_capture = false;
        st.zoom_mode = false;
        st.scroll_step_css = None;
        st.scroll_dir = None;
    }
    Ok(slices)
}

pub fn list_windows() -> Vec<WindowInfo> {
    Window::all().unwrap_or_default().into_iter().filter_map(|w| {
        let title = w.title().ok()?;
        if title.trim().is_empty() { return None; }
        Some(WindowInfo {
            title,
            app_name: w.app_name().unwrap_or_default(),
            x: w.x().unwrap_or(0),
            y: w.y().unwrap_or(0),
            w: w.width().unwrap_or(0),
            h: w.height().unwrap_or(0),
        })
    }).collect()
}

pub fn capture_rect(rect: Rect) -> Result<DynamicImage> {
    let cx = rect.x + (rect.w / 2) as i32;
    let cy = rect.y + (rect.h / 2) as i32;
    let monitor = xcap::Monitor::from_point(cx, cy)?;
    let img = monitor.capture_image()?;
    let mx = monitor.x().unwrap_or(0);
    let my = monitor.y().unwrap_or(0);
    let local_x = (rect.x - mx).max(0) as u32;
    let local_y = (rect.y - my).max(0) as u32;
    let w = rect.w.min(img.width().saturating_sub(local_x)).max(1);
    let h = rect.h.min(img.height().saturating_sub(local_y)).max(1);
    Ok(DynamicImage::ImageRgba8(image::imageops::crop_imm(&img, local_x, local_y, w, h).to_image()))
}

pub fn capture_scrolling(
    rect: Rect,
    max_slices: usize,
    delay_ms: u64,
    _step_ratio: f32,
    dir: ScrollDirection,
    mode: ScrollMode,
    slice_prefix: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<DynamicImage>> {
    let tx = rect.x + (rect.w / 2) as i32;
    let ty = rect.y + (rect.h / 2) as i32;
    let extent = match dir { ScrollDirection::Vertical => rect.h, ScrollDirection::Horizontal => rect.w };
    capture_with_adaptive_scroll(rect, tx, ty, extent, max_slices, delay_ms, slice_prefix, dir, mode, cancel, || capture_rect(rect), true)
}
