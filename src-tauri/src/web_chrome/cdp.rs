//! Synchronous Chrome DevTools Protocol (CDP) client built on `tungstenite`.
//! Zero async runtime or GUI dependency; safe inside headless `agentwatcher-cli`.
//! Supports two interchangeable transports:
//! - `Direct`: direct RFC 6455 WebSocket to Chrome (`ws://127.0.0.1:9222/...`)
//! - `Relay`: local loopback NDJSON frame tunnel through the pure persistent Chrome CDP relay
//!   hosted by `AgentWatcher.exe` or `agentwatcher-cli gemini bridge` (so CLI updates never
//!   require restarting the approved Chrome connection).

use crate::web_chrome::chrome::{
    bring_chrome_to_foreground, parse_authority_host_port, resolve_socket_addr,
};
use crate::web_chrome::{ChromeChannel, WebChromeError};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::client::client_with_config;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error as WsError, Message, WebSocket};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_BUFFERED_EVENTS: usize = 512;

#[derive(Debug, Clone)]
pub struct CapturedDownload {
    pub path: PathBuf,
    pub guid: String,
    pub suggested_filename: String,
    pub url: String,
    pub byte_size: u64,
}

enum CdpTransport {
    Direct(WebSocket<TcpStream>),
    Relay {
        stream: TcpStream,
        read_buf: Vec<u8>,
    },
}

pub struct CdpClient {
    transport: CdpTransport,
    next_id: u64,
    capture_events: bool,
    pending_events: VecDeque<Value>,
}

impl CdpClient {
    pub fn connect(ws_url: &str) -> Result<Self, WebChromeError> {
        Self::connect_with_options(ws_url, HANDSHAKE_TIMEOUT, None)
    }

    pub fn connect_with_timeout(
        ws_url: &str,
        handshake_timeout: Duration,
    ) -> Result<Self, WebChromeError> {
        Self::connect_with_options(ws_url, handshake_timeout, None)
    }

    /// Wrap an already-established local loopback CDP relay stream (post `cdp.session` handshake).
    pub(crate) fn from_relay_stream(stream: TcpStream, leftover: Vec<u8>) -> Self {
        Self {
            transport: CdpTransport::Relay {
                stream,
                read_buf: leftover,
            },
            next_id: 1,
            capture_events: false,
            pending_events: VecDeque::new(),
        }
    }

