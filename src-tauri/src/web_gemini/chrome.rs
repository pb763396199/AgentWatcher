//! Cross-platform Chrome DevTools endpoint discovery (Windows / macOS / Linux).
//! Mirrors Chromium's official `DevToolsActivePort` discovery used by `chrome-devtools-mcp`.

use crate::web_gemini::{ChromeChannel, ChromeTargetOptions, WebGeminiError};
use serde_json::Value;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

const HTTP_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChromeEndpoint {
    pub ws_url: String,
    pub source: String,
}

/// Resolve the WebSocket URL of a running local Chrome remote-debugging instance.
pub fn resolve_chrome_endpoint(
    options: &ChromeTargetOptions,
) -> Result<ResolvedChromeEndpoint, WebGeminiError> {
    if let Some(ws) = clean_opt(options.ws_endpoint.as_deref())
        .or_else(|| env::var("AGENTWATCHER_CHROME_WS").ok().and_then(clean_owned))
    {
        validate_ws_url(&ws)?;
        return Ok(ResolvedChromeEndpoint {
            ws_url: ws,
            source: "ws-endpoint".to_string(),
        });
    }

    if let Some(browser_url) = clean_opt(options.browser_url.as_deref())
        .or_else(|| env::var("AGENTWATCHER_CHROME_URL").ok().and_then(clean_owned))
    {
        let ws = fetch_ws_from_browser_url(&browser_url)?;
        return Ok(ResolvedChromeEndpoint {
            ws_url: ws,
            source: format!("browser-url:{browser_url}"),
        });
    }

    if let Some(user_data_dir) = clean_opt(options.user_data_dir.as_deref()) {
        let dir = PathBuf::from(&user_data_dir);
        let ws = read_devtools_active_port(&dir)?;
        return Ok(ResolvedChromeEndpoint {
            ws_url: ws,
            source: format!("user-data-dir:{}", dir.display()),
        });
    }

    let channel = options.channel.unwrap_or(ChromeChannel::Stable);
    let candidates = default_user_data_dirs(channel);
    let mut last_permission_err: Option<WebGeminiError> = None;

    for dir in &candidates {
        match read_devtools_active_port(dir) {
            Ok(ws) => {
                return Ok(ResolvedChromeEndpoint {
                    ws_url: ws,
                    source: format!("devtools-active-port:{}", dir.display()),
                });
            }
            Err(err @ WebGeminiError::PermissionDenied { .. }) => {
                last_permission_err = Some(err);
            }
            Err(_) => continue,
        }
    }

    // Fallback: standard `--remote-debugging-port=9222` HTTP discovery endpoint.
    if let Ok(ws) = fetch_ws_from_browser_url("http://127.0.0.1:9222") {
        return Ok(ResolvedChromeEndpoint {
            ws_url: ws,
            source: "fallback-http:http://127.0.0.1:9222".to_string(),
        });
    }

    if let Some(err) = last_permission_err {
        return Err(err);
    }

    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(WebGeminiError::ChromeUnavailable {
        detail: format!(
            "未发现已开启远程调试的 Chrome 实例（已检查：{searched} 与 http://127.0.0.1:9222）。\
请在 Chrome 地址栏打开 chrome://inspect/#remote-debugging 并勾选开启远程调试，或使用 --browser-url / --ws-endpoint 指定端点。"
        ),
    })
}

pub fn parse_devtools_active_port(content: &str) -> Result<String, WebGeminiError> {
    let mut lines = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let raw_port = lines.next().ok_or_else(|| WebGeminiError::ChromeUnavailable {
        detail: "DevToolsActivePort 文件为空".to_string(),
    })?;
    let raw_path = lines.next().ok_or_else(|| WebGeminiError::ChromeUnavailable {
        detail: "DevToolsActivePort 缺少 WebSocket 路径行".to_string(),
    })?;
    let port: u16 = raw_port
        .parse()
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| WebGeminiError::ChromeUnavailable {
            detail: format!("DevToolsActivePort 端口无效：{raw_port}"),
        })?;
    if !raw_path.starts_with('/') {
        return Err(WebGeminiError::ChromeUnavailable {
            detail: format!("DevToolsActivePort 路径无效：{raw_path}"),
        });
    }
    Ok(format!("ws://127.0.0.1:{port}{raw_path}"))
}

