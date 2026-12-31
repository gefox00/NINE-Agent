//! Native Windows PC-Use (Desktop Automation) Tools via Win32 APIs (`windows-sys`) & UI Automation.
//! - `pc_screenshot`: Win32 GDI BitBlt -> PNG saved into session artifacts (fast, zero external runtime)
//! - `pc_list_windows`: Win32 EnumWindows + GetWindowRect
//! - `pc_focus_window`: Bring window to foreground by title substring or HWND
//! - `pc_mouse`: Win32 SendInput move / click / double_click / right_click / scroll
//! - `pc_keyboard`: Win32 SendInput Unicode typing & hotkey combos (`ctrl+s`, `alt+tab`, `enter`, etc.)
//! - `pc_clipboard`: Win32 CF_UNICODETEXT clipboard get/set
//! - `pc_ui_tree`: Windows UI Automation structured control tree inspection (names + bounding rects)

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{ToolOutput, ToolRisk};
use serde_json::{json, Value};

#[cfg(windows)]
mod win_native {
    use anyhow::{anyhow, Result};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use windows_sys::Win32::Foundation::{GlobalFree, BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
        MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
        VK_F1, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_HOME, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT,
        VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
        SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE,
    };

    const CF_UNICODETEXT: u32 = 13;

    #[derive(serde::Serialize)]
    pub struct WindowInfo {
        pub hwnd: isize,
        pub pid: u32,
        pub title: String,
        pub x: i32,
        pub y: i32,
        pub width: i32,
        pub height: i32,
    }

    pub fn capture_screen_png(out_path: &Path) -> Result<(u32, u32)> {
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                return Err(anyhow!("Invalid virtual screen dimensions {w}x{h}"));
            }

            let hdc_screen = GetDC(std::ptr::null_mut());
            if hdc_screen.is_null() {
                return Err(anyhow!("Win32 GetDC failed"));
            }
            let hdc_mem = CreateCompatibleDC(hdc_screen);
            if hdc_mem.is_null() {
                ReleaseDC(std::ptr::null_mut(), hdc_screen);
                return Err(anyhow!("Win32 CreateCompatibleDC failed"));
            }
            let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
            if hbm.is_null() {
                DeleteDC(hdc_mem);
                ReleaseDC(std::ptr::null_mut(), hdc_screen);
                return Err(anyhow!("Win32 CreateCompatibleBitmap failed"));
            }
            let old_obj = SelectObject(hdc_mem, hbm);

