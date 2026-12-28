//! Persistent local Chrome CDP bridge daemon (`agentwatcher-cli gemini connect` / `disconnect`).
//! Holds ONE user-approved Chrome WebSocket connection open so every subsequent `gemini status`
//! and `gemini ask` from any agent (Codex, Claude Code, OpenCode, ZCode, Antigravity, shell)
//! executes with zero repeated Chrome "Allow remote debugging?" dialogs.

use crate::web_gemini::cdp::CdpClient;
use crate::web_gemini::chrome;
use crate::web_gemini::driver;
use crate::web_gemini::{
    ChromeTargetOptions, WebGeminiAskRequest, WebGeminiAskResult, WebGeminiError, WebGeminiMode,
    WebGeminiModel, WebGeminiStatus, WebGeminiThink,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_CONNECT_WAIT_SECS: u64 = 60;
const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCard {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub endpoint_source: String,
    pub chrome_version: Option<String>,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeConnectResult {
    pub connected: bool,
    pub already_running: bool,
    pub pid: u32,
    pub port: u16,
    pub endpoint_source: String,
    pub chrome_version: Option<String>,
    pub gemini_tab_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDisconnectResult {
    pub stopped: bool,
    pub was_running: bool,
    pub pid: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeAskPayload {
    prompt: String,
    upload_files: Vec<PathBuf>,
    model: WebGeminiModel,
    think: Option<WebGeminiThink>,
    mode: WebGeminiMode,
    temporary: bool,
    conversation: Option<String>,
    out: Option<PathBuf>,
    timeout_secs: Option<u64>,
    stall_timeout_secs: Option<u64>,
    keep_tab: bool,
    include_content: bool,
}

pub fn bridge_card_path() -> PathBuf {
    if let Ok(custom) = env::var("AGENTWATCHER_GEMINI_BRIDGE_FILE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-gemini")
        .join("bridge.json")
}

fn read_bridge_card() -> Option<BridgeCard> {
    let raw = fs::read(bridge_card_path()).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn write_bridge_card(card: &BridgeCard) -> Result<(), WebGeminiError> {
    let path = bridge_card_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| WebGeminiError::IoError {
            detail: format!("创建桥接目录 {} 失败：{err}", parent.display()),
        })?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(card).map_err(|err| WebGeminiError::IoError {
        detail: format!("序列化 bridge.json 失败：{err}"),
    })?;
    fs::write(&tmp, &bytes).map_err(|err| WebGeminiError::IoError {
        detail: format!("写入临时桥接文件失败：{err}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|err| WebGeminiError::IoError {
        detail: format!("落盘 bridge.json 失败：{err}"),
    })?;
    Ok(())
}

fn remove_bridge_card_if_owned(token: &str) {
    if let Some(card) = read_bridge_card() {
        if constant_time_eq(card.token.as_bytes(), token.as_bytes()) {
            let _ = fs::remove_file(bridge_card_path());
        }
    }
}

/// Constant-time byte comparison for loopback bearer token verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn rpc_call(
    card: &BridgeCard,
    op: &str,
    payload: Value,
    read_timeout: Duration,
) -> Result<Value, WebGeminiError> {
    let addr: SocketAddr = format!("127.0.0.1:{}", card.port)
        .parse()
        .map_err(|err| WebGeminiError::ChromeUnavailable {
            detail: format!("无效桥接端口 {}：{err}", card.port),
        })?;
    let mut stream = TcpStream::connect_timeout(&addr, CLIENT_CONNECT_TIMEOUT).map_err(|err| {
        WebGeminiError::ChromeUnavailable {
            detail: format!("连接本机 Gemini 桥接失败：{err}"),
        }
    })?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_nodelay(true);

    let req = json!({
        "token": card.token,
        "op": op,
        "payload": payload,
    });
    let mut line = serde_json::to_string(&req).map_err(|err| WebGeminiError::ProtocolError {
        detail: format!("序列化桥接请求失败：{err}"),
    })?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|err| WebGeminiError::ProtocolError {
            detail: format!("发送桥接请求失败：{err}"),
        })?;

    let mut reader = BufReader::new(stream.take((MAX_LINE_BYTES as u64) + 1));
    let mut resp_line = String::new();
    let n = reader
        .read_line(&mut resp_line)
        .map_err(|err| WebGeminiError::ProtocolError {
            detail: format!("读取桥接响应失败：{err}"),
        })?;
    if n > MAX_LINE_BYTES {
        return Err(WebGeminiError::ProtocolError {
            detail: "桥接响应超过体积上限".to_string(),
        });
    }
    let resp: Value =
        serde_json::from_str(resp_line.trim()).map_err(|err| WebGeminiError::ProtocolError {
            detail: format!("解析桥接响应 JSON 失败：{err}"),
        })?;
    if resp.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(resp.get("data").cloned().unwrap_or(Value::Null))
    } else {
        let code = resp
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("driver_failed");
        let message = resp
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("桥接执行失败")
            .to_string();
        Err(error_from_wire(code, message))
    }
}

fn error_from_wire(code: &str, detail: String) -> WebGeminiError {
    match code {
        "invalid_argument" => WebGeminiError::InvalidArgument(detail),
        "chrome_unavailable" => WebGeminiError::ChromeUnavailable { detail },
        "chrome_connect_timeout" => WebGeminiError::ChromeConnectTimeout { detail },
        "permission_denied" => WebGeminiError::PermissionDenied { detail },
        "not_logged_in" => WebGeminiError::NotLoggedIn { detail },
        "captcha_blocked" => WebGeminiError::CaptchaBlocked { detail },
        "stream_stalled" => WebGeminiError::StreamStalled {
            stall_secs: 0,
            detail,
        },
        "generation_timeout" => WebGeminiError::Timeout {
            secs: 0,
            detail: Some(detail),
        },
        "empty_response" => WebGeminiError::EmptyResponse { detail },
        "cdp_protocol_error" => WebGeminiError::ProtocolError { detail },
        "io_error" => WebGeminiError::IoError { detail },
        _ => WebGeminiError::DriverError { detail },
    }
}

/// Try querying status via an active local bridge. Returns `None` if no healthy bridge exists.
pub fn try_status_via_bridge() -> Option<Result<WebGeminiStatus, WebGeminiError>> {
    let card = read_bridge_card()?;
    match rpc_call(&card, "status", Value::Null, Duration::from_secs(20)) {
        Ok(val) => match serde_json::from_value::<WebGeminiStatus>(val) {
            Ok(status) => Some(Ok(status)),
            Err(err) => Some(Err(WebGeminiError::ProtocolError {
                detail: format!("解析桥接状态失败：{err}"),
            })),
        },
        Err(WebGeminiError::ChromeUnavailable { .. }) => {
            // Stale bridge card; let caller fall back to direct connect.
            let _ = fs::remove_file(bridge_card_path());
            None
        }
        Err(err) => Some(Err(err)),
    }
}

/// Try running `ask` via an active local bridge. Returns `None` if no healthy bridge exists.
pub fn try_ask_via_bridge(
    request: &WebGeminiAskRequest,
    prompt_text: &str,
    upload_files: &[PathBuf],
    include_content: bool,
) -> Option<Result<WebGeminiAskResult, WebGeminiError>> {
    let card = read_bridge_card()?;
    // Verify bridge is reachable first so stale card falls back cleanly instead of failing.
    if rpc_call(&card, "ping", Value::Null, Duration::from_secs(3)).is_err() {
        let _ = fs::remove_file(bridge_card_path());
        return None;
    }

    let payload = BridgeAskPayload {
        prompt: prompt_text.to_string(),
        upload_files: upload_files.to_vec(),
        model: request.model,
        think: request.think,
        mode: request.mode,
        temporary: request.temporary,
        conversation: request.conversation.clone(),
        out: request.out.clone(),
        timeout_secs: request.timeout_secs,
        stall_timeout_secs: request.stall_timeout_secs,
        keep_tab: request.keep_tab,
        include_content,
    };

    let wait = Duration::from_secs(request.effective_timeout_secs().saturating_add(45));
    let val = match rpc_call(
        &card,
        "ask",
        serde_json::to_value(payload).unwrap_or(Value::Null),
        wait,
    ) {
        Ok(v) => v,
        Err(err) => return Some(Err(err)),
    };
    match serde_json::from_value::<WebGeminiAskResult>(val) {
        Ok(res) => Some(Ok(res)),
        Err(err) => Some(Err(WebGeminiError::ProtocolError {
            detail: format!("解析桥接 ask 结果失败：{err}"),
        })),
    }
}

/// Start (or reuse) the persistent background Chrome CDP bridge.
pub fn connect_bridge(
    options: &ChromeTargetOptions,
    wait_secs: Option<u64>,
) -> Result<BridgeConnectResult, WebGeminiError> {
    // Reuse an already healthy bridge without spawning a second process or triggering a new prompt.
    if let Some(card) = read_bridge_card() {
        if let Ok(val) = rpc_call(&card, "status", Value::Null, Duration::from_secs(10)) {
            if let Ok(status) = serde_json::from_value::<WebGeminiStatus>(val) {
                return Ok(BridgeConnectResult {
                    connected: true,
                    already_running: true,
                    pid: card.pid,
                    port: card.port,
                    endpoint_source: card.endpoint_source,
                    chrome_version: status.chrome_version.or(card.chrome_version),
                    gemini_tab_count: status.gemini_tabs.len(),
                });
            }
        }
        let _ = fs::remove_file(bridge_card_path());
    }

    // Fail fast if Chrome remote debugging isn't discoverable before spawning daemon.
    let _ = chrome::resolve_chrome_endpoint(options)?;

    let ready_file = env::temp_dir()
        .join("AgentWatcher")
        .join("web-gemini")
        .join(format!("ready-{}.json", uuid::Uuid::new_v4()));
    if let Some(parent) = ready_file.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let exe = env::current_exe().map_err(|err| WebGeminiError::IoError {
        detail: format!("无法获取当前可执行文件路径：{err}"),
    })?;
    let wait_secs_val = wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS);
    let mut cmd = Command::new(exe);
    cmd.args(["gemini", "bridge", "--ready-file"])
        .arg(&ready_file)
        .args(["--timeout", &wait_secs_val.to_string()]);
    if let Some(ws) = &options.ws_endpoint {
        cmd.args(["--ws-endpoint", ws]);
    }
    if let Some(url) = &options.browser_url {
        cmd.args(["--browser-url", url]);
    }
    if let Some(dir) = &options.user_data_dir {
        cmd.args(["--user-data-dir", dir]);
    }
    if let Some(ch) = options.channel {
        let ch_str = match ch {
            crate::web_gemini::ChromeChannel::Stable => "stable",
            crate::web_gemini::ChromeChannel::Beta => "beta",
            crate::web_gemini::ChromeChannel::Dev => "dev",
            crate::web_gemini::ChromeChannel::Canary => "canary",
        };
        cmd.args(["--channel", ch_str]);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = cmd.spawn().map_err(|err| WebGeminiError::IoError {
        detail: format!("拉起常驻桥接进程失败：{err}"),
    })?;

    let deadline = Instant::now() + Duration::from_secs(wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS));
    loop {
        if let Ok(raw) = fs::read_to_string(&ready_file) {
            let _ = fs::remove_file(&ready_file);
            let val: Value = serde_json::from_str(&raw).map_err(|err| WebGeminiError::ProtocolError {
                detail: format!("解析桥接就绪信号失败：{err}"),
            })?;
            if val.get("ok").and_then(Value::as_bool) == Some(true) {
                let card: BridgeCard = serde_json::from_value(
                    val.get("card").cloned().unwrap_or(Value::Null),
                )
                .map_err(|err| WebGeminiError::ProtocolError {
                    detail: format!("解析 bridge card 失败：{err}"),
                })?;
                let tab_count = val
                    .get("geminiTabCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                return Ok(BridgeConnectResult {
                    connected: true,
                    already_running: false,
                    pid: card.pid,
                    port: card.port,
                    endpoint_source: card.endpoint_source,
                    chrome_version: card.chrome_version,
                    gemini_tab_count: tab_count,
                });
            }
            let code = val
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("chrome_unavailable");
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("桥接启动失败")
                .to_string();
            return Err(error_from_wire(code, message));
        }
        if let Ok(Some(status)) = child.try_wait() {
            let _ = fs::remove_file(&ready_file);
            return Err(WebGeminiError::ChromeUnavailable {
                detail: format!("常驻桥接进程意外退出（{status}），未能建立 Chrome 连接"),
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = fs::remove_file(&ready_file);
            return Err(WebGeminiError::ChromeConnectTimeout {
                detail: format!(
                    "等待 Chrome 远程调试授权超时（{} 秒）：请在 Chrome 顶部弹出的提示框点击「允许」后重试。",
                    wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS)
                ),
            });
        }
        thread::sleep(Duration::from_millis(150));
    }
}

/// Stop the persistent background Chrome CDP bridge if running.
pub fn disconnect_bridge() -> Result<BridgeDisconnectResult, WebGeminiError> {
    let Some(card) = read_bridge_card() else {
        return Ok(BridgeDisconnectResult {
            stopped: true,
            was_running: false,
            pid: None,
        });
    };
    let pid = card.pid;
    let res = rpc_call(&card, "shutdown", Value::Null, Duration::from_secs(5));
    let _ = fs::remove_file(bridge_card_path());
    match res {
        Ok(_) => Ok(BridgeDisconnectResult {
            stopped: true,
            was_running: true,
            pid: Some(pid),
        }),
        Err(WebGeminiError::ChromeUnavailable { .. }) => Ok(BridgeDisconnectResult {
            stopped: true,
            was_running: false,
            pid: Some(pid),
        }),
        Err(err) => Err(err),
    }
}

fn write_ready_signal(ready_file: Option<&Path>, value: &Value) {
    let Some(path) = ready_file else {
        return;
    };
    let tmp = path.with_extension("tmp");
    if let Ok(bytes) = serde_json::to_vec(value) {
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

/// Internal long-lived daemon loop (`agentwatcher-cli gemini bridge`).
pub fn run_bridge_daemon(
    options: &ChromeTargetOptions,
    ready_file: Option<&Path>,
    handshake_timeout_secs: Option<u64>,
) -> Result<(), WebGeminiError> {
    let resolved = match chrome::resolve_chrome_endpoint(options) {
        Ok(r) => r,
        Err(err) => {
            write_ready_signal(
                ready_file,
                &json!({ "ok": false, "code": err.code(), "message": err.message() }),
            );
            return Err(err);
        }
    };

    let hs_timeout = Duration::from_secs(handshake_timeout_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS));
    let focus_channel = if resolved.source.starts_with("devtools-active-port:")
        || resolved.source.starts_with("user-data-dir:")
    {
        Some(options.channel.unwrap_or(crate::web_gemini::ChromeChannel::Stable))
    } else {
        None
    };
    let mut cdp = match CdpClient::connect_with_options(&resolved.ws_url, hs_timeout, focus_channel) {
        Ok(c) => c,
        Err(err) => {
            write_ready_signal(
                ready_file,
                &json!({ "ok": false, "code": err.code(), "message": err.message() }),
            );
            return Err(err);
        }
    };

    let (chrome_version, initial_tabs) = match driver::inspect_gemini_tabs(&mut cdp) {
        Ok(res) => res,
        Err(err) => {
            write_ready_signal(
                ready_file,
                &json!({ "ok": false, "code": err.code(), "message": err.message() }),
            );
            return Err(err);
        }
    };

    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|err| {
        let e = WebGeminiError::IoError {
            detail: format!("绑定本地回环桥接端口失败：{err}"),
        };
        write_ready_signal(
            ready_file,
            &json!({ "ok": false, "code": e.code(), "message": e.message() }),
        );
        e
    })?;
    let port = listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(0);
    let _ = listener.set_nonblocking(true);

    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let started_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let card = BridgeCard {
        port,
        token: token.clone(),
        pid: std::process::id(),
        endpoint_source: format!("bridge({})", resolved.source),
        chrome_version: chrome_version.clone(),
        started_at_ms,
    };

    if let Err(err) = write_bridge_card(&card) {
        write_ready_signal(
            ready_file,
            &json!({ "ok": false, "code": err.code(), "message": err.message() }),
        );
        return Err(err);
    }

    write_ready_signal(
        ready_file,
        &json!({
            "ok": true,
            "card": card,
            "geminiTabCount": initial_tabs.len(),
        }),
    );

    let mut last_heartbeat = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _addr)) => {
                let should_exit = handle_client(stream, &card, &mut cdp);
                last_heartbeat = Instant::now();
                if should_exit {
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                    if cdp.send_browser("Browser.getVersion", json!({})).is_err() {
                        // Chrome closed or remote debugging disabled: exit cleanly.
                        break;
                    }
                    last_heartbeat = Instant::now();
                }
                thread::sleep(Duration::from_millis(80));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    remove_bridge_card_if_owned(&token);
    Ok(())
}

