//! 用借来的 Chrome 登录档读 ChatGPT 云端对话。
//!
//! 做法和调查记录里的原型一样：无窗口启动 Chrome，开一个标签页停在 chatgpt.com 域名下
//! 一个很轻的页面上，让网页自己带着登录去请求接口。访问令牌只在网页内部用，
//! 不回传、不打印、不落盘；这里只发读取请求，不往任何对话里发消息。
//! 读完向浏览器本身发关闭命令，Chrome 几百毫秒内退出。
//!
//! 和 Chrome 调试端口说话只用 std 的 `TcpStream`：两个普通 HTTP 请求加 WebSocket，
//! 发送沿用 lib.rs 给 Codex app-server 手写的那套客户端，不引入依赖。读取另写了一个
//! 会拼续帧的函数：对话接口一次返回 1.4 MB 以上，现有那个只取第一帧的读取函数不够用。
//!
//! 用到的接口没有文档，ChatGPT 改版就可能失效，所以每种读不了的情况都归成一个明确的
//! `ChatgptAccessError`，界面按它给提醒。

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use crate::chatgpt_transcript::{
    transcript_markdown, transcript_summary, Transcript, TranscriptBlock, TranscriptSummary,
};
use crate::{spawn_in_kill_on_close_job, KillOnCloseJob};

/// 标签页的落地页。和接口同域名，网页才会带着登录去请求；选它是因为它比首页轻得多。
const CHATGPT_LANDING_URL: &str = "https://chatgpt.com/robots.txt";
/// 落地页的协议和主机。等页面加载完时拿它认「真的到了 chatgpt.com」。
const CHATGPT_ORIGIN: &str = "https://chatgpt.com";
/// 等调试端口就绪的时间上限。实测 0.4 秒就绪。
const DEVTOOLS_READY_TIMEOUT: Duration = Duration::from_secs(20);
/// 等落地页加载完的时间上限。实测 1 到 2 秒。
const PAGE_READY_TIMEOUT: Duration = Duration::from_secs(30);
/// 小请求（握手、导航、登录探测）的读写超时。实测登录探测 1 秒内返回。
const SMALL_IO_TIMEOUT: Duration = Duration::from_secs(15);
/// 取一条对话的读写超时。实测 2.5 到 3.4 秒。
const CONVERSATION_IO_TIMEOUT: Duration = Duration::from_secs(90);
/// 一条消息的读取上限。实测最大 1.46 MB。
const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
/// 发出关闭命令后等 Chrome 退出的时间上限。实测 0.3 秒。
const CHROME_EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// 查进程命令行的时间上限。
const PROCESS_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
/// 结束进程后等锁文件消失的时间上限。
const LOCK_RELEASE_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(200);
/// 打开落地页最多试几次，两次之间等多久。导航被对端断开是偶发的，再试一次多半就好了。
const LANDING_ATTEMPTS: usize = 3;
const LANDING_RETRY_WAIT: Duration = Duration::from_secs(1);
/// 页面里的请求因为网络失败时最多再试几次，两次之间等多久。只用在只读的请求上。
const IN_PAGE_ATTEMPTS: usize = 3;
const IN_PAGE_RETRY_WAIT: Duration = Duration::from_secs(1);
/// 登录窗口的地址。不带任何自动化标记的普通 Chrome 窗口停在这里。
const CHATGPT_LOGIN_URL: &str = "https://chatgpt.com/";
/// Windows 上创建子进程时不弹控制台窗口。
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 在网页里探测登录：只把「有没有访问令牌」和状态码带出来，令牌留在网页里。
const LOGIN_PROBE_SCRIPT: &str = r#"(async () => {
  try {
    const response = await fetch("/api/auth/session", { credentials: "include" });
    let session = null;
    try { session = await response.json(); } catch (error) {}
    const token = session && typeof session.accessToken === "string" ? session.accessToken : "";
    return { status: response.status, hasToken: token.length > 0 };
  } catch (error) {
    return { status: 0, hasToken: false };
  }
})()"#;

/// 在网页里取一条对话：带着令牌请求接口，只把状态码和正文带出来。
/// `__ID__` 由调用方换成校验过的对话编号。
const CONVERSATION_SCRIPT: &str = r#"(async () => {
  try {
    const response = await fetch("/api/auth/session", { credentials: "include" });
    let session = null;
    try { session = await response.json(); } catch (error) {}
    const token = session && typeof session.accessToken === "string" ? session.accessToken : "";
    if (!token) return { status: -1 };
    const conversation = await fetch("/backend-api/conversation/__ID__", {
      credentials: "include",
      headers: { Authorization: "Bearer " + token }
    });
    if (conversation.status !== 200) return { status: conversation.status };
    return { status: 200, body: await conversation.text() };
  } catch (error) {
    return { status: 0 };
  }
})()"#;

/// 所有会启动 Chrome 的操作共用这一把锁：一个登录档同时只让一个进程用。
static BROWSER_LOCK: Mutex<()> = Mutex::new(());
/// 调试协议请求的编号，一次调用一个新编号。
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// 登录档目录和 `chrome.exe` 的位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatgptBrowserPaths {
    pub profile_dir: PathBuf,
    pub chrome_path: PathBuf,
}

/// 读不了云端对话的几种原因。界面按每一种给一句提醒和一个动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatgptAccessError {
    /// 设置里给的 Chrome 路径不对，默认安装位置里也没有。
    ChromeMissing,
    /// 有别的 Chrome 窗口正开着这个登录档。Chrome 一个用户数据目录同时只让一个进程用。
    ProfileBusy,
    /// 登录档里没有 ChatGPT 登录。
    NotLoggedIn,
    /// 会话接口还给用户，但带令牌的请求被拒，登录过期了。
    Expired,
    /// 对话接口回 404：编号不对，或者这条对话不在当前登录的账号下。
    OtherAccount,
    /// 接口返回的东西认不出。
    ApiChanged,
    /// 调试端口、页面或请求超时，网络不通。
    Network,
}

/// 解析登录档和 Chrome 的位置。
///
/// 登录档：参数非空就用参数（目录不在就建）；否则 `%USERPROFILE%\.oracle\browser-profile`
/// 存在就用它；都没有就在应用数据目录下建 `chatgpt-profile`。
/// Chrome：参数非空就用参数；否则依次找三个默认安装位置，都没有返回 `ChromeMissing`。
pub fn resolve_chatgpt_paths(
    profile_dir: Option<&str>,
    chrome_path: Option<&str>,
) -> Result<ChatgptBrowserPaths, ChatgptAccessError> {
    let user_home = crate::user_home().map(PathBuf::from);
    let app_data = crate::app_data_root().map(PathBuf::from);
    resolve_chatgpt_paths_with(PathInputs {
        profile_dir,
        chrome_path,
        user_home: user_home.as_deref(),
        app_data: app_data.as_deref(),
        chrome_candidates: chrome_candidates_from_env(),
    })
}

/// 登录档目录下有没有 `lockfile`。只做文件是否存在的判断，给界面轮询用。
pub fn chatgpt_profile_lock_state(profile_dir: &str) -> Result<bool, String> {
    let profile_dir = profile_dir_text(profile_dir)?;
    Ok(Path::new(&profile_dir).join("lockfile").exists())
}

/// 检查登录档里的 ChatGPT 登录还有没有效。约 1 秒。
pub fn check_chatgpt_login(paths: &ChatgptBrowserPaths) -> Result<(), ChatgptAccessError> {
    with_headless_chrome(paths, |stream| {
        let probe = evaluate_with_retry(stream, LOGIN_PROBE_SCRIPT, IN_PAGE_RETRY_WAIT, is_network_outcome)
            .map_err(|error| network_logged("探测登录", error))?;
        let status = probe.get("status").and_then(Value::as_i64).unwrap_or(0) as u16;
        if status == 0 {
            eprintln!("chatgpt: 页面里的登录请求三次都没发出去");
        }
        let has_token = probe.get("hasToken").and_then(Value::as_bool).unwrap_or(false);
        login_state_from_probe(has_token, status)
    })
}