            let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY);
            if ok == 0 {
                SelectObject(hdc_mem, old_obj);
                DeleteObject(hbm);
                DeleteDC(hdc_mem);
                ReleaseDC(std::ptr::null_mut(), hdc_screen);
                return Err(anyhow!(
                    "Win32 BitBlt failed (desktop session is locked or disconnected/WinDisc; unlock or attach a display to capture)"
                ));
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };

            let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
            let got = GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                bgra.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );

            SelectObject(hdc_mem, old_obj);
            DeleteObject(hbm);
            DeleteDC(hdc_mem);
            ReleaseDC(std::ptr::null_mut(), hdc_screen);

            if got == 0 {
                return Err(anyhow!("Win32 GetDIBits failed"));
            }

            // Convert BGRA -> RGBA in-place
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            image::save_buffer(out_path, &bgra, w as u32, h as u32, image::ColorType::Rgba8)?;
            Ok((w as u32, h as u32))
        }
    }

    unsafe extern "system" fn enum_win_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if copied <= 0 {
            return 1;
        }
        let title = OsString::from_wide(&buf[..copied as usize])
            .to_string_lossy()
            .to_string();
        if title.trim().is_empty() {
            return 1;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let _ = GetWindowRect(hwnd, &mut rect);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let list = &mut *(lparam as *mut Vec<WindowInfo>);
        list.push(WindowInfo {
            hwnd: hwnd as isize,
            pid,
            title,
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        });
        1
    }

    pub fn list_windows() -> Vec<WindowInfo> {
        let mut list: Vec<WindowInfo> = Vec::new();
        unsafe {
            EnumWindows(
                Some(enum_win_cb),
                (&mut list as *mut Vec<WindowInfo>) as LPARAM,
            );
        }
        list
    }

    pub fn focus_window(title_query: Option<&str>, hwnd_opt: Option<isize>) -> Result<String> {
        let wins = list_windows();
        let target = if let Some(h) = hwnd_opt {
            wins.into_iter().find(|w| w.hwnd == h)
        } else if let Some(q) = title_query {
            let ql = q.to_ascii_lowercase();
            wins.into_iter()
                .find(|w| w.title.to_ascii_lowercase().contains(&ql))
        } else {
            return Err(anyhow!("Provide either 'title' or 'hwnd'"));
        };
        let Some(w) = target else {
            return Err(anyhow!("No matching visible window found"));
        };
        unsafe {
            let h = w.hwnd as HWND;
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            SetForegroundWindow(h);
        }
        Ok(format!(
            "Focused window '{}' (hwnd={}, pid={})",
            w.title, w.hwnd, w.pid
        ))
    }

    fn make_mouse_input(dx: i32, dy: i32, data: u32, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    pub fn mouse_action(
        action: &str,
        x: Option<i32>,
        y: Option<i32>,
        delta: i32,
    ) -> Result<String> {
        unsafe {
            let mut inputs = Vec::new();
            if let (Some(px), Some(py)) = (x, y) {
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
                let nx = (((px - vx) as f64) * 65535.0 / ((vw - 1).max(1) as f64)).round() as i32;
                let ny = (((py - vy) as f64) * 65535.0 / ((vh - 1).max(1) as f64)).round() as i32;
                inputs.push(make_mouse_input(
                    nx,
                    ny,
                    0,
                    MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ));
            }
            match action {
                "move" => {}
                "click" | "left_click" => {
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN));
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
                }
                "double_click" => {
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN));
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN));
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
                }
                "right_click" => {
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_RIGHTDOWN));
                    inputs.push(make_mouse_input(0, 0, 0, MOUSEEVENTF_RIGHTUP));
                }
                "scroll" => {
                    inputs.push(make_mouse_input(
                        0,
                        0,
                        (delta * 120) as u32,
                        MOUSEEVENTF_WHEEL,
                    ));
                }
                other => return Err(anyhow!("Unknown mouse action '{other}'")),
            }
            let sent = SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
            if sent == 0 {
                return Err(anyhow!("Win32 SendInput returned 0"));
            }
            Ok(format!(
                "Mouse action '{action}' executed (x={x:?}, y={y:?}, delta={delta})"
            ))
        }
    }

    fn key_vk(name: &str) -> Option<u16> {
        let s = name.trim().to_ascii_lowercase();
        if s.len() == 1 {
            let b = s.as_bytes()[0];
            if b.is_ascii_alphanumeric() {
                return Some(b.to_ascii_uppercase() as u16);
            }
        }
        match s.as_str() {
            "ctrl" | "control" => Some(VK_CONTROL),
            "alt" | "menu" => Some(VK_MENU),
            "shift" => Some(VK_SHIFT),
            "win" | "meta" | "super" => Some(VK_LWIN),
            "enter" | "return" => Some(VK_RETURN),
            "tab" => Some(VK_TAB),
            "esc" | "escape" => Some(VK_ESCAPE),
            "space" => Some(VK_SPACE),
            "backspace" | "back" => Some(VK_BACK),
            "delete" | "del" => Some(VK_DELETE),
            "up" => Some(VK_UP),
            "down" => Some(VK_DOWN),
            "left" => Some(VK_LEFT),
            "right" => Some(VK_RIGHT),
            "home" => Some(VK_HOME),
            "end" => Some(VK_END),
            "pageup" | "pgup" => Some(VK_PRIOR),
            "pagedown" | "pgdn" => Some(VK_NEXT),
            "f1" => Some(VK_F1),
            "f2" => Some(VK_F2),
            "f3" => Some(VK_F3),
            "f4" => Some(VK_F4),
            "f5" => Some(VK_F5),
            "f12" => Some(VK_F12),
            _ => None,
        }
    }

    pub fn keyboard_type(text: &str) -> Result<String> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let mut inputs = Vec::with_capacity(utf16.len() * 2);
        for code in utf16 {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0,
                        wScan: code,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: 0,
                        wScan: code,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        if inputs.is_empty() {
            return Ok("Typed 0 characters".into());
        }
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
        Ok(format!("Typed {} character(s)", text.chars().count()))
    }

    pub fn keyboard_hotkey(combo: &str) -> Result<String> {
        let parts: Vec<&str> = combo
            .split('+')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let mut vks = Vec::new();
        for p in &parts {
            let vk =
                key_vk(p).ok_or_else(|| anyhow!("Unknown key token '{p}' in hotkey '{combo}'"))?;
            vks.push(vk);
        }
        if vks.is_empty() {
            return Err(anyhow!("Empty hotkey"));
        }
        let mut inputs = Vec::with_capacity(vks.len() * 2);
        for &vk in &vks {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: 0,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        for &vk in vks.iter().rev() {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            );
        }
        Ok(format!("Sent hotkey '{combo}'"))
    }

    pub fn clipboard_get() -> Result<String> {
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err(anyhow!("OpenClipboard failed"));
            }
            let h = GetClipboardData(CF_UNICODETEXT);
            if h.is_null() {
                CloseClipboard();
                return Ok(String::new());
            }
            let ptr = GlobalLock(h) as *const u16;
            if ptr.is_null() {
                CloseClipboard();
                return Ok(String::new());
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = OsString::from_wide(slice).to_string_lossy().to_string();
            GlobalUnlock(h);
            CloseClipboard();
            Ok(s)
        }
    }

    pub fn clipboard_set(text: &str) -> Result<()> {
        let wide: Vec<u16> = std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes = wide.len() * 2;
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err(anyhow!("OpenClipboard failed"));
            }
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem.is_null() {
                CloseClipboard();
                return Err(anyhow!("GlobalAlloc failed"));
            }
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                GlobalFree(hmem);
                CloseClipboard();
                return Err(anyhow!("GlobalLock returned null"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                GlobalFree(hmem);
                CloseClipboard();
                return Err(anyhow!("SetClipboardData failed"));
            }
            CloseClipboard();
            Ok(())
        }
    }
}

