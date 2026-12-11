#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod stitch;

use capture::{
    CustomKey, DesktopSnapshot, Rect, ScrollDirection, ScrollMode, WebBridgeState, WebSelection,
    WindowInfo, activate_browser_for_pick, activate_window_by_title, activate_window_for_rect,
    capture_monitor_at, capture_scrolling, capture_scrolling_window, capture_web_scrolling,
    clear_global_esc, find_first_browser_window, focus_scrollshot_window,
    get_screen_resolution_at, get_window_info_for_rect, get_work_area_rect, is_browser_app,
    is_global_esc_pressed, is_global_hotkey_down, list_windows, resolve_web_selection,
    sleep_cancellable,
};
use eframe::egui;
use image::DynamicImage;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy)]
enum Lang {
    Pl,
    En,
}

#[derive(PartialEq)]
enum Mode {
    Normal,
    WaitingSelectionSnapshot,
    Selecting,
    WaitingWebPick,
}

#[derive(PartialEq, Clone, Copy)]
enum CustomSlot {
    Forward,
    Backward,
}

enum CaptureDone {
    Full(DynamicImage, PathBuf),
    Err(String),
    ShowWindow,
}

fn state_file_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("scrollshot_pos.txt");
        }
    }
    PathBuf::from("scrollshot_pos.txt")
}

fn load_saved_window_pos() -> Option<[f32; 2]> {
    let content = std::fs::read_to_string(state_file_path()).ok()?;
    let mut parts = content.trim().split(',');
    let x: f32 = parts.next()?.trim().parse().ok()?;
    let y: f32 = parts.next()?.trim().parse().ok()?;
    if x.is_finite()
        && y.is_finite()
        && x > -4000.0
        && x < 12000.0
        && y > -4000.0
        && y < 12000.0
    {
        Some([x, y])
    } else {
        None
    }
}

fn save_window_pos(pos: egui::Pos2) {
    if pos.x.is_finite()
        && pos.y.is_finite()
        && pos.x > -4000.0
        && pos.x < 12000.0
        && pos.y > -4000.0
        && pos.y < 12000.0
    {
        let _ = std::fs::write(state_file_path(), format!("{:.1},{:.1}\n", pos.x, pos.y));
    }
}

fn strip_browser_suffix(title: &str) -> &str {
    const SUFFIXES: &[&str] = &[
        " - Google Chrome",
        " - Opera",
        " - Microsoft\u{200b} Edge",
        " - Microsoft Edge",
        " — Mozilla Firefox",
        " - Mozilla Firefox",
        " - Brave",
        " - Vivaldi",
    ];
    for suf in SUFFIXES {
        if let Some(stripped) = title.strip_suffix(suf) {
            let trimmed = stripped.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    title.trim()
}

fn strip_exe_suffix(name: &str) -> &str {
    let t = name.trim();
    if t.len() > 4 && t[t.len() - 4..].eq_ignore_ascii_case(".exe") {
        &t[..t.len() - 4]
    } else {
        t
    }
}

fn is_generic_runtime_app(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    let base = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(
        base,
        "python"
            | "pythonw"
            | "python3"
            | "javaw"
            | "java"
            | "node"
            | "electron"
            | "nw"
            | "cmd"
            | "powershell"
            | "conhost"
            | "windowsterminal"
    )
}

fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(72));
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        let forbidden = matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'..='\x1F'
        );
        if forbidden {
            if !prev_sep && !out.is_empty() {
                out.push('_');
                prev_sep = true;
            }
        } else if ch.is_whitespace() {
            if !prev_sep && !out.is_empty() {
                out.push(' ');
                prev_sep = true;
            }
        } else {
            out.push(ch);
            prev_sep = false;
        }
        if out.chars().count() >= 70 {
            break;
        }
    }
    let mut cleaned = out.trim_matches(|c: char| c == ' ' || c == '.' || c == '_').to_string();
    if cleaned.is_empty() {
        cleaned = "scrollshot".to_string();
    }
    let upper = cleaned.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        cleaned.push('_');
    }
    cleaned
}

fn next_versioned_paths(base_raw: &str) -> (String, PathBuf, PathBuf) {
    let base = sanitize_filename(base_raw);
    for ver in 1usize.. {
        let stem = format!("{}_{:02}", base, ver);
        let img_path = PathBuf::from(format!("{}.png", stem));
        let diag_path = PathBuf::from(format!("{}_diag.txt", stem));
        let slice0_path = PathBuf::from(format!("{}_slice_0.png", stem));
        if !img_path.exists() && !diag_path.exists() && !slice0_path.exists() {
            return (stem, img_path, diag_path);
        }
    }
    let stem = format!("{}_01", base);
    (
        stem.clone(),
        PathBuf::from(format!("{}.png", stem)),
        PathBuf::from(format!("{}_diag.txt", stem)),
    )
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in body.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn handle_web_bridge_client(
    mut stream: TcpStream,
    bridge: Arc<Mutex<WebBridgeState>>,
    ctx: egui::Context,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));

    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    let mut header_end: Option<usize> = None;
    while buf.len() < 32768 {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
            }
        }
    }

    let Some(hdr_end) = header_end else {
        return;
    };

    let (method, path, content_len) = {
        let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]);
        let first_line = hdr_str.lines().next().unwrap_or("");
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();

        let mut content_len = 0usize;
        for line in hdr_str.lines().skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse::<usize>().unwrap_or(0).min(16384);
                }
            }
        }
        (method, path, content_len)
    };

    while buf.len() < hdr_end + content_len {
        match stream.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }

    let body_end = (hdr_end + content_len).min(buf.len());
    let body = String::from_utf8_lossy(&buf[hdr_end..body_end]).into_owned();
    let (path_only, query_str) = match path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path.as_str(), ""),
    };

    let resp_body = match (method.as_str(), path_only) {
        ("GET", "/poll") => {
            let query = parse_form(query_str);
            let tab_id = query.get("tab").map(|s| s.as_str()).unwrap_or("");
            let is_vis = query.get("vis").map(|s| s == "1").unwrap_or(true);
            let is_foc = query.get("foc").map(|s| s == "1").unwrap_or(false);

            let mut st = bridge.lock().unwrap();
            if st.pick_requested {
                let elapsed_ok = st
                    .pick_requested_at
                    .map(|t| t.elapsed() >= Duration::from_millis(350))
                    .unwrap_or(true);
                if is_vis && (is_foc || elapsed_ok) {
                    st.pick_requested = false;
                    st.pick_requested_at = None;
                    "cmd=pick\n".to_string()
                } else {
                    "cmd=idle\n".to_string()
                }
            } else {
                let is_target_tab = match (&st.selected_tab_id, tab_id.is_empty()) {
                    (Some(sel_id), false) => sel_id == tab_id,
                    _ => is_vis,
                };
                if is_target_tab {
                    if let Some(step) = st.scroll_step_css.take() {
                        let dir_str = match st.scroll_dir.take().unwrap_or(ScrollDirection::Vertical) {
                            ScrollDirection::Vertical => "vertical",
                            ScrollDirection::Horizontal => "horizontal",
                        };
                        let zoom_line = if st.zoom_mode { "\nzoom=1" } else { "" };
                        format!("cmd=scroll\nstep={:.2}\ndir={}{}\n", step, dir_str, zoom_line)
                    } else if st.active_capture {
                        if st.zoom_mode {
                            "cmd=active\nzoom=1\n".to_string()
                        } else {
                            "cmd=active\n".to_string()
                        }
                    } else {
                        "cmd=idle\n".to_string()
                    }
                } else {
                    "cmd=idle\n".to_string()
                }
            }
        }
        ("POST", "/select") => {
            let form = parse_form(&body);
            let tab_id = form
                .get("tabId")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let sel = WebSelection {
                doc_title: form.get("title").cloned().unwrap_or_default(),
                tag: form.get("tag").cloned().unwrap_or_else(|| "element".into()),
                left: form.get("left").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                top: form.get("top").and_then(|v| v.parse().ok()).unwrap_or(0.0),
                width: form.get("width").and_then(|v| v.parse().ok()).unwrap_or(400.0),
                height: form.get("height").and_then(|v| v.parse().ok()).unwrap_or(400.0),
                dpr: form.get("dpr").and_then(|v| v.parse().ok()).unwrap_or(1.0),
                inner_w: form.get("innerW").and_then(|v| v.parse().ok()).unwrap_or(1200.0),
                inner_h: form.get("innerH").and_then(|v| v.parse().ok()).unwrap_or(800.0),
                sb_vx: form.get("sbVX").and_then(|v| v.parse().ok()),
                sb_vy: form.get("sbVY").and_then(|v| v.parse().ok()),
                sb_hx: form.get("sbHX").and_then(|v| v.parse().ok()),
                sb_hy: form.get("sbHY").and_then(|v| v.parse().ok()),
            };
            {
                let mut st = bridge.lock().unwrap();
                st.pick_requested = false;
                st.pick_requested_at = None;
                st.pick_cancelled = false;
                st.selected_tab_id = tab_id;
                st.selected = Some(sel);
            }
            ctx.request_repaint();
            "ok\n".to_string()
        }
        ("POST", "/cancel_pick") => {
            {
                let mut st = bridge.lock().unwrap();
                st.pick_requested = false;
                st.pick_requested_at = None;
                st.pick_cancelled = true;
            }
            ctx.request_repaint();
            "ok\n".to_string()
        }
        ("POST", "/scrolled") => {
            let form = parse_form(&body);
            let moved = form.get("moved").map(|v| v == "1").unwrap_or(false);
            let at_end = form.get("atEnd").map(|v| v == "1").unwrap_or(false);
            bridge.lock().unwrap().scroll_reply = Some((moved, at_end));
            "ok\n".to_string()
        }
        _ => "ok\n".to_string(),
    };

    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp_body.len(),
        resp_body
    );
    let _ = stream.write_all(resp.as_bytes());
}