/// 读一条云端对话，返回接口给的原始 JSON 文本。约 5 秒。
pub fn read_chatgpt_conversation(
    paths: &ChatgptBrowserPaths,
    conversation_id: &str,
) -> Result<String, ChatgptAccessError> {
    if !valid_conversation_id(conversation_id) {
        return Err(ChatgptAccessError::ApiChanged);
    }
    let script = CONVERSATION_SCRIPT.replace("__ID__", conversation_id);
    with_headless_chrome(paths, |stream| {
        stream
            .set_read_timeout(Some(CONVERSATION_IO_TIMEOUT))
            .map_err(|error| network_logged("设置读取超时", error.to_string()))?;
        let outcome = evaluate_with_retry(stream, &script, IN_PAGE_RETRY_WAIT, is_network_outcome)
            .map_err(|error| network_logged("取对话", error))?;
        let status = outcome.get("status").and_then(Value::as_i64).unwrap_or(0);
        if status == 0 {
            eprintln!("chatgpt: 页面里的对话请求三次都没发出去");
        }
        if status == -1 {
            // 探测时还有登录，请求时令牌没了，按没登录处理。
            return Err(ChatgptAccessError::NotLoggedIn);
        }
        read_outcome_from_status(status as u16)?;
        outcome
            .get("body")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(ChatgptAccessError::ApiChanged)
    })
}

/// 用同一个登录档开一个普通的 Chrome 窗口打开给定网址。窗口不挂在 AgentWatcher 的
/// 作业对象上，AgentWatcher 退出后窗口留着。
/// 开一个普通的 Chrome 窗口打开给定网址。
/// 后台正在读的时候要等它读完：那个无窗口的 Chrome 占着同一个登录档，
/// 这时启动的 Chrome 会把网址交给它，窗口看不见，读完就跟着关了。
pub fn open_chatgpt_url(paths: &ChatgptBrowserPaths, url: &str) -> Result<(), String> {
    let _guard = BROWSER_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut command = detached_chrome_command(&paths.chrome_path, &paths.profile_dir);
    command.arg(url);
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("启动 Chrome 失败：{error}"))
}

/// 开登录窗口：普通的 Chrome 窗口，停在 ChatGPT 首页，不带任何自动化标记。
/// 实测中有的登录方式会挡自动化浏览器，所以这个窗口不能带调试端口和无窗口参数。
pub fn open_chatgpt_login_window(paths: &ChatgptBrowserPaths) -> Result<(), String> {
    open_chatgpt_url(paths, CHATGPT_LOGIN_URL)
}

/// 结束所有带着这个登录档启动的 Chrome 进程，只碰它们，不动别的 Chrome。
/// 返回结束掉的进程个数。
pub fn close_chatgpt_profile_browsers(profile_dir: &str) -> Result<usize, String> {
    let _guard = BROWSER_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let profile_dir = PathBuf::from(profile_dir_text(profile_dir)?);
    let holders = profile_holders(&profile_dir)?;
    let mut closed = 0usize;
    for process_id in &holders {
        if terminate_process(*process_id)? {
            closed += 1;
        }
    }
    release_profile_lock(&profile_dir, LOCK_RELEASE_TIMEOUT, || profile_holders(&profile_dir))?;
    Ok(closed)
}

/// 结束进程后的收尾。等锁文件放掉；等不到再看一眼有没有进程还用着登录档：一个都没有，
/// 就是 Chrome 被结束时来不及删的空锁文件，删掉它，下次检查才不会被误判成「被占」。
/// 还有进程在用，或者查不到进程清单时，不动它。
fn release_profile_lock(
    profile_dir: &Path,
    wait: Duration,
    holders: impl Fn() -> Result<Vec<u32>, String>,
) -> Result<(), String> {
    let lockfile = profile_dir.join("lockfile");
    let deadline = Instant::now() + wait;
    while lockfile.exists() {
        match holders() {
            Ok(active) if active.is_empty() => {
                // 真被进程占着时删不掉，删不掉就留着。
                let _ = std::fs::remove_file(&lockfile);
                return Ok(());
            }
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

/// 读一条云端对话并导出成接续来源用的 Markdown，落在
/// `%TEMP%\AgentWatcher\handoff-sources\chatgpt\`。返回解析好的记录和文件路径。
/// 读不了时返回的错误文字和界面上的提醒是同一句。
pub fn export_chatgpt_conversation(
    paths: &ChatgptBrowserPaths,
    conversation_id: &str,
) -> Result<(Transcript, PathBuf), String> {
    let raw = read_chatgpt_conversation(paths, conversation_id).map_err(chatgpt_access_error_text)?;
    let transcript = parse_conversation_text(&raw)?;
    let markdown = transcript_markdown(&transcript);
    let path = crate::write_handoff_source_markdown(
        "chatgpt",
        conversation_id,
        crate::current_time_ms(),
        &markdown,
    )?;
    Ok((transcript, path))
}

/// 七种读不了的原因各对应一句给人看的提醒。横幅、完整记录窗口和命令行共用。
pub fn chatgpt_access_error_text(error: ChatgptAccessError) -> String {
    match error {
        ChatgptAccessError::ChromeMissing => {
            "没找到 Chrome。请在设置里填 chrome.exe 的位置。".to_string()
        }
        ChatgptAccessError::ProfileBusy => {
            "有一个 Chrome 窗口正开着这个登录档，读不了。请先把它关掉。".to_string()
        }
        ChatgptAccessError::NotLoggedIn => {
            "读取 ChatGPT 云端对话要先登录 ChatGPT。登录只在 AgentWatcher 借用的那个 Chrome 登录档里做，不碰你平时用的浏览器。".to_string()
        }
        ChatgptAccessError::Expired => {
            "ChatGPT 的登录过期了，要重新登录。登录只在 AgentWatcher 借用的那个 Chrome 登录档里做。".to_string()
        }
        ChatgptAccessError::OtherAccount => {
            "这条对话不在登录档当前登录的账号下。请在那个 Chrome 登录档里切换账号。".to_string()
        }
        // 网络不通和接口变了，用户看到的都是「没按预期返回」，给同一句。
        ChatgptAccessError::ApiChanged | ChatgptAccessError::Network => {
            "ChatGPT 没有按预期返回数据。可能改了接口，也可能网络不通，稍后再试。".to_string()
        }
    }
}

/// 登录检查的结果，给界面决定横幅显示什么。`state` 取 `logged_in`、`not_logged_in`、
/// `expired`、`profile_busy`、`chrome_missing`、`other_account`、`api_changed`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatgptLoginStatus {
    pub state: String,
    pub message: String,
}

impl ChatgptLoginStatus {
    /// 读不了的几种原因各归一个状态名，文字和命令行报的是同一句。
    pub fn from_result(result: Result<(), ChatgptAccessError>) -> Self {
        match result {
            Ok(()) => Self {
                state: "logged_in".to_string(),
                message: String::new(),
            },
            Err(error) => Self::from_error(error),
        }
    }

    pub fn from_error(error: ChatgptAccessError) -> Self {
        let state = match error {
            ChatgptAccessError::ChromeMissing => "chrome_missing",
            ChatgptAccessError::ProfileBusy => "profile_busy",
            ChatgptAccessError::NotLoggedIn => "not_logged_in",
            ChatgptAccessError::Expired => "expired",
            ChatgptAccessError::OtherAccount => "other_account",
            // 网络不通和接口认不出，界面上给的动作一样：再试一次。
            ChatgptAccessError::ApiChanged | ChatgptAccessError::Network => "api_changed",
        };
        Self {
            state: state.to_string(),
            message: chatgpt_access_error_text(error),
        }
    }

    /// 数据回来了但认不出。界面按「再试一次」那一档处理。
    pub fn failed(message: String) -> Self {
        Self {
            state: "api_changed".to_string(),
            message,
        }
    }
}

/// 结束进程的结果：结束掉了几个。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatgptProfileCloseResult {
    pub closed: usize,
}

/// 完整记录窗口要的全部内容。正文只在内存里，由界面用事件送给窗口，不落盘。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatgptRecord {
    pub session_id: String,
    pub title: String,
    pub blocks: Vec<TranscriptBlock>,
    pub markdown: String,
    pub message_count: u32,
    pub report_count: u32,
    pub left_out_count: u32,
    pub summary: TranscriptSummary,
    pub read_ms: u64,
}

impl ChatgptRecord {
    /// 解析好的记录加上渲染好的 Markdown。`read` 是这次读取花的时间。
    pub fn new(session_id: String, transcript: Transcript, read: Duration) -> Self {
        Self {
            markdown: transcript_markdown(&transcript),
            summary: transcript_summary(&transcript),
            message_count: transcript.message_count,
            report_count: transcript.report_count,
            left_out_count: transcript.left_out_count,
            blocks: transcript.blocks,
            title: transcript.title,
            session_id,
            read_ms: read.as_millis() as u64,
        }
    }
}