pub struct PcScreenshotTool;
#[async_trait]
impl AgentTool for PcScreenshotTool {
    fn name(&self) -> &str {
        "pc_screenshot"
    }
    fn description(&self) -> &str {
        "Capture the Windows desktop screen to a PNG file in session artifacts and return its path and resolution."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "filename": { "type": "string", "description": "Optional filename (default auto-timestamped PNG)" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let fname = args
            .get("filename")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("pc_{}.png", chrono::Utc::now().format("%Y%m%d_%H%M%S")));
        let path = ctx.artifacts_dir.join(&fname);
        #[cfg(windows)]
        {
            let p_clone = path.clone();
            match tokio::task::spawn_blocking(move || win_native::capture_screen_png(&p_clone))
                .await?
            {
                Ok((w, h)) => {
                    let mut out = ToolOutput::ok(format!(
                        "Captured desktop screenshot: {} ({w}x{h})",
                        path.display()
                    ));
                    out.artifact_path = Some(path.to_string_lossy().to_string());
                    out.metadata = Some(json!({ "width": w, "height": h, "filename": fname }));
                    Ok(out)
                }
                Err(e) => Ok(ToolOutput::err(format!("{e}"))),
            }
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_screenshot requires Windows"))
        }
    }
}

pub struct PcListWindowsTool;
#[async_trait]
impl AgentTool for PcListWindowsTool {
    fn name(&self) -> &str {
        "pc_list_windows"
    }
    fn description(&self) -> &str {
        "List currently visible top-level desktop windows (HWND, PID, title, position, size)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        #[cfg(windows)]
        {
            let wins = tokio::task::spawn_blocking(win_native::list_windows).await?;
            let mut lines = vec![format!("Visible windows ({}):", wins.len())];
            for w in wins.iter().take(40) {
                lines.push(format!(
                    "- [hwnd={} pid={}] \"{}\" @ ({},{}) {}x{}",
                    w.hwnd, w.pid, w.title, w.x, w.y, w.width, w.height
                ));
            }
            let mut out = ToolOutput::ok(lines.join("\n"));
            out.metadata = Some(json!(wins));
            Ok(out)
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_list_windows requires Windows"))
        }
    }
}