    /// Connect directly to Chrome DevTools WebSocket. When `focus_chrome_channel` is `Some`, if
    /// the handshake pauses for >350ms (Chrome 144+ showing "Allow remote debugging?"), Chrome is
    /// automatically restored and brought to the foreground.
    pub fn connect_with_options(
        ws_url: &str,
        handshake_timeout: Duration,
        focus_chrome_channel: Option<ChromeChannel>,
    ) -> Result<Self, WebChromeError> {
        let (host, port) = parse_ws_host_port(ws_url)?;
        let addr = resolve_socket_addr(&host, port)?;
        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|err| {
            WebChromeError::ChromeUnavailable {
                detail: format!("连接 Chrome DevTools 套接字 ({host}:{port}) 失败：{err}"),
            }
        })?;
        let _ = stream.set_read_timeout(Some(handshake_timeout));
        let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));
        let _ = stream.set_nodelay(true);

        let mut cfg = WebSocketConfig::default();
        cfg.max_message_size = Some(MAX_MESSAGE_BYTES);
        cfg.max_frame_size = Some(MAX_FRAME_BYTES);

        let done_flag = Arc::new(AtomicBool::new(false));
        if let Some(ch) = focus_chrome_channel {
            let done_clone = done_flag.clone();
            thread::spawn(move || {
                for delay_ms in [350u64, 900u64] {
                    thread::sleep(Duration::from_millis(delay_ms));
                    if done_clone.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = bring_chrome_to_foreground(Some(ch));
                }
            });
        }

        let handshake_res = client_with_config(ws_url, stream, Some(cfg));
        done_flag.store(true, Ordering::Relaxed);

        let (ws, _resp) = handshake_res.map_err(|err| match err {
            tungstenite::HandshakeError::Failure(WsError::Io(io_err))
                if matches!(io_err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                WebChromeError::ChromeConnectTimeout {
                    detail: format!(
                        "等待 Chrome 远程调试握手超时（{} 秒）：如 Chrome 顶部弹出远程调试授权提示，请点击「允许」后重试。",
                        handshake_timeout.as_secs()
                    ),
                }
            }
            other => WebChromeError::ChromeUnavailable {
                detail: format!("Chrome CDP WebSocket 握手失败（{ws_url}）：{other}"),
            },
        })?;

        Ok(Self {
            transport: CdpTransport::Direct(ws),
            next_id: 1,
            capture_events: false,
            pending_events: VecDeque::new(),
        })
    }

    /// Expose underlying direct WebSocket for the pure CDP relay loop in `bridge.rs`.
    pub(crate) fn into_direct_ws(self) -> Option<WebSocket<TcpStream>> {
        match self.transport {
            CdpTransport::Direct(ws) => Some(ws),
            CdpTransport::Relay { .. } => None,
        }
    }

    pub fn send_browser(&mut self, method: &str, params: Value) -> Result<Value, WebChromeError> {
        self.send_raw(None, method, params, DEFAULT_CALL_TIMEOUT)
    }

    pub fn send_session(
        &mut self,
        session_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, WebChromeError> {
        self.send_raw(Some(session_id), method, params, DEFAULT_CALL_TIMEOUT)
    }

    pub fn send_session_with_timeout(
        &mut self,
        session_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WebChromeError> {
        self.send_raw(Some(session_id), method, params, timeout)
    }

    fn push_event(&mut self, msg: Value) {
        if !self.capture_events {
            return;
        }
        if self.pending_events.len() >= MAX_BUFFERED_EVENTS {
            let _ = self.pending_events.pop_front();
        }
        self.pending_events.push_back(msg);
    }

    fn send_text_frame(&mut self, text: &str, method: &str) -> Result<(), WebChromeError> {
        match &mut self.transport {
            CdpTransport::Direct(ws) => {
                let _ = ws.get_ref().set_write_timeout(Some(CONNECT_TIMEOUT));
                ws.send(Message::text(text.to_string())).map_err(|err| {
                    WebChromeError::ProtocolError {
                        detail: format!("发送 CDP 命令 {method} 失败：{err}"),
                    }
                })
            }
            CdpTransport::Relay { stream, .. } => {
                let _ = stream.set_write_timeout(Some(CONNECT_TIMEOUT));
                let mut line = String::with_capacity(text.len() + 1);
                line.push_str(text);
                line.push('\n');
                stream.write_all(line.as_bytes()).map_err(|err| {
                    WebChromeError::ChromeUnavailable {
                        detail: format!("通过本机 CDP 桥接发送 {method} 失败：{err}"),
                    }
                })
            }
        }
    }

    /// Read one raw CDP JSON text message within `step_timeout`. Returns `Ok(None)` on timeout.
    fn read_text_frame(
        &mut self,
        step_timeout: Duration,
        context: &str,
    ) -> Result<Option<String>, WebChromeError> {
        match &mut self.transport {
            CdpTransport::Direct(ws) => {
                let _ = ws.get_ref().set_read_timeout(Some(step_timeout));
                match ws.read() {
                    Ok(Message::Text(text)) => Ok(Some(text.to_string())),
                    Ok(Message::Ping(data)) => {
                        let _ = ws.send(Message::Pong(data));
                        Ok(None)
                    }
                    Ok(Message::Pong(_)) | Ok(Message::Binary(_)) | Ok(Message::Frame(_)) => {
                        Ok(None)
                    }
                    Ok(Message::Close(_)) => Err(WebChromeError::ChromeUnavailable {
                        detail: format!("{context}期间 Chrome 关闭了 WebSocket 连接"),
                    }),
                    Err(WsError::Io(io_err))
                        if matches!(io_err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        Ok(None)
                    }
                    Err(err) => Err(WebChromeError::ProtocolError {
                        detail: format!("{context}读取 CDP 响应失败：{err}"),
                    }),
                }
            }
            CdpTransport::Relay { stream, read_buf } => {
                if let Some(pos) = read_buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = read_buf.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line_bytes).trim().to_string();
                    return Ok(if text.is_empty() { None } else { Some(text) });
                }
                let _ = stream.set_read_timeout(Some(step_timeout));
                let mut chunk = [0u8; 8192];
                match stream.read(&mut chunk) {
                    Ok(0) => Err(WebChromeError::ChromeUnavailable {
                        detail: format!("{context}期间本机 Chrome CDP 桥接断开了连接"),
                    }),
                    Ok(n) => {
                        if read_buf.len() + n > MAX_MESSAGE_BYTES {
                            return Err(WebChromeError::ProtocolError {
                                detail: "本机 CDP 桥接返回单帧体积超过上限".to_string(),
                            });
                        }
                        read_buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = read_buf.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = read_buf.drain(..=pos).collect();
                            let text = String::from_utf8_lossy(&line_bytes).trim().to_string();
                            return Ok(if text.is_empty() { None } else { Some(text) });
                        }
                        Ok(None)
                    }
                    Err(io_err)
                        if matches!(io_err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        Ok(None)
                    }
                    Err(err) => Err(WebChromeError::ChromeUnavailable {
                        detail: format!("{context}读取本机 CDP 桥接响应失败：{err}"),
                    }),
                }
            }
        }
    }

    fn send_raw(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WebChromeError> {
        let id = self.next_id;
        self.next_id += 1;

        let mut payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            payload["sessionId"] = Value::String(sid.to_string());
        }

        self.send_text_frame(&payload.to_string(), method)?;

        let deadline = Instant::now() + timeout;
        let ctx = format!("等待 CDP {method}");
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(WebChromeError::ProtocolError {
                    detail: format!("CDP 命令 {method} 超时（{} 秒）", timeout.as_secs()),
                });
            }
            let remaining = (deadline - now).min(Duration::from_millis(500));
            let Some(text) = self.read_text_frame(remaining, &ctx)? else {
                continue;
            };
            let msg: Value = match serde_json::from_str(&text) {
                Ok(val) => val,
                Err(_) => continue,
            };
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = msg.get("error") {
                    let err_msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown CDP error");
                    return Err(WebChromeError::ProtocolError {
                        detail: format!("CDP {method} 返回错误：{err_msg} ({err})"),
                    });
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            if msg.get("method").and_then(Value::as_str).is_some() {
                self.push_event(msg);
            }
        }
    }

    fn next_event(&mut self, deadline: Instant) -> Result<Option<Value>, WebChromeError> {
        if let Some(ev) = self.pending_events.pop_front() {
            return Ok(Some(ev));
        }
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining = (deadline - now).min(Duration::from_millis(500));
            let Some(text) = self.read_text_frame(remaining, "等待 Chrome 下载事件")? else {
                continue;
            };
            let msg: Value = match serde_json::from_str(&text) {
                Ok(val) => val,
                Err(_) => continue,
            };
            if msg.get("method").and_then(Value::as_str).is_some() {
                return Ok(Some(msg));
            }
        }
    }

    /// Zero-copy binary media capture via `Browser.setDownloadBehavior (allowAndName)`.
    pub fn capture_download<F>(
        &mut self,
        download_dir: &Path,
        timeout: Duration,
        trigger: F,
    ) -> Result<CapturedDownload, WebChromeError>
    where
        F: FnOnce(&mut Self) -> Result<(), WebChromeError>,
    {
        fs::create_dir_all(download_dir).map_err(|err| WebChromeError::IoError {
            detail: format!("创建下载暂存目录 {} 失败：{err}", download_dir.display()),
        })?;
        let canonical_dir =
            fs::canonicalize(download_dir).unwrap_or_else(|_| download_dir.to_path_buf());
        let dir_str = {
            let s = canonical_dir.to_string_lossy();
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
        };

        self.send_browser(
            "Browser.setDownloadBehavior",
            json!({
                "behavior": "allowAndName",
                "downloadPath": dir_str,
                "eventsEnabled": true,
            }),
        )?;

        self.pending_events.clear();
        self.capture_events = true;

        let capture_res = (|| -> Result<CapturedDownload, WebChromeError> {
            trigger(self)?;

            let deadline = Instant::now() + timeout;
            let mut active_guid: Option<String> = None;
            let mut suggested_filename = String::new();
            let mut download_url = String::new();

            loop {
                let Some(ev) = self.next_event(deadline)? else {
                    return Err(WebChromeError::DownloadFailed {
                        detail: format!("等待 Chrome 下载完成超时（{} 秒）", timeout.as_secs()),
                    });
                };
                let method = ev.get("method").and_then(Value::as_str).unwrap_or("");
                let params = ev.get("params").unwrap_or(&Value::Null);
                match method {
                    "Browser.downloadWillBegin" => {
                        let guid = params
                            .get("guid")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !guid.is_empty() && active_guid.is_none() {
                            active_guid = Some(guid);
                            suggested_filename = params
                                .get("suggestedFilename")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            download_url = params
                                .get("url")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                        }
                    }
                    "Browser.downloadProgress" => {
                        let Some(ref expected) = active_guid else {
                            continue;
                        };
                        let guid = params.get("guid").and_then(Value::as_str).unwrap_or("");
                        if guid != expected {
                            continue;
                        }
                        let state = params.get("state").and_then(Value::as_str).unwrap_or("");
                        if state == "canceled" {
                            return Err(WebChromeError::DownloadFailed {
                                detail: format!(
                                    "Chrome 取消了媒体下载（{}）",
                                    if suggested_filename.is_empty() {
                                        guid
                                    } else {
                                        &suggested_filename
                                    }
                                ),
                            });
                        }
                        if state == "completed" {
                            let resolved_guid = expected.clone();
                            let saved_path = locate_downloaded_file(
                                &canonical_dir,
                                &resolved_guid,
                                &suggested_filename,
                            )
                            .ok_or_else(|| WebChromeError::DownloadFailed {
                                detail: format!(
                                    "Chrome 报告下载完成，但在暂存目录 {} 中未找到产物（guid={resolved_guid}）",
                                    canonical_dir.display()
                                ),
                            })?;
                            let byte_size =
                                fs::metadata(&saved_path).map(|m| m.len()).unwrap_or(0);
                            if byte_size == 0 {
                                return Err(WebChromeError::DownloadFailed {
                                    detail: format!(
                                        "下载得到的产物为空文件：{}",
                                        saved_path.display()
                                    ),
                                });
                            }
                            return Ok(CapturedDownload {
                                path: saved_path,
                                guid: resolved_guid,
                                suggested_filename,
                                url: download_url,
                                byte_size,
                            });
                        }
                    }
                    _ => {}
                }
            }
        })();

        self.capture_events = false;
        self.pending_events.clear();
        let _ = self.send_browser(
            "Browser.setDownloadBehavior",
            json!({ "behavior": "default" }),
        );
        capture_res
    }

    pub fn eval_json(
        &mut self,
        session_id: &str,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, WebChromeError> {
        let result = self.send_session_with_timeout(
            session_id,
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": await_promise,
                "userGesture": true,
            }),
            timeout,
        )?;
        if let Some(exc) = result.get("exceptionDetails") {
            let desc = exc
                .pointer("/exception/description")
                .or_else(|| exc.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("JavaScript exception");
            return Err(WebChromeError::DriverError {
                detail: format!("页面脚本异常：{desc}"),
            });
        }
        Ok(result
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn navigate_in_place(&mut self, session_id: &str, url: &str) -> Result<(), WebChromeError> {
        let _ = self.send_session(session_id, "Page.navigate", json!({ "url": url }))?;
        Ok(())
    }

    pub fn click_at(&mut self, session_id: &str, x: f64, y: f64) -> Result<(), WebChromeError> {
        for ev_type in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let mut params = json!({
                "type": ev_type,
                "x": x,
                "y": y,
                "button": "left",
                "clickCount": 1,
            });
            if ev_type == "mouseMoved" {
                params["button"] = Value::String("none".to_string());
                params["clickCount"] = json!(0);
            }
            self.send_session(session_id, "Input.dispatchMouseEvent", params)?;
        }
        Ok(())
    }

    pub fn set_file_input_files(
        &mut self,
        session_id: &str,
        selector: &str,
        files: &[String],
    ) -> Result<(), WebChromeError> {
        let _ = self.send_session(session_id, "DOM.enable", json!({}));
        let doc = self.send_session(
            session_id,
            "DOM.getDocument",
            json!({ "depth": 1, "pierce": true }),
        )?;
        let root_id = doc
            .pointer("/root/nodeId")
            .and_then(Value::as_i64)
            .ok_or_else(|| WebChromeError::DriverError {
                detail: "DOM.getDocument 未返回 root nodeId".to_string(),
            })?;
        let found = self.send_session(
            session_id,
            "DOM.querySelector",
            json!({ "nodeId": root_id, "selector": selector }),
        )?;
        let node_id = found
            .get("nodeId")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| WebChromeError::DriverError {
                detail: format!("页面未找到文件上传节点：{selector}"),
            })?;
        self.send_session(
            session_id,
            "DOM.setFileInputFiles",
            json!({
                "nodeId": node_id,
                "files": files,
            }),
        )?;
        Ok(())
    }

    pub fn close_target_best_effort(&mut self, target_id: &str) {
        let _ = self.send_browser("Target.closeTarget", json!({ "targetId": target_id }));
    }
}