/// 把接口返回的 JSON 文本解析成记录。
pub fn parse_conversation_text(raw: &str) -> Result<Transcript, String> {
    let value: Value = serde_json::from_str(raw).map_err(|error| format!("ChatGPT 返回的不是 JSON：{error}"))?;
    crate::chatgpt_transcript::parse_conversation(&value)
        .map_err(|error| format!("ChatGPT 返回的数据认不出：{error}"))
}

/// 一条进程启动命令行是不是带着 `--user-data-dir=<登录档>`。不分大小写，
/// 斜杠方向和末尾斜杠不算差异，带引号的路径也算。
pub fn command_line_uses_profile(command_line: &str, profile_dir: &str) -> bool {
    let Some(argument) = user_data_dir_arg(command_line) else {
        return false;
    };
    let profile_dir = profile_dir.trim().trim_matches('"');
    !profile_dir.is_empty() && normalize_dir(argument) == normalize_dir(profile_dir)
}

/// 对话编号只许字母、数字、连字符，8 到 64 位。它要嵌进网页脚本里，先过这一道。
pub fn valid_conversation_id(conversation_id: &str) -> bool {
    (8..=64).contains(&conversation_id.len())
        && conversation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

// ---------- 内部：路径 ----------

struct PathInputs<'a> {
    profile_dir: Option<&'a str>,
    chrome_path: Option<&'a str>,
    user_home: Option<&'a Path>,
    app_data: Option<&'a Path>,
    chrome_candidates: Vec<PathBuf>,
}

/// 登录档目录的取法：参数给了就用参数（目录不在就建）；否则 `%USERPROFILE%\.oracle\browser-profile`
/// 在就用它；都没有就在应用数据目录下建 `chatgpt-profile`。不找 Chrome。
fn profile_dir_from(inputs: &PathInputs<'_>) -> PathBuf {
    let profile_dir = match non_empty(inputs.profile_dir) {
        Some(profile_dir) => {
            let path = PathBuf::from(profile_dir);
            std::fs::create_dir_all(&path).map_err(|error| format!("登录档目录建不出来：{error}")).ok();
            path
        }
        None => {
            let borrowed = inputs
                .user_home
                .map(|home| home.join(".oracle").join("browser-profile"))
                .filter(|path| path.is_dir());
            borrowed.unwrap_or_else(|| {
                let path = inputs
                    .app_data
                    .map(PathBuf::from)
                    .unwrap_or_else(|| std::env::temp_dir().join("AgentWatcher"))
                    .join("chatgpt-profile");
                let _ = std::fs::create_dir_all(&path);
                path
            })
        }
    };
    profile_dir
}

/// 只定登录档目录。界面的「查占用」和「结束进程」用不上 Chrome，
/// Chrome 装没装不该挡着它们。
pub fn resolve_chatgpt_profile_dir(profile_dir: Option<&str>) -> Result<PathBuf, ChatgptAccessError> {
    let user_home = crate::user_home().map(PathBuf::from);
    let app_data = crate::app_data_root().map(PathBuf::from);
    Ok(profile_dir_from(&PathInputs {
        profile_dir,
        chrome_path: None,
        user_home: user_home.as_deref(),
        app_data: app_data.as_deref(),
        chrome_candidates: Vec::new(),
    }))
}

fn resolve_chatgpt_paths_with(inputs: PathInputs<'_>) -> Result<ChatgptBrowserPaths, ChatgptAccessError> {
    let profile_dir = profile_dir_from(&inputs);
    let chrome_path = match non_empty(inputs.chrome_path) {
        Some(chrome_path) => PathBuf::from(chrome_path),
        None => inputs
            .chrome_candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or(ChatgptAccessError::ChromeMissing)?,
    };
    Ok(ChatgptBrowserPaths { profile_dir, chrome_path })
}