pub struct PcFocusWindowTool;
#[async_trait]
impl AgentTool for PcFocusWindowTool {
    fn name(&self) -> &str {
        "pc_focus_window"
    }
    fn description(&self) -> &str {
        "Restore and focus a desktop window matching a title substring or HWND."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Case-insensitive window title substring" },
                "hwnd": { "type": "integer", "description": "Optional exact HWND integer" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let hwnd = args
            .get("hwnd")
            .and_then(|v| v.as_i64())
            .map(|v| v as isize);
        #[cfg(windows)]
        {
            let msg = tokio::task::spawn_blocking(move || {
                win_native::focus_window(title.as_deref(), hwnd)
            })
            .await??;
            Ok(ToolOutput::ok(msg))
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_focus_window requires Windows"))
        }
    }
}

pub struct PcMouseTool;
#[async_trait]
impl AgentTool for PcMouseTool {
    fn name(&self) -> &str {
        "pc_mouse"
    }
    fn description(&self) -> &str {
        "Control the desktop mouse via Win32 SendInput: move, click, double_click, right_click, or scroll."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["move", "click", "double_click", "right_click", "scroll"] },
                "x": { "type": "integer", "description": "Screen X pixel coordinate" },
                "y": { "type": "integer", "description": "Screen Y pixel coordinate" },
                "delta": { "type": "integer", "description": "Scroll wheel notches (+up, -down)" }
            },
            "required": ["action"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'action'"))?
            .to_string();
        let x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
        let y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
        let delta = args.get("delta").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        #[cfg(windows)]
        {
            let msg =
                tokio::task::spawn_blocking(move || win_native::mouse_action(&action, x, y, delta))
                    .await??;
            Ok(ToolOutput::ok(msg))
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_mouse requires Windows"))
        }
    }
}

pub struct PcKeyboardTool;
#[async_trait]
impl AgentTool for PcKeyboardTool {
    fn name(&self) -> &str {
        "pc_keyboard"
    }
    fn description(&self) -> &str {
        "Type Unicode text or send hotkey combinations (e.g. 'ctrl+s', 'alt+tab', 'enter') via Win32 SendInput."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "description": "Unicode text to type" },
                "hotkey": { "type": "string", "description": "Hotkey combo such as 'ctrl+c', 'ctrl+shift+p', 'enter'" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let hotkey = args
            .get("hotkey")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        #[cfg(windows)]
        {
            let msg = tokio::task::spawn_blocking(move || {
                if let Some(hk) = hotkey {
                    win_native::keyboard_hotkey(&hk)
                } else if let Some(t) = text {
                    win_native::keyboard_type(&t)
                } else {
                    Err(anyhow!("Provide either 'text' or 'hotkey'"))
                }
            })
            .await??;
            Ok(ToolOutput::ok(msg))
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_keyboard requires Windows"))
        }
    }
}

pub struct PcClipboardTool;
#[async_trait]
impl AgentTool for PcClipboardTool {
    fn name(&self) -> &str {
        "pc_clipboard"
    }
    fn description(&self) -> &str {
        "Read or write text from the Windows clipboard."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["get", "set"] },
                "text": { "type": "string", "description": "Text to put into clipboard when action='set'" }
            },
            "required": ["action"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("get")
            .to_string();
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        #[cfg(windows)]
        {
            let res = tokio::task::spawn_blocking(move || -> Result<String> {
                if action == "set" {
                    win_native::clipboard_set(&text)?;
                    Ok(format!("Clipboard set ({} chars)", text.chars().count()))
                } else {
                    win_native::clipboard_get()
                }
            })
            .await??;
            Ok(ToolOutput::ok(res))
        }
        #[cfg(not(windows))]
        {
            Ok(ToolOutput::err("pc_clipboard requires Windows"))
        }
    }
}