/// Shared URL authority (`host[:port]` including IPv6 `[::1]:port`) parser.
pub fn parse_authority_host_port(
    authority: &str,
    default_port: u16,
) -> Result<(String, u16), WebGeminiError> {
    let trimmed = authority.trim();
    if trimmed.is_empty() {
        return Err(WebGeminiError::InvalidArgument(
            "URL 缺少主机名".to_string(),
        ));
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (ipv6, after) = rest.split_once(']').ok_or_else(|| {
            WebGeminiError::InvalidArgument(format!("IPv6 主机格式无效：{authority}"))
        })?;
        let port = if let Some(p) = after.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| {
                WebGeminiError::InvalidArgument(format!("无效端口：{authority}"))
            })?
        } else if after.is_empty() {
            default_port
        } else {
            return Err(WebGeminiError::InvalidArgument(format!(
                "IPv6 地址后缀无效：{authority}"
            )));
        };
        return Ok((format!("[{ipv6}]"), port));
    }
    let (host, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) => {
            let port = p.parse::<u16>().map_err(|_| {
                WebGeminiError::InvalidArgument(format!("无效端口：{authority}"))
            })?;
            (h.to_string(), port)
        }
        None => (trimmed.to_string(), default_port),
    };
    if host.is_empty() {
        return Err(WebGeminiError::InvalidArgument(format!(
            "URL 缺少主机名：{authority}"
        )));
    }
    Ok((host, port))
}

/// Resolve host:port into a concrete `SocketAddr`, normalizing `localhost` to `127.0.0.1`.
pub fn resolve_socket_addr(host: &str, port: u16) -> Result<SocketAddr, WebGeminiError> {
    let normalized = if host.eq_ignore_ascii_case("localhost") {
        "127.0.0.1"
    } else {
        host
    };
    let mut addrs = format!("{normalized}:{port}").to_socket_addrs().map_err(|err| {
        WebGeminiError::ChromeUnavailable {
            detail: format!("无法解析地址 {host}:{port}：{err}"),
        }
    })?;
    addrs.next().ok_or_else(|| WebGeminiError::ChromeUnavailable {
        detail: format!("地址 {host}:{port} 无可用套接字"),
    })
}

fn read_devtools_active_port(user_data_dir: &Path) -> Result<String, WebGeminiError> {
    let port_file = user_data_dir.join("DevToolsActivePort");
    match fs::read_to_string(&port_file) {
        Ok(content) => parse_devtools_active_port(&content),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            let hint = if cfg!(target_os = "macos") {
                "macOS 拦截了读取 DevToolsActivePort：请在「系统设置 → 隐私与安全性 → 文件和文件夹」中允许当前终端访问 Google Chrome 后重试。"
            } else {
                "读取 Chrome DevToolsActivePort 权限不足，请确认当前用户可读该 Chrome 配置目录。"
            };
            Err(WebGeminiError::PermissionDenied {
                detail: format!("{} ({hint})", port_file.display()),
            })
        }
        Err(err) => Err(WebGeminiError::ChromeUnavailable {
            detail: format!("无法读取 {}：{err}", port_file.display()),
        }),
    }
}

fn validate_ws_url(ws: &str) -> Result<(), WebGeminiError> {
    if !(ws.starts_with("ws://") || ws.starts_with("wss://")) {
        return Err(WebGeminiError::InvalidArgument(format!(
            "无效的 WebSocket 端点（必须以 ws:// 或 wss:// 开头）：{ws}"
        )));
    }
    Ok(())
}