/// Chrome 的三个默认安装位置，按常见程度排。
fn chrome_candidates_from_env() -> Vec<PathBuf> {
    [
        ("PROGRAMFILES", None),
        ("ProgramFiles(x86)", None),
        ("LOCALAPPDATA", Some("Google")),
    ]
    .into_iter()
    .filter_map(|(variable, extra)| {
        let base = PathBuf::from(std::env::var_os(variable)?);
        let path = match extra {
            Some(extra) => base.join(extra).join("Chrome"),
            None => base.join("Google").join("Chrome"),
        };
        Some(path.join("Application").join("chrome.exe"))
    })
    .collect()
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

fn profile_dir_text(profile_dir: &str) -> Result<String, String> {
    non_empty(Some(profile_dir))
        .map(str::to_string)
        .ok_or_else(|| "没有给登录档目录".to_string())
}

/// 从启动命令行里取 `--user-data-dir=` 后面的值，带引号的取引号里面的。
fn user_data_dir_arg(command_line: &str) -> Option<&str> {
    const MARKER: &str = "--user-data-dir=";
    let rest = &command_line[command_line.find(MARKER)? + MARKER.len()..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(&quoted[..end])
    } else {
        let end = rest
            .find(char::is_whitespace)
            .unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn normalize_dir(text: &str) -> String {
    text.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

// ---------- 内部：登录状态换算 ----------

/// 登录探测的结果换算：状态码 0 是网络不通，没有访问令牌是没登录。
fn login_state_from_probe(has_token: bool, status: u16) -> Result<(), ChatgptAccessError> {
    if status == 0 {
        Err(ChatgptAccessError::Network)
    } else if has_token {
        Ok(())
    } else {
        Err(ChatgptAccessError::NotLoggedIn)
    }
}

/// 对话接口的状态码换算。
fn read_outcome_from_status(status: u16) -> Result<(), ChatgptAccessError> {
    match status {
        200 => Ok(()),
        401 | 403 => Err(ChatgptAccessError::Expired),
        404 => Err(ChatgptAccessError::OtherAccount),
        _ => Err(ChatgptAccessError::ApiChanged),
    }
}

/// 把内部的错误文字归到「网络」这一档，同时写一行到标准错误。
/// 交给界面的只有一句通用提醒，排查时要靠这一行知道是哪一步没成。
fn network_logged(label: &str, error: String) -> ChatgptAccessError {
    eprintln!("chatgpt: {label}没成：{error}");
    ChatgptAccessError::Network
}

/// 页面里的请求有没有发出去。脚本里的 `fetch` 失败时回的状态码是 0。
fn is_network_outcome(value: &Value) -> bool {
    value.get("status").and_then(Value::as_i64) == Some(0)
}

// ---------- 内部：调试协议 ----------

/// 向 Chrome 调试端口发一个普通 HTTP 请求，返回正文。只连本机回环地址。
/// Chrome 回完响应后不断开连接，所以正文读到 `Content-Length` 为止，不等连接关闭。
fn devtools_http(port: u16, method: &str, path: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_secs(5),
    )
    .map_err(|error| format!("连不上调试端口：{error}"))?;
    stream
        .set_read_timeout(Some(SMALL_IO_TIMEOUT))
        .map_err(|error| error.to_string())?;
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("调试请求发不出去：{error}"))?;
    let head = read_http_head(&mut stream)?;
    let status = http_status(&head)?;
    let body = read_http_body(&mut stream, &head, status)?;
    if !(200..300).contains(&status) {
        return Err(format!("调试端口对 {method} {path} 回了 {status}"));
    }
    Ok(body)
}

/// 读响应头，读到空行为止，上限 8 KB。
fn read_http_head(stream: &mut TcpStream) -> Result<String, String> {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    let mut complete = false;
    while raw.len() < 8192 {
        stream
            .read_exact(&mut byte)
            .map_err(|error| format!("调试响应头读不完：{error}"))?;
        raw.push(byte[0]);
        if raw.ends_with(b"\r\n\r\n") || raw.ends_with(b"\n\n") {
            complete = true;
            break;
        }
    }
    if !complete {
        return Err("响应头不完整".to_string());
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// 取状态行里的状态码。
fn http_status(head: &str) -> Result<u16, String> {
    head.lines()
        .next()
        .and_then(|status_line| status_line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "响应里没有状态码".to_string())
}

/// 按响应头把正文读完：有 `Content-Length` 就读这么多；分块传输读到结束块；
/// 没有正文的应答（204 这类）读完头部就算完；其余等到连接关闭。
fn read_http_body(stream: &mut TcpStream, head: &str, status: u16) -> Result<String, String> {
    let mut chunked = false;
    let mut content_length: Option<u64> = None;
    for line in head.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => chunked = true,
            "content-length" => content_length = value.parse().ok(),
            _ => {}
        }
    }
    let mut raw = Vec::new();
    if chunked {
        read_chunked_body(stream, &mut raw)?;
    } else if let Some(length) = content_length {
        if length > MAX_MESSAGE_BYTES as u64 {
            return Err("调试响应超过 64 MB".to_string());
        }
        raw.resize(length as usize, 0);
        stream
            .read_exact(&mut raw)
            .map_err(|error| format!("调试响应正文读不完：{error}"))?;
    } else if status < 200 || status == 204 || status == 304 {
        // 这些应答没有正文。
    } else {
        stream
            .read_to_end(&mut raw)
            .map_err(|error| format!("调试响应读不完：{error}"))?;
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// 读分块传输的正文，追加到 `out`：长度行、数据、空行，长度为 0 的块表示结束。上限 64 MB。
fn read_chunked_body(stream: &mut TcpStream, out: &mut Vec<u8>) -> Result<(), String> {
    loop {
        let size_line = read_line(stream)?;
        let size_text = size_line.split(';').next().unwrap_or("").trim();
        let length = usize::from_str_radix(size_text, 16)
            .map_err(|error| format!("分块长度不是十六进制：{error}"))?;
        if out.len() + length > MAX_MESSAGE_BYTES {
            return Err("调试响应超过 64 MB".to_string());
        }
        let start = out.len();
        out.resize(start + length, 0);
        stream
            .read_exact(&mut out[start..])
            .map_err(|error| format!("分块正文读不完：{error}"))?;
        let mut line_end = [0u8; 2];
        stream
            .read_exact(&mut line_end)
            .map_err(|error| format!("分块正文后面的空行读不完：{error}"))?;
        if &line_end != b"\r\n" {
            return Err("分块正文后面没有空行".to_string());
        }
        if length == 0 {
            return Ok(());
        }
    }
}

/// 读一行，去掉末尾的换行，上限 256 字节。
fn read_line(stream: &mut TcpStream) -> Result<String, String> {
    let mut raw = Vec::new();
    let mut byte = [0u8; 1];
    while raw.len() < 256 {
        stream
            .read_exact(&mut byte)
            .map_err(|error| format!("读行读不完：{error}"))?;
        if byte[0] == b'\n' {
            break;
        }
        raw.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(raw.strip_suffix(b"\r").unwrap_or(&raw)).into_owned())
}

/// 连到 `ws://127.0.0.1:<端口>/<路径>`，完成握手。只接受本机回环地址。
fn websocket_connect(url: &str, timeout: Duration) -> Result<TcpStream, String> {
    let (port, path) = websocket_url_parts(url)?;
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        timeout.min(Duration::from_secs(5)),
    )
    .map_err(|error| format!("连不上调试连接：{error}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|error| error.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|error| error.to_string())?;
    crate::websocket_handshake_at(&mut stream, port, &path)?;
    Ok(stream)
}

fn websocket_url_parts(url: &str) -> Result<(u16, String), String> {
    let rest = url.strip_prefix("ws://").ok_or_else(|| "只支持 ws:// 地址".to_string())?;
    let (authority, path) = rest.split_once('/').ok_or_else(|| "地址里没有路径".to_string())?;
    let (host, port) = authority
        .rsplit_once(':')
        .ok_or_else(|| "地址里没有端口".to_string())?;
    if host != "127.0.0.1" && host != "localhost" {
        return Err("只连本机回环地址".to_string());
    }
    let port = port.parse::<u16>().map_err(|error| format!("端口不对：{error}"))?;
    Ok((port, format!("/{path}")))
}

/// 发一条调试协议请求，等到带同一个编号的应答。中间插进来的事件跳过。
fn websocket_request(
    stream: &mut TcpStream,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    crate::websocket_send_text(
        stream,
        &json!({ "id": id, "method": method, "params": params }).to_string(),
    )?;
    loop {
        let text = websocket_read_message(stream)?;
        let Ok(message) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if message.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(format!("{method} 没有成功：{error}"));
        }
        return Ok(message.get("result").cloned().unwrap_or(Value::Null));
    }
}

/// 读一条完整的文本消息。文本可以分成好几帧（首帧未完、若干续帧、末帧带结束位）；
/// 遇到 ping 就回 pong；关闭帧算错误。上限 64 MB。
fn websocket_read_message(stream: &mut TcpStream) -> Result<String, String> {
    let mut message: Vec<u8> = Vec::new();
    let mut in_text = false;
    loop {
        let mut header = [0u8; 2];
        stream
            .read_exact(&mut header)
            .map_err(|error| format!("读 WebSocket 帧头失败：{error}"))?;
        let fin = header[0] & 0x80 != 0;
        let opcode = header[0] & 0x0F;
        let masked = header[1] & 0x80 != 0;
        let mut payload_len = u64::from(header[1] & 0x7F);
        if payload_len == 126 {
            let mut extended = [0u8; 2];
            stream
                .read_exact(&mut extended)
                .map_err(|error| format!("读 WebSocket 帧长度失败：{error}"))?;
            payload_len = u64::from(u16::from_be_bytes(extended));
        } else if payload_len == 127 {
            let mut extended = [0u8; 8];
            stream
                .read_exact(&mut extended)
                .map_err(|error| format!("读 WebSocket 帧长度失败：{error}"))?;
            payload_len = u64::from_be_bytes(extended);
        }
        if message.len() as u64 + payload_len > MAX_MESSAGE_BYTES as u64 {
            return Err("WebSocket 消息超过 64 MB".to_string());
        }
        let mut mask = [0u8; 4];
        if masked {
            stream
                .read_exact(&mut mask)
                .map_err(|error| format!("读 WebSocket 掩码失败：{error}"))?;
        }
        let mut payload = vec![0u8; payload_len as usize];
        stream
            .read_exact(&mut payload)
            .map_err(|error| format!("读 WebSocket 正文失败：{error}"))?;
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        match opcode {
            0x1 => {
                if in_text {
                    return Err("WebSocket 文本帧还没有结束就开了新的一帧".to_string());
                }
                message = payload;
                in_text = true;
                if fin {
                    break;
                }
            }
            0x0 => {
                if !in_text {
                    return Err("WebSocket 续帧前面没有首帧".to_string());
                }
                message.extend_from_slice(&payload);
                if fin {
                    break;
                }
            }
            0x9 => crate::websocket_send_pong(stream, &payload)?,
            0xA => {}
            0x8 => return Err("对端关闭了 WebSocket".to_string()),
            _ => {}
        }
    }
    String::from_utf8(message).map_err(|error| format!("WebSocket 正文不是 UTF-8：{error}"))
}

/// 在标签页里跑一段脚本，取它返回的值。
fn evaluate(stream: &mut TcpStream, expression: &str) -> Result<Value, String> {
    let result = websocket_request(
        stream,
        NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
        "Runtime.evaluate",
        json!({ "expression": expression, "awaitPromise": true, "returnByValue": true }),
    )?;
    if result.get("exceptionDetails").is_some() {
        return Err("网页里的脚本没有跑成".to_string());
    }
    Ok(result
        .pointer("/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

// ---------- 内部：启动 Chrome ----------

/// 一次无窗口的 Chrome，挂在「关闭时结束子进程」的作业对象上。读不完就被丢掉时
/// 作业对象跟着释放，Chrome 会被系统结束，不会留下占着登录档的进程。
struct HeadlessChrome {
    child: Child,
    _job: KillOnCloseJob,
    port: u16,
    browser_socket_url: Option<String>,
}

impl HeadlessChrome {
    fn launch(paths: &ChatgptBrowserPaths) -> Result<Self, ChatgptAccessError> {
        let port = free_loopback_port().map_err(|error| network_logged("找空闲端口", error))?;
        let mut command = Command::new(&paths.chrome_path);
        command
            .arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", paths.profile_dir.display()))
            .args(["--headless=new", "--no-first-run", "--no-default-browser-check", "about:blank"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (child, job) = spawn_in_kill_on_close_job(command).map_err(|error| {
            if paths.chrome_path.is_file() {
                eprintln!("chatgpt: Chrome 启动失败：{error}");
                ChatgptAccessError::Network
            } else {
                ChatgptAccessError::ChromeMissing
            }
        })?;
        Ok(Self { child, _job: job, port, browser_socket_url: None })
    }
}

fn free_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| error.to_string())?;
    let port = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .port();
    drop(listener);
    Ok(port)
}

/// 启动一次无窗口 Chrome，开标签页停到落地页，交给调用方用这条标签页连接。
/// 不论成败都会把 Chrome 关掉。
fn with_headless_chrome<T>(
    paths: &ChatgptBrowserPaths,
    action: impl FnOnce(&mut TcpStream) -> Result<T, ChatgptAccessError>,
) -> Result<T, ChatgptAccessError> {
    let _guard = BROWSER_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    ensure_profile_free(&paths.profile_dir)?;
    let mut chrome = HeadlessChrome::launch(paths)?;
    let result = (|| {
        chrome.wait_ready()?;
        let tab = devtools_http(chrome.port, "PUT", "/json/new?about:blank")
            .map_err(|error| network_logged("开标签页", error))?;
        let tab: Value = serde_json::from_str(&tab).map_err(|_| ChatgptAccessError::ApiChanged)?;
        let socket_url = tab
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or(ChatgptAccessError::ApiChanged)?;
        let mut stream =
            websocket_connect(socket_url, SMALL_IO_TIMEOUT).map_err(|error| network_logged("连标签页", error))?;
        open_landing_page(&mut stream, LANDING_RETRY_WAIT)?;
        action(&mut stream)
    })();
    chrome.close();
    result
}

impl HeadlessChrome {
    /// 等调试端口应答 `/json/version`，记下浏览器一级的连接地址（收尾时发关闭命令用）。
    fn wait_ready(&mut self) -> Result<(), ChatgptAccessError> {
        let deadline = Instant::now() + DEVTOOLS_READY_TIMEOUT;
        loop {
            if let Ok(version) = devtools_http(self.port, "GET", "/json/version") {
                if let Some(url) = serde_json::from_str::<Value>(&version)
                    .ok()
                    .and_then(|value| value.get("webSocketDebuggerUrl").and_then(Value::as_str).map(str::to_string))
                {
                    self.browser_socket_url = Some(url);
                    return Ok(());
                }
            }
            if self.child.try_wait().ok().flatten().is_some() {
                // Chrome 自己退了：多半是登录档被别的进程占着。
                return Err(ChatgptAccessError::Network);
            }
            if Instant::now() >= deadline {
                return Err(ChatgptAccessError::Network);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// 向浏览器本身发关闭命令，等它退出；超时也没退就结束进程。
    fn close(&mut self) {
        if let Some(url) = self.browser_socket_url.take() {
            if let Ok(mut stream) = websocket_connect(&url, SMALL_IO_TIMEOUT) {
                // Chrome 收到关闭命令后会直接断开连接，不等应答。
                let _ = crate::websocket_send_text(
                    &mut stream,
                    &json!({ "id": 0, "method": "Browser.close" }).to_string(),
                );
            }
        }
        let deadline = Instant::now() + CHROME_EXIT_TIMEOUT;
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(POLL_INTERVAL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 导航没成的原因。网络抖一下的隔一会儿再试可能就好了，其余的不再试。
enum NavigateFailure {
    Retryable(String),
    Fatal(ChatgptAccessError),
}

/// 让标签页打开落地页并等它加载完。导航被对端断开，或者落到了浏览器自己的错误页上，
/// 都算网络抖了一下：等 `retry_wait` 再试，最多 `LANDING_ATTEMPTS` 次。
fn open_landing_page(stream: &mut TcpStream, retry_wait: Duration) -> Result<(), ChatgptAccessError> {
    for attempt in 1..=LANDING_ATTEMPTS {
        match navigate_landing_once(stream) {
            Ok(()) => return Ok(()),
            Err(NavigateFailure::Retryable(reason)) => {
                eprintln!("chatgpt: 第 {attempt} 次打开落地页没成：{reason}");
                if attempt == LANDING_ATTEMPTS {
                    return Err(ChatgptAccessError::Network);
                }
                std::thread::sleep(retry_wait);
            }
            Err(NavigateFailure::Fatal(error)) => return Err(error),
        }
    }
    Err(ChatgptAccessError::Network)
}

fn navigate_landing_once(stream: &mut TcpStream) -> Result<(), NavigateFailure> {
    let navigated = websocket_request(
        stream,
        NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed),
        "Page.navigate",
        json!({ "url": CHATGPT_LANDING_URL }),
    )
    .map_err(|error| NavigateFailure::Fatal(network_logged("让标签页打开落地页", error)))?;
    if let Some(error_text) = navigated.get("errorText").and_then(Value::as_str) {
        if !error_text.is_empty() {
            return Err(NavigateFailure::Retryable(format!("导航报 {error_text}")));
        }
    }
    // 每 200 毫秒问一次。导航刚发出时标签页还是 about:blank，它的 readyState 本来就是 complete，
    // 所以要等页面真的到了 chatgpt.com 并且加载完才算数。请求失败时落到浏览器自己的错误页上，
    // 地址以 chrome-error: 开头。
    let deadline = Instant::now() + PAGE_READY_TIMEOUT;
    loop {
        let state = evaluate(stream, "document.readyState + ' ' + location.protocol + '//' + location.host")
            .map_err(|error| NavigateFailure::Fatal(network_logged("等落地页加载", error)))?;
        let state = state.as_str().unwrap_or("");
        if state.starts_with("complete ") {
            if state.ends_with(CHATGPT_ORIGIN) {
                return Ok(());
            }
            if state.contains("chrome-error:") {
                return Err(NavigateFailure::Retryable("落到了浏览器的错误页上".to_string()));
            }
        }
        if Instant::now() >= deadline {
            eprintln!("chatgpt: 落地页 {} 秒内没有加载完", PAGE_READY_TIMEOUT.as_secs());
            return Err(NavigateFailure::Fatal(ChatgptAccessError::Network));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// 在标签页里跑脚本，结果被 `failed` 认定为「没发出去」时隔 `retry_wait` 再跑一次，
/// 最多 `IN_PAGE_ATTEMPTS` 次。只用在只读的请求上。
fn evaluate_with_retry(
    stream: &mut TcpStream,
    expression: &str,
    retry_wait: Duration,
    failed: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    for attempt in 1..=IN_PAGE_ATTEMPTS {
        let value = evaluate(stream, expression)?;
        if attempt == IN_PAGE_ATTEMPTS || !failed(&value) {
            return Ok(value);
        }
        eprintln!("chatgpt: 第 {attempt} 次在页面里发请求没发出去，隔一会儿再试");
        std::thread::sleep(retry_wait);
    }
    unreachable!("the last attempt always returns")
}

/// 登录窗口和点卡片打开网页用的启动命令：不带调试端口、不带无窗口参数，不挂作业对象。
fn detached_chrome_command(chrome_path: &Path, profile_dir: &Path) -> Command {
    let mut command = Command::new(chrome_path);
    command
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

// ---------- 内部：进程 ----------

/// 正开着这个登录档的进程号。`lockfile` 不在就是空；在的话查进程的启动命令行，
/// 一个都没有说明是 Chrome 异常退出留下的空锁文件，也返回空。
/// 查询本身失败时返回错误，调用方按被占处理。
fn profile_holders(profile_dir: &Path) -> Result<Vec<u32>, String> {
    if !profile_dir.join("lockfile").exists() {
        return Ok(Vec::new());
    }
    let profile_dir = profile_dir.to_string_lossy();
    let processes = process_command_lines()?;
    Ok(processes
        .into_iter()
        .filter(|(_, command_line)| command_line_uses_profile(command_line, &profile_dir))
        .map(|(process_id, _)| process_id)
        .collect())
}

fn ensure_profile_free(profile_dir: &Path) -> Result<(), ChatgptAccessError> {
    match profile_holders(profile_dir) {
        Ok(holders) if holders.is_empty() => Ok(()),
        _ => Err(ChatgptAccessError::ProfileBusy),
    }
}

/// 解析 PowerShell `ConvertTo-Json -Compress` 的输出：一条进程时是单个对象，多条时是数组。
fn parse_process_json(text: &str) -> Result<Vec<(u32, String)>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("没有拿到进程清单".to_string());
    }
    let value: Value = serde_json::from_str(trimmed).map_err(|error| format!("进程清单解析不了：{error}"))?;
    let items: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        Value::Object(_) => vec![&value],
        _ => return Err("进程清单不是对象".to_string()),
    };
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let process_id = item.get("ProcessId").and_then(Value::as_u64)?;
            let command_line = item.get("CommandLine").and_then(Value::as_str)?;
            Some((process_id as u32, command_line.to_string()))
        })
        .collect())
}

#[cfg(target_os = "windows")]
fn system_tool(name: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join(name)
}

/// 取全部进程的编号和启动命令行。输出强制成 UTF-8，中文路径才对得上。
#[cfg(target_os = "windows")]
fn process_command_lines() -> Result<Vec<(u32, String)>, String> {
    use std::os::windows::process::CommandExt;

    let mut command = Command::new(system_tool("WindowsPowerShell").join("v1.0").join("powershell.exe"));
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-CimInstance Win32_Process | Select-Object ProcessId,CommandLine | ConvertTo-Json -Compress",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child = command.spawn().map_err(|error| format!("PowerShell 启动不了：{error}"))?;
    // 边等边读，输出多的时候才不会把管道堵死。
    let mut stdout = child.stdout.take().ok_or_else(|| "拿不到 PowerShell 的输出".to_string())?;
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output);
        output
    });
    let deadline = Instant::now() + PROCESS_QUERY_TIMEOUT;
    loop {
        if child.try_wait().map_err(|error| error.to_string())?.is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("查进程命令行超时".to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    parse_process_json(&String::from_utf8_lossy(&reader.join().unwrap_or_default()))
}

#[cfg(not(target_os = "windows"))]
fn process_command_lines() -> Result<Vec<(u32, String)>, String> {
    Err("这个平台还没有实现查进程命令行".to_string())
}

/// 结束一个进程和它的子进程，返回有没有成功。
#[cfg(target_os = "windows")]
fn terminate_process(process_id: u32) -> Result<bool, String> {
    use std::os::windows::process::CommandExt;

    let process_id_text = process_id.to_string();
    let status = Command::new(system_tool("taskkill.exe"))
        .args(["/PID", &process_id_text, "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|error| format!("taskkill 启动不了：{error}"))?;
    Ok(status.success())
}

#[cfg(not(target_os = "windows"))]
fn terminate_process(_process_id: u32) -> Result<bool, String> {
    Err("这个平台还没有实现结束进程".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn spawn_server(handler: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept");
            handler(stream);
        });
        port
    }

    /// 读到空行为止，返回请求头文本。
    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut raw = Vec::new();
        let mut byte = [0u8; 1];
        while raw.len() < 8192 {
            stream.read_exact(&mut byte).expect("read request");
            raw.push(byte[0]);
            if raw.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    fn accept_websocket(stream: &mut TcpStream) {
        read_request_head(stream);
        stream
            .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: test\r\n\r\n")
            .expect("write handshake response");
    }

    /// 未掩码的一帧（服务器发给客户端的方向）。
    fn frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
        let mut raw = vec![opcode | if fin { 0x80 } else { 0 }, payload.len() as u8];
        raw.extend_from_slice(payload);
        raw
    }

    /// 读客户端发来的一帧（带掩码），返回操作码和正文。
    fn read_client_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut header = [0u8; 2];
        stream.read_exact(&mut header).expect("read frame header");
        assert_eq!(header[1] & 0x7F, 4, "pong payload is 4 bytes");
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).expect("read mask");
        let mut payload = vec![0u8; (header[1] & 0x7F) as usize];
        stream.read_exact(&mut payload).expect("read payload");
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        (header[0] & 0x0F, payload)
    }

    #[test]
    fn devtools_http_reads_content_length_body() {
        let port = spawn_server(|mut stream| {
            read_request_head(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 5\r\n\r\nhello")
                .expect("write response");
        });

        assert_eq!(devtools_http(port, "GET", "/json/version").expect("body"), "hello");
    }

    #[test]
    fn devtools_http_reads_chunked_body() {
        let chunked_port = spawn_server(|mut stream| {
            read_request_head(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n")
                .expect("write chunked response");
        });
        assert_eq!(devtools_http(chunked_port, "GET", "/json/version").expect("body"), "hello");

        let missing_port = spawn_server(|mut stream| {
            read_request_head(&mut stream);
            stream
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                .expect("write 404");
        });
        assert!(devtools_http(missing_port, "PUT", "/json/new?about:blank").is_err());
    }

    #[test]
    fn devtools_http_reads_body_while_connection_stays_open() {
        // Chrome 的调试端口回完响应后不断开连接，正文只能靠 Content-Length 判断读完没有。
        let port = spawn_server(|mut stream| {
            read_request_head(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 5\r\n\r\nhello")
                .expect("write response");
            stream.flush().expect("flush response");
            std::thread::sleep(Duration::from_secs(6));
        });

        let started = Instant::now();
        let body = devtools_http(port, "GET", "/json/version").expect("body arrives before the connection closes");
        assert_eq!(body, "hello");
        assert!(started.elapsed() < Duration::from_secs(3), "waited for the connection to close");
    }

    #[test]
    fn devtools_http_reads_empty_body_without_content_length() {
        // 204 没有正文也不带长度，响应头读完就算完。
        let port = spawn_server(|mut stream| {
            read_request_head(&mut stream);
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .expect("write 204");
            stream.flush().expect("flush response");
            std::thread::sleep(Duration::from_secs(6));
        });

        let started = Instant::now();
        let body = devtools_http(port, "PUT", "/json/close/target").expect("empty body arrives");
        assert_eq!(body, "");
        assert!(started.elapsed() < Duration::from_secs(3), "waited for the connection to close");
    }

    #[test]
    fn devtools_http_sends_method_and_path() {
        let port = spawn_server(|mut stream| {
            let head = read_request_head(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                head.len(),
                head
            );
            stream.write_all(response.as_bytes()).expect("echo request");
        });

        let echoed = devtools_http(port, "PUT", "/json/new?about:blank").expect("echo");
        assert!(echoed.starts_with("PUT /json/new?about:blank HTTP/1.1\r\n"));
        assert!(echoed.contains(&format!("Host: 127.0.0.1:{port}")), "echo: {echoed}");
    }

    #[test]
    fn websocket_handshake_at_sends_path() {
        let seen = Arc::new(Mutex::new(String::new()));
        let seen_in_server = Arc::clone(&seen);
        let port = spawn_server(move |mut stream| {
            let head = read_request_head(&mut stream);
            *seen_in_server.lock().unwrap() = head;
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: test\r\n\r\n")
                .expect("write handshake response");
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");

        let head = seen.lock().unwrap().clone();
        assert!(head.starts_with("GET /devtools/page/abc HTTP/1.1\r\n"), "head: {head}");
        assert!(head.contains("Sec-WebSocket-Key: "), "head: {head}");
    }

    #[test]
    fn websocket_read_message_joins_fragmented_text() {
        let port = spawn_server(|mut stream| {
            accept_websocket(&mut stream);
            stream.write_all(&frame(0x1, false, b"hello")).expect("first frame");
            stream.write_all(&frame(0x0, false, b" wo")).expect("continuation");
            stream.write_all(&frame(0x0, true, b"rld")).expect("last frame");
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");
        assert_eq!(websocket_read_message(&mut stream).expect("message"), "hello world");
    }

    #[test]
    fn websocket_read_message_answers_ping() {
        let (sent, received) = std::sync::mpsc::channel();
        let port = spawn_server(move |mut stream| {
            accept_websocket(&mut stream);
            stream.write_all(&frame(0x9, true, b"ping")).expect("ping");
            stream.write_all(&frame(0x1, true, b"ok")).expect("text");
            // 客户端读完文本就返回了，服务端这时未必读到了 pong，读到再送出来。
            let _ = sent.send(read_client_frame(&mut stream));
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");
        assert_eq!(websocket_read_message(&mut stream).expect("message"), "ok");

        let (opcode, payload) = received
            .recv_timeout(Duration::from_secs(5))
            .expect("server reads the pong");
        assert_eq!(opcode, 0xA, "client must answer a ping with a pong");
        assert_eq!(payload, b"ping");
    }

    #[test]
    fn command_line_uses_profile_matches_only_same_dir() {
        let profile = r"C:\Users\me\.oracle\browser-profile";
        assert!(command_line_uses_profile(
            r#"C:\Program Files\Chrome\chrome.exe" --user-data-dir=C:\Users\me\.oracle\browser-profile --restore-last-session"#,
            profile
        ));
        // 带引号、大小写不同。
        assert!(command_line_uses_profile(
            r#""C:\Program Files\Chrome\chrome.exe" --user-data-dir="c:\users\ME\.oracle\browser-profile" about:blank"#,
            profile
        ));
        // 斜杠方向不同、末尾多一个斜杠。
        assert!(command_line_uses_profile(
            "chrome.exe --type=renderer --user-data-dir=C:/Users/me/.oracle/browser-profile/ --enable-features",
            profile
        ));

        assert!(!command_line_uses_profile(
            r"chrome.exe --user-data-dir=C:\Users\me\.oracle\browser-profile2",
            profile
        ));
        assert!(!command_line_uses_profile(
            r"chrome.exe --user-data-dir=C:\Users\me\.oracle\browser-profiles\sub",
            profile
        ));
        assert!(!command_line_uses_profile(r"chrome.exe --user-data-dir=C:\Users\other\profile", profile));
        assert!(!command_line_uses_profile("chrome.exe --restore-last-session", profile));
        assert!(!command_line_uses_profile("", profile));
    }

    #[test]
    fn resolve_paths_prefers_arguments_then_oracle_then_own() {
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempRoot(
            std::env::temp_dir().join(format!("agentwatcher-chatgpt-paths-test-{}", uuid::Uuid::new_v4())),
        );
        let home = root.0.join("home");
        let app_data = root.0.join("appdata");
        std::fs::create_dir_all(&home).expect("create home");
        std::fs::create_dir_all(&app_data).expect("create app data");
        let chrome_file = root.0.join("chrome.exe");
        std::fs::write(&chrome_file, b"").expect("create chrome placeholder");
        let other_chrome = root.0.join("missing-chrome.exe");

        let resolve = |profile_dir: Option<&str>, chrome_path: Option<&str>, candidates: Vec<PathBuf>| {
            resolve_chatgpt_paths_with(PathInputs {
                profile_dir,
                chrome_path,
                user_home: Some(home.as_path()),
                app_data: Some(app_data.as_path()),
                chrome_candidates: candidates,
            })
        };
        let text = |path: &Path| path.to_string_lossy().into_owned();

        // 都不给、oracle 目录不在：用应用数据目录下的 chatgpt-profile，并建出来。
        let own = resolve(None, None, vec![other_chrome.clone(), chrome_file.clone()]).expect("own profile");
        assert_eq!(own.profile_dir, app_data.join("chatgpt-profile"));
        assert!(own.profile_dir.is_dir());
        // Chrome 按候选顺序取第一个存在的。
        assert_eq!(own.chrome_path, chrome_file);

        // 都不给、oracle 目录在：用 oracle 的。
        let oracle = home.join(".oracle").join("browser-profile");
        std::fs::create_dir_all(&oracle).expect("create oracle profile");
        let borrowed = resolve(None, None, vec![chrome_file.clone()]).expect("oracle profile");
        assert_eq!(borrowed.profile_dir, oracle);

        // 参数给了就用参数；登录档目录不在就建出来。
        let custom = root.0.join("custom-profile");
        let custom_chrome = root.0.join("custom-chrome.exe");
        let explicit = resolve(Some(&text(&custom)), Some(&text(&custom_chrome)), vec![chrome_file.clone()])
            .expect("explicit paths");
        assert_eq!(explicit.profile_dir, custom);
        assert!(custom.is_dir());
        assert_eq!(explicit.chrome_path, custom_chrome);

        // 参数是空白，等于没给。
        assert_eq!(
            resolve(Some("   "), None, vec![chrome_file.clone()]).expect("blank argument").profile_dir,
            oracle
        );

        // 没有参数，候选一个都不在：找不到 Chrome。
        assert_eq!(
            resolve(None, None, vec![other_chrome.clone()]).expect_err("no chrome"),
            ChatgptAccessError::ChromeMissing
        );
    }

    #[test]
    fn profile_dir_resolves_without_chrome() {
        // 界面查占用、结束进程只用到登录档目录，Chrome 找不到也不该受影响。
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempRoot(
            std::env::temp_dir().join(format!("agentwatcher-chatgpt-profile-dir-test-{}", uuid::Uuid::new_v4())),
        );
        let home = root.0.join("home");
        let app_data = root.0.join("appdata");
        std::fs::create_dir_all(&home).expect("create home");
        std::fs::create_dir_all(&app_data).expect("create app data");

        let profile_only = |profile_dir: Option<&str>| {
            profile_dir_from(&PathInputs {
                profile_dir,
                chrome_path: None,
                user_home: Some(home.as_path()),
                app_data: Some(app_data.as_path()),
                chrome_candidates: Vec::new(),
            })
        };

        assert_eq!(profile_only(None), app_data.join("chatgpt-profile"));
        assert!(app_data.join("chatgpt-profile").is_dir());
        let custom = root.0.join("custom-profile");
        let custom_text = custom.to_string_lossy().into_owned();
        assert_eq!(profile_only(Some(&custom_text)), custom);
        assert!(custom.is_dir());
    }

    #[test]
    fn release_profile_lock_removes_only_an_empty_lock() {
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TempRoot(
            std::env::temp_dir().join(format!("agentwatcher-chatgpt-lock-test-{}", uuid::Uuid::new_v4())),
        );
        let profile = root.0.join("profile");
        std::fs::create_dir_all(&profile).expect("create profile");
        let lockfile = profile.join("lockfile");

        // 没有 Chrome 用着登录档：被结束的 Chrome 留下的空锁文件删掉。
        std::fs::write(&lockfile, b"").expect("create lockfile");
        release_profile_lock(&profile, Duration::ZERO, || Ok(Vec::new())).expect("release");
        assert!(!lockfile.exists());

        // 还有进程用着登录档：锁文件留着。
        std::fs::write(&lockfile, b"").expect("create lockfile");
        release_profile_lock(&profile, Duration::ZERO, || Ok(vec![7])).expect("release");
        assert!(lockfile.exists());

        // 查不到进程清单：不动锁文件。
        release_profile_lock(&profile, Duration::ZERO, || Err("PowerShell 起不来".to_string()))
            .expect("release");
        assert!(lockfile.exists());

        // 锁文件已经不在：什么都不做，也不去查进程。
        std::fs::remove_file(&lockfile).expect("remove lockfile");
        release_profile_lock(&profile, Duration::from_secs(5), || {
            panic!("锁文件不在时不该查进程")
        })
        .expect("release");
        assert!(!lockfile.exists());
    }

    #[test]
    fn opening_a_url_waits_for_the_background_chrome() {
        // 后台正读着（锁被占）时开窗口要等它结束：不然网址会被交给那个看不见的窗口。
        let paths = ChatgptBrowserPaths {
            profile_dir: std::env::temp_dir().join("agentwatcher-chatgpt-open-test-profile"),
            chrome_path: std::env::temp_dir().join("agentwatcher-no-such-chrome.exe"),
        };
        let held = BROWSER_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let outcome = open_chatgpt_url(&paths, "https://chatgpt.com/");
            let _ = sender.send(());
            outcome
        });
        // 锁还占着，开窗口不该已经做完。
        assert!(
            receiver.recv_timeout(Duration::from_millis(400)).is_err(),
            "后台还在读，开窗口不该抢在前面"
        );
        drop(held);
        receiver.recv_timeout(Duration::from_secs(10)).expect("lock released");
        // Chrome 的位置不存在：等到锁以后照常报启动失败，没有副作用。
        assert!(worker.join().unwrap().is_err());
    }

    /// 读客户端发来的一帧（带掩码）。客户端断开时返回空。
    fn read_client_json(stream: &mut TcpStream) -> Option<Value> {
        let mut header = [0u8; 2];
        stream.read_exact(&mut header).ok()?;
        assert_eq!(header[1] & 0x80, 0x80, "client frames are masked");
        let mut length = u64::from(header[1] & 0x7F);
        if length == 126 {
            let mut extended = [0u8; 2];
            stream.read_exact(&mut extended).ok()?;
            length = u64::from(u16::from_be_bytes(extended));
        } else if length == 127 {
            let mut extended = [0u8; 8];
            stream.read_exact(&mut extended).ok()?;
            length = u64::from(u64::from_be_bytes(extended));
        }
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).ok()?;
        let mut payload = vec![0u8; length as usize];
        stream.read_exact(&mut payload).ok()?;
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        serde_json::from_slice(&payload).ok()
    }

    /// 服务端发一帧文本。
    fn write_server_json(stream: &mut TcpStream, value: &Value) {
        stream
            .write_all(&frame(0x1, true, value.to_string().as_bytes()))
            .expect("write server frame");
    }

    fn is_method(request: &Value, method: &str) -> bool {
        request.get("method").and_then(Value::as_str) == Some(method)
    }

    #[test]
    fn landing_page_waits_for_the_real_page_and_retries() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in_server = Arc::clone(&seen);
        let port = spawn_server(move |mut stream| {
            accept_websocket(&mut stream);
            let mut navigates = 0;
            let mut evaluations = 0;
            while let Some(request) = read_client_json(&mut stream) {
                seen_in_server.lock().unwrap().push(request.clone());
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                if is_method(&request, "Page.navigate") {
                    navigates += 1;
                    evaluations = 0;
                    // 第一次导航被对端断开，后面的成功。
                    let result = if navigates == 1 {
                        json!({ "errorText": "net::ERR_CONNECTION_CLOSED" })
                    } else {
                        json!({ "frameId": "f1" })
                    };
                    write_server_json(&mut stream, &json!({ "id": id, "result": result }));
                } else if is_method(&request, "Runtime.evaluate") {
                    evaluations += 1;
                    // 第二次导航刚发出时标签页还是 about:blank，它的 readyState 本来就是 complete；
                    // 随后落到了浏览器的错误页上。第三次先是加载中，然后才是加载完的落地页。
                    let value = match (navigates, evaluations) {
                        (2, 1) => "complete about://",
                        (2, _) => "complete chrome-error://",
                        (3, 1) => "loading https://chatgpt.com",
                        _ => "complete https://chatgpt.com",
                    };
                    write_server_json(
                        &mut stream,
                        &json!({ "id": id, "result": { "result": { "type": "string", "value": value } } }),
                    );
                }
            }
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");
        open_landing_page(&mut stream, Duration::ZERO).expect("third attempt lands");

        let requests = seen.lock().unwrap().clone();
        let navigates = requests.iter().filter(|request| is_method(request, "Page.navigate")).count();
        let evaluations = requests.iter().filter(|request| is_method(request, "Runtime.evaluate")).count();
        assert_eq!(navigates, 3, "about:blank 的 complete 和错误页都不算加载完");
        assert_eq!(evaluations, 4);
    }

    #[test]
    fn landing_page_gives_up_after_three_attempts() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in_server = Arc::clone(&seen);
        let port = spawn_server(move |mut stream| {
            accept_websocket(&mut stream);
            while let Some(request) = read_client_json(&mut stream) {
                seen_in_server.lock().unwrap().push(request.clone());
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                write_server_json(
                    &mut stream,
                    &json!({ "id": id, "result": { "errorText": "net::ERR_CONNECTION_RESET" } }),
                );
            }
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");
        assert_eq!(open_landing_page(&mut stream, Duration::ZERO), Err(ChatgptAccessError::Network));

        let requests = seen.lock().unwrap().clone();
        let navigates = requests.iter().filter(|request| is_method(request, "Page.navigate")).count();
        assert_eq!(navigates, 3);
    }

    #[test]
    fn evaluate_retries_when_page_reports_network_error() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_in_server = Arc::clone(&seen);
        let port = spawn_server(move |mut stream| {
            accept_websocket(&mut stream);
            let mut evaluations = 0;
            while let Some(request) = read_client_json(&mut stream) {
                seen_in_server.lock().unwrap().push(request.clone());
                if !is_method(&request, "Runtime.evaluate") {
                    continue;
                }
                evaluations += 1;
                let id = request.get("id").cloned().unwrap_or(Value::Null);
                // 页面里的请求前两次没发出去，第三次成功。
                let value = if evaluations <= 2 {
                    json!({ "status": 0, "hasToken": false })
                } else {
                    json!({ "status": 200, "hasToken": true })
                };
                write_server_json(&mut stream, &json!({ "id": id, "result": { "result": { "type": "object", "value": value } } }));
            }
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        crate::websocket_handshake_at(&mut stream, port, "/devtools/page/abc").expect("handshake");
        let value = evaluate_with_retry(&mut stream, "probe", Duration::ZERO, |outcome| {
            outcome.get("status").and_then(Value::as_i64) == Some(0)
        })
        .expect("third attempt returns");

        assert_eq!(value.get("hasToken"), Some(&Value::Bool(true)));
        let requests = seen.lock().unwrap().clone();
        let evaluations = requests.iter().filter(|request| is_method(request, "Runtime.evaluate")).count();
        assert_eq!(evaluations, 3);
    }

    #[test]
    fn conversation_id_is_validated() {
        assert!(valid_conversation_id("6b064c8a-e870-83ec-8941-29458d11b5fc"));
        for bad in [
            "6b064c8a');alert(1);//",
            "../other/conversation",
            "6b064c8a e870",
            "abc",
            "6b064c8a\n",
            "",
        ] {
            assert!(!valid_conversation_id(bad), "{bad:?} must be rejected");
        }
        let too_long = "a".repeat(65);
        assert!(!valid_conversation_id(&too_long));
        assert!(valid_conversation_id(&"a".repeat(64)));
    }

    #[test]
    fn login_state_from_session_probe() {
        assert_eq!(login_state_from_probe(false, 200), Err(ChatgptAccessError::NotLoggedIn));
        assert_eq!(login_state_from_probe(false, 0), Err(ChatgptAccessError::Network));
        assert_eq!(login_state_from_probe(true, 0), Err(ChatgptAccessError::Network));
        assert_eq!(login_state_from_probe(true, 200), Ok(()));
    }

    #[test]
    fn read_error_from_http_status() {
        assert_eq!(read_outcome_from_status(401), Err(ChatgptAccessError::Expired));
        assert_eq!(read_outcome_from_status(403), Err(ChatgptAccessError::Expired));
        assert_eq!(read_outcome_from_status(404), Err(ChatgptAccessError::OtherAccount));
        assert_eq!(read_outcome_from_status(500), Err(ChatgptAccessError::ApiChanged));
        assert_eq!(read_outcome_from_status(429), Err(ChatgptAccessError::ApiChanged));
        assert_eq!(read_outcome_from_status(200), Ok(()));
    }

    #[test]
    fn process_json_parses_single_and_array() {
        let single = parse_process_json(
            r#"{"ProcessId":42,"CommandLine":"chrome.exe --user-data-dir=C:\\p"}"#,
        )
        .expect("single object");
        assert_eq!(single, vec![(42, "chrome.exe --user-data-dir=C:\\p".to_string())]);

        let array = parse_process_json(
            r#"[{"ProcessId":1,"CommandLine":null},{"ProcessId":2,"CommandLine":"a b"}]"#,
        )
        .expect("array");
        // 拿不到命令行的进程（系统进程）跳过。
        assert_eq!(array, vec![(2, "a b".to_string())]);

        assert!(parse_process_json("").is_err());
        assert!(parse_process_json("不是 JSON").is_err());
    }

    #[test]
    fn login_status_names_the_state_for_every_error() {
        // 已登录：没有提醒文字。
        let ok = ChatgptLoginStatus::from_result(Ok(()));
        assert_eq!(ok.state, "logged_in");
        assert!(ok.message.is_empty());

        let cases = [
            (ChatgptAccessError::ChromeMissing, "chrome_missing"),
            (ChatgptAccessError::ProfileBusy, "profile_busy"),
            (ChatgptAccessError::NotLoggedIn, "not_logged_in"),
            (ChatgptAccessError::Expired, "expired"),
            (ChatgptAccessError::OtherAccount, "other_account"),
            (ChatgptAccessError::ApiChanged, "api_changed"),
            (ChatgptAccessError::Network, "api_changed"),
        ];
        for (error, state) in cases {
            let status = ChatgptLoginStatus::from_result(Err(error));
            assert_eq!(status.state, state);
            // 文字和命令行报的是同一句。
            assert_eq!(status.message, chatgpt_access_error_text(error), "state {state}");
        }
    }

    #[test]
    fn record_carries_counts_blocks_and_markdown() {
        let raw = json!({
            "title": "示例对话",
            "current_node": "c",
            "mapping": {
                "a": { "id": "a", "message": null },
                "b": { "id": "b", "parent": "a", "message": {
                    "id": "m1", "author": { "role": "user" },
                    "content": { "content_type": "text", "parts": ["你好"] },
                    "create_time": 1792988163
                } },
                "c": { "id": "c", "parent": "b", "message": {
                    "id": "m2", "author": { "role": "assistant" },
                    "content": { "content_type": "text", "parts": ["在的"] }
                } }
            }
        });
        let transcript = parse_conversation_text(&raw.to_string()).expect("parses");
        let record = ChatgptRecord::new("chatgpt:abc".to_string(), transcript, Duration::from_millis(1200));

        assert_eq!(record.session_id, "chatgpt:abc");
        assert_eq!(record.title, "示例对话");
        assert_eq!(record.message_count, 2);
        assert_eq!(record.report_count, 0);
        assert_eq!(record.left_out_count, 0);
        assert_eq!(record.blocks.len(), 2);
        assert!(record.markdown.starts_with("# 示例对话"));
        assert_eq!(record.summary.last_message, "在的");
        assert_eq!(record.read_ms, 1200);
    }

    #[test]
    fn parse_conversation_text_rejects_bad_payloads() {
        // 回的是登录页的 HTML，或者是没有消息树的 JSON。
        assert!(parse_conversation_text("<html>请登录</html>").is_err());
        assert!(parse_conversation_text("{}").is_err());
    }
}