pub struct PcUiTreeTool;
#[async_trait]
impl AgentTool for PcUiTreeTool {
    fn name(&self) -> &str {
        "pc_ui_tree"
    }
    fn description(&self) -> &str {
        "Inspect interactive UI controls (Name, ControlType, bounding box center x,y) of the currently focused Windows application via UI Automation."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "max_elements": { "type": "integer", "description": "Max controls to return (default 45)" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        #[cfg(not(windows))]
        {
            let _ = args;
            return Ok(ToolOutput::err("pc_ui_tree requires Windows"));
        }
        #[cfg(windows)]
        {
            let max_el = args
                .get("max_elements")
                .and_then(|v| v.as_u64())
                .unwrap_or(45)
                .clamp(5, 150);
            let ps = format!(
                r#"Add-Type -AssemblyName UIAutomationClient;
$el = [System.Windows.Automation.AutomationElement]::FocusedElement;
if (-not $el) {{ Write-Output 'No focused element'; exit 0 }}
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker;
$root = $el;
while ($true) {{
  $p = $walker.GetParent($root);
  if (-not $p -or $p -eq [System.Windows.Automation.AutomationElement]::RootElement) {{ break }}
  $root = $p;
}}
Write-Output ("Window: " + $root.Current.Name);
$cond = [System.Windows.Automation.Condition]::TrueCondition;
$all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $cond);
$n = 0;
foreach ($c in $all) {{
  $name = $c.Current.Name;
  $ct = $c.Current.ControlType.ProgrammaticName -replace '^ControlType\.','';
  $r = $c.Current.BoundingRectangle;
  if ($name -and $r.Width -gt 2 -and $r.Height -gt 2) {{
    $cx = [int]($r.X + $r.Width/2); $cy = [int]($r.Y + $r.Height/2);
    Write-Output ("[$n] $ct `"$name`" center=($cx,$cy) size=$([int]$r.Width)x$([int]$r.Height)");
    $n++;
    if ($n -ge {max_el}) {{ break }}
  }}
}}"#
            );
            let mut child = tokio::process::Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()?;
            let mut stdout_pipe = child.stdout.take();
            let mut stderr_pipe = child.stderr.take();
            let stdout_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                if let Some(mut p) = stdout_pipe.take() {
                    use tokio::io::AsyncReadExt;
                    let _ = p.read_to_end(&mut buf).await;
                }
                buf
            });
            let stderr_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                if let Some(mut p) = stderr_pipe.take() {
                    use tokio::io::AsyncReadExt;
                    let _ = p.read_to_end(&mut buf).await;
                }
                buf
            });
            let status = match tokio::time::timeout(
                std::time::Duration::from_secs(15),
                child.wait(),
            )
            .await
            {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                    let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                    return Ok(ToolOutput::err(format!("UI Automation error: {e}")));
                }
                Err(_) => {
                    let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                    if !outcome.is_tree_reaped() {
                        tracing::warn!(
                            ?outcome,
                            "ui_tree timeout: process tree may still be alive"
                        );
                    }
                    let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                    let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                    return Ok(ToolOutput::err(
                        "UI Automation query timed out after 15s (process tree terminated)",
                    ));
                }
            };
            let out = std::process::Output {
                status,
                stdout: stdout_task.await.unwrap_or_default(),
                stderr: stderr_task.await.unwrap_or_default(),
            };
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            if text.trim().is_empty() {
                let err = String::from_utf8_lossy(&out.stderr).to_string();
                Ok(ToolOutput::err(format!(
                    "UI Automation returned no elements. {err}"
                )))
            } else {
                Ok(ToolOutput::ok(text))
            }
        }
    }
}