/// Minimal loopback HTTP/1.1 GET `<browser_url>/json/version` to discover `webSocketDebuggerUrl`.
fn fetch_ws_from_browser_url(browser_url: &str) -> Result<String, WebGeminiError> {
    let trimmed = browser_url.trim().trim_end_matches('/');
    let rest = trimmed.strip_prefix("http://").ok_or_else(|| {
        WebGeminiError::InvalidArgument(format!(
            "--browser-url 仅支持本机 http:// 地址：{browser_url}"
        ))
    })?;
    let authority = rest.split('/').next().unwrap_or("");
    let (host, port) = parse_authority_host_port(authority, 80)?;
    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") && host != "[::1]" {
        return Err(WebGeminiError::InvalidArgument(format!(
            "出于安全限制，--browser-url 仅允许回环地址（127.0.0.1 / localhost / [::1]），收到：{host}"
        )));
    }

    let addr = resolve_socket_addr(&host, port)?;
    let mut stream = TcpStream::connect_timeout(&addr, HTTP_PROBE_TIMEOUT).map_err(|err| {
        WebGeminiError::ChromeUnavailable {
            detail: format!("连接 {trimmed}/json/version 失败：{err}"),
        }
    })?;
    let _ = stream.set_read_timeout(Some(HTTP_PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_PROBE_TIMEOUT));

    let request = format!(
        "GET /json/version HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| WebGeminiError::ChromeUnavailable {
            detail: format!("发送 /json/version 请求失败：{err}"),
        })?;

    let mut raw = Vec::new();
    stream
        .take(256 * 1024)
        .read_to_end(&mut raw)
        .map_err(|err| WebGeminiError::ChromeUnavailable {
            detail: format!("读取 /json/version 响应失败：{err}"),
        })?;

    let text = String::from_utf8_lossy(&raw);
    let body = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))
        .map(|(_, b)| b.trim())
        .unwrap_or("");
    let json: Value = serde_json::from_str(body).map_err(|err| WebGeminiError::ChromeUnavailable {
        detail: format!("解析 {trimmed}/json/version JSON 失败：{err}"),
    })?;
    let ws = json
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| WebGeminiError::ChromeUnavailable {
            detail: format!("{trimmed}/json/version 缺少 webSocketDebuggerUrl"),
        })?;
    Ok(ws.to_string())
}

pub fn default_user_data_dirs(channel: ChromeChannel) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data).join("Google");
            let folder = match channel {
                ChromeChannel::Stable => "Chrome",
                ChromeChannel::Beta => "Chrome Beta",
                ChromeChannel::Dev => "Chrome Dev",
                ChromeChannel::Canary => "Chrome SxS",
            };
            dirs.push(base.join(folder).join("User Data"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = env::var("HOME") {
            let base = PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Google");
            let folder = match channel {
                ChromeChannel::Stable => "Chrome",
                ChromeChannel::Beta => "Chrome Beta",
                ChromeChannel::Dev => "Chrome Dev",
                ChromeChannel::Canary => "Chrome Canary",
            };
            dirs.push(base.join(folder));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(home) = env::var("HOME") {
            let base = PathBuf::from(home).join(".config");
            let folder = match channel {
                ChromeChannel::Stable => "google-chrome",
                ChromeChannel::Beta => "google-chrome-beta",
                ChromeChannel::Dev => "google-chrome-unstable",
                ChromeChannel::Canary => "google-chrome-canary",
            };
            dirs.push(base.join(folder));
        }
    }
    dirs
}

fn clean_opt(value: Option<&str>) -> Option<String> {
    value.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn clean_owned(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Bring the user's running Chrome window to the foreground so Chrome 144+'s
/// "Allow remote debugging?" dialog is immediately visible instead of hidden behind other apps.
/// Best-effort only; never fails the connection if OS focus rules decline activation.
pub fn bring_chrome_to_foreground(channel: Option<ChromeChannel>) -> bool {
    if env::var("AGENTWATCHER_CHROME_NO_FOCUS")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"))
    {
        return false;
    }
    bring_chrome_to_foreground_os(channel.unwrap_or(ChromeChannel::Stable))
}

#[cfg(target_os = "windows")]
fn bring_chrome_to_foreground_os(_channel: ChromeChannel) -> bool {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowTextLengthW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, SetWindowPos,
        ShowWindow, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
        SW_RESTORE, SW_SHOW,
    };

    fn is_chrome_process(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
            let _ = CloseHandle(handle);
            if ok == 0 || len == 0 {
                return false;
            }
            let path = OsString::from_wide(&buf[..len as usize]);
            Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("chrome.exe"))
        }
    }

    struct SearchState {
        // Prefer visible titled Chrome browser window (top-most in Z-order).
        browser_hwnd: HWND,
        fallback_hwnd: HWND,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam as *mut SearchState);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut class_buf = [0u16; 64];
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        if class_len <= 0 {
            return 1;
        }
        let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
        if class_name != "Chrome_WidgetWin_1" {
            return 1;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        if !is_chrome_process(pid) {
            return 1;
        }
        if GetWindowTextLengthW(hwnd) > 0 {
            state.browser_hwnd = hwnd;
            return 0; // Found top-most visible Chrome window in Z-order.
        }
        if state.fallback_hwnd.is_null() {
            state.fallback_hwnd = hwnd;
        }
        1
    }

    unsafe {
        let mut state = SearchState {
            browser_hwnd: std::ptr::null_mut(),
            fallback_hwnd: std::ptr::null_mut(),
        };
        let _ = EnumWindows(Some(enum_proc), (&mut state as *mut SearchState) as LPARAM);
        let target = if !state.browser_hwnd.is_null() {
            state.browser_hwnd
        } else {
            state.fallback_hwnd
        };
        if target.is_null() {
            return false;
        }

        if IsIconic(target) != 0 {
            let _ = ShowWindow(target, SW_RESTORE);
        } else {
            let _ = ShowWindow(target, SW_SHOW);
        }

        // Attach to current foreground thread briefly so Windows allows foreground handoff
        // even when invoked from a detached background bridge or terminal process.
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        } else {
            0
        };
        let target_tid = GetWindowThreadProcessId(target, std::ptr::null_mut());
        let cur_tid = GetCurrentThreadId();
        let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let attached_target =
            target_tid != 0 && target_tid != cur_tid && AttachThreadInput(cur_tid, target_tid, 1) != 0;

        // Momentary TOPMOST -> NOTOPMOST nudge guarantees visibility above always-on-top/IDE windows.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(target, HWND_TOPMOST, 0, 0, 0, 0, flags);
        let _ = SetWindowPos(target, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);

        if attached_target {
            let _ = AttachThreadInput(cur_tid, target_tid, 0);
        }
        if attached_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
        true
    }
}

