//! Pure raw Chrome CDP frame relay daemon + embedded desktop supervisor.
//! Holds ONE user-approved Chrome WebSocket open and forwards raw CDP JSON frames over an
//! authenticated local loopback socket (`op: "cdp.session"`). Because ZERO Gemini/Flow business
//! logic runs inside the relay, upgrading `agentwatcher-cli` never requires restarting the relay
//! or re-approving Chrome! Hosted automatically by `AgentWatcher.exe` on startup, and also
//! startable standalone via `agentwatcher-cli gemini connect` / `flow connect`.

use crate::web_chrome::cdp::CdpClient;
use crate::web_chrome::chrome;
use crate::web_chrome::{ChromeTargetOptions, WebChromeError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tungstenite::{Error as WsError, Message, WebSocket};

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);
const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_CONNECT_WAIT_SECS: u64 = 60;
const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

static EMBEDDED_STOP: AtomicBool = AtomicBool::new(false);
static EMBEDDED_RECONNECT: AtomicBool = AtomicBool::new(false);
static EMBEDDED_STARTED: AtomicBool = AtomicBool::new(false);
static EMBEDDED_OWNER_TOKEN: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeCard {
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub endpoint_source: String,
    pub chrome_version: Option<String>,
    pub started_at_ms: u64,
    #[serde(default)]
    pub relay_protocol: u8,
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
    pub flow_tab_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDisconnectResult {
    pub stopped: bool,
    pub was_running: bool,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeBridgeRuntimeStatus {
    pub connected: bool,
    pub hosted_by_this_process: bool,
    pub pid: Option<u32>,
    pub port: Option<u16>,
    pub endpoint_source: Option<String>,
    pub chrome_version: Option<String>,
    pub gemini_tab_count: usize,
    pub flow_tab_count: usize,
}

fn has_explicit_bridge_file_env() -> bool {
    for key in [
        "AGENTWATCHER_CHROME_BRIDGE_FILE",
        "AGENTWATCHER_GEMINI_BRIDGE_FILE",
    ] {
        if let Ok(custom) = env::var(key) {
            if !custom.trim().is_empty() {
                return true;
            }
        }
    }
    false
}

/// Persistent cross-host path for `bridge.json` (`%LOCALAPPDATA%\AgentWatcher\web-chrome\bridge.json`
/// on Windows, `~/.agentwatcher/web-chrome/bridge.json` on Unix). Using the user's app-data dir
/// instead of `%TEMP%` ensures sandboxed/isolated agent hosts (e.g. Orca, Codex, Claude) that
/// override `%TEMP%` still discover and share the exact same live Chrome CDP relay.
pub fn bridge_card_path() -> PathBuf {
    for key in [
        "AGENTWATCHER_CHROME_BRIDGE_FILE",
        "AGENTWATCHER_GEMINI_BRIDGE_FILE",
    ] {
        if let Ok(custom) = env::var(key) {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
    }
    crate::web_chrome::state::web_chrome_data_dir().join("bridge.json")
}

fn legacy_temp_bridge_card_path() -> PathBuf {
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-chrome")
        .join("bridge.json")
}

fn legacy_gemini_bridge_card_path() -> PathBuf {
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-gemini")
        .join("bridge.json")
}

fn read_bridge_card_with_path() -> Option<(PathBuf, BridgeCard)> {
    let primary = bridge_card_path();
    if let Ok(raw) = fs::read(&primary) {
        if let Ok(card) = serde_json::from_slice::<BridgeCard>(&raw) {
            return Some((primary, card));
        }
    }
    if !has_explicit_bridge_file_env() {
        let legacy = legacy_temp_bridge_card_path();
        if legacy != primary {
            if let Ok(raw) = fs::read(&legacy) {
                if let Ok(card) = serde_json::from_slice::<BridgeCard>(&raw) {
                    return Some((legacy, card));
                }
            }
        }
    }
    None
}

fn read_bridge_card() -> Option<BridgeCard> {
    read_bridge_card_with_path().map(|(_, card)| card)
}

fn write_bridge_card(card: &BridgeCard) -> Result<(), WebChromeError> {
    let path = bridge_card_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| WebChromeError::IoError {
            detail: format!("创建桥接目录 {} 失败：{err}", parent.display()),
        })?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(card).map_err(|err| WebChromeError::IoError {
        detail: format!("序列化 bridge.json 失败：{err}"),
    })?;
    fs::write(&tmp, &bytes).map_err(|err| WebChromeError::IoError {
        detail: format!("写入临时桥接文件失败：{err}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &path).map_err(|err| WebChromeError::IoError {
        detail: format!("落盘 bridge.json 失败：{err}"),
    })?;
    Ok(())
}

fn remove_bridge_card_if_owned(token: &str) {
    let primary = bridge_card_path();
    if let Ok(raw) = fs::read(&primary) {
        if let Ok(card) = serde_json::from_slice::<BridgeCard>(&raw) {
            if constant_time_eq(card.token.as_bytes(), token.as_bytes()) {
                let _ = fs::remove_file(&primary);
            }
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

fn connect_loopback(port: u16, read_timeout: Duration) -> Result<TcpStream, WebChromeError> {
    let addr: SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .map_err(|err| WebChromeError::ChromeUnavailable {
            detail: format!("无效桥接端口 {port}：{err}"),
        })?;
    let stream = TcpStream::connect_timeout(&addr, CLIENT_CONNECT_TIMEOUT).map_err(|err| {
        WebChromeError::ChromeUnavailable {
            detail: format!("连接本机 Chrome CDP 桥接失败：{err}"),
        }
    })?;
    let _ = stream.set_read_timeout(Some(read_timeout));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn read_single_line_with_leftover(
    stream: &mut TcpStream,
    max_bytes: usize,
) -> Result<(String, Vec<u8>), WebChromeError> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line = String::from_utf8_lossy(&buf[..pos]).trim().to_string();
            let leftover = buf[pos + 1..].to_vec();
            return Ok((line, leftover));
        }
        let n = stream
            .read(&mut chunk)
            .map_err(|err| WebChromeError::ProtocolError {
                detail: format!("读取桥接响应失败：{err}"),
            })?;
        if n == 0 {
            return Err(WebChromeError::ChromeUnavailable {
                detail: "本机 Chrome CDP 桥接在响应前关闭了连接".to_string(),
            });
        }
        if buf.len() + n > max_bytes {
            return Err(WebChromeError::ProtocolError {
                detail: "桥接响应超过体积上限".to_string(),
            });
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn control_call(
    card: &BridgeCard,
    op: &str,
    read_timeout: Duration,
) -> Result<Value, WebChromeError> {
    let mut stream = connect_loopback(card.port, read_timeout)?;
    let req = json!({ "token": card.token, "op": op });
    let mut line = serde_json::to_string(&req).map_err(|err| WebChromeError::ProtocolError {
        detail: format!("序列化桥接请求失败：{err}"),
    })?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|err| WebChromeError::ChromeUnavailable {
            detail: format!("发送桥接请求失败：{err}"),
        })?;
    let (resp_line, _) = read_single_line_with_leftover(&mut stream, MAX_LINE_BYTES)?;
    let resp: Value =
        serde_json::from_str(&resp_line).map_err(|err| WebChromeError::ProtocolError {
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

fn error_from_wire(code: &str, detail: String) -> WebChromeError {
    match code {
        "invalid_argument" => WebChromeError::InvalidArgument(detail),
        "chrome_unavailable" => WebChromeError::ChromeUnavailable { detail },
        "chrome_connect_timeout" => WebChromeError::ChromeConnectTimeout { detail },
        "permission_denied" => WebChromeError::PermissionDenied { detail },
        "not_logged_in" => WebChromeError::NotLoggedIn { detail },
        "captcha_blocked" => WebChromeError::CaptchaBlocked { detail },
        "cdp_protocol_error" => WebChromeError::ProtocolError { detail },
        "io_error" => WebChromeError::IoError { detail },
        _ => WebChromeError::DriverError { detail },
    }
}

/// Open a raw exclusive CDP session (`op: "cdp.session"`) through the active local relay.
/// Returns `None` if no healthy relay is running, allowing transparent fallback to direct connect.
pub fn try_open_relay_session() -> Option<Result<(String, CdpClient), WebChromeError>> {
    let (card_path, card) = read_bridge_card_with_path()?;
    let mut stream = match connect_loopback(card.port, Duration::from_secs(15)) {
        Ok(s) => s,
        Err(_) => {
            let _ = fs::remove_file(&card_path);
            return None;
        }
    };
    let req = json!({ "token": card.token, "op": "cdp.session" });
    let mut line = match serde_json::to_string(&req) {
        Ok(s) => s,
        Err(err) => {
            return Some(Err(WebChromeError::ProtocolError {
                detail: format!("序列化 cdp.session 握手失败：{err}"),
            }))
        }
    };
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() {
        let _ = fs::remove_file(&card_path);
        return None;
    }
    let (resp_line, leftover) = match read_single_line_with_leftover(&mut stream, 1024 * 1024) {
        Ok(r) => r,
        Err(WebChromeError::ChromeUnavailable { .. }) => {
            let _ = fs::remove_file(&card_path);
            return None;
        }
        Err(err) => return Some(Err(err)),
    };
    let resp: Value = match serde_json::from_str(&resp_line) {
        Ok(v) => v,
        Err(err) => {
            return Some(Err(WebChromeError::ProtocolError {
                detail: format!("解析 cdp.session 握手响应失败：{err}"),
            }))
        }
    };
    if resp.get("ok").and_then(Value::as_bool) != Some(true) {
        let code = resp.get("code").and_then(Value::as_str).unwrap_or("driver_failed");
        let msg = resp
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("桥接拒绝 cdp.session")
            .to_string();
        if code == "invalid_argument" && msg.contains("unknown bridge op") {
            // Legacy non-relay bridge running; fall back to direct connect cleanly.
            return None;
        }
        return Some(Err(error_from_wire(code, msg)));
    }
    let source = resp
        .pointer("/data/endpointSource")
        .and_then(Value::as_str)
        .unwrap_or(&card.endpoint_source)
        .to_string();
    Some(Ok((source, CdpClient::from_relay_stream(stream, leftover))))
}

/// Inspect current Chrome bridge status (for GUI status pill / tray & diagnostics; never pops Chrome).
pub fn get_bridge_runtime_status() -> ChromeBridgeRuntimeStatus {
    let Some(card) = read_bridge_card() else {
        return ChromeBridgeRuntimeStatus {
            connected: false,
            hosted_by_this_process: false,
            pid: None,
            port: None,
            endpoint_source: None,
            chrome_version: None,
            gemini_tab_count: 0,
            flow_tab_count: 0,
        };
    };
    match control_call(&card, "ping", Duration::from_secs(5)) {
        Ok(val) => ChromeBridgeRuntimeStatus {
            connected: true,
            hosted_by_this_process: card.pid == std::process::id(),
            pid: Some(card.pid),
            port: Some(card.port),
            endpoint_source: Some(card.endpoint_source),
            chrome_version: val
                .get("chromeVersion")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(card.chrome_version),
            gemini_tab_count: val
                .get("geminiTabCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
            flow_tab_count: val
                .get("flowTabCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
        },
        Err(_) => ChromeBridgeRuntimeStatus {
            connected: false,
            hosted_by_this_process: false,
            pid: None,
            port: None,
            endpoint_source: None,
            chrome_version: None,
            gemini_tab_count: 0,
            flow_tab_count: 0,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayExitReason {
    ShutdownRequested,
    EmbeddedStopped,
    ChromeClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientOutcome {
    Continue,
    ShutdownRequested,
    ChromeClosed,
}

/// Start the embedded Chrome CDP relay supervisor inside `AgentWatcher.exe` desktop app.
/// Automatically attaches when Chrome remote debugging is active, holds the single approved
/// connection for the lifetime of the desktop app, and backs off cleanly if Chrome declines/times out
/// or the user explicitly calls `disconnect`, so the user is never nagged repeatedly.
pub fn start_embedded_relay_supervisor() {
    if env::var("AGENTWATCHER_DISABLE_EMBEDDED_CHROME_RELAY")
        .ok()
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false)
    {
        return;
    }
    if EMBEDDED_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    EMBEDDED_STOP.store(false, Ordering::SeqCst);
    thread::spawn(|| {
        let mut suppressed_ws: Option<String> = None;
        while !EMBEDDED_STOP.load(Ordering::Relaxed) {
            if EMBEDDED_RECONNECT.swap(false, Ordering::SeqCst) {
                suppressed_ws = None;
            }
            // If any healthy v2 relay (ours or external) is already running, stay quiet.
            if let Some((card_path, card)) = read_bridge_card_with_path() {
                if card.relay_protocol >= 2
                    && control_call(&card, "ping", Duration::from_secs(3)).is_ok()
                {
                    sleep_interruptible(Duration::from_secs(4));
                    continue;
                }
                if card.relay_protocol < 2 {
                    let _ = control_call(&card, "shutdown", Duration::from_secs(2));
                }
                let _ = fs::remove_file(&card_path);
            }

            let opts = ChromeTargetOptions::default();
            let Ok(resolved) = chrome::resolve_chrome_endpoint(&opts) else {
                suppressed_ws = None;
                sleep_interruptible(Duration::from_secs(5));
                continue;
            };

            // Avoid nagging the user if this exact Chrome instance already declined/timed out
            // or the user explicitly ran `disconnect`.
            if suppressed_ws.as_deref() == Some(resolved.ws_url.as_str()) {
                sleep_interruptible(Duration::from_secs(4));
                continue;
            }

            match run_relay_loop(&opts, None, Some(45), true) {
                Ok(RelayExitReason::ChromeClosed) => {
                    // Chrome closed cleanly; allow clean reconnect if Chrome restarts later.
                    suppressed_ws = None;
                }
                Ok(RelayExitReason::EmbeddedStopped) => {
                    break;
                }
                Ok(RelayExitReason::ShutdownRequested) | Err(_) => {
                    // Respect explicit `disconnect` or declined/timed-out authorization.
                    suppressed_ws = Some(resolved.ws_url);
                }
            }
            sleep_interruptible(Duration::from_secs(3));
        }
    });
}

/// Trigger an immediate embedded relay reconnect attempt (e.g. from GUI button).
pub fn request_embedded_relay_reconnect() {
    EMBEDDED_RECONNECT.store(true, Ordering::SeqCst);
}

/// Stop the embedded Chrome CDP relay cleanly when `AgentWatcher.exe` exits.
pub fn stop_embedded_relay_supervisor() {
    EMBEDDED_STOP.store(true, Ordering::SeqCst);
    if let Some(lock) = EMBEDDED_OWNER_TOKEN.get() {
        if let Ok(guard) = lock.lock() {
            if let Some(ref token) = *guard {
                remove_bridge_card_if_owned(token);
            }
        }
    }
}

fn sleep_interruptible(total: Duration) {
    let deadline = Instant::now() + total;
    while Instant::now() < deadline && !EMBEDDED_STOP.load(Ordering::Relaxed) && !EMBEDDED_RECONNECT.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(200));
    }
}

fn acquire_bridge_startup_lock(wait_secs: u64) -> Option<File> {
    let lock_path = bridge_card_path().with_extension("lock");
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(wait_secs.clamp(5, 65));
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(60)),
            Err(_) => return None,
        }
    }
}

/// Copy `agentwatcher-cli` to an immutable hashed runtime path before spawning the long-lived
/// background bridge daemon so Windows upgrades never hit `os error 32` binary locks.
fn resolve_bridge_spawn_exe(current_exe: &Path) -> PathBuf {
    if current_exe.file_stem().and_then(|s| s.to_str()) != Some("agentwatcher-cli") {
        return current_exe.to_path_buf();
    }
    let Ok(bytes) = fs::read(current_exe) else {
        return current_exe.to_path_buf();
    };
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let short = &digest[..16.min(digest.len())];
    let file_name = current_exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "agentwatcher-cli.exe".into()
            } else {
                "agentwatcher-cli".into()
            }
        });
    let runtime_dir = crate::web_chrome::state::web_chrome_data_dir()
        .join("runtime")
        .join(short);
    let target = runtime_dir.join(file_name);
    if target.is_file() {
        return target;
    }
    if fs::create_dir_all(&runtime_dir).is_err() {
        return current_exe.to_path_buf();
    }
    let tmp = target.with_extension(format!("tmp-{}", std::process::id()));
    if fs::write(&tmp, &bytes).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700));
        }
        if fs::rename(&tmp, &target).is_ok() || target.is_file() {
            let _ = fs::remove_file(&tmp);
            return target;
        }
        let _ = fs::remove_file(&tmp);
    }
    current_exe.to_path_buf()
}

fn reuse_healthy_bridge_if_running() -> Option<BridgeConnectResult> {
    let (card_path, card) = read_bridge_card_with_path()?;
    if let Ok(val) = control_call(&card, "ping", Duration::from_secs(10)) {
        if card.relay_protocol >= 2 {
            return Some(BridgeConnectResult {
                connected: true,
                already_running: true,
                pid: card.pid,
                port: card.port,
                endpoint_source: card.endpoint_source,
                chrome_version: val
                    .get("chromeVersion")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or(card.chrome_version),
                gemini_tab_count: val
                    .get("geminiTabCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
                flow_tab_count: val
                    .get("flowTabCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize,
            });
        }
        // Upgrade old v1 non-relay bridge cleanly.
        let _ = control_call(&card, "shutdown", Duration::from_secs(3));
    }
    let _ = fs::remove_file(&card_path);
    None
}

/// Start (or reuse) the persistent background Chrome CDP relay shared by Gemini and Flow.
pub fn connect_bridge(
    options: &ChromeTargetOptions,
    wait_secs: Option<u64>,
) -> Result<BridgeConnectResult, WebChromeError> {
    if let Some(existing) = reuse_healthy_bridge_if_running() {
        return Ok(existing);
    }

    let wait_secs_val = wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS);
    // Serialize concurrent CLI auto-start attempts so parallel sessions never double-prompt Chrome.
    let _startup_lock = acquire_bridge_startup_lock(wait_secs_val);
    if let Some(existing) = reuse_healthy_bridge_if_running() {
        return Ok(existing);
    }

    let _ = chrome::resolve_chrome_endpoint(options)?;
    if !has_explicit_bridge_file_env() {
        let _ = fs::remove_file(legacy_temp_bridge_card_path());
        let _ = fs::remove_file(legacy_gemini_bridge_card_path());
    }

    let ready_dir = bridge_card_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::web_chrome::state::web_chrome_data_dir);
    let _ = fs::create_dir_all(&ready_dir);
    let ready_file = ready_dir.join(format!("ready-{}.json", uuid::Uuid::new_v4()));

    let current_exe = env::current_exe().map_err(|err| WebChromeError::IoError {
        detail: format!("无法获取当前可执行文件路径：{err}"),
    })?;
    let exe = resolve_bridge_spawn_exe(&current_exe);
    let build_cmd = |extra_flags: u32| -> Command {
        let mut cmd = Command::new(&exe);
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
            cmd.args(["--channel", ch.as_str()]);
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
            cmd.creation_flags(
                DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | extra_flags,
            );
        }
        #[cfg(not(target_os = "windows"))]
        let _ = extra_flags;
        cmd
    };

    #[cfg(target_os = "windows")]
    let mut child = {
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        match build_cmd(CREATE_BREAKAWAY_FROM_JOB).spawn() {
            Ok(c) => c,
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                build_cmd(0).spawn().map_err(|err2| WebChromeError::IoError {
                    detail: format!("拉起常驻桥接进程失败：{err2}"),
                })?
            }
            Err(err) => {
                return Err(WebChromeError::IoError {
                    detail: format!("拉起常驻桥接进程失败：{err}"),
                });
            }
        }
    };
    #[cfg(not(target_os = "windows"))]
    let mut child = build_cmd(0).spawn().map_err(|err| WebChromeError::IoError {
        detail: format!("拉起常驻桥接进程失败：{err}"),
    })?;

    let deadline =
        Instant::now() + Duration::from_secs(wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS));
    loop {
        if let Ok(raw) = fs::read_to_string(&ready_file) {
            let _ = fs::remove_file(&ready_file);
            let val: Value =
                serde_json::from_str(&raw).map_err(|err| WebChromeError::ProtocolError {
                    detail: format!("解析桥接就绪信号失败：{err}"),
                })?;
            if val.get("ok").and_then(Value::as_bool) == Some(true) {
                let card: BridgeCard = serde_json::from_value(
                    val.get("card").cloned().unwrap_or(Value::Null),
                )
                .map_err(|err| WebChromeError::ProtocolError {
                    detail: format!("解析 bridge card 失败：{err}"),
                })?;
                return Ok(BridgeConnectResult {
                    connected: true,
                    already_running: false,
                    pid: card.pid,
                    port: card.port,
                    endpoint_source: card.endpoint_source,
                    chrome_version: card.chrome_version,
                    gemini_tab_count: val
                        .get("geminiTabCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
                    flow_tab_count: val
                        .get("flowTabCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize,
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
            return Err(WebChromeError::ChromeUnavailable {
                detail: format!("常驻桥接进程意外退出（{status}），未能建立 Chrome 连接"),
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = fs::remove_file(&ready_file);
            return Err(WebChromeError::ChromeConnectTimeout {
                detail: format!(
                    "等待 Chrome 远程调试授权超时（{} 秒）：请在 Chrome 顶部弹出的提示框点击「允许」后重试。",
                    wait_secs.unwrap_or(DEFAULT_CONNECT_WAIT_SECS)
                ),
            });
        }
        thread::sleep(Duration::from_millis(150));
    }
}

/// Stop the persistent background Chrome CDP relay if running.
pub fn disconnect_bridge() -> Result<BridgeDisconnectResult, WebChromeError> {
    let Some((card_path, card)) = read_bridge_card_with_path() else {
        return Ok(BridgeDisconnectResult {
            stopped: true,
            was_running: false,
            pid: None,
        });
    };
    let pid = card.pid;
    let res = control_call(&card, "shutdown", Duration::from_secs(5));
    let _ = fs::remove_file(&card_path);
    let _ = fs::remove_file(bridge_card_path());
    if !has_explicit_bridge_file_env() {
        let _ = fs::remove_file(legacy_temp_bridge_card_path());
        let _ = fs::remove_file(legacy_gemini_bridge_card_path());
    }
    match res {
        Ok(_) => Ok(BridgeDisconnectResult {
            stopped: true,
            was_running: true,
            pid: Some(pid),
        }),
        Err(WebChromeError::ChromeUnavailable { .. }) => Ok(BridgeDisconnectResult {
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

/// Internal long-lived pure CDP relay daemon loop (`agentwatcher-cli gemini bridge`).
pub fn run_bridge_daemon(
    options: &ChromeTargetOptions,
    ready_file: Option<&Path>,
    handshake_timeout_secs: Option<u64>,
) -> Result<(), WebChromeError> {
    run_relay_loop(options, ready_file, handshake_timeout_secs, false).map(|_| ())
}

fn run_relay_loop(
    options: &ChromeTargetOptions,
    ready_file: Option<&Path>,
    handshake_timeout_secs: Option<u64>,
    embedded: bool,
) -> Result<RelayExitReason, WebChromeError> {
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
    let focus_channel = chrome::focus_channel_for_source(&resolved.source, options.channel);
    let mut cdp = match CdpClient::connect_with_options(&resolved.ws_url, hs_timeout, focus_channel)
    {
        Ok(c) => c,
        Err(err) => {
            write_ready_signal(
                ready_file,
                &json!({ "ok": false, "code": err.code(), "message": err.message() }),
            );
            return Err(err);
        }
    };

    let chrome_version = cdp
        .send_browser("Browser.getVersion", json!({}))
        .ok()
        .and_then(|v| v.get("product").and_then(Value::as_str).map(str::to_string));
    let (initial_gemini_tabs, initial_flow_tabs) = count_studio_tabs(&mut cdp);

    let mut chrome_ws = cdp.into_direct_ws().ok_or_else(|| WebChromeError::ProtocolError {
        detail: "内部错误：桥接必须持有直连 Chrome WebSocket".to_string(),
    })?;

    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|err| {
        let e = WebChromeError::IoError {
            detail: format!("绑定本地回环桥接端口失败：{err}"),
        };
        write_ready_signal(
            ready_file,
            &json!({ "ok": false, "code": e.code(), "message": e.message() }),
        );
        e
    })?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = listener.set_nonblocking(true);

    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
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
        relay_protocol: 2,
    };

    if let Err(err) = write_bridge_card(&card) {
        write_ready_signal(
            ready_file,
            &json!({ "ok": false, "code": err.code(), "message": err.message() }),
        );
        return Err(err);
    }
    if embedded {
        let lock = EMBEDDED_OWNER_TOKEN.get_or_init(|| Mutex::new(None));
        if let Ok(mut g) = lock.lock() {
            *g = Some(token.clone());
        }
    }

    write_ready_signal(
        ready_file,
        &json!({
            "ok": true,
            "card": card,
            "geminiTabCount": initial_gemini_tabs,
            "flowTabCount": initial_flow_tabs,
        }),
    );

    let mut last_heartbeat = Instant::now();
    let mut hb_id: u64 = 900_000_000;
    let exit_reason = loop {
        if embedded && EMBEDDED_STOP.load(Ordering::Relaxed) {
            break RelayExitReason::EmbeddedStopped;
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                let outcome = handle_relay_client(stream, &card, &mut chrome_ws, &mut hb_id);
                last_heartbeat = Instant::now();
                match outcome {
                    ClientOutcome::Continue => {}
                    ClientOutcome::ShutdownRequested => break RelayExitReason::ShutdownRequested,
                    ClientOutcome::ChromeClosed => break RelayExitReason::ChromeClosed,
                }
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL {
                    if !ws_heartbeat(&mut chrome_ws, &mut hb_id) {
                        break RelayExitReason::ChromeClosed;
                    }
                    last_heartbeat = Instant::now();
                }
                thread::sleep(Duration::from_millis(60));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
            }
        }
    };

    remove_bridge_card_if_owned(&token);
    Ok(exit_reason)
}

fn count_studio_tabs(cdp: &mut CdpClient) -> (usize, usize) {
    let Ok(targets) = cdp.send_browser("Target.getTargets", json!({})) else {
        return (0, 0);
    };
    let mut gemini = 0usize;
    let mut flow = 0usize;
    if let Some(infos) = targets.get("targetInfos").and_then(Value::as_array) {
        for info in infos {
            if info.get("type").and_then(Value::as_str) != Some("page") {
                continue;
            }
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if url.contains("gemini.google.com") {
                gemini += 1;
            } else if url.contains("flow.google.com") {
                flow += 1;
            }
        }
    }
    (gemini, flow)
}

fn ws_query_browser(
    ws: &mut WebSocket<TcpStream>,
    next_id: &mut u64,
    method: &str,
) -> Option<Value> {
    let id = *next_id;
    *next_id += 1;
    let req = json!({ "id": id, "method": method, "params": {} });
    let _ = ws.get_ref().set_write_timeout(Some(Duration::from_secs(5)));
    ws.send(Message::text(req.to_string())).ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let _ = ws
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(250)));
        match ws.read() {
            Ok(Message::Text(text)) => {
                if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                    if val.get("id").and_then(Value::as_u64) == Some(id) {
                        return val.get("result").cloned();
                    }
                }
            }
            Ok(Message::Ping(p)) => {
                let _ = ws.send(Message::Pong(p));
            }
            Ok(Message::Close(_)) => return None,
            Err(WsError::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(_) => return None,
            _ => {}
        }
    }
    None
}

fn ws_heartbeat(ws: &mut WebSocket<TcpStream>, next_id: &mut u64) -> bool {
    ws_query_browser(ws, next_id, "Browser.getVersion").is_some()
}

fn ws_count_tabs(ws: &mut WebSocket<TcpStream>, next_id: &mut u64) -> (usize, usize) {
    let Some(res) = ws_query_browser(ws, next_id, "Target.getTargets") else {
        return (0, 0);
    };
    let mut gemini = 0usize;
    let mut flow = 0usize;
    if let Some(infos) = res.get("targetInfos").and_then(Value::as_array) {
        for info in infos {
            if info.get("type").and_then(Value::as_str) != Some("page") {
                continue;
            }
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if url.contains("gemini.google.com") {
                gemini += 1;
            } else if url.contains("flow.google.com") {
                flow += 1;
            }
        }
    }
    (gemini, flow)
}

fn handle_relay_client(
    mut stream: TcpStream,
    card: &BridgeCard,
    chrome_ws: &mut WebSocket<TcpStream>,
    hb_id: &mut u64,
) -> ClientOutcome {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_nodelay(true);

    let (line, leftover) = match read_single_line_with_leftover(&mut stream, MAX_LINE_BYTES) {
        Ok(r) => r,
        Err(_) => return ClientOutcome::Continue,
    };

    let req: Value = match serde_json::from_str(&line) {
        Ok(v) => v,
        Err(_) => {
            send_wire(
                &mut stream,
                &json!({ "ok": false, "code": "invalid_argument", "message": "invalid JSON" }),
            );
            return ClientOutcome::Continue;
        }
    };

    let provided = req.get("token").and_then(Value::as_str).unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), card.token.as_bytes()) {
        send_wire(
            &mut stream,
            &json!({ "ok": false, "code": "permission_denied", "message": "bridge token mismatch" }),
        );
        return ClientOutcome::Continue;
    }

    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "ping" => {
            let (gemini_tab_count, flow_tab_count) = ws_count_tabs(chrome_ws, hb_id);
            send_wire(
                &mut stream,
                &json!({
                    "ok": true,
                    "data": {
                        "pid": card.pid,
                        "port": card.port,
                        "chromeVersion": card.chrome_version,
                        "endpointSource": card.endpoint_source,
                        "geminiTabCount": gemini_tab_count,
                        "flowTabCount": flow_tab_count,
                        "relayProtocol": card.relay_protocol,
                    }
                }),
            );
            ClientOutcome::Continue
        }
        "shutdown" => {
            send_wire(&mut stream, &json!({ "ok": true, "data": { "stopped": true } }));
            ClientOutcome::ShutdownRequested
        }
        "cdp.session" => {
            send_wire(
                &mut stream,
                &json!({
                    "ok": true,
                    "data": {
                        "chromeVersion": card.chrome_version,
                        "endpointSource": card.endpoint_source,
                    }
                }),
            );
            if relay_raw_cdp_session(stream, leftover, chrome_ws) {
                ClientOutcome::ChromeClosed
            } else {
                ClientOutcome::Continue
            }
        }
        other => {
            send_wire(
                &mut stream,
                &json!({ "ok": false, "code": "invalid_argument", "message": format!("unknown bridge op: {other}") }),
            );
            ClientOutcome::Continue
        }
    }
}

/// Exclusive bidirectional raw CDP frame relay between one authenticated local CLI client
/// and Chrome's persistent WebSocket. Returns `true` ONLY if Chrome itself closed the WebSocket.
fn relay_raw_cdp_session(
    mut client: TcpStream,
    mut client_buf: Vec<u8>,
    chrome_ws: &mut WebSocket<TcpStream>,
) -> bool {
    let _ = client.set_nonblocking(true);
    let mut read_chunk = [0u8; 8192];

    loop {
        // 1. Drain any complete NDJSON CDP frames from local CLI client -> Chrome WebSocket.
        let mut client_closed = false;
        loop {
            match client.read(&mut read_chunk) {
                Ok(0) => {
                    client_closed = true;
                    break;
                }
                Ok(n) => {
                    if client_buf.len() + n > MAX_LINE_BYTES {
                        return false;
                    }
                    client_buf.extend_from_slice(&read_chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }

        while let Some(pos) = client_buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = client_buf.drain(..=pos).collect();
            let text = String::from_utf8_lossy(&raw).trim().to_string();
            if text.is_empty() {
                continue;
            }
            let _ = chrome_ws
                .get_ref()
                .set_write_timeout(Some(Duration::from_secs(10)));
            if chrome_ws.send(Message::text(text)).is_err() {
                return true;
            }
        }

        if client_closed {
            return false;
        }

        // 2. Forward any pending Chrome WebSocket frames -> local CLI client.
        let _ = chrome_ws
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(15)));
        match chrome_ws.read() {
            Ok(Message::Text(text)) => {
                let mut out = String::with_capacity(text.len() + 1);
                out.push_str(text.as_str());
                out.push('\n');
                if !write_all_nonblocking(&mut client, out.as_bytes(), Duration::from_secs(10)) {
                    return false;
                }
            }
            Ok(Message::Ping(data)) => {
                let _ = chrome_ws.send(Message::Pong(data));
            }
            Ok(Message::Pong(_)) | Ok(Message::Binary(_)) | Ok(Message::Frame(_)) => {}
            Ok(Message::Close(_)) => return true,
            Err(WsError::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return true,
        }
    }
}

fn write_all_nonblocking(stream: &mut TcpStream, mut data: &[u8], timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => return false,
            Ok(n) => data = &data[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(_) => return false,
        }
    }
    true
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

    #[test]
    fn default_bridge_card_lives_in_shared_app_data_not_temp() {
        let saved_chrome = env::var_os("AGENTWATCHER_CHROME_BRIDGE_FILE");
        let saved_gemini = env::var_os("AGENTWATCHER_GEMINI_BRIDGE_FILE");
        env::remove_var("AGENTWATCHER_CHROME_BRIDGE_FILE");
        env::remove_var("AGENTWATCHER_GEMINI_BRIDGE_FILE");

        let path = bridge_card_path();
        assert_eq!(
            path,
            crate::web_chrome::state::web_chrome_data_dir().join("bridge.json")
        );

        if let Some(v) = saved_chrome {
            env::set_var("AGENTWATCHER_CHROME_BRIDGE_FILE", v);
        }
        if let Some(v) = saved_gemini {
            env::set_var("AGENTWATCHER_GEMINI_BRIDGE_FILE", v);
        }
    }
}