fn handle_client(mut stream: TcpStream, card: &BridgeCard, cdp: &mut CdpClient) -> bool {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut line = String::new();
    {
        let mut reader = BufReader::new((&stream).take((MAX_LINE_BYTES as u64) + 1));
        match reader.read_line(&mut line) {
            Ok(n) if n <= MAX_LINE_BYTES => {}
            Ok(_) => {
                send_wire(
                    &mut stream,
                    &json!({ "ok": false, "code": "invalid_argument", "message": "bridge request exceeds max size" }),
                );
                return false;
            }
            Err(_) => return false,
        }
    }

    let req: Value = match serde_json::from_str(line.trim()) {
        Ok(v) => v,
        Err(_) => {
            send_wire(&mut stream, &json!({ "ok": false, "code": "invalid_argument", "message": "invalid JSON" }));
            return false;
        }
    };

    let provided = req.get("token").and_then(Value::as_str).unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), card.token.as_bytes()) {
        send_wire(
            &mut stream,
            &json!({ "ok": false, "code": "permission_denied", "message": "bridge token mismatch" }),
        );
        return false;
    }

    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "ping" => {
            send_wire(
                &mut stream,
                &json!({
                    "ok": true,
                    "data": {
                        "pid": card.pid,
                        "port": card.port,
                        "chromeVersion": card.chrome_version,
                        "endpointSource": card.endpoint_source,
                    }
                }),
            );
            false
        }
        "shutdown" => {
            send_wire(&mut stream, &json!({ "ok": true, "data": { "stopped": true } }));
            true
        }
        "status" => match driver::inspect_gemini_tabs(cdp) {
            Ok((chrome_version, gemini_tabs)) => {
                let status = WebGeminiStatus {
                    connected: true,
                    endpoint_source: card.endpoint_source.clone(),
                    chrome_version,
                    gemini_tabs,
                };
                send_wire(&mut stream, &json!({ "ok": true, "data": status }));
                false
            }
            Err(err) => {
                send_wire(
                    &mut stream,
                    &json!({ "ok": false, "code": err.code(), "message": err.message() }),
                );
                matches!(err, WebGeminiError::ChromeUnavailable { .. })
            }
        },
        "ask" => {
            let payload: BridgeAskPayload = match serde_json::from_value(
                req.get("payload").cloned().unwrap_or(Value::Null),
            ) {
                Ok(p) => p,
                Err(err) => {
                    send_wire(
                        &mut stream,
                        &json!({ "ok": false, "code": "invalid_argument", "message": format!("bad ask payload: {err}") }),
                    );
                    return false;
                }
            };
            match execute_bridge_ask(cdp, payload) {
                Ok(result) => {
                    send_wire(&mut stream, &json!({ "ok": true, "data": result }));
                    false
                }
                Err(err) => {
                    let fatal = matches!(err, WebGeminiError::ChromeUnavailable { .. });
                    send_wire(
                        &mut stream,
                        &json!({ "ok": false, "code": err.code(), "message": err.message() }),
                    );
                    fatal
                }
            }
        }
        other => {
            send_wire(
                &mut stream,
                &json!({ "ok": false, "code": "invalid_argument", "message": format!("unknown bridge op: {other}") }),
            );
            false
        }
    }
}

fn execute_bridge_ask(
    cdp: &mut CdpClient,
    payload: BridgeAskPayload,
) -> Result<WebGeminiAskResult, WebGeminiError> {
    let request = WebGeminiAskRequest {
        prompt: payload.prompt.clone(),
        files: payload.upload_files.clone(),
        dir: None,
        model: payload.model,
        think: payload.think,
        mode: payload.mode,
        temporary: payload.temporary,
        conversation: payload.conversation,
        out: payload.out,
        timeout_secs: payload.timeout_secs,
        stall_timeout_secs: payload.stall_timeout_secs,
        keep_tab: payload.keep_tab,
        allow_secrets: true,
        chrome: ChromeTargetOptions::default(),
    };
    let exec = driver::execute_ask(cdp, &request, payload.prompt.trim(), &payload.upload_files)?;
    crate::web_gemini::finalize_ask_result(&request, payload.upload_files, exec, payload.include_content)
}

fn send_wire(stream: &mut TcpStream, value: &Value) {
    if let Ok(mut text) = serde_json::to_string(value) {
        text.push('\n');
        let _ = stream.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"secret-token-123", b"secret-token-123"));
        assert!(!constant_time_eq(b"secret-token-123", b"secret-token-124"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }
}