fn start_web_bridge_server(bridge: Arc<Mutex<WebBridgeState>>, ctx: egui::Context) {
    thread::spawn(move || {
        let Ok(listener) = TcpListener::bind("127.0.0.1:47821") else {
            return;
        };
        for stream in listener.incoming().flatten() {
            let bridge_c = bridge.clone();
            let ctx_c = ctx.clone();
            thread::spawn(move || {
                handle_web_bridge_client(stream, bridge_c, ctx_c);
            });
        }
    });
}

struct App {
    windows: Vec<WindowInfo>,
    selected: Option<usize>,
    selected_title: Option<String>,
    rect: Rect,
    direction: ScrollDirection,
    max_slices: usize,
    delay_ms: u64,
    status_pl: String,
    status_en: String,
    sel_start: Option<egui::Pos2>,
    sel_current: Option<egui::Pos2>,
    sel_rx: Option<Receiver<Result<DesktopSnapshot, String>>>,
    sel_texture: Option<egui::TextureHandle>,
    sel_monitor: Option<(i32, i32, u32, u32)>,
    saved_outer_rect: Option<egui::Rect>,
    saved_inner_size: Option<egui::Vec2>,
    result_path: Option<PathBuf>,
    mode: Mode,
    capture_rx: Option<Receiver<CaptureDone>>,
    capturing: bool,
    cancel_flag: Arc<AtomicBool>,
    dark_mode: bool,
    lang: Lang,
    hotkey_ctrl: bool,
    hotkey_alt: bool,
    hotkey_shift: bool,
    hotkey_vk: i32,
    hotkey_name: String,
    recording_hotkey: bool,
    prev_hotkey_down: bool,
    web_bridge: Arc<Mutex<WebBridgeState>>,
    web_selected: bool,
    web_dpr: f32,
    web_tag: String,
    web_doc_title: String,
    web_sb_vert: Option<(i32, i32)>,
    web_sb_horiz: Option<(i32, i32)>,
    show_web_info: bool,
    show_tips: bool,
    diag_enabled: bool,
    keep_slices: bool,
    pending_focus_frames: u8,
    did_initial_fit: bool,
    scroll_mode: u8,
    custom_forward: CustomKey,
    custom_backward: CustomKey,
    recording_custom: Option<CustomSlot>,
    last_valid_pos: Option<egui::Pos2>,
    last_saved_pos: Option<egui::Pos2>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let web_bridge = Arc::new(Mutex::new(WebBridgeState::default()));
        start_web_bridge_server(web_bridge.clone(), ctx.clone());
        let initial_pos = load_saved_window_pos().map(|[x, y]| egui::pos2(x, y));
        Self {
            windows: list_windows(),
            selected: None,
            selected_title: None,
            rect: Rect { x: 100, y: 100, w: 900, h: 600 },
            direction: ScrollDirection::Vertical,
            max_slices: 160,
            delay_ms: 400,
            status_pl: "Wybierz okno, zaznacz obszar albo element WWW. ESC = przerwij.".into(),
            status_en: "Select a window, area, or web element. ESC = cancel.".into(),
            sel_start: None,
            sel_current: None,
            sel_rx: None,
            sel_texture: None,
            sel_monitor: None,
            saved_outer_rect: None,
            saved_inner_size: None,
            result_path: None,
            mode: Mode::Normal,
            capture_rx: None,
            capturing: false,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            dark_mode: true,
            lang: Lang::Pl,
            hotkey_ctrl: true,
            hotkey_alt: false,
            hotkey_shift: false,
            hotkey_vk: 0x7B,
            hotkey_name: "F12".into(),
            recording_hotkey: false,
            prev_hotkey_down: false,
            web_bridge,
            web_selected: false,
            web_dpr: 1.0,
            web_tag: String::new(),
            web_doc_title: String::new(),
            web_sb_vert: None,
            web_sb_horiz: None,
            show_web_info: false,
            show_tips: false,
            diag_enabled: false,
            keep_slices: false,
            pending_focus_frames: 0,
            did_initial_fit: false,
            scroll_mode: 0,
            custom_forward: CustomKey::new(false, false, false, 0x22, "PageDown"),
            custom_backward: CustomKey::new(false, false, false, 0x21, "PageUp"),
            recording_custom: None,
            last_valid_pos: initial_pos,
            last_saved_pos: initial_pos,
        }
    }

    fn scroll_mode_name(&self, id: u8) -> &'static str {
        let (pl, en) = match id {
            1 => ("1. Scroll myszy (programy Windows, , strony www, czat)", "1. Mouse wheel (Windows programs, www pages, chat)"),
            2 => ("2. Wciśnięty LPM + ruch myszką", "2. Held LMB + mouse move"),
            3 => ("3. Strzałki prawo-lewo", "3. Right-Left arrows"),
            4 => ("4. Strzałki góra-dół", "4. Up-Down arrows"),
            5 => ("5. Klawisze PageUp-PageDown", "5. PageUp-PageDown keys"),
            6 => ("6. Shift + Spacja", "6. Shift + Space"),
            7 => ("7. Spacja", "7. Space"),
            8 => ("8. Shift + scroll myszy", "8. Shift + mouse wheel"),
            9 => ("9. Alt + strzałki prawo-lewo", "9. Alt + Right-Left arrows"),
            10 => ("10. Alt + strzałki góra-dół", "10. Alt + Up-Down arrows"),
            11 => ("11. Ctrl + strzałki prawo-lewo", "11. Ctrl + Right-Left arrows"),
            12 => ("12. Ctrl + strzałki góra-dół", "12. Ctrl + Up-Down arrows"),
            13 => ("13. Inne klawisze (własne)", "13. Custom keys"),
            14 => ("14. Gdy w programie scroll=zoom", "14. When scroll=zoom in program"),
            _ => (
                "0. Domyślny w programie (strony www, czat)",
                "0. Program default (www pages, chat)",
            ),
        };
        match self.lang {
            Lang::Pl => pl,
            Lang::En => en,
        }
    }

    fn current_scroll_mode(&self) -> ScrollMode {
        ScrollMode::from_id(
            self.scroll_mode,
            self.custom_forward.clone(),
            self.custom_backward.clone(),
        )
    }

    fn tr<'a>(&self, pl: &'a str, en: &'a str) -> &'a str {
        match self.lang {
            Lang::Pl => pl,
            Lang::En => en,
        }
    }

    fn set_status(&mut self, pl: impl Into<String>, en: impl Into<String>) {
        self.status_pl = pl.into();
        self.status_en = en.into();
    }

    fn current_status(&self) -> &str {
        match self.lang {
            Lang::Pl => &self.status_pl,
            Lang::En => &self.status_en,
        }
    }

    fn hotkey_label(&self) -> String {
        let mut parts = Vec::new();
        if self.hotkey_ctrl {
            parts.push("Ctrl");
        }
        if self.hotkey_alt {
            parts.push("Alt");
        }
        if self.hotkey_shift {
            parts.push("Shift");
        }
        parts.push(&self.hotkey_name);
        parts.join("+")
    }

    fn resolve_output_base_name(&self) -> String {
        if self.web_selected {
            let doc = self.web_doc_title.trim();
            if !doc.is_empty() {
                return doc.to_string();
            }
            if let Some(title) = &self.selected_title {
                return strip_browser_suffix(title).to_string();
            }
            return "strona_www".to_string();
        }

        if let Some(title) = &self.selected_title {
            let app_name = self
                .windows
                .iter()
                .find(|w| &w.title == title)
                .map(|w| w.app_name.clone())
                .unwrap_or_default();
            if !title.trim().is_empty() && (!app_name.trim().is_empty() || is_generic_runtime_app(&app_name)) {
                let stripped_title = strip_browser_suffix(title);
                if !stripped_title.trim().is_empty() {
                    return stripped_title.to_string();
                }
            }
            if !app_name.trim().is_empty() && !is_generic_runtime_app(&app_name) {
                if is_browser_app(&app_name) {
                    return strip_browser_suffix(title).to_string();
                }
                return strip_exe_suffix(&app_name).to_string();
            }
            if !title.trim().is_empty() {
                return strip_browser_suffix(title).to_string();
            }
        }

        if let Some(info) = get_window_info_for_rect(self.rect) {
            let app_name = info.app_name.trim();
            let title = info.title.trim();
            if !title.is_empty() && (!app_name.is_empty() || is_generic_runtime_app(app_name)) {
                let stripped_title = strip_browser_suffix(title);
                if !stripped_title.trim().is_empty() {
                    return stripped_title.to_string();
                }
            }
            if !app_name.is_empty() && !is_generic_runtime_app(app_name) {
                if is_browser_app(app_name) {
                    return strip_browser_suffix(title).to_string();
                }
                return strip_exe_suffix(app_name).to_string();
            }
            if !title.is_empty() {
                return strip_browser_suffix(title).to_string();
            }
        }

        "scrollshot".to_string()
    }

    fn use_window_as_rect(&mut self) {
        if let Some(idx) = self.selected {
            let w = &self.windows[idx];
            self.rect = Rect { x: w.x, y: w.y, w: w.w, h: w.h };
            let title = w.title.clone();
            self.selected_title = Some(title.clone());
            self.web_selected = false;
            self.web_tag.clear();
            self.web_doc_title.clear();
            self.web_sb_vert = None;
            self.web_sb_horiz = None;
            self.web_bridge.lock().unwrap().selected_tab_id = None;
            self.set_status(
                format!("Wybrano okno: {}", title),
                format!("Selected window: {}", title),
            );
        }
    }

    fn save_current_geometry(&mut self, ctx: &egui::Context) {
        let (outer, inner) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
        if let Some(r) = outer {
            if r.min.x > -4000.0 && r.min.y > -4000.0 {
                self.saved_outer_rect = Some(r);
            }
        }
        if let Some(r) = inner {
            if r.width() > 300.0 && r.height() > 300.0 {
                self.saved_inner_size = Some(r.size());
            }
        }
    }

    fn begin_area_selection(&mut self, ctx: &egui::Context) {
        if self.capturing || self.mode != Mode::Normal {
            return;
        }
        self.save_current_geometry(ctx);
        let outer = ctx.input(|i| i.viewport().outer_rect);
        let ppp = ctx.pixels_per_point();
        let (cx, cy) = match outer {
            Some(r) => ((r.center().x * ppp) as i32, (r.center().y * ppp) as i32),
            None => (100, 100),
        };

        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-20000.0, -20000.0)));
        self.mode = Mode::WaitingSelectionSnapshot;
        self.sel_start = None;
        self.sel_current = None;

        let (tx, rx) = channel();
        self.sel_rx = Some(rx);
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(220));
            let res = capture_monitor_at(cx, cy).map_err(|e| e.to_string());
            let _ = tx.send(res);
            ctx_clone.request_repaint();
        });
    }

    fn begin_web_pick(&mut self, ctx: &egui::Context) {
        if self.capturing || self.mode != Mode::Normal {
            return;
        }
        self.windows = list_windows();
        let browser_title = self
            .selected_title
            .as_ref()
            .filter(|t| {
                self.windows
                    .iter()
                    .any(|w| &w.title == *t && is_browser_app(&w.app_name))
            })
            .cloned()
            .or_else(find_first_browser_window);

        let Some(b_title) = browser_title else {
            self.set_status(
                "Nie znaleziono otwartego okna przeglądarki.",
                "No open browser window found.",
            );
            return;
        };

        self.save_current_geometry(ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-20000.0, -20000.0)));
        {
            let mut st = self.web_bridge.lock().unwrap();
            st.selected = None;
            st.pick_cancelled = false;
            st.pick_requested = true;
            st.pick_requested_at = Some(Instant::now());
        }
        clear_global_esc();
        if !activate_browser_for_pick(&b_title) {
            if let Some(fallback) = find_first_browser_window() {
                let _ = activate_browser_for_pick(&fallback);
            }
        }
        self.mode = Mode::WaitingWebPick;
        self.set_status(
            "Wybierz element w przeglądarce (najedź i kliknij, ESC = anuluj)...",
            "Pick an element in the browser (hover and click, ESC = cancel)...",
        );
    }

    fn fit_window_to_work_area(&self, ctx: &egui::Context, pos: egui::Pos2, size: egui::Vec2) -> (egui::Pos2, egui::Vec2) {
        let ppp = ctx.pixels_per_point().max(0.5);
        let Some(wr) = get_work_area_rect() else {
            return (pos, size);
        };
        let wx0 = wr.x as f32 / ppp;
        let wy0 = wr.y as f32 / ppp;
        let wx1 = (wr.x + wr.w as i32) as f32 / ppp;
        let wy1 = (wr.y + wr.h as i32) as f32 / ppp;
        let max_w = (wx1 - wx0 - 16.0).max(640.0);
        let max_h = (wy1 - wy0 - 44.0).max(480.0);
        let clamped_size = egui::vec2(size.x.min(max_w), size.y.min(max_h));
        let max_x = (wx1 - clamped_size.x - 12.0).max(wx0);
        let max_y = (wy1 - clamped_size.y - 38.0).max(wy0);
        let clamped_pos = egui::pos2(
            pos.x.clamp(wx0, max_x),
            pos.y.clamp(wy0, max_y),
        );
        (clamped_pos, clamped_size)
    }

    fn restore_main_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
        let desired_size = self.saved_inner_size.unwrap_or_else(|| egui::vec2(1040.0, 910.0));
        let desired_pos = self
            .saved_outer_rect
            .map(|r| r.min)
            .or(self.last_valid_pos)
            .unwrap_or_else(|| egui::pos2(100.0, 20.0));
        let (pos, size) = self.fit_window_to_work_area(ctx, desired_pos, desired_size);

        let currently_offscreen = ctx
            .input(|i| i.viewport().outer_rect)
            .map(|r| r.min.x < -5000.0)
            .unwrap_or(true);
        if currently_offscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.pending_focus_frames = 2;
    }

    fn exit_selecting_mode(&mut self, ctx: &egui::Context) {
        self.mode = Mode::Normal;
        self.sel_start = None;
        self.sel_current = None;
        self.sel_texture = None;
        self.sel_monitor = None;
        self.sel_rx = None;
        self.restore_main_window(ctx);
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        if self.capturing {
            return;
        }
        self.capturing = true;
        self.recording_hotkey = false;
        self.recording_custom = None;
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel_flag.clone();

        self.save_current_geometry(ctx);
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-20000.0, -20000.0)));

        let dir = self.direction;
        let scroll_mode = self.current_scroll_mode();
        let is_zoom_mode = scroll_mode.is_scroll_is_zoom();

        {
            let mut st = self.web_bridge.lock().unwrap();
            st.active_capture = true;
            st.zoom_mode = is_zoom_mode;
        }

        let mode_name = self.scroll_mode_name(self.scroll_mode).to_string();
        if self.web_selected {
            match dir {
                ScrollDirection::Vertical => self.set_status(
                    "Chowam okno, aktywuję cel, przewijam pionowo (skrypt WWW) i sklejam... ESC = przerwij w dowolnym momencie",
                    "Hiding window, activating target, scrolling vertically (web script) and stitching... ESC = cancel anytime",
                ),
                ScrollDirection::Horizontal => self.set_status(
                    "Chowam okno, aktywuję cel, przewijam poziomo (skrypt WWW) i sklejam... ESC = przerwij w dowolnym momencie",
                    "Hiding window, activating target, scrolling horizontally (web script) and stitching... ESC = cancel anytime",
                ),
            }
        } else {
            match dir {
                ScrollDirection::Vertical => self.set_status(
                    format!("Chowam okno, aktywuję cel, przewijam pionowo i sklejam... Tryb: {} ESC = przerwij w dowolnym momencie", mode_name),
                    format!("Hiding window, activating target, scrolling vertically and stitching... Mode: {} ESC = cancel anytime", mode_name),
                ),
                ScrollDirection::Horizontal => self.set_status(
                    format!("Chowam okno, aktywuję cel, przewijam poziomo i sklejam... Tryb: {} ESC = przerwij w dowolnym momencie", mode_name),
                    format!("Hiding window, activating target, scrolling horizontally and stitching... Mode: {} ESC = cancel anytime", mode_name),
                ),
            }
        }

        let base_name = self.resolve_output_base_name();
        let (stem, img_path, diag_path) = next_versioned_paths(&base_name);
        let screen_res = get_screen_resolution_at(self.rect);
        let diag_opts = if self.diag_enabled {
            Some(stitch::DiagOptions {
                path: diag_path,
                screen_res,
            })
        } else {
            None
        };
        let keep_slices = self.keep_slices;
        let slice_prefix = if keep_slices { Some(stem) } else { None };

        let (tx, rx) = channel();
        self.capture_rx = Some(rx);
        let rect = self.rect;
        let max_slices = self.max_slices;
        let delay_ms = self.delay_ms;
        let window_title = self.selected_title.clone();
        let web_selected = self.web_selected;
        let web_dpr = self.web_dpr;
        let web_sb_pos = match dir {
            ScrollDirection::Vertical => self.web_sb_vert,
            ScrollDirection::Horizontal => self.web_sb_horiz,
        };
        let bridge = self.web_bridge.clone();
        let ctx_clone = ctx.clone();
        let scroll_mode_for_thread = scroll_mode;

        thread::spawn(move || {
            clear_global_esc();
            if sleep_cancellable(450, &cancel) {
                {
                    let mut st = bridge.lock().unwrap();
                    st.active_capture = false;
                    st.zoom_mode = false;
                }
                stitch::write_error_diag(diag_opts.as_ref(), "Przerwano ESC przed startem");
                let _ = tx.send(CaptureDone::Err("Przerwano ESC".into()));
                ctx_clone.request_repaint();
                return;
            }
            if let Some(title) = &window_title {
                if web_selected {
                    activate_browser_for_pick(title);
                } else {
                    activate_window_by_title(title);
                }
            } else {
                activate_window_for_rect(rect);
            }
            if sleep_cancellable(400, &cancel) {
                {
                    let mut st = bridge.lock().unwrap();
                    st.active_capture = false;
                    st.zoom_mode = false;
                }
                stitch::write_error_diag(diag_opts.as_ref(), "Przerwano ESC podczas aktywacji okna");
                let _ = tx.send(CaptureDone::Err("Przerwano ESC".into()));
                ctx_clone.request_repaint();
                return;
            }

            let slice_pref = slice_prefix.as_deref();
            let capture_res = if web_selected {
                capture_web_scrolling(
                    rect,
                    web_dpr,
                    web_sb_pos,
                    max_slices,
                    delay_ms,
                    dir,
                    slice_pref,
                    &bridge,
                    &cancel,
                )
            } else if let Some(title) = &window_title {
                capture_scrolling_window(
                    title,
                    rect,
                    max_slices,
                    delay_ms,
                    0.55,
                    dir,
                    scroll_mode_for_thread.clone(),
                    slice_pref,
                    &cancel,
                )
            } else {
                capture_scrolling(
                    rect,
                    max_slices,
                    delay_ms,
                    0.55,
                    dir,
                    scroll_mode_for_thread.clone(),
                    slice_pref,
                    &cancel,
                )
            };

            {
                let mut st = bridge.lock().unwrap();
                st.active_capture = false;
                st.zoom_mode = false;
            }

            let done = match capture_res {
                Ok(slices) => {
                    let _ = tx.send(CaptureDone::ShowWindow);
                    ctx_clone.request_repaint();
                    let cfg = stitch::StitchConfig::default();
                    let stitched = if !web_selected && scroll_mode_for_thread.is_scroll_is_zoom() {
                        stitch::stitch_slices_zoom(slices, cfg, dir, diag_opts.as_ref())
                    } else {
                        stitch::stitch_slices(slices, cfg, dir, diag_opts.as_ref())
                    };
                    if !keep_slices {
                        stitch::cleanup_slice_files();
                    }
                    match stitched {
                        Some(img) => CaptureDone::Full(img, img_path),
                        None => CaptureDone::Err("Nie udało się skleić".into()),
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    stitch::write_error_diag(diag_opts.as_ref(), &msg);
                    if !keep_slices {
                        stitch::cleanup_slice_files();
                    }
                    CaptureDone::Err(msg)
                }
            };
            let _ = tx.send(done);
            ctx_clone.request_repaint();
        });
    }
}

