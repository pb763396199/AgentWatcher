//! Synchronous Chrome DevTools Protocol (CDP) client built on `tungstenite`.
//! Zero async runtime or GUI dependency; safe inside headless `agentwatcher-cli`.

use crate::web_gemini::chrome::{
    bring_chrome_to_foreground, parse_authority_host_port, resolve_socket_addr,
};
use crate::web_gemini::{ChromeChannel, WebGeminiError};
use serde_json::{json, Value};
use std::io::ErrorKind;
use std::net::TcpStream;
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

pub struct CdpClient {
    ws: WebSocket<TcpStream>,
    next_id: u64,
}

impl CdpClient {
    pub fn connect(ws_url: &str) -> Result<Self, WebGeminiError> {
        Self::connect_with_options(ws_url, HANDSHAKE_TIMEOUT, None)
    }

    pub fn connect_with_timeout(
        ws_url: &str,
        handshake_timeout: Duration,
    ) -> Result<Self, WebGeminiError> {
        Self::connect_with_options(ws_url, handshake_timeout, None)
    }

    /// Connect to Chrome DevTools WebSocket. When `focus_chrome_channel` is `Some`, if the
    /// handshake pauses for >350ms (Chrome 144+ holding Upgrade while showing the "Allow remote
    /// debugging?" dialog), Chrome is automatically restored and brought to the foreground so the
    /// user sees the prompt immediately; fast handshakes (<350ms) never steal focus.
    pub fn connect_with_options(
        ws_url: &str,
        handshake_timeout: Duration,
        focus_chrome_channel: Option<ChromeChannel>,
    ) -> Result<Self, WebGeminiError> {
        let (host, port) = parse_ws_host_port(ws_url)?;
        let addr = resolve_socket_addr(&host, port)?;
        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|err| {
            WebGeminiError::ChromeUnavailable {
                detail: format!("连接 Chrome DevTools 套接字 ({host}:{port}) 失败：{err}"),
            }
        })?;
        // Handshake may pause while Chrome 144+ displays the "Allow remote debugging" bar.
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
                WebGeminiError::ChromeConnectTimeout {
                    detail: format!(
                        "等待 Chrome 远程调试握手超时（{} 秒）：如 Chrome 顶部弹出远程调试授权提示，请点击「允许」后重试。",
                        handshake_timeout.as_secs()
                    ),
                }
            }
            other => WebGeminiError::ChromeUnavailable {
                detail: format!("Chrome CDP WebSocket 握手失败（{ws_url}）：{other}"),
            },
        })?;

        Ok(Self { ws, next_id: 1 })
    }

    pub fn send_browser(&mut self, method: &str, params: Value) -> Result<Value, WebGeminiError> {
        self.send_raw(None, method, params, DEFAULT_CALL_TIMEOUT)
    }

    pub fn send_session(
        &mut self,
        session_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, WebGeminiError> {
        self.send_raw(Some(session_id), method, params, DEFAULT_CALL_TIMEOUT)
    }

    pub fn send_session_with_timeout(
        &mut self,
        session_id: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WebGeminiError> {
        self.send_raw(Some(session_id), method, params, timeout)
    }

    fn send_raw(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, WebGeminiError> {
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

        let _ = self.ws.get_ref().set_write_timeout(Some(CONNECT_TIMEOUT));
        self.ws
            .send(Message::text(payload.to_string()))
            .map_err(|err| WebGeminiError::ProtocolError {
                detail: format!("发送 CDP 命令 {method} 失败：{err}"),
            })?;

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(WebGeminiError::ProtocolError {
                    detail: format!("CDP 命令 {method} 超时（{} 秒）", timeout.as_secs()),
                });
            }
            let remaining = (deadline - now).min(Duration::from_millis(500));
            let _ = self.ws.get_ref().set_read_timeout(Some(remaining));

            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    let msg: Value = match serde_json::from_str(text.as_str()) {
                        Ok(val) => val,
                        Err(_) => continue,
                    };
                    if msg.get("id").and_then(Value::as_u64) == Some(id) {
                        if let Some(err) = msg.get("error") {
                            let err_msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown CDP error");
                            return Err(WebGeminiError::ProtocolError {
                                detail: format!("CDP {method} 返回错误：{err_msg} ({err})"),
                            });
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                    // Unsolicited CDP event: discard in synchronous request-response mode.
                }
                Ok(Message::Ping(data)) => {
                    let _ = self.ws.send(Message::Pong(data));
                }
                Ok(Message::Pong(_)) | Ok(Message::Binary(_)) | Ok(Message::Frame(_)) => {}
                Ok(Message::Close(_)) => {
                    return Err(WebGeminiError::ChromeUnavailable {
                        detail: format!("等待 CDP {method} 期间 Chrome 关闭了 WebSocket 连接"),
                    });
                }
                Err(WsError::Io(io_err))
                    if matches!(io_err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    continue;
                }
                Err(err) => {
                    return Err(WebGeminiError::ProtocolError {
                        detail: format!("读取 CDP {method} 响应失败：{err}"),
                    });
                }
            }
        }
    }

    pub fn eval_json(
        &mut self,
        session_id: &str,
        expression: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<Value, WebGeminiError> {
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
            return Err(WebGeminiError::DriverError {
                detail: format!("页面脚本异常：{desc}"),
            });
        }
        Ok(result
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn set_file_input_files(
        &mut self,
        session_id: &str,
        selector: &str,
        files: &[String],
    ) -> Result<(), WebGeminiError> {
        let _ = self.send_session(session_id, "DOM.enable", json!({}));
        let doc = self.send_session(
            session_id,
            "DOM.getDocument",
            json!({ "depth": 1, "pierce": true }),
        )?;
        let root_id = doc
            .pointer("/root/nodeId")
            .and_then(Value::as_i64)
            .ok_or_else(|| WebGeminiError::DriverError {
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
            .ok_or_else(|| WebGeminiError::DriverError {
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

fn parse_ws_host_port(ws_url: &str) -> Result<(String, u16), WebGeminiError> {
    let (rest, default_port) = if let Some(r) = ws_url.strip_prefix("ws://") {
        (r, 80)
    } else if let Some(r) = ws_url.strip_prefix("wss://") {
        (r, 443)
    } else {
        return Err(WebGeminiError::InvalidArgument(format!(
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