#[cfg(target_os = "macos")]
fn bring_chrome_to_foreground_os(channel: ChromeChannel) -> bool {
    let app_name = match channel {
        ChromeChannel::Stable => "Google Chrome",
        ChromeChannel::Beta => "Google Chrome Beta",
        ChromeChannel::Dev => "Google Chrome Dev",
        ChromeChannel::Canary => "Google Chrome Canary",
    };
    let script = format!("tell application \"{app_name}\" to activate");
    std::process::Command::new("osascript")
        .args(["-e", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn bring_chrome_to_foreground_os(_channel: ChromeChannel) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_devtools_active_port() {
        let content = "9222\n/devtools/browser/4a95be63-e9fe-4f24-9fd7-ee6ab8623042\n";
        let ws = parse_devtools_active_port(content).expect("valid port file parses");
        assert_eq!(
            ws,
            "ws://127.0.0.1:9222/devtools/browser/4a95be63-e9fe-4f24-9fd7-ee6ab8623042"
        );
    }

    #[test]
    fn rejects_malformed_devtools_active_port() {
        assert!(parse_devtools_active_port("").is_err());
        assert!(parse_devtools_active_port("9222\n").is_err());
        assert!(parse_devtools_active_port("notaport\n/devtools/browser/abc").is_err());
        assert!(parse_devtools_active_port("9222\ndevtools/no-slash").is_err());
    }

    #[test]
    fn rejects_non_loopback_browser_url() {
        let err = fetch_ws_from_browser_url("http://192.168.1.50:9222").unwrap_err();
        assert!(matches!(err, WebGeminiError::InvalidArgument(_)));
    }

    #[test]
    fn parses_ipv4_and_ipv6_authorities() {
        assert_eq!(
            parse_authority_host_port("127.0.0.1:9222", 80).unwrap(),
            ("127.0.0.1".to_string(), 9222)
        );
        assert_eq!(
            parse_authority_host_port("[::1]:9222", 80).unwrap(),
            ("[::1]".to_string(), 9222)
        );
        assert_eq!(
            parse_authority_host_port("[::1]", 80).unwrap(),
            ("[::1]".to_string(), 80)
        );
    }
}