fn egui_key_to_vk(key: egui::Key) -> Option<(i32, &'static str)> {
    match key {
        egui::Key::F1 => Some((0x70, "F1")),
        egui::Key::F2 => Some((0x71, "F2")),
        egui::Key::F3 => Some((0x72, "F3")),
        egui::Key::F4 => Some((0x73, "F4")),
        egui::Key::F5 => Some((0x74, "F5")),
        egui::Key::F6 => Some((0x75, "F6")),
        egui::Key::F7 => Some((0x76, "F7")),
        egui::Key::F8 => Some((0x77, "F8")),
        egui::Key::F9 => Some((0x78, "F9")),
        egui::Key::F10 => Some((0x79, "F10")),
        egui::Key::F11 => Some((0x7A, "F11")),
        egui::Key::F12 => Some((0x7B, "F12")),
        egui::Key::A => Some((0x41, "A")),
        egui::Key::B => Some((0x42, "B")),
        egui::Key::C => Some((0x43, "C")),
        egui::Key::D => Some((0x44, "D")),
        egui::Key::E => Some((0x45, "E")),
        egui::Key::F => Some((0x46, "F")),
        egui::Key::G => Some((0x47, "G")),
        egui::Key::H => Some((0x48, "H")),
        egui::Key::I => Some((0x49, "I")),
        egui::Key::J => Some((0x4A, "J")),
        egui::Key::K => Some((0x4B, "K")),
        egui::Key::L => Some((0x4C, "L")),
        egui::Key::M => Some((0x4D, "M")),
        egui::Key::N => Some((0x4E, "N")),
        egui::Key::O => Some((0x4F, "O")),
        egui::Key::P => Some((0x50, "P")),
        egui::Key::Q => Some((0x51, "Q")),
        egui::Key::R => Some((0x52, "R")),
        egui::Key::S => Some((0x53, "S")),
        egui::Key::T => Some((0x54, "T")),
        egui::Key::U => Some((0x55, "U")),
        egui::Key::V => Some((0x56, "V")),
        egui::Key::W => Some((0x57, "W")),
        egui::Key::X => Some((0x58, "X")),
        egui::Key::Y => Some((0x59, "Y")),
        egui::Key::Z => Some((0x5A, "Z")),
        egui::Key::Num0 => Some((0x30, "0")),
        egui::Key::Num1 => Some((0x31, "1")),
        egui::Key::Num2 => Some((0x32, "2")),
        egui::Key::Num3 => Some((0x33, "3")),
        egui::Key::Num4 => Some((0x34, "4")),
        egui::Key::Num5 => Some((0x35, "5")),
        egui::Key::Num6 => Some((0x36, "6")),
        egui::Key::Num7 => Some((0x37, "7")),
        egui::Key::Num8 => Some((0x38, "8")),
        egui::Key::Num9 => Some((0x39, "9")),
        egui::Key::Space => Some((0x20, "Space")),
        egui::Key::ArrowLeft => Some((0x25, "Left")),
        egui::Key::ArrowUp => Some((0x26, "Up")),
        egui::Key::ArrowRight => Some((0x27, "Right")),
        egui::Key::ArrowDown => Some((0x28, "Down")),
        egui::Key::Tab => Some((0x09, "Tab")),
        egui::Key::Enter => Some((0x0D, "Enter")),
        egui::Key::Backspace => Some((0x08, "Backspace")),
        egui::Key::Insert => Some((0x2D, "Insert")),
        egui::Key::Delete => Some((0x2E, "Delete")),
        egui::Key::Home => Some((0x24, "Home")),
        egui::Key::End => Some((0x23, "End")),
        egui::Key::PageUp => Some((0x21, "PageUp")),
        egui::Key::PageDown => Some((0x22, "PageDown")),
        _ => None,
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(pos) = self.last_valid_pos {
            save_window_pos(pos);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.pending_focus_frames > 0 {
            self.pending_focus_frames -= 1;
            if self.pending_focus_frames == 0 {
                focus_scrollshot_window();
            } else {
                ctx.request_repaint();
            }
        }

        if !self.did_initial_fit && self.mode == Mode::Normal && !self.capturing {
            let (outer, inner) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect));
            if let (Some(out_r), Some(in_r)) = (outer, inner) {
                self.did_initial_fit = true;
                let (fit_pos, fit_size) = self.fit_window_to_work_area(ctx, out_r.min, in_r.size());
                if (fit_size.x - in_r.width()).abs() > 2.0 || (fit_size.y - in_r.height()).abs() > 2.0 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(fit_size));
                }
                if (fit_pos.x - out_r.min.x).abs() > 2.0 || (fit_pos.y - out_r.min.y).abs() > 2.0 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(fit_pos));
                }
            }
        }

        if self.mode == Mode::Normal && !self.capturing {
            if let Some(outer) = ctx.input(|i| i.viewport().outer_rect) {
                let p = outer.min;
                if p.x.is_finite()
                    && p.y.is_finite()
                    && p.x > -4000.0
                    && p.x < 12000.0
                    && p.y > -4000.0
                    && p.y < 12000.0
                {
                    self.last_valid_pos = Some(p);
                    let changed = self
                        .last_saved_pos
                        .map(|old| (old.x - p.x).abs() > 1.0 || (old.y - p.y).abs() > 1.0)
                        .unwrap_or(true);
                    if changed {
                        save_window_pos(p);
                        self.last_saved_pos = Some(p);
                    }
                }
            }
        }

        let (web_sel, web_cancelled) = {
            let mut st = self.web_bridge.lock().unwrap();
            (st.selected.take(), std::mem::take(&mut st.pick_cancelled))
        };

        if let Some(sel) = web_sel {
            let resolved = resolve_web_selection(&sel);
            self.rect = resolved.rect;
            self.selected_title = resolved.win_title;
            self.selected = None;
            self.web_selected = true;
            self.web_dpr = sel.dpr;
            self.web_tag = sel.tag.clone();
            self.web_doc_title = sel.doc_title.clone();
            self.web_sb_vert = Some(resolved.sb_vert);
            self.web_sb_horiz = Some(resolved.sb_horiz);
            self.mode = Mode::Normal;
            self.restore_main_window(ctx);
            self.set_status(
                format!("Wybrano element WWW: {} ({}×{})", sel.tag, resolved.rect.w, resolved.rect.h),
                format!("Selected web element: {} ({}×{})", sel.tag, resolved.rect.w, resolved.rect.h),
            );
        } else if web_cancelled && self.mode == Mode::WaitingWebPick {
            self.mode = Mode::Normal;
            self.restore_main_window(ctx);
            self.set_status("Anulowano wybór elementu WWW.", "Web element picking cancelled.");
        }

        if self.mode == Mode::WaitingWebPick {
            if is_global_esc_pressed() {
                {
                    let mut st = self.web_bridge.lock().unwrap();
                    st.pick_requested = false;
                    st.pick_requested_at = None;
                }
                self.mode = Mode::Normal;
                self.restore_main_window(ctx);
                self.set_status(
                    "Anulowano wybór elementu WWW (ESC).",
                    "Web element picking cancelled (ESC).",
                );
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            return;
        }

        if self.recording_hotkey {
            let mut captured: Option<(bool, bool, bool, i32, String)> = None;
            let mut cancelled = false;
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key { key, pressed: true, modifiers, .. } = ev {
                        if *key == egui::Key::Escape {
                            cancelled = true;
                            break;
                        }
                        if let Some((vk, name)) = egui_key_to_vk(*key) {
                            captured = Some((
                                modifiers.ctrl || modifiers.command,
                                modifiers.alt,
                                modifiers.shift,
                                vk,
                                name.to_string(),
                            ));
                            break;
                        }
                    }
                }
            });
            if cancelled {
                self.recording_hotkey = false;
                self.set_status("Anulowano zmianę skrótu.", "Shortcut change cancelled.");
            } else if let Some((mut c, mut a, mut s, vk, name)) = captured {
                if vk == 0x10 { s = false; }
                if vk == 0x11 { c = false; }
                if vk == 0x12 { a = false; }
                self.hotkey_ctrl = c;
                self.hotkey_alt = a;
                self.hotkey_shift = s;
                self.hotkey_vk = vk;
                self.hotkey_name = name;
                self.recording_hotkey = false;
                self.prev_hotkey_down = true;
                let lbl = self.hotkey_label();
                self.set_status(
                    format!("Ustawiono skrót START: {}", lbl),
                    format!("START shortcut set to: {}", lbl),
                );
            }
        }

        if let Some(slot) = self.recording_custom {
            let mut captured: Option<(bool, bool, bool, i32, String)> = None;
            let mut cancelled = false;
            ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key { key, pressed: true, modifiers, .. } = ev {
                        if *key == egui::Key::Escape {
                            cancelled = true;
                            break;
                        }
                        if let Some((vk, name)) = egui_key_to_vk(*key) {
                            captured = Some((
                                modifiers.ctrl || modifiers.command,
                                modifiers.alt,
                                modifiers.shift,
                                vk,
                                name.to_string(),
                            ));
                            break;
                        }
                    }
                }
            });
            if cancelled {
                self.recording_custom = None;
                self.set_status(
                    "Anulowano zmianę własnego klawisza.",
                    "Custom key change cancelled.",
                );
            } else if let Some((mut c, mut a, mut s, vk, name)) = captured {
                if vk == 0x10 { s = false; }
                if vk == 0x11 { c = false; }
                if vk == 0x12 { a = false; }
                let key = CustomKey::new(c, a, s, vk, name);
                let lbl = key.label();
                match slot {
                    CustomSlot::Forward => self.custom_forward = key,
                    CustomSlot::Backward => self.custom_backward = key,
                }
                self.recording_custom = None;
                self.prev_hotkey_down = true;
                self.set_status(
                    format!("Ustawiono własny klawisz: {}", lbl),
                    format!("Custom key set to: {}", lbl),
                );
            }
        }

        if !self.recording_hotkey
            && self.recording_custom.is_none()
            && self.mode == Mode::Normal
            && !self.capturing
        {
            let down = is_global_hotkey_down(
                self.hotkey_ctrl,
                self.hotkey_alt,
                self.hotkey_shift,
                self.hotkey_vk,
            );
            let triggered = down && !self.prev_hotkey_down;
            self.prev_hotkey_down = down;
            if triggered {
                self.start_capture(ctx);
            }
        }

        if self.capturing && self.cancel_flag.load(Ordering::Relaxed) {
            self.set_status(
                "Przerywam (ESC) - kończę i sklejam...",
                "Cancelling (ESC) - finishing and stitching...",
            );
        }

        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && !self.recording_hotkey
            && self.recording_custom.is_none()
        {
            if self.capturing {
                self.cancel_flag.store(true, Ordering::SeqCst);
                self.set_status("Przerywam (ESC)...", "Cancelling (ESC)...");
            } else if self.mode == Mode::Selecting || self.mode == Mode::WaitingSelectionSnapshot {
                self.exit_selecting_mode(ctx);
                self.set_status("Anulowano zaznaczanie (ESC).", "Selection cancelled (ESC).");
                return;
            }
        }

        if self.mode == Mode::WaitingSelectionSnapshot {
            if let Some(rx) = &self.sel_rx {
                match rx.try_recv() {
                    Ok(Ok(snap)) => {
                        self.sel_rx = None;
                        let mw = snap.img.width();
                        let mh = snap.img.height();
                        let color_img = egui::ColorImage::from_rgba_unmultiplied(
                            [mw as usize, mh as usize],
                            snap.img.as_raw(),
                        );
                        self.sel_texture = Some(ctx.load_texture(
                            "desktop_sel",
                            color_img,
                            egui::TextureOptions::NEAREST,
                        ));
                        self.sel_monitor = Some((snap.mx, snap.my, mw, mh));

                        let ppp = ctx.pixels_per_point();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                            snap.mx as f32 / ppp,
                            snap.my as f32 / ppp,
                        )));
                        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                            mw as f32 / ppp,
                            mh as f32 / ppp,
                        )));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.mode = Mode::Selecting;
                    }
                    Ok(Err(e)) => {
                        self.sel_rx = None;
                        self.exit_selecting_mode(ctx);
                        self.set_status(
                            format!("Błąd zrzutu do zaznaczania: {e}"),
                            format!("Snapshot error: {e}"),
                        );
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        ctx.request_repaint_after(Duration::from_millis(30));
                    }
                    Err(_) => {
                        self.sel_rx = None;
                        self.exit_selecting_mode(ctx);
                    }
                }
            }
            return;
        }

        if self.mode == Mode::Selecting {
            let mut finish_selection = false;
            let hint_text = self
                .tr(
                    "Przeciągnij myszką prostokąt wokół wybranego obszaru. ESC = anuluj.",
                    "Drag a rectangle around the target area. ESC = cancel.",
                )
                .to_string();

            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    let screen_rect = ui.max_rect();
                    if let Some(tex) = &self.sel_texture {
                        ui.painter().image(
                            tex.id(),
                            screen_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    }
                    ui.painter().rect_filled(
                        screen_rect,
                        0.0,
                        egui::Color32::from_black_alpha(90),
                    );

                    let resp = ui.interact(
                        screen_rect,
                        ui.id().with("area_sel_drag"),
                        egui::Sense::drag(),
                    );
                    if resp.drag_started() {
                        self.sel_start = resp
                            .interact_pointer_pos()
                            .or_else(|| ctx.input(|i| i.pointer.interact_pos()));
                        self.sel_current = self.sel_start;
                    }
                    if resp.dragged() {
                        if let Some(p) = resp
                            .interact_pointer_pos()
                            .or_else(|| ctx.input(|i| i.pointer.interact_pos()))
                        {
                            self.sel_current = Some(p);
                        }
                    }
                    if resp.drag_stopped() {
                        if let Some(p) = resp
                            .interact_pointer_pos()
                            .or_else(|| ctx.input(|i| i.pointer.interact_pos()))
                        {
                            self.sel_current = Some(p);
                        }
                        finish_selection = true;
                    }

                    if let (Some(a), Some(b)) = (self.sel_start, self.sel_current) {
                        let sel_rect = egui::Rect::from_two_pos(a, b).intersect(screen_rect);
                        if let Some(tex) = &self.sel_texture {
                            let uv = egui::Rect::from_min_max(
                                egui::pos2(
                                    (sel_rect.min.x - screen_rect.min.x) / screen_rect.width().max(1.0),
                                    (sel_rect.min.y - screen_rect.min.y) / screen_rect.height().max(1.0),
                                ),
                                egui::pos2(
                                    (sel_rect.max.x - screen_rect.min.x) / screen_rect.width().max(1.0),
                                    (sel_rect.max.y - screen_rect.min.y) / screen_rect.height().max(1.0),
                                ),
                            );
                            ui.painter().image(tex.id(), sel_rect, uv, egui::Color32::WHITE);
                        }
                        ui.painter().rect_stroke(
                            sel_rect,
                            0.0,
                            egui::Stroke::new(3.0_f32, egui::Color32::YELLOW),
                        );
                    }

                    let pointer_pos = ctx
                        .input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()));
                    if let (Some(p), Some(tex), Some((mx, my, mw, mh))) =
                        (pointer_pos, &self.sel_texture, self.sel_monitor)
                    {
                        if screen_rect.contains(p) {
                            let loupe_size = 180.0_f32;
                            let zoom = 4.0_f32;
                            let label_h = 26.0_f32;
                            let offset = 24.0_f32;

                            let lx = if p.x + offset + loupe_size > screen_rect.max.x - 8.0 {
                                p.x - offset - loupe_size
                            } else {
                                p.x + offset
                            };
                            let ly = if p.y + offset + loupe_size + label_h > screen_rect.max.y - 8.0 {
                                p.y - offset - loupe_size - label_h
                            } else {
                                p.y + offset
                            };
                            let loupe_rect = egui::Rect::from_min_size(
                                egui::pos2(lx, ly),
                                egui::vec2(loupe_size, loupe_size),
                            );

                            let sw = screen_rect.width().max(1.0);
                            let sh = screen_rect.height().max(1.0);
                            let u = (p.x - screen_rect.min.x) / sw;
                            let v = (p.y - screen_rect.min.y) / sh;
                            let half_u = (loupe_size / (2.0 * zoom)) / sw;
                            let half_v = (loupe_size / (2.0 * zoom)) / sh;
                            let uv = egui::Rect::from_min_max(
                                egui::pos2(u - half_u, v - half_v),
                                egui::pos2(u + half_u, v + half_v),
                            );

                            let painter = ui.painter();
                            painter.rect_filled(loupe_rect, 0.0, egui::Color32::BLACK);
                            painter.image(tex.id(), loupe_rect, uv, egui::Color32::WHITE);

                            let c = loupe_rect.center();
                            let cross_color = egui::Color32::from_rgba_unmultiplied(255, 60, 60, 210);
                            painter.line_segment(
                                [egui::pos2(loupe_rect.min.x, c.y), egui::pos2(loupe_rect.max.x, c.y)],
                                egui::Stroke::new(1.0_f32, cross_color),
                            );
                            painter.line_segment(
                                [egui::pos2(c.x, loupe_rect.min.y), egui::pos2(c.x, loupe_rect.max.y)],
                                egui::Stroke::new(1.0_f32, cross_color),
                            );
                            painter.rect_stroke(
                                loupe_rect,
                                0.0,
                                egui::Stroke::new(2.0_f32, egui::Color32::YELLOW),
                            );

                            let sx = mw as f32 / sw;
                            let sy = mh as f32 / sh;
                            let px = mx + ((p.x - screen_rect.min.x) * sx).round() as i32;
                            let py = my + ((p.y - screen_rect.min.y) * sy).round() as i32;
                            let info = if let (Some(a), Some(b)) = (self.sel_start, self.sel_current) {
                                let r = egui::Rect::from_two_pos(a, b).intersect(screen_rect);
                                let rw = (r.width() * sx).round() as u32;
                                let rh = (r.height() * sy).round() as u32;
                                format!("{},{}  |  {}x{} px", px, py, rw, rh)
                            } else {
                                format!("{},{} px", px, py)
                            };

                            let info_rect = egui::Rect::from_min_size(
                                egui::pos2(loupe_rect.min.x, loupe_rect.max.y),
                                egui::vec2(loupe_size, label_h),
                            );
                            painter.rect_filled(info_rect, 0.0, egui::Color32::from_black_alpha(220));
                            painter.text(
                                info_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                info,
                                egui::FontId::monospace(14.0),
                                egui::Color32::YELLOW,
                            );
                        }
                    }

                    egui::Area::new(egui::Id::new("sel_hint"))
                        .fixed_pos(egui::pos2(20.0, 20.0))
                        .interactable(false)
                        .show(ctx, |ui| {
                            egui::Frame::none()
                                .fill(egui::Color32::from_black_alpha(200))
                                .inner_margin(10.0)
                                .rounding(6.0)
                                .show(ui, |ui| {
                                    ui.colored_label(egui::Color32::YELLOW, &hint_text);
                                });
                        });

                    if finish_selection {
                        if let (Some(a), Some(b), Some((mx, my, mw, mh))) =
                            (self.sel_start, self.sel_current, self.sel_monitor)
                        {
                            let sel_rect = egui::Rect::from_two_pos(a, b).intersect(screen_rect);
                            let sx = mw as f32 / screen_rect.width().max(1.0);
                            let sy = mh as f32 / screen_rect.height().max(1.0);
                            let x = mx + ((sel_rect.min.x - screen_rect.min.x) * sx).round() as i32;
                            let y = my + ((sel_rect.min.y - screen_rect.min.y) * sy).round() as i32;
                            let w = (sel_rect.width() * sx).round() as u32;
                            let h = (sel_rect.height() * sy).round() as u32;
                            if w > 30 && h > 30 {
                                self.rect = Rect { x, y, w, h };
                                self.selected = None;
                                self.selected_title = None;
                                self.web_selected = false;
                                self.web_tag.clear();
                                self.web_doc_title.clear();
                                self.web_sb_vert = None;
                                self.web_sb_horiz = None;
                                self.web_bridge.lock().unwrap().selected_tab_id = None;
                                self.set_status(
                                    format!("Zaznaczono obszar {}×{} przy {},{}", w, h, x, y),
                                    format!("Selected area {}×{} at {},{}", w, h, x, y),
                                );
                            } else {
                                self.set_status(
                                    "Zaznaczony obszar był za mały.",
                                    "Selected area was too small.",
                                );
                            }
                        }
                    }
                });

            if finish_selection {
                self.exit_selecting_mode(ctx);
            }
            return;
        }

        if let Some(rx) = &self.capture_rx {
            match rx.try_recv() {
                Ok(CaptureDone::ShowWindow) => {
                    self.restore_main_window(ctx);
                    self.set_status(
                        "Koniec przewijania - sklejam...",
                        "Scrolling finished - stitching...",
                    );
                }
                Ok(done) => {
                    self.capture_rx = None;
                    self.capturing = false;
                    self.restore_main_window(ctx);
                    let was_cancelled = self.cancel_flag.load(Ordering::SeqCst);
                    match done {
                        CaptureDone::Full(img, path) => {
                            if img.save(&path).is_ok() {
                                self.result_path = Some(path);
                                if was_cancelled {
                                    self.set_status(
                                        format!(
                                            "Przerwano ESC - zapisano częściowy wynik: {}×{}",
                                            img.width(),
                                            img.height()
                                        ),
                                        format!(
                                            "Cancelled (ESC) - saved partial result: {}×{}",
                                            img.width(),
                                            img.height()
                                        ),
                                    );
                                } else {
                                    self.set_status(
                                        format!("Gotowe! Rozmiar: {}×{}", img.width(), img.height()),
                                        format!("Done! Size: {}×{}", img.width(), img.height()),
                                    );
                                }
                            } else {
                                self.set_status("Błąd zapisu obrazu.", "Failed to save image.");
                            }
                        }
                        CaptureDone::Err(e) => {
                            if was_cancelled {
                                self.set_status("Przerwano ESC.", "Cancelled (ESC).");
                            } else {
                                self.set_status(format!("Błąd: {e}"), format!("Error: {e}"));
                            }
                        }
                        CaptureDone::ShowWindow => {}
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => {
                    self.capture_rx = None;
                    self.capturing = false;
                    self.restore_main_window(ctx);
                }
            }
        }

        if self.show_web_info {
            let mut open = self.show_web_info;
            let title = self.tr(
                "Info: Wybór elementu WWW (Tampermonkey)",
                "Info: Web Element Picker (Tampermonkey)",
            );
            egui::Window::new(title)
                .open(&mut open)
                .resizable(false)
                .collapsible(false)
                .default_width(640.0)
                .show(ctx, |ui| {
                    if self.lang == Lang::Pl {
                        ui.label("Aby działało podświetlanie i przewijanie elementów na stronach WWW:");
                        ui.add_space(4.0);
                        ui.label("1. Zainstaluj w przeglądarce rozszerzenie Tampermonkey (Opera / Chrome / Edge / Firefox).");
                        ui.label("2. W ustawieniach rozszerzeń przeglądarki włącz „Tryb dewelopera” / „Zezwalaj na skrypty użytkownika”.");
                        ui.label("3. Dodaj w Tampermonkey skrypt „scrollshot_web.user.js”.");
                        ui.label("4. Przy pierwszym komunikacie Tampermonkey kliknij „Zezwalaj zawsze” na połączenie z 127.0.0.1.");
                        ui.add_space(6.0);
                        ui.label("Jak używać:");
                        ui.label("• Możesz kliknąć „Wybierz element WWW...” tutaj albo wybrać polecenie z menu Tampermonkey w przeglądarce.");
                        ui.label("• Najedź myszką na przewijany obiekt na stronie (podświetli się ramką) i kliknij go (PPM / ESC anuluje).");
                        ui.label("• Następnie kliknij Start (lub skrót START) — skrypt sam przewinie dokładnie ten obiekt.");
                    } else {
                        ui.label("Requirements for highlighting and scrolling web elements:");
                        ui.add_space(4.0);
                        ui.label("1. Install the Tampermonkey extension in your browser (Opera / Chrome / Edge / Firefox).");
                        ui.label("2. Enable Developer Mode / \"Allow User Scripts\" in your browser's extension settings.");
                        ui.label("3. Add the \"scrollshot_web.user.js\" script in Tampermonkey.");
                        ui.label("4. On first prompt from Tampermonkey, click \"Always allow\" for connecting to 127.0.0.1.");
                        ui.add_space(6.0);
                        ui.label("How to use:");
                        ui.label("• Click \"Pick Web Element...\" here or run it directly from the Tampermonkey menu in the browser.");
                        ui.label("• Hover over any scrollable element on the page (it will highlight) and click it (RMB / ESC cancels).");
                        ui.label("• Then press Start (or the START shortcut) — the script will scroll that exact element.");
                    }
                    ui.add_space(8.0);
                    if ui.button(self.tr("Zamknij", "Close")).clicked() {
                        self.show_web_info = false;
                    }
                });
            self.show_web_info &= open;
        }

        if self.show_tips {
            let mut open = self.show_tips;
            let title = self.tr("PORADY — ScrollShot", "TIPS — ScrollShot");
            let screen = ctx.screen_rect();
            let tips_pos = screen.min + egui::vec2(4.0, 4.0);
            let tips_size = egui::vec2(
                (screen.width() - 8.0).max(400.0),
                (screen.height() - 42.0).max(280.0),
            );
            egui::Window::new(title)
                .id(egui::Id::new((
                    "tips_window",
                    screen.width().round() as i32,
                    screen.height().round() as i32,
                )))
                .open(&mut open)
                .resizable(true)
                .collapsible(false)
                .default_pos(tips_pos)
                .default_size(tips_size)
                .min_width(480.0)
                .min_height(320.0)
                .show(ctx, |ui| {
                    {
                        let scroll = &mut ui.style_mut().spacing.scroll;
                        scroll.floating = false;
                        scroll.bar_width = 18.0;
                        scroll.handle_min_length = 28.0;
                        scroll.bar_inner_margin = 4.0;
                        scroll.bar_outer_margin = 2.0;
                    }
                    let inner_w = (ui.available_width() - 24.0).max(320.0);
                    egui::ScrollArea::both()
                        .id_source("tips_window_scroll")
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                        .show(ui, |ui| {
                            ui.set_max_width(inner_w);
                            if self.lang == Lang::Pl {
                                ui.colored_label(
                                    egui::Color32::YELLOW,
                                    egui::RichText::new("UWAGA! Po wykonaniu przewijanego zrzutu, porównaj z oryginałem.")
                                        .strong(),
                                );
                                ui.colored_label(
                                    egui::Color32::YELLOW,
                                    egui::RichText::new("Program przy sklejaniu może usunąć część (nawet 1 wiersz) tekstu lub obrazu lub go powielić.")
                                        .strong(),
                                );
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new("W przypadku problemów spróbuj:").strong());
                                ui.label("-zmniejszyć zoom przechwytywanej strony do 100%");
                                ui.label("-zamiast przechwytywać całe okno-zaznacz jego fragment na odpowiednią szerokość");
                                ui.label("-użyj trybu \"Wybierz element WWW\"");
                                ui.label("-zmień tryb przewijania, opóźnienie");
                                ui.label("-zmniejsz/zwiększ obszar przechwytywania");
                                ui.label("-nie zaznaczaj suwaków przewijania");

                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(8.0);

                                ui.label(egui::RichText::new("Dodatkowe wskazówki przy konkretnych problemach:").strong());
                                ui.add_space(6.0);

                                ui.label(egui::RichText::new("1. Zrzut robi się tylko pojedynczy (1 wycinek, brak przewijania):").strong());
                                ui.label("• Upewnij się, że docelowe okno nie jest zablokowane oknem dialogowym i przyjmuje przewijanie bez dodatkowego kliknięcia.");
                                ui.label("• Wypróbuj inny tryb przewijania z listy (np. „1. Scroll myszy”, „4. Strzałki góra-dół”, „5. Klawisze PageUp-PageDown”, „2. Wciśnięty LPM + ruch myszką” albo „13. Inne klawisze”).");
                                ui.label("• Jeśli kółko myszy w programie przybliża/oddala obraz zamiast przewijać (np. mapy, CAD, schematy, edytory grafiki, PDF w trybie zoom), wybierz tryb „14. Gdy w programie scroll=zoom”.");
                                ui.label("• Na stronach WWW z wewnętrznym suwakiem (czaty AI, tabele, panele) zamiast całego okna użyj przycisku „Wybierz element WWW...”.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("2. Niepoprawne sklejanie (powielone wiersze, ucięty tekst lub przesunięcia):").strong());
                                ui.label("• Zwiększ „Opóźnienie [ms]” (np. do 600–1000 ms), gdy strona/program ma płynne animowane przewijanie (smooth scroll) lub wolno doczytuje obrazy i wykresy.");
                                ui.label("• Zaznaczając obszar myszką, wytnij wyłącznie samą przewijaną treść — omiń górne menu, dolny pasek statusu, pływające przyciski, paski narzędzi i suwaki.");
                                ui.label("• Unikaj zaznaczania bardzo wąskiego pasa z pustym tłem lub powtarzających się identycznych wierszy — włącz do zaznaczenia kolumnę z unikalnym tekstem/treścią.");
                                ui.label("• Gdy w oknie czatu przez „Wybierz element WWW” przeszkadzają pływające elementy lub animacja po kliknięciu, odczekaj aż strona skończy generowanie odpowiedzi przed startem zrzutu.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("3. Zrzut przerywa się w połowie długiej strony:").strong());
                                ui.label("• Zwiększ wartość „Max wycinków” (domyślnie 160; bardzo długie czaty lub listy mogą wymagać 300–500).");
                                ui.label("• Klawisz ESC pozwala w dowolnym momencie bezpiecznie przerwać i zapisać dotychczas zebrane części.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("4. Jak zdiagnozować trudny przypadek:").strong());
                                ui.label("• Zaznacz checkboxy „DIAGNOZA” i „KAWAŁKI”, wykonaj zrzut i sprawdź wygenerowany plik „*_diag.txt” oraz poszczególne wycinki „*_slice_*.png”.");
                                ui.label("• Zobaczysz dokładnie, ile było części, jaka była ich rozdzielczość oraz przy której parze sklejanie zgubiło przesunięcie.");
                            } else {
                                ui.colored_label(
                                    egui::Color32::YELLOW,
                                    egui::RichText::new("WARNING! After capturing a scrolling screenshot, compare it with the original.")
                                        .strong(),
                                );
                                ui.colored_label(
                                    egui::Color32::YELLOW,
                                    egui::RichText::new("During stitching, the program may drop (even 1 line) or duplicate part of the text or image.")
                                        .strong(),
                                );
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new("If you run into issues, try:").strong());
                                ui.label("- reduce the captured page zoom to 100%");
                                ui.label("- instead of capturing the whole window, select a region with an appropriate width");
                                ui.label("- use the \"Pick Web Element\" mode");
                                ui.label("- change the scroll mode and delay");
                                ui.label("- reduce the capture area");
                                ui.label("- do not include scrollbars in the selection");

                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(8.0);

                                ui.label(egui::RichText::new("Additional troubleshooting tips:").strong());
                                ui.add_space(6.0);

                                ui.label(egui::RichText::new("1. Only a single screenshot is captured (no scrolling):").strong());
                                ui.label("• Make sure the target window accepts scroll input without an extra click or modal blocking it.");
                                ui.label("• Try another scroll mode from the list (e.g. Mouse wheel, Up-Down arrows, PageUp-PageDown, Held LMB + mouse move, or Custom keys).");
                                ui.label("• If the mouse wheel zooms instead of scrolling (maps, CAD, diagrams, image editors), select mode \"14. When scroll=zoom in program\".");
                                ui.label("• On webpages with inner scrollable panels (AI chats, tables, sidebars), use \"Pick Web Element...\" instead of full window capture.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("2. Broken stitching (duplicated lines, missing rows, misalignment):").strong());
                                ui.label("• Increase \"Delay [ms]\" (e.g. 600–1000 ms) when the target uses smooth scrolling or lazy-loads content.");
                                ui.label("• When selecting an area with the mouse, select only the scrolling content — exclude toolbars, status bars, floating buttons, and scrollbars.");
                                ui.label("• Avoid selecting mostly empty margins or identical rows; include columns with unique text or details.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("3. Capture stops before reaching the end:").strong());
                                ui.label("• Increase \"Max slices\" (default 160; long chats or documents may need 300–500).");
                                ui.label("• Press ESC anytime to safely stop and stitch everything captured so far.");

                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("4. Diagnosing stubborn cases:").strong());
                                ui.label("• Enable both \"DIAGNOSIS\" and \"SLICES\", repeat the capture, and inspect \"*_diag.txt\" along with \"*_slice_*.png\".");
                            }
                            ui.add_space(10.0);
                            if ui.button(self.tr("Zamknij", "Close")).clicked() {
                                self.show_tips = false;
                            }
                        });
                });
            self.show_tips &= open;
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            {
                let scroll = &mut ui.style_mut().spacing.scroll;
                scroll.floating = false;
                scroll.bar_width = 16.0;
                scroll.handle_min_length = 28.0;
                scroll.bar_inner_margin = 3.0;
                scroll.bar_outer_margin = 2.0;
            }
            egui::ScrollArea::vertical()
                .id_source("main_panel_scroll")
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.heading(self.tr(
                                "ScrollShot - przewijany zrzut ekranu",
                                "ScrollShot - scrolling screenshot",
                            ));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let lang_btn = match self.lang {
                                    Lang::Pl => "PL / EN (PL)",
                                    Lang::En => "PL / EN (EN)",
                                };
                                if ui.button(lang_btn).clicked() {
                                    self.lang = match self.lang {
                                        Lang::Pl => Lang::En,
                                        Lang::En => Lang::Pl,
                                    };
                                }
                                let theme_btn = if self.dark_mode {
                                    self.tr("Tryb: Ciemny", "Theme: Dark")
                                } else {
                                    self.tr("Tryb: Jasny", "Theme: Light")
                                };
                                if ui.button(theme_btn).clicked() {
                                    self.dark_mode = !self.dark_mode;
                                    ctx.set_visuals(if self.dark_mode {
                                        egui::Visuals::dark()
                                    } else {
                                        egui::Visuals::light()
                                    });
                                }
                            });
                        });

                        ui.label(self.tr(
                            "Wybierz okno z listy, zaznacz obszar myszką albo wskaż element WWW przez Tampermonkey.",
                            "Pick a window, mark an area with the mouse, or pick a web element via Tampermonkey.",
                        ));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_enabled(
                                    !self.capturing,
                                    egui::Button::new(self.tr("Odśwież listę okien", "Refresh window list")),
                                )
                                .clicked()
                            {
                                self.windows = list_windows();
                            }
                            if ui
                                .add_enabled(
                                    !self.capturing,
                                    egui::Button::new(self.tr("Zaznacz obszar myszką...", "Select area with mouse...")),
                                )
                                .clicked()
                            {
                                self.begin_area_selection(ctx);
                            }
                            if ui
                                .add_enabled(
                                    !self.capturing,
                                    egui::Button::new(self.tr("Wybierz element WWW...", "Pick Web Element...")),
                                )
                                .clicked()
                            {
                                self.begin_web_pick(ctx);
                            }
                            if ui
                                .button(egui::RichText::new(" ! ").strong().color(egui::Color32::YELLOW))
                                .on_hover_text(self.tr(
                                    "Co jest potrzebne do wyboru elementu WWW?",
                                    "What is needed for the Web Element Picker?",
                                ))
                                .clicked()
                            {
                                self.show_web_info = !self.show_web_info;
                            }
                            if ui
                                .button(self.tr("PORADY", "TIPS"))
                                .on_hover_text(self.tr(
                                    "Otwórz okno porad i rozwiązywania problemów",
                                    "Open tips and troubleshooting window",
                                ))
                                .clicked()
                            {
                                self.show_tips = !self.show_tips;
                            }
                        });

                        ui.add_space(2.0);
                        if self.web_selected {
                            ui.label(format!(
                                "{}: {} | {}×{} {} {},{} (Tampermonkey)",
                                self.tr("Element WWW", "Web element"),
                                self.web_tag,
                                self.rect.w,
                                self.rect.h,
                                self.tr("przy", "at"),
                                self.rect.x,
                                self.rect.y
                            ));
                        } else {
                            ui.label(format!(
                                "{}: {}×{} {} {},{}",
                                self.tr("Obszar", "Area"),
                                self.rect.w,
                                self.rect.h,
                                self.tr("przy", "at"),
                                self.rect.x,
                                self.rect.y
                            ));
                        }
                        ui.add_space(4.0);

                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let scroll = &mut ui.style_mut().spacing.scroll;
                            scroll.floating = false;
                            scroll.bar_width = 18.0;
                            scroll.handle_min_length = 28.0;
                            scroll.bar_inner_margin = 4.0;
                            scroll.bar_outer_margin = 2.0;

                            egui::ScrollArea::vertical()
                                .id_source("windows_list_scroll")
                                .max_height(130.0)
                                .auto_shrink([false, false])
                                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                                .show_rows(ui, 30.0, self.windows.len(), |ui, range| {
                                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                                        ui.style_mut().wrap = Some(false);
                                        for i in range {
                                            let w = &self.windows[i];
                                            let mut label = format!("{} - {}", w.app_name, w.title);
                                            if label.chars().count() > 110 {
                                                label = label.chars().take(107).collect::<String>() + "...";
                                            }
                                            let is_sel = self.selected == Some(i);
                                            if ui.selectable_label(is_sel, label).clicked() {
                                                self.selected = Some(i);
                                                self.use_window_as_rect();
                                            }
                                        }
                                    });
                                });
                        });

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        let dir_label = self.tr("Kierunek przewijania:", "Scroll direction:");
                        let vert_label = self.tr("Pionowo", "Vertical");
                        let horiz_label = self.tr("Poziomo", "Horizontal");
                        ui.horizontal_wrapped(|ui| {
                            ui.label(dir_label);
                            ui.add_space(8.0);
                            ui.add_enabled_ui(!self.capturing, |ui| {
                                ui.spacing_mut().icon_width = 22.0;
                                ui.spacing_mut().icon_width_inner = 11.0;
                                ui.spacing_mut().icon_spacing = 8.0;
                                ui.spacing_mut().interact_size.y = 28.0;
                                ui.radio_value(
                                    &mut self.direction,
                                    ScrollDirection::Vertical,
                                    egui::RichText::new(vert_label).size(22.0),
                                );
                                ui.add_space(20.0);
                                ui.radio_value(
                                    &mut self.direction,
                                    ScrollDirection::Horizontal,
                                    egui::RichText::new(horiz_label).size(22.0),
                                );
                            });
                        });

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        ui.label(self.tr(
                            "Tryb przewijania (tylko 1 na raz):",
                            "Scroll mode (only 1 at a time):",
                        ));
                        ui.add_space(2.0);
                        let mode_names: Vec<String> =
                            (0..=14u8).map(|id| self.scroll_mode_name(id).to_string()).collect();
                        ui.add_enabled_ui(!self.capturing, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    for id in 0..=7u8 {
                                        ui.radio_value(
                                            &mut self.scroll_mode,
                                            id,
                                            mode_names[id as usize].as_str(),
                                        );
                                    }
                                });
                                ui.add_space(24.0);
                                ui.vertical(|ui| {
                                    for id in 8..=14u8 {
                                        ui.radio_value(
                                            &mut self.scroll_mode,
                                            id,
                                            mode_names[id as usize].as_str(),
                                        );
                                    }
                                });
                            });
                            if self.scroll_mode == 13 {
                                ui.add_space(4.0);
                                ui.label(self.tr(
                                    "Własne klawisze — pole 1: w przód (w dół / w prawo), pole 2: w tył (w górę / w lewo, do korekty):",
                                    "Custom keys — field 1: forward (down / right), field 2: backward (up / left, for correction):",
                                ));
                                ui.add_space(2.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(self.tr("Klawisz 1 (w przód):", "Key 1 (forward):"));
                                    ui.label(self.custom_forward.label());
                                    let btn1 = if self.recording_custom == Some(CustomSlot::Forward) {
                                        self.tr(
                                            "Naciśnij klawisz... (ESC = anuluj)",
                                            "Press a key... (ESC = cancel)",
                                        )
                                    } else {
                                        self.tr("Zmień...", "Change...")
                                    };
                                    if ui.add_enabled(!self.capturing, egui::Button::new(btn1)).clicked()
                                    {
                                        self.recording_hotkey = false;
                                        self.recording_custom = Some(CustomSlot::Forward);
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(self.tr("Klawisz 2 (w tył):", "Key 2 (backward):"));
                                    ui.label(self.custom_backward.label());
                                    let btn2 = if self.recording_custom == Some(CustomSlot::Backward) {
                                        self.tr(
                                            "Naciśnij klawisz... (ESC = anuluj)",
                                            "Press a key... (ESC = cancel)",
                                        )
                                    } else {
                                        self.tr("Zmień...", "Change...")
                                    };
                                    if ui.add_enabled(!self.capturing, egui::Button::new(btn2)).clicked()
                                    {
                                        self.recording_hotkey = false;
                                        self.recording_custom = Some(CustomSlot::Backward);
                                    }
                                });
                                ui.label(self.tr(
                                    "Kliknij „Zmień...” i naciśnij klawisz albo kombinację, np. Ctrl+J. ESC anuluje nagrywanie.",
                                    "Click “Change...” and press a key or combination, e.g. Ctrl+J. ESC cancels recording.",
                                ));
                            }
                            if self.web_selected {
                                ui.add_space(4.0);
                                if self.scroll_mode == 14 {
                                    ui.label(self.tr(
                                        "Dla elementu WWW tryb 14 wyłącza scroll=zoom na stronie na czas zrzutu i przywraca normalny scroll.",
                                        "For a web element, mode 14 disables scroll=zoom on the page during capture and restores normal scroll.",
                                    ));
                                } else {
                                    ui.label(self.tr(
                                        "Uwaga: dla elementu WWW tryb nie ma zastosowania — przewija skrypt Tampermonkey.",
                                        "Note: for a web element the mode does not apply — the Tampermonkey script scrolls.",
                                    ));
                                }
                            }
                        });

                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.label(self.tr("Max wycinków:", "Max slices:"));
                            if ui.add_enabled(!self.capturing, egui::Button::new(" - ")).clicked() {
                                self.max_slices = self.max_slices.saturating_sub(1).max(2);
                            }
                            ui.add_enabled(
                                !self.capturing,
                                egui::DragValue::new(&mut self.max_slices).clamp_range(2..=500),
                            );
                            if ui.add_enabled(!self.capturing, egui::Button::new(" + ")).clicked() {
                                self.max_slices = (self.max_slices + 1).min(500);
                            }

                            ui.add_space(16.0);

                            ui.label(self.tr("Opóźnienie [ms]:", "Delay [ms]:"));
                            if ui.add_enabled(!self.capturing, egui::Button::new(" - ")).clicked() {
                                self.delay_ms = self.delay_ms.saturating_sub(50).max(150);
                            }
                            ui.add_enabled(
                                !self.capturing,
                                egui::DragValue::new(&mut self.delay_ms).clamp_range(150..=2000),
                            );
                            if ui.add_enabled(!self.capturing, egui::Button::new(" + ")).clicked() {
                                self.delay_ms = (self.delay_ms + 50).min(2000);
                            }
                        });

                        ui.add_space(4.0);
                        let diag_label = match self.lang {
                            Lang::Pl => "DIAGNOZA",
                            Lang::En => "DIAGNOSIS",
                        };
                        let slices_label = match self.lang {
                            Lang::Pl => "KAWAŁKI",
                            Lang::En => "SLICES",
                        };
                        ui.add_enabled_ui(!self.capturing, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.diag_enabled, diag_label);
                                ui.add_space(18.0);
                                ui.checkbox(&mut self.keep_slices, slices_label);
                            });
                        });

                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!(
                                "{}: {}",
                                self.tr("Skrót START (globalny)", "START shortcut (global)"),
                                self.hotkey_label()
                            ));
                            let hk_btn = if self.recording_hotkey {
                                self.tr("Naciśnij kombinację... (ESC = anuluj)", "Press keys... (ESC = cancel)")
                            } else {
                                self.tr("Zmień skrót...", "Change shortcut...")
                            };
                            if ui.add_enabled(!self.capturing, egui::Button::new(hk_btn)).clicked() {
                                self.recording_hotkey = !self.recording_hotkey;
                            }
                        });

                        ui.add_space(6.0);
                        let btn_w = ui.available_width();
                        if self.capturing {
                            if ui
                                .add_sized([btn_w, 44.0], egui::Button::new(self.tr("Przerwij (ESC)", "Cancel (ESC)")))
                                .clicked()
                            {
                                self.cancel_flag.store(true, Ordering::SeqCst);
                                self.set_status("Przerywam (ESC)...", "Cancelling (ESC)...");
                            }
                        } else if ui
                            .add_sized(
                                [btn_w, 44.0],
                                egui::Button::new(format!(
                                    "{} ({})",
                                    self.tr("Start - przewiń i sklej", "Start - scroll and stitch"),
                                    self.hotkey_label()
                                )),
                            )
                            .clicked()
                        {
                            let c = ctx.clone();
                            self.start_capture(&c);
                        }

                        ui.add_space(4.0);
                        ui.label(self.tr(
                            "ESC = przerwij przechwytywanie w dowolnym momencie (działa globalnie)",
                            "ESC = cancel capture anytime (works globally)",
                        ));
                        ui.add_space(4.0);
                        ui.separator();
                        ui.label(self.current_status());
                        if let Some(p) = &self.result_path {
                            ui.label(format!(
                                "{}: {}",
                                self.tr("Zapisano", "Saved"),
                                p.display()
                            ));
                        }
                        ui.add_space(8.0);
                    });
                });
        });

        if self.capturing {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.mode == Mode::Normal {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

#[cfg(target_os = "windows")]
fn set_dpi_aware() {
    #[link(name = "user32")]
    extern "system" {
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4);
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "windows")]
    set_dpi_aware();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1040.0, 910.0])
        .with_min_inner_size([860.0, 500.0])
        .with_resizable(true);
    if let Some([px, py]) = load_saved_window_pos() {
        viewport = viewport.with_position([px, py]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "ScrollShot",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut style = (*cc.egui_ctx.style()).clone();
            style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::new(32.0, egui::FontFamily::Proportional));
            style.text_styles.insert(egui::TextStyle::Body, egui::FontId::new(20.0, egui::FontFamily::Proportional));
            style.text_styles.insert(egui::TextStyle::Button, egui::FontId::new(20.0, egui::FontFamily::Proportional));
            style.text_styles.insert(egui::TextStyle::Small, egui::FontId::new(15.0, egui::FontFamily::Proportional));
            style.text_styles.insert(egui::TextStyle::Monospace, egui::FontId::new(18.0, egui::FontFamily::Monospace));
            style.spacing.item_spacing = egui::vec2(10.0, 5.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            cc.egui_ctx.set_style(style);

            let ppp = cc.egui_ctx.pixels_per_point().max(0.5);
            if let Some(wr) = get_work_area_rect() {
                let max_w = (wr.w as f32 / ppp - 16.0).max(640.0);
                let max_h = (wr.h as f32 / ppp - 44.0).max(480.0);
                if max_w < 1040.0 || max_h < 910.0 {
                    cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        1040.0_f32.min(max_w),
                        840.0_f32.min(max_h),
                    )));
                }
            }

            Box::new(App::new(&cc.egui_ctx))
        }),
    )
}