fn locate_downloaded_file(dir: &Path, guid: &str, suggested_filename: &str) -> Option<PathBuf> {
    if !guid.is_empty() {
        let by_guid = dir.join(guid);
        if by_guid.is_file() {
            return Some(by_guid);
        }
    }
    if !suggested_filename.is_empty() {
        let by_name = dir.join(suggested_filename);
        if by_name.is_file() {
            return Some(by_name);
        }
    }
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.ends_with(".crdownload") || name.ends_with(".tmp") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(prev, _)| mtime >= *prev) {
            best = Some((mtime, p));
        }
    }
    best.map(|(_, p)| p)
}

fn parse_ws_host_port(ws_url: &str) -> Result<(String, u16), WebChromeError> {
    let (rest, default_port) = if let Some(r) = ws_url.strip_prefix("ws://") {
        (r, 80)
    } else if let Some(r) = ws_url.strip_prefix("wss://") {
        (r, 443)
    } else {
        return Err(WebChromeError::InvalidArgument(format!(
            "无效 WebSocket URL：{ws_url}"
        )));
    };
    let authority = rest.split('/').next().unwrap_or("");
    parse_authority_host_port(authority, default_port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ws_host_and_port() {
        let (h, p) =
            parse_ws_host_port("ws://127.0.0.1:9222/devtools/browser/abc").expect("parses");
        assert_eq!(h, "127.0.0.1");
        assert_eq!(p, 9222);

        let (h6, p6) = parse_ws_host_port("ws://[::1]:9222/devtools/browser/abc").expect("ipv6");
        assert_eq!(h6, "[::1]");
        assert_eq!(p6, 9222);
    }
}
