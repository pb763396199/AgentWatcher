// headless 构建（`--no-default-features`，CLI 专用）不引用 GUI 壳的常量与辅助函数，
// 那些项在此模式下的 dead_code 提示全是噪音；GUI 构建保持完整 lint。
#![cfg_attr(not(feature = "gui"), allow(dead_code))]
#[cfg(feature = "gui")]
use notify::{Config, RecommendedWatcher, RecursiveMode, Watcher};
use notify::{Event, EventKind};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
#[cfg(feature = "gui")]
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(feature = "gui")]
use tauri::{Emitter, Manager};

pub mod chatgpt_browser;
pub mod chatgpt_catalog;
pub mod chatgpt_transcript;
pub mod orchestration;
pub mod plugin_catalog;
pub mod plugin_state;
pub mod workflow;

// GUI 的工作流总控入口已按用户决策移除（2026-11-16：本阶段以 CLI 跑通闭环为主线，
// UI 不再迭代；workflow_snapshot / workflow_human_action 两个 command 与标题栏
// ◇ 按钮、只读诊断窗一并下线，需要时从 git 历史恢复）。
const DEFAULT_MAX_ACTIVE_SESSIONS: usize = 80;
const DEFAULT_ACTIVE_SESSION_DAYS: u64 = 7;
const ACTIVE_SESSION_DAYS_LIMIT: u64 = 30;
const MAX_ACTIVE_SESSIONS_LIMIT: usize = 5_000;
// 全历史模式（active_window_days 显式传 0）只给 CLI 用：GUI 的窗口滑条最低 1 天，永远进不来。
const FULL_HISTORY_SESSIONS_LIMIT: usize = 20_000;
const COPILOT_TITLE_SAMPLE_LINES: usize = 240;
const CLAUDE_TITLE_SAMPLE_LINES: usize = 240;
const JSONL_HEAD_SAMPLE_BYTES: usize = 128 * 1024;
const JSONL_TAIL_SAMPLE_BYTES: usize = 256 * 1024;
// Codex rollout 的事件密度高（每轮几十条 token_count / token_usage_record /
// reasoning 小事件），大文件（>10MB）的活跃写入期里，256KB 尾窗会被这些小事件
// 稀释到把 message 行挤出窗口——表现为「多轮会话预览正文时有时无」的竞态。
// Codex 单独用 2MB 尾窗，保证覆盖最近几轮真实消息。
const CODEX_TAIL_SAMPLE_BYTES: usize = 2 * 1024 * 1024;
const COPILOT_PROMPT_SCAN_BYTES: usize = 16 * 1024 * 1024;
const COPILOT_TRANSCRIPT_SCAN_BYTES: usize = 2 * 1024 * 1024;
const CLAUDE_PROMPT_SCAN_BYTES: usize = 8 * 1024 * 1024;
const CODEX_APP_SERVER_READY_TIMEOUT_MS: u64 = 8_000;
const CODEX_APP_SERVER_RPC_TIMEOUT_MS: u64 = 20_000;
const CODEX_APP_SERVER_START_ATTEMPTS: usize = 4;
/// 建议采样走官方同款服务档。priority 只影响带模型的请求，扫描用的 thread/list 不受影响；
/// 账号不支持时请求会失败，sample 分支自然回落 codex exec（exec 用 config.toml 的档位）。
const CODEX_SUGGESTION_SERVICE_TIER: &str = "priority";

/// 服务档允许用环境变量覆盖：`priority` 走的是更高费率，账号不支持或想退回默认档时
/// 不必改代码（`AGENTWATCHER_SERVICE_TIER=default`）。
fn codex_service_tier() -> String {
    std::env::var("AGENTWATCHER_SERVICE_TIER")
        .map(|value| value.trim().to_string())
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| CODEX_SUGGESTION_SERVICE_TIER.to_string())
}
const CODEX_TURN_FETCH_LIMIT: usize = 8;
const CODEX_SCAN_TURN_FETCH_BUDGET: usize = 3;
const OPENCODE_SESSION_SCAN_LIMIT_MAX: usize = 240;
const OPENCODE_PART_SCAN_LIMIT: usize = 24;
const OPENCODE_SUMMARY_FETCH_BUDGET: usize = 4;
const OPENCODE_SQLITE_BUSY_TIMEOUT_MS: u64 = 50;
const OPENCODE_SCAN_CACHE_TTL_MS: u64 = 10_000;
const ZCODE_SESSION_SCAN_LIMIT_MAX: usize = 240;
const ZCODE_PART_SCAN_LIMIT: usize = 32;
const ZCODE_SUMMARY_FETCH_BUDGET: usize = 8;
const ZCODE_SQLITE_BUSY_TIMEOUT_MS: u64 = 50;
const ZCODE_SCAN_CACHE_TTL_MS: u64 = 10_000;
const HANDOFF_PART_MAX_CHARS: usize = 64 * 1024;
const STATUS_RUNNING_HINT_WINDOW_MS: u64 = 2 * 60 * 60_000;
const STATUS_RECENT_CONTENT_WINDOW_MS: u64 = 10 * 60_000;
const STATUS_RECENT_FILE_WINDOW_MS: u64 = 3 * 60_000;
const COPILOT_UNSTARTED_ASK_WAITING_WINDOW_MS: u64 = 24 * 60 * 60_000;
const SESSION_PREVIEW_SOURCE_MAX_CHARS: usize = 64 * 1024;
const USER_PREVIEW_MAX_CHARS: usize = 400;
const AI_PREVIEW_MAX_CHARS: usize = 800;
const SESSIONS_CHANGED_EVENT: &str = "agentwatcher-sessions-changed";
const RUNTIME_ICON_SIZE: u32 = 256;
const RUNTIME_ICON_RGBA: &[u8] = include_bytes!("../icons/icon-runtime-256.rgba");
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;
const TODO_DISPATCH_HISTORY_LIMIT: usize = 5;
const TODO_PLUGIN_WORKFLOW_EVENT_LIMIT: usize = 12;
const TODO_LONG_TEXT_LIMIT: usize = 4_000;
const TODO_SHORT_TEXT_LIMIT: usize = 800;

// ---- 跨平台路径口径 ----
// Windows 读 USERPROFILE/APPDATA，macOS 落到 HOME 与 ~/Library/Application Support。
// 优先级保证 Windows 行为与历史版本逐字节一致；数据源目录相对布局各平台同构。

/// 用户主目录：Windows 是 %USERPROFILE%，其余平台是 $HOME。
fn user_home() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 应用数据根：Windows 是 %APPDATA%（Roaming），macOS 是 ~/Library/Application Support。
/// VS Code 的 `Code/User/...` 与 AgentWatcher 自身的插件/todo 状态都在这个根下。
fn app_data_root() -> Option<PathBuf> {
    if let Some(appdata) = env::var_os("APPDATA") {
        return Some(PathBuf::from(appdata));
    }
    user_home().map(|home| home.join("Library").join("Application Support"))
}

/// PATH 风格列表的分隔符：Windows 用 ';'，其余平台用 ':'。
fn path_list_separator() -> char {
    if cfg!(windows) {
        ';'
    } else {
        ':'
    }
}

/// 工作区路径的展示/匹配口径：Windows 沿用历史行为统一反斜杠，其余平台保持原样正斜杠。
fn workspace_path_display(raw: &str) -> String {
    if cfg!(windows) {
        raw.replace('/', "\\")
    } else {
        raw.to_string()
    }
}

fn bridge_extension_name() -> String {
    ["agentwatcher", "vscode", "session", "bridge"].join("-")
}

fn bridge_extension_id() -> String {
    format!("{}.{}", "agentwatcher", bridge_extension_name())
}

fn bridge_extension_folder_prefix() -> String {
    format!("{}-", bridge_extension_id())
}

fn bridge_source_dir_name() -> String {
    ["vscode", "agentwatcher", "bridge"].join("-")
}

fn bridge_vsix_file_name(local_version: &str) -> String {
    format!(
        "{}-{}.vsix",
        ["agentwatcher", "bridge"].join("-"),
        local_version
    )
}

fn legacy_bridge_extension_ids() -> Vec<String> {
    let base = format!("{}-{}", bridge_extension_id(), "safe");
    let mut ids = vec![base.clone()];
    ids.extend((1..=4).map(|index| format!("{base}{index}")));
    ids
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSession {
    pub id: String,
    pub provider: String,
    provider_label: String,
    pub title: String,
    pub workspace: String,
    pub workspace_path: Option<String>,
    workspace_key: String,
    workspace_name: String,
    workspace_label: String,
    workspace_group: String,
    workspace_discriminator: String,
    pub session_path: Option<String>,
    pub session_resource: Option<String>,
    pub status: String,
    time_label: String,
    updated_ms: u64,
    message_count: u32,
    last_user_message: Option<String>,
    last_user_message_truncated: bool,
    last_ai_message: Option<String>,
    last_ai_message_truncated: bool,
    last_ai_message_excerpt_kind: Option<String>,
    pub branch: Option<String>,
    todo_ids: Vec<String>,
    plugin_workflow: Option<PluginWorkflowSessionMarker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<SessionUsage>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionUsage {
    #[serde(skip_serializing_if = "Option::is_none")]
    total_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_turns: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_calls: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    copilot_credits: Option<f64>,
}

impl SessionUsage {
    fn is_empty(&self) -> bool {
        *self == SessionUsage::default()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageToolCount {
    name: String,
    count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsageDetail {
    usage: Option<SessionUsage>,
    top_tools: Vec<UsageToolCount>,
}

/// 单会话生命周期时序的逐调用点数预算：超过后按连续同模型合并降采样，
/// token 求和保总量，上下文取桶末值，并在返回上标记 degraded。
const TIMELINE_POINT_BUDGET: usize = 5000;

#[derive(Debug, Default, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LifecycleCallPoint {
    t_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    input_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_input_tokens: Option<u64>,
    output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_tokens: Option<u64>,
    // 逐轮审计字段：数据源没有就保持 None，序列化时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    model_requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort_or_variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_type: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    context_exceeded: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 逐轮降智审计的一行：一个用户轮窗口内全部模型调用的聚合与信号。
/// 信号四类各自独立，不合成分数：model（请求与实际模型不符，或轮间模型
/// 改变）、effort（轮间档位/变体改变）、low-output（输出低于会话中位数
/// 三成）、retry / error / context-exceeded（可靠性痕迹）。
#[derive(Debug, Default, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TurnAuditRow {
    turn_index: u32,
    t_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_served: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort_or_variant: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_type: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    context_exceeded: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    signals: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionLifecycle {
    id: String,
    provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<SessionUsage>,
    calls: Vec<LifecycleCallPoint>,
    turn_timestamps: Vec<u64>,
    tool_timestamps: Vec<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window_tokens: Option<u64>,
    degraded: bool,
    agents: Vec<TrajectoryAgent>,
    agents_truncated: bool,
    orchestration: Vec<OrchestrationEvent>,
    /// 主代理被子代理阻塞的估算区间（spawn 到其后最近一次 wait_agent）
    wait_intervals: Vec<(u64, u64)>,
    /// 逐轮降智审计：按用户轮窗口聚合的模型、档位、用量与信号。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    turn_audit: Vec<TurnAuditRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionLifecycleRequest {
    id: String,
    provider: Option<String>,
    session_path: Option<String>,
}

/// 轨迹泳道的子代理条目：Codex 多智能体会话里每个子 rollout 一条。
/// worker 由 thread_spawn.parent_thread_id 精确归属；guardian 由工作区加
/// 时间窗近似归属（approximated = true），UI 需标注估算。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrajectoryAgent {
    id: String,
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    start_ms: u64,
    end_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turns: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<u32>,
    approximated: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct OrchestrationEvent {
    t_ms: u64,
    kind: String,
}

/// 超预算时按「同模型的序列位置」分段合并：每个模型各自按顺序每 N 个点
/// 合成一桶（N = 点数 ÷ 预算 向上取整），输入/输出求和保总量，缓存信息
/// 在桶内任一点缺失时置 None，上下文取该模型在桶内的最后一个非空值，
/// 时间取该模型在桶内的首个时间戳。不同模型的桶互不打断，交替调用
/// 也能收敛到预算内，按模型的总量不串。输出按时间重排。
fn downsample_lifecycle_calls(
    calls: Vec<LifecycleCallPoint>,
    budget: usize,
) -> (Vec<LifecycleCallPoint>, bool) {
    if budget == 0 || calls.len() <= budget {
        return (calls, false);
    }
    let group = calls.len().div_ceil(budget);
    let mut runs: HashMap<Option<String>, Vec<&LifecycleCallPoint>> = HashMap::new();
    for point in &calls {
        runs.entry(point.model.clone()).or_default().push(point);
    }
    let mut out: Vec<LifecycleCallPoint> = Vec::with_capacity(budget + runs.len());
    for points in runs.into_values() {
        for chunk in points.chunks(group) {
            let first = chunk[0];
            let mut bucket = LifecycleCallPoint {
                t_ms: first.t_ms,
                model: first.model.clone(),
                input_tokens: first.input_tokens,
                cached_input_tokens: first.cached_input_tokens,
                output_tokens: first.output_tokens,
                context_tokens: first.context_tokens,
                model_requested: first.model_requested.clone(),
                effort_or_variant: first.effort_or_variant.clone(),
                reasoning_tokens: first.reasoning_tokens,
                cost_usd: first.cost_usd,
                ttft_ms: first.ttft_ms,
                retries: first.retries,
                error_type: first.error_type.clone(),
                context_exceeded: first.context_exceeded,
            };
            for point in &chunk[1..] {
                bucket.input_tokens = bucket.input_tokens.saturating_add(point.input_tokens);
                bucket.output_tokens = bucket.output_tokens.saturating_add(point.output_tokens);
                bucket.reasoning_tokens = match (bucket.reasoning_tokens, point.reasoning_tokens)
                {
                    (Some(acc), Some(value)) => Some(acc.saturating_add(value)),
                    _ => None,
                };
                bucket.cost_usd = match (bucket.cost_usd, point.cost_usd) {
                    (Some(acc), Some(value)) => Some(acc + value),
                    _ => None,
                };
                bucket.ttft_ms = match (bucket.ttft_ms, point.ttft_ms) {
                    (Some(acc), Some(value)) => Some(acc.min(value)),
                    _ => None,
                };
                bucket.retries = match (bucket.retries, point.retries) {
                    (Some(acc), Some(value)) => Some(acc.saturating_add(value)),
                    _ => None,
                };
                if bucket.error_type.is_none() {
                    bucket.error_type = point.error_type.clone();
                }
                bucket.context_exceeded = bucket.context_exceeded || point.context_exceeded;
                if point.effort_or_variant.is_some() {
                    bucket.effort_or_variant = point.effort_or_variant.clone();
                }
                match (bucket.cached_input_tokens, point.cached_input_tokens) {
                    (Some(acc), Some(value)) => {
                        bucket.cached_input_tokens = Some(acc.saturating_add(value));
                    }
                    _ => {
                        bucket.cached_input_tokens = None;
                    }
                }
                if point.context_tokens.is_some() {
                    bucket.context_tokens = point.context_tokens;
                }
            }
            out.push(bucket);
        }
    }
    out.sort_by_key(|point| point.t_ms);
    (out, true)
}

/// 逐轮降智审计的低输出判定：输出低于会话中位数三成才算异常。
const TURN_AUDIT_LOW_OUTPUT_RATIO: f64 = 0.3;
/// 低输出判定需要的参照轮数下限：不足三轮不给中位数下结论。
const TURN_AUDIT_LOW_OUTPUT_MIN_TURNS: usize = 3;

/// 把逐调用点位按用户轮窗口聚合成逐轮审计行，并标注四类信号。
/// 窗口按 turn_timestamps 切，早于首个轮边界的时间戳归入第一轮；
/// 没有轮边界时整段算一轮。空窗口不产生行，行号按产出的行序排。
fn build_turn_audit(
    calls: &[LifecycleCallPoint],
    turn_timestamps: &[u64],
) -> Vec<TurnAuditRow> {
    if calls.is_empty() {
        return Vec::new();
    }
    let mut bounds: Vec<u64> = turn_timestamps.to_vec();
    bounds.sort_unstable();
    bounds.dedup();

    let mut ordered: Vec<&LifecycleCallPoint> = calls.iter().collect();
    ordered.sort_by_key(|point| point.t_ms);

    let key_of = |t_ms: u64| -> usize {
        if bounds.is_empty() {
            return 0;
        }
        match bounds.binary_search(&t_ms) {
            Ok(index) => index,
            Err(0) => 0,
            Err(index) => index - 1,
        }
    };

    let mut rows: Vec<TurnAuditRow> = Vec::new();
    let mut current_key: Option<usize> = None;
    let mut window_models: Vec<String> = Vec::new();
    let mut push_row = |key: usize, window: &mut Vec<&LifecycleCallPoint>| {
        if window.is_empty() {
            return;
        }
        let mut row = TurnAuditRow {
            turn_index: rows.len() as u32 + 1,
            t_ms: bounds.get(key).copied().unwrap_or_else(|| window[0].t_ms),
            ..Default::default()
        };
        for point in window.iter() {
            row.input_tokens = row.input_tokens.saturating_add(point.input_tokens);
            row.output_tokens = row.output_tokens.saturating_add(point.output_tokens);
            // 可空合计的规则：还没见过值时取首个值；见过之后又缺，合计按未知算。
            row.reasoning_tokens = match (row.reasoning_tokens, point.reasoning_tokens) {
                (Some(acc), Some(value)) => Some(acc.saturating_add(value)),
                (None, value) => value,
                (Some(_), None) => None,
            };
            row.cost_usd = match (row.cost_usd, point.cost_usd) {
                (Some(acc), Some(value)) => Some(acc + value),
                (None, value) => value,
                (Some(_), None) => None,
            };
            row.ttft_ms = match (row.ttft_ms, point.ttft_ms) {
                (Some(acc), Some(value)) => Some(acc.min(value)),
                (None, value) => value,
                (Some(_), None) => None,
            };
            row.retries = match (row.retries, point.retries) {
                (Some(acc), Some(value)) => Some(acc.saturating_add(value)),
                (None, value) => value,
                (Some(_), None) => None,
            };
            if row.error_type.is_none() {
                row.error_type = point.error_type.clone();
            }
            row.context_exceeded = row.context_exceeded || point.context_exceeded;
            if row.model_requested.is_none() {
                row.model_requested = point.model_requested.clone();
            }
            if let Some(model) = point.model.as_deref() {
                if !model.is_empty() {
                    row.model_served = Some(model.to_string());
                    if !window_models.iter().any(|seen| seen == model) {
                        window_models.push(model.to_string());
                    }
                }
            }
            if point.effort_or_variant.is_some() {
                row.effort_or_variant = point.effort_or_variant.clone();
            }
        }
        // 窗口内换过模型也算模型变化（同轮多次调用换了模型）。
        if window_models.len() > 1 {
            row.signals.push("model".to_string());
        }
        if row.retries.unwrap_or(0) > 0 {
            row.signals.push("retry".to_string());
        }
        if row.error_type.is_some() {
            row.signals.push("error".to_string());
        }
        if row.context_exceeded {
            row.signals.push("context-exceeded".to_string());
        }
        rows.push(row);
        window_models.clear();
    };

    let mut window: Vec<&LifecycleCallPoint> = Vec::new();
    for point in ordered {
        let key = key_of(point.t_ms);
        match current_key {
            Some(active) if active == key => window.push(point),
            Some(active) => {
                push_row(active, &mut window);
                window.clear();
                window.push(point);
                current_key = Some(key);
            }
            None => {
                window.push(point);
                current_key = Some(key);
            }
        }
    }
    if let Some(active) = current_key {
        push_row(active, &mut window);
    }

    // 中位数只看有输出的轮；不足三轮不做低输出判定。
    let mut outputs: Vec<u64> = rows
        .iter()
        .map(|row| row.output_tokens)
        .filter(|value| *value > 0)
        .collect();
    outputs.sort_unstable();
    let median = (outputs.len() >= TURN_AUDIT_LOW_OUTPUT_MIN_TURNS).then(|| {
        outputs[outputs.len() / 2]
    });

    let mut prev_served: Option<String> = None;
    let mut prev_effort: Option<String> = None;
    for row in rows.iter_mut() {
        if let (Some(requested), Some(served)) = (&row.model_requested, &row.model_served) {
            if requested != served && !row.signals.iter().any(|s| s == "model") {
                row.signals.push("model".to_string());
            }
        }
        if let (Some(prev), Some(current)) = (&prev_served, &row.model_served) {
            if prev != current && !row.signals.iter().any(|s| s == "model") {
                row.signals.push("model".to_string());
            }
        }
        if let (Some(prev), Some(current)) = (&prev_effort, &row.effort_or_variant) {
            if prev != current {
                row.signals.push("effort".to_string());
            }
        }
        if let Some(median_value) = median {
            if row.output_tokens > 0
                && (row.output_tokens as f64) < median_value as f64 * TURN_AUDIT_LOW_OUTPUT_RATIO
            {
                row.signals.push("low-output".to_string());
            }
        }
        prev_served = row.model_served.clone();
        prev_effort = row.effort_or_variant.clone();
    }
    rows
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PluginWorkflowSessionMarker {
    plugin_name: String,
    workflow: String,
    provider: String,
    task_id: Option<String>,
    run_id: Option<String>,
    contract_version: Option<String>,
}

fn detect_plugin_workflow_session_marker(
    fallback_provider: &str,
    texts: &[Option<&str>],
) -> Option<PluginWorkflowSessionMarker> {
    let joined = texts
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if !joined
        .to_ascii_lowercase()
        .contains("[agentwatcher plugin workflow]")
    {
        return None;
    }
    Some(PluginWorkflowSessionMarker {
        plugin_name: extract_marker_value(&joined, &["plugin"])?,
        workflow: extract_marker_value(&joined, &["workflow"])?,
        provider: extract_marker_value(&joined, &["provider"]).unwrap_or_else(|| {
            match fallback_provider {
                "claude" => "claude-code",
                value => value,
            }
            .to_string()
        }),
        task_id: extract_marker_value(&joined, &["taskId", "task_id", "task-id"]),
        run_id: extract_marker_value(&joined, &["runId", "run_id", "run-id"]),
        contract_version: extract_marker_value(&joined, &["contractVersion", "contract_version"]),
    })
}

fn extract_marker_value(text: &str, keys: &[&str]) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for key in keys {
        let key = key.to_ascii_lowercase();
        for separator in ["=", ":"] {
            let marker = format!("{key}{separator}");
            if let Some(index) = lower.find(&marker) {
                let rest = text[index + marker.len()..].trim_start();
                let value: String = rest
                    .chars()
                    .take_while(|ch| {
                        ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | ':')
                    })
                    .collect();
                if !value.is_empty() {
                    return Some(value);
                }
            }
        }
    }
    None
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenSessionRequest {
    id: Option<String>,
    provider: Option<String>,
    workspace_path: Option<String>,
    session_resource: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffLaunchRequest {
    mode: String,
    workspace_path: Option<String>,
    prompt: Option<String>,
    wait_for_ack: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSourceContextRequest {
    pub id: Option<String>,
    pub provider: Option<String>,
    pub workspace_path: Option<String>,
    pub session_path: Option<String>,
    pub session_resource: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSourceContext {
    pub provider: String,
    session_id: Option<String>,
    pub primary_source_file: Option<String>,
    inline_summary: Option<String>,
    message_count: u32,
    warning: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffAck {
    ok: bool,
    token: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Clone)]
struct WorkspaceLaunchTarget {
    argument_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeStatus {
    installed: bool,
    needs_update: bool,
    local_version: String,
    installed_version: Option<String>,
    code_path: Option<String>,
    message: String,
}

#[derive(Debug, Clone, Default)]
struct BridgeExtensionInventory {
    stable_version: Option<String>,
    legacy_ids: Vec<String>,
}

impl BridgeExtensionInventory {
    fn add_stable_version(&mut self, version: String) {
        self.stable_version = match self.stable_version.take() {
            Some(existing_version)
                if parse_version(&existing_version) >= parse_version(&version) =>
            {
                Some(existing_version)
            }
            _ => Some(version),
        };
    }

    fn add_legacy_id(&mut self, extension_id: &str) {
        if !self
            .legacy_ids
            .iter()
            .any(|existing_id| existing_id.eq_ignore_ascii_case(extension_id))
        {
            self.legacy_ids.push(extension_id.to_string());
        }
    }

    fn merge(&mut self, other: BridgeExtensionInventory) {
        if let Some(version) = other.stable_version {
            self.add_stable_version(version);
        }

        for legacy_id in other.legacy_ids {
            self.add_legacy_id(&legacy_id);
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions {
    pub max_sessions: Option<usize>,
    pub active_window_days: Option<u64>,
    pub hide_archived: Option<bool>,
    pub include_copilot: Option<bool>,
    pub include_copilot_cli: Option<bool>,
    pub include_claude: Option<bool>,
    pub include_codex: Option<bool>,
    pub include_open_code: Option<bool>,
    pub include_zcode: Option<bool>,
    pub include_workbuddy: Option<bool>,
    pub include_playground: Option<bool>,
    pub include_antigravity: Option<bool>,
    pub include_chatgpt: Option<bool>,
    pub workspace_path_blacklist: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
struct ResolvedScanOptions {
    max_sessions: usize,
    active_window_ms: u64,
    hide_archived: bool,
    include_copilot: bool,
    include_copilot_cli: bool,
    include_claude: bool,
    include_codex: bool,
    include_open_code: bool,
    include_zcode: bool,
    include_workbuddy: bool,
    include_playground: bool,
    include_antigravity: bool,
    include_chatgpt: bool,
    workspace_path_blacklist: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceProviderCounts {
    copilot: usize,
    copilot_cli: usize,
    claude: usize,
    codex: usize,
    opencode: usize,
    zcode: usize,
    workbuddy: usize,
    antigravity: usize,
    chatgpt: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceScanSnapshot {
    updated_ms: u64,
    duration_ms: u64,
    total_sessions: usize,
    provider_counts: PerformanceProviderCounts,
    codex_turn_requests: u64,
    codex_turns_returned: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceSnapshotOptions {
    include_agent_clients: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceProcessTotals {
    cpu_percent: f64,
    working_set_mb: f64,
    private_mb: f64,
    process_count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceProcessSnapshot {
    pid: u32,
    parent_pid: u32,
    name: String,
    role: String,
    root_pid: u32,
    root_name: String,
    cpu_percent: f64,
    working_set_mb: f64,
    private_mb: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PerformanceSnapshot {
    captured_ms: u64,
    include_agent_clients: bool,
    process: PerformanceProcessTotals,
    processes: Vec<PerformanceProcessSnapshot>,
    scan: PerformanceScanSnapshot,
    gpu: Option<Value>,
    gpu_note: String,
}

#[derive(Debug, Clone)]
#[cfg(target_os = "windows")]
struct ProcessCpuSample {
    sampled_ms: u64,
    cpu_time_100ns: u64,
}

static PERFORMANCE_LAST_SCAN: OnceLock<Mutex<PerformanceScanSnapshot>> = OnceLock::new();
#[cfg(target_os = "windows")]
static PERFORMANCE_PROCESS_SAMPLES: OnceLock<Mutex<HashMap<u32, ProcessCpuSample>>> =
    OnceLock::new();
static PERFORMANCE_CODEX_TURN_REQUESTS: AtomicU64 = AtomicU64::new(0);
static PERFORMANCE_CODEX_TURNS_RETURNED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivitySource {
    ContentTimestamp,
    FileModified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionStatusHint {
    Running,
    Waiting,
}

#[derive(Debug, Clone, Copy)]
struct JsonlFingerprint {
    len: u64,
    modified_ms: u64,
}

#[derive(Debug, Clone)]
struct CachedJsonlSummary<T> {
    len: u64,
    modified_ms: u64,
    summary: T,
}

#[derive(Debug, Clone)]
struct CopilotSessionSummary {
    session_id: String,
    title: Option<String>,
    status_hint: Option<SessionStatusHint>,
    latest_timestamp_ms: Option<u64>,
    message_count: u32,
    last_user_message: Option<String>,
    last_user_message_truncated: bool,
    last_ai_message: Option<String>,
    last_ai_message_truncated: bool,
    last_ai_message_excerpt_kind: Option<String>,
    archived: bool,
    todo_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct CopilotTranscriptOverlay {
    status_hint: Option<SessionStatusHint>,
    latest_timestamp_ms: Option<u64>,
    unstarted_ask_timestamp_ms: Option<u64>,
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    todo_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct ClaudeSessionSummary {
    title: Option<String>,
    workspace_path: Option<String>,
    branch: Option<String>,
    status_hint: Option<SessionStatusHint>,
    latest_timestamp_ms: Option<u64>,
    message_count: u32,
    last_user_message: Option<String>,
    last_user_message_truncated: bool,
    last_ai_message: Option<String>,
    last_ai_message_truncated: bool,
    last_ai_message_excerpt_kind: Option<String>,
    archived: bool,
    todo_ids: Vec<String>,
}

#[derive(Debug)]
struct CodexAppServerProcess {
    port: u16,
    child: Child,
    job: Option<KillOnCloseJob>,
}

struct OpenCodeWebServerProcess {
    port: u16,
    child: Child,
    job: Option<KillOnCloseJob>,
}

#[derive(Debug, Clone, Default)]
struct CodexTurnSummary {
    thread_updated_ms: u64,
    fetched_ms: u64,
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    message_count: u32,
    latest_turn_status: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct CodexFileSessionSummary {
    session_id: String,
    is_subagent: bool,
    workspace_path: Option<String>,
    title: Option<String>,
    latest_timestamp_ms: Option<u64>,
    message_count: u32,
    last_user_message: Option<String>,
    last_user_message_truncated: bool,
    last_ai_message: Option<String>,
    last_ai_message_truncated: bool,
    last_ai_message_excerpt_kind: Option<String>,
    archived: bool,
    todo_ids: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct OpenCodeSessionSummary {
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    message_count: u32,
    latest_part_ms: u64,
    status_hint: Option<SessionStatusHint>,
    todo_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct CachedOpenCodeSummary {
    session_updated_ms: u64,
    summary: OpenCodeSessionSummary,
}

#[derive(Debug, Clone)]
struct CachedOpenCodeScan {
    captured_ms: u64,
    key: OpenCodeScanCacheKey,
    sessions: Vec<AgentSession>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenCodeScanCacheKey {
    max_sessions: usize,
    active_window_ms: u64,
    hide_archived: bool,
}

#[derive(Debug, Clone)]
struct OpenCodeSessionRow {
    id: String,
    title: String,
    directory: String,
    path: Option<String>,
    time_created: u64,
    time_updated: u64,
    time_archived: Option<u64>,
    cost: f64,
    tokens_input: u64,
    tokens_output: u64,
    tokens_cache_read: u64,
    tokens_cache_write: u64,
}

#[derive(Debug, Clone, Default)]
struct ZcodeSessionSummary {
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    message_count: u32,
    latest_part_ms: u64,
    status_hint: Option<SessionStatusHint>,
    todo_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct CachedZcodeSummary {
    session_updated_ms: u64,
    summary: ZcodeSessionSummary,
}

#[derive(Debug, Clone)]
struct CachedZcodeScan {
    captured_ms: u64,
    key: ZcodeScanCacheKey,
    sessions: Vec<AgentSession>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZcodeScanCacheKey {
    max_sessions: usize,
    active_window_ms: u64,
    hide_archived: bool,
}

#[derive(Debug, Clone)]
struct ZcodeSessionRow {
    id: String,
    title: String,
    directory: String,
    task_type: Option<String>,
    time_created: u64,
    time_updated: u64,
    time_archived: Option<u64>,
}

#[derive(Debug, Clone)]
struct HandoffTranscriptMessage {
    id: String,
    role: String,
    time_ms: u64,
    parts: Vec<HandoffTranscriptPart>,
}

#[derive(Debug, Clone)]
struct HandoffTranscriptPart {
    label: String,
    text: String,
}

static COPILOT_SESSION_CACHE: OnceLock<
    Mutex<HashMap<String, CachedJsonlSummary<CopilotSessionSummary>>>,
> = OnceLock::new();
static COPILOT_TRANSCRIPT_CACHE: OnceLock<
    Mutex<HashMap<String, CachedJsonlSummary<CopilotTranscriptOverlay>>>,
> = OnceLock::new();
static CLAUDE_SESSION_CACHE: OnceLock<
    Mutex<HashMap<String, CachedJsonlSummary<ClaudeSessionSummary>>>,
> = OnceLock::new();
static CODEX_TURN_SUMMARY_CACHE: OnceLock<Mutex<HashMap<String, CodexTurnSummary>>> =
    OnceLock::new();
static CODEX_FILE_SESSION_CACHE: OnceLock<
    Mutex<HashMap<String, CachedJsonlSummary<CodexFileSessionSummary>>>,
> = OnceLock::new();
static CODEX_APP_SERVER: OnceLock<Mutex<Option<CodexAppServerProcess>>> = OnceLock::new();
/// 建议专用常驻 server（priority 档 + 关 MCP），与扫描/handoff 的 server 分开。
static CODEX_SUGGESTION_SERVER: OnceLock<Mutex<Option<CodexAppServerProcess>>> = OnceLock::new();
static OPENCODE_SESSION_SUMMARY_CACHE: OnceLock<Mutex<HashMap<String, CachedOpenCodeSummary>>> =
    OnceLock::new();
static OPENCODE_SCAN_CACHE: OnceLock<Mutex<Option<CachedOpenCodeScan>>> = OnceLock::new();
static OPENCODE_WEB_SERVER: OnceLock<Mutex<Option<OpenCodeWebServerProcess>>> = OnceLock::new();
static ZCODE_SESSION_SUMMARY_CACHE: OnceLock<Mutex<HashMap<String, CachedZcodeSummary>>> =
    OnceLock::new();
static ZCODE_SCAN_CACHE: OnceLock<Mutex<Option<CachedZcodeScan>>> = OnceLock::new();

#[cfg(feature = "gui")]
fn start_session_file_watcher(app_handle: tauri::AppHandle) {
    std::thread::spawn(move || {
        let watch_roots = session_watch_roots();
        if watch_roots.is_empty() {
            return;
        }

        let (event_sender, event_receiver) = mpsc::channel();
        let mut watcher = match RecommendedWatcher::new(
            move |result| {
                let _ = event_sender.send(result);
            },
            Config::default(),
        ) {
            Ok(watcher) => watcher,
            Err(_) => return,
        };

        for root in watch_roots {
            let _ = watcher.watch(&root, RecursiveMode::Recursive);
        }

        let mut pending_emit = false;
        let mut last_emit_ms = 0;
        loop {
            match event_receiver.recv_timeout(Duration::from_millis(250)) {
                Ok(Ok(event)) if is_session_file_event(&event) => {
                    let now_ms = current_time_ms();
                    if now_ms.saturating_sub(last_emit_ms) >= 250 {
                        emit_sessions_changed(&app_handle, now_ms);
                        last_emit_ms = now_ms;
                        pending_emit = false;
                    } else {
                        pending_emit = true;
                    }
                }
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if pending_emit {
                        let now_ms = current_time_ms();
                        emit_sessions_changed(&app_handle, now_ms);
                        last_emit_ms = now_ms;
                        pending_emit = false;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

fn session_watch_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(appdata_path) = app_data_root() {
        for product_folder in ["Code", "Code - Insiders"] {
            push_existing_path(
                &mut roots,
                appdata_path
                    .join(product_folder)
                    .join("User")
                    .join("workspaceStorage"),
            );
            let copilot_cli_store = appdata_path
                .join(product_folder)
                .join("User")
                .join("globalStorage")
                .join("github.copilot-chat")
                .join("session-store.db");
            push_existing_path(&mut roots, copilot_cli_store.clone());
            push_existing_path(&mut roots, copilot_cli_store.with_extension("db-wal"));
        }
    }
    if let Some(user_profile_path) = user_home() {
        let user_profile_path = PathBuf::from(user_profile_path);
        let codex_home = user_profile_path.join(".codex");
        let opencode_data = user_profile_path
            .join(".local")
            .join("share")
            .join("opencode");
        push_existing_path(
            &mut roots,
            user_profile_path.join(".claude").join("projects"),
        );
        // WorkBuddy：挂 projects（正文 JSONL）与 workbuddy.db/-wal（改名/删除只写库）；
        // 不挂 ~/.workbuddy 根——根下有秒级心跳文件（sessions/<pid>.json 等），会把
        // 250ms 防抖刷爆。
        push_existing_path(&mut roots, user_profile_path.join(".workbuddy").join("projects"));
        let workbuddy_db = user_profile_path.join(".workbuddy").join("workbuddy.db");
        push_existing_path(&mut roots, workbuddy_db.clone());
        push_existing_path(&mut roots, workbuddy_db.with_extension("db-wal"));
        // Antigravity：挂 conversations（正文库）与清单库/-wal；不挂 ~/.gemini/antigravity
        // 根——根下有 daemon/hub_*.json、presence/ 秒级状态文件，会把防抖刷爆。
        let antigravity_home = user_profile_path.join(".gemini").join("antigravity");
        push_existing_path(&mut roots, antigravity_home.join("conversations"));
        let antigravity_summaries = antigravity_home.join("conversation_summaries.db");
        push_existing_path(&mut roots, antigravity_summaries.clone());
        push_existing_path(&mut roots, antigravity_summaries.with_extension("db-wal"));
        for codex_path in [
            codex_home.join("sessions"),
            codex_home.join("archived_sessions"),
            codex_home.join("session_index.jsonl"),
            codex_home.join("state_5.sqlite"),
            codex_home.join("state_5.sqlite-wal"),
            // ChatGPT 云端对话的清单在同一个数据目录的 sqlite 子目录里，桌面端同步时写库和预写日志。
            codex_home.join("sqlite").join("codex.db"),
            codex_home.join("sqlite").join("codex.db-wal"),
        ] {
            push_existing_path(&mut roots, codex_path);
        }
        push_existing_path(&mut roots, opencode_data.join("opencode.db"));
        let zcode_db = user_profile_path
            .join(".zcode")
            .join("cli")
            .join("db")
            .join("db.sqlite");
        push_existing_path(&mut roots, zcode_db.clone());
        push_existing_path(&mut roots, zcode_db.with_extension("sqlite-wal"));
    }
    roots
}

fn push_existing_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if path.exists() && !paths.iter().any(|existing| existing == &path) {
        paths.push(path);
    }
}

fn is_session_file_event(event: &Event) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }

    event.paths.iter().any(|path| {
        has_extension(path, "jsonl")
            || has_extension(path, "sqlite")
            || has_extension(path, "db")
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.eq_ignore_ascii_case("sqlite-wal"))
                .unwrap_or(false)
            || path
                .extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension.eq_ignore_ascii_case("db-wal"))
                .unwrap_or(false)
            || path
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .map(|file_name| file_name.eq_ignore_ascii_case("sessions-index.json"))
                .unwrap_or(false)
    })
}

#[cfg(feature = "gui")]
fn emit_sessions_changed(app_handle: &tauri::AppHandle, emitted_ms: u64) {
    clear_opencode_scan_cache();
    clear_zcode_scan_cache();
    let _ = app_handle.emit(SESSIONS_CHANGED_EVENT, emitted_ms);
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_bridge_status() -> BridgeStatus {
    let local_version = get_local_bridge_version();
    let code_path = find_code_cli_path();
    let inventory = get_bridge_extension_inventory(code_path.as_deref());
    let installed_version = inventory.stable_version.clone();

    let installed = installed_version.is_some();
    let needs_cleanup = !inventory.legacy_ids.is_empty();
    let needs_version_update = installed_version
        .as_deref()
        .map(|version| bridge_version_needs_update(&local_version, version))
        .unwrap_or(false);
    let needs_update = needs_cleanup || needs_version_update;

    let message = if needs_cleanup && installed {
        format!(
            "Bridge cleanup needed: {} legacy extension(s) remain",
            inventory.legacy_ids.len()
        )
    } else if needs_cleanup {
        format!(
            "Bridge stable extension not installed; {} legacy extension(s) need cleanup",
            inventory.legacy_ids.len()
        )
    } else if !installed {
        "Bridge extension not installed".to_string()
    } else if needs_version_update {
        "Update available".to_string()
    } else {
        "Bridge installed and up to date".to_string()
    };

    BridgeStatus {
        installed,
        needs_update,
        local_version,
        installed_version,
        code_path,
        message,
    }
}

#[cfg(feature = "gui")]
#[tauri::command]
fn install_bridge() -> Result<String, String> {
    let vscode_bridge_dir =
        find_bridge_source_dir().ok_or_else(|| "Bridge source directory not found".to_string())?;
    let local_version = get_local_bridge_version();
    let vsix_path = find_bridge_vsix(&vscode_bridge_dir, &local_version)
        .map(Ok)
        .unwrap_or_else(|| package_bridge_vsix(&vscode_bridge_dir, &local_version))?;

    let code_path = find_code_cli_path().ok_or("VS Code CLI not found")?;
    let cleanup_warnings = uninstall_legacy_bridge_extensions(&code_path);
    let mut install_cmd = Command::new(&code_path);
    install_cmd
        .args(["--install-extension"])
        .arg(&vsix_path)
        .arg("--force");

    let install_output = spawn_hidden_with_output(install_cmd)
        .map_err(|e| format!("Failed to install bridge extension: {}", e))?;

    if !install_output.status.success() {
        return Err(format!(
            "Bridge installation failed: {}",
            String::from_utf8_lossy(&install_output.stderr)
        ));
    }

    let inventory = get_bridge_extension_inventory(Some(code_path.as_str()));
    if inventory.stable_version.is_none() {
        return Err(
            "Bridge installation verification failed: stable extension was not found after install"
                .to_string(),
        );
    }

    if !inventory.legacy_ids.is_empty() {
        return Err(format!(
            "Bridge installation cleanup incomplete: {} legacy extension(s) still installed",
            inventory.legacy_ids.len()
        ));
    }

    if cleanup_warnings.is_empty() {
        Ok("Bridge extension installed successfully".to_string())
    } else {
        Ok(format!(
            "Bridge extension installed successfully; cleanup warnings: {}",
            cleanup_warnings.join("; ")
        ))
    }
}

#[cfg(feature = "gui")]
#[tauri::command]
fn set_window_always_on_top(
    window: tauri::WebviewWindow,
    always_on_top: bool,
) -> Result<(), String> {
    window
        .set_always_on_top(always_on_top)
        .map_err(|error| error.to_string())?;

    #[cfg(target_os = "windows")]
    apply_native_always_on_top(&window, always_on_top);

    Ok(())
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn scan_sessions(
    app: tauri::AppHandle,
    options: Option<ScanOptions>,
) -> Result<Vec<AgentSession>, String> {
    let sessions = tauri::async_runtime::spawn_blocking(move || scan_sessions_blocking(options))
        .await
        .map_err(|error| format!("session scan worker failed: {error}"))?;
    maybe_run_suggestion_pipeline(&app, &sessions);
    Ok(sessions)
}

pub fn scan_sessions_blocking(options: Option<ScanOptions>) -> Vec<AgentSession> {
    let scan_started = Instant::now();
    let scan_time_ms = current_time_ms();
    let options = resolve_scan_options(options);
    PERFORMANCE_CODEX_TURN_REQUESTS.store(0, Ordering::Relaxed);
    PERFORMANCE_CODEX_TURNS_RETURNED.store(0, Ordering::Relaxed);
    reset_usage_scan_budget();
    let mut sessions = Vec::new();

    if options.include_copilot {
        sessions.extend(scan_copilot_sessions(scan_time_ms, &options));
    }
    if options.include_copilot_cli {
        sessions.extend(scan_copilot_cli_sessions(scan_time_ms, &options));
    }
    if options.include_claude {
        sessions.extend(scan_claude_sessions(scan_time_ms, &options));
    }
    if options.include_codex {
        sessions.extend(scan_codex_sessions(scan_time_ms, &options));
    }
    if options.include_open_code {
        sessions.extend(scan_opencode_sessions(scan_time_ms, &options));
    }
    if options.include_zcode {
        sessions.extend(scan_zcode_sessions(scan_time_ms, &options));
    }
    if options.include_antigravity {
        sessions.extend(scan_antigravity_sessions(scan_time_ms, &options));
    }
    if options.include_workbuddy {
        sessions.extend(scan_workbuddy_sessions(scan_time_ms, &options));
    }
    if options.include_chatgpt {
        sessions.extend(scan_chatgpt_sessions(scan_time_ms, &options));
    }

    apply_workspace_path_blacklist(&mut sessions, &options.workspace_path_blacklist);
    sessions.sort_by(|left_session, right_session| {
        status_rank(&left_session.status)
            .cmp(&status_rank(&right_session.status))
            .then_with(|| right_session.updated_ms.cmp(&left_session.updated_ms))
    });
    apply_session_limit_per_provider(&mut sessions, options.max_sessions);
    update_performance_scan_snapshot(&sessions, scan_started.elapsed());
    sessions
}

/// ChatGPT 云端对话的清单来自桌面端的会话目录；本机没装桌面端时返回空。
fn scan_chatgpt_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    chatgpt_catalog::chatgpt_catalog_db_path()
        .map(|db_path| chatgpt_catalog::scan_chatgpt_catalog(&db_path, scan_time_ms, options))
        .unwrap_or_default()
}

/// ChatGPT 云端对话的全历史定向查找：按对话编号直查会话目录，不看活跃窗口。
fn lookup_chatgpt_session_by_thread(scan_time_ms: u64, thread_id: &str) -> Option<AgentSession> {
    chatgpt_catalog::chatgpt_catalog_db_path().and_then(|db_path| {
        chatgpt_catalog::lookup_chatgpt_session_by_thread(&db_path, scan_time_ms, thread_id)
    })
}

/// CLI 的兜底定向查找：默认扫描参数找不到的会话 ID（归档、30 天窗口外）走这里。
/// OpenCode/ZCode 按 ID 直查 SQLite 行并补全量摘要；Codex 按 ID 定位文件后全量读
/// （含 .jsonl.zst 解压）；其余 provider 全历史宽扫。GUI 不经过这个入口。
pub fn lookup_session_full_history(id: &str) -> Option<AgentSession> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let scan_time_ms = current_time_ms();
    // copilot-cli 必须在 copilot 之前判：前缀字符串包含它。
    if trimmed.starts_with("copilot-cli:") {
        return lookup_session_via_wide_scan(scan_time_ms, trimmed, "copilot-cli");
    }
    for provider in [
        "chatgpt", "zcode", "opencode", "workbuddy", "antigravity", "codex", "copilot", "claude",
    ] {
        let Some(key) = trimmed.strip_prefix(&format!("{provider}:")) else {
            continue;
        };
        return match provider {
            "zcode" => lookup_zcode_session_by_key(scan_time_ms, key),
            "opencode" => lookup_opencode_session_by_key(scan_time_ms, key),
            "workbuddy" => lookup_workbuddy_session_by_key(scan_time_ms, key),
            "antigravity" => lookup_antigravity_session_by_key(scan_time_ms, key),
            "chatgpt" => lookup_chatgpt_session_by_thread(scan_time_ms, key),
            "codex" => lookup_codex_session_by_key(scan_time_ms, key),
            other => lookup_session_via_wide_scan(scan_time_ms, trimmed, other),
        };
    }
    lookup_session_via_wide_scan(scan_time_ms, trimmed, "")
}

fn full_history_scan_options() -> ScanOptions {
    ScanOptions {
        include_playground: None,
        max_sessions: Some(FULL_HISTORY_SESSIONS_LIMIT),
        active_window_days: Some(0),
        hide_archived: Some(false),
        include_copilot: None,
        include_copilot_cli: None,
        include_claude: None,
        include_codex: None,
        include_open_code: None,
        include_zcode: None,
        include_workbuddy: None,
        include_antigravity: None,
        include_chatgpt: None,
        workspace_path_blacklist: None,
    }
}

fn full_history_resolved_options() -> ResolvedScanOptions {
    resolve_scan_options(Some(full_history_scan_options()))
}

fn lookup_session_via_wide_scan(
    scan_time_ms: u64,
    id: &str,
    provider: &str,
) -> Option<AgentSession> {
    let mut options = full_history_scan_options();
    if !provider.is_empty() {
        options.include_copilot = Some(provider == "copilot");
        options.include_copilot_cli = Some(provider == "copilot-cli");
        options.include_claude = Some(provider == "claude");
        options.include_codex = Some(provider == "codex");
        options.include_open_code = Some(provider == "opencode");
        options.include_zcode = Some(provider == "zcode");
        options.include_workbuddy = Some(provider == "workbuddy");
        options.include_antigravity = Some(provider == "antigravity");
        options.include_chatgpt = Some(provider == "chatgpt");
    }
    let _ = scan_time_ms;
    scan_sessions_blocking(Some(options))
        .into_iter()
        .find(|session| session.id == id)
}

fn open_readonly_sqlite(db_path: &Path, busy_timeout_ms: u64) -> Option<Connection> {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        eprintln!("sqlite readonly open failed for {}: {error}", db_path.display());
    })
    .ok()?;
    let _ = connection.busy_timeout(Duration::from_millis(busy_timeout_ms));
    let _ = connection.pragma_update(None, "query_only", "ON");
    let _ = connection.pragma_update(None, "temp_store", "MEMORY");
    Some(connection)
}

// ---- opencode schema 容忍层 ----
// opencode 的 session 表在 1.2.x → 1.19.x 间陆续加了 path / cost / tokens_* 列；
// 老库（或装了新版但还没启动过、迁移未发生的库）没有它们。按实际列集构造
// SELECT，缺的列用 NULL / 0 占位，扫描不因 schema 演进整体失败。

fn sqlite_table_has_column(connection: &Connection, table: &str, column: &str) -> bool {
    connection
        .query_row(
            "select count(*) from pragma_table_info(?1) where name = ?2",
            rusqlite::params![table, column],
            |row| row.get::<_, i64>(0),
        )
        .map(|count| count > 0)
        .unwrap_or(false)
}

/// 扫描 / 定向查找共用的 12 列 SELECT 头，位置索引与 opencode_session_row_from_sql 一一对应。
fn opencode_session_scan_select(connection: &Connection) -> String {
    let path = if sqlite_table_has_column(connection, "session", "path") {
        "path".to_string()
    } else {
        "null as path".to_string()
    };
    let numeric = |column: &str| {
        if sqlite_table_has_column(connection, "session", column) {
            format!("coalesce({column}, 0)")
        } else {
            "0".to_string()
        }
    };
    format!(
        "select id, title, directory, {path}, time_created, time_updated, time_archived, \
         {}, {}, {}, {}, {}",
        numeric("cost"),
        numeric("tokens_input"),
        numeric("tokens_output"),
        numeric("tokens_cache_read"),
        numeric("tokens_cache_write"),
    )
}

fn lookup_opencode_session_by_key(scan_time_ms: u64, key: &str) -> Option<AgentSession> {
    let db_path = opencode_db_path().filter(|path| path.exists())?;
    let connection = open_readonly_sqlite(&db_path, OPENCODE_SQLITE_BUSY_TIMEOUT_MS)?;
    let mut statement = connection
        .prepare(&format!(
            "{} \
             from session \
             where id = ?1",
            opencode_session_scan_select(&connection)
        ))
        .ok()?;
    let row = statement
        .query_row(rusqlite::params![key], opencode_session_row_from_sql)
        .ok()?;
    let options = full_history_resolved_options();
    let mut unlimited_budget = usize::MAX;
    let summary = cached_or_read_opencode_session_summary(
        &connection,
        &row,
        &mut unlimited_budget,
        None,
    );
    read_opencode_session_row(&row, summary, scan_time_ms, &options)
}

fn lookup_zcode_session_by_key(scan_time_ms: u64, key: &str) -> Option<AgentSession> {
    let db_path = zcode_db_path().filter(|path| path.exists())?;
    let connection = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)?;
    let mut statement = connection
        .prepare(
            "select id, title, directory, task_type, time_created, time_updated, time_archived \
             from session \
             where id = ?1",
        )
        .ok()?;
    let row = statement
        .query_row(rusqlite::params![key], zcode_session_row_from_sql)
        .ok()?;
    if row.task_type.as_deref() == Some("subagent_child") {
        return None;
    }
    let options = full_history_resolved_options();
    let usage_by_session = zcode_usage_by_session(&connection, &[row.id.clone()]);
    let usage = usage_by_session.get(&row.id).cloned();
    let mut unlimited_budget = usize::MAX;
    let summary =
        cached_or_read_zcode_session_summary(&connection, &row, &mut unlimited_budget, None);
    read_zcode_session_row(&row, summary, scan_time_ms, &options, usage)
}

fn lookup_codex_session_by_key(scan_time_ms: u64, key: &str) -> Option<AgentSession> {
    let user_profile_path = user_home()?;
    let codex_home = PathBuf::from(user_profile_path).join(".codex");
    let options = full_history_resolved_options();
    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();
    for root in [codex_home.join("sessions"), codex_home.join("archived_sessions")] {
        collect_codex_jsonl_candidates(&root, scan_time_ms, &options, &mut candidates);
    }
    candidates
        .into_iter()
        .filter(|(path, _)| {
            codex_rollout_session_id_candidates(path)
                .iter()
                .any(|candidate| candidate == key)
        })
        .max_by_key(|(_, modified_ms)| *modified_ms)
        .and_then(|(path, _)| {
            read_codex_jsonl_session_at_depth(&path, scan_time_ms, &options, CodexZstDepth::Full)
        })
}

/// 把 Codex 归档的 .jsonl.zst 解压成可读 JSONL，写到
/// <系统临时目录>\AgentWatcher\handoff-sources\codex\<原名去掉 .zst>。
/// 给 CLI 的 session show --content / handoff export 用，返回解压副本路径；
/// GUI 的接续面板不走这里，引用的仍是原始归档路径。
pub fn export_codex_zst_transcript(source_path: &str) -> Result<String, String> {
    let source = Path::new(source_path);
    if !has_extension(source, "zst") {
        return Err("not a zst file".to_string());
    }
    let base_name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .map(|name| name.trim_end_matches(".zst").to_string())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| "missing file name".to_string())?;
    let target_dir = env::temp_dir()
        .join("AgentWatcher")
        .join("handoff-sources")
        .join("codex");
    fs::create_dir_all(&target_dir).map_err(|error| error.to_string())?;
    let target_path = target_dir.join(base_name);

    let input = File::open(source).map_err(|error| error.to_string())?;
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new(input).map_err(|error| error.to_string())?;
    let output = File::create(&target_path).map_err(|error| error.to_string())?;
    let mut writer = std::io::BufWriter::new(output);
    std::io::copy(&mut decoder, &mut writer).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())?;
    cleanup_agentwatcher_temp_artifacts(current_time_ms());
    Ok(path_to_string(&target_path))
}

fn opencode_session_row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<OpenCodeSessionRow> {    let time_archived: Option<i64> = row.get(6)?;
    Ok(OpenCodeSessionRow {
        id: row.get(0)?,
        title: row.get(1)?,
        directory: row.get(2)?,
        path: row.get(3)?,
        time_created: sqlite_millis_to_u64(row.get::<_, i64>(4)?),
        time_updated: sqlite_millis_to_u64(row.get::<_, i64>(5)?),
        time_archived: time_archived.map(sqlite_millis_to_u64),
        cost: row.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
        tokens_input: row.get::<_, Option<i64>>(8)?.unwrap_or(0).max(0) as u64,
        tokens_output: row.get::<_, Option<i64>>(9)?.unwrap_or(0).max(0) as u64,
        tokens_cache_read: row.get::<_, Option<i64>>(10)?.unwrap_or(0).max(0) as u64,
        tokens_cache_write: row.get::<_, Option<i64>>(11)?.unwrap_or(0).max(0) as u64,
    })
}

fn zcode_session_row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<ZcodeSessionRow> {
    let time_archived: Option<i64> = row.get(6)?;
    Ok(ZcodeSessionRow {
        id: row.get(0)?,
        title: row.get(1)?,
        directory: row.get(2)?,
        task_type: row.get(3)?,
        time_created: sqlite_millis_to_u64(row.get::<_, i64>(4)?),
        time_updated: sqlite_millis_to_u64(row.get::<_, i64>(5)?),
        time_archived: time_archived.map(sqlite_millis_to_u64),
    })
}

fn apply_workspace_path_blacklist(sessions: &mut Vec<AgentSession>, blacklist: &[String]) {
    let normalized_blacklist: Vec<String> = blacklist
        .iter()
        .filter_map(|path| normalized_workspace_path_key(path))
        .collect();
    if normalized_blacklist.is_empty() {
        return;
    }

    sessions.retain(|session| {
        let Some(workspace_key) = session
            .workspace_path
            .as_deref()
            .and_then(normalized_workspace_path_key)
        else {
            return true;
        };
        !normalized_blacklist.iter().any(|blocked_key| {
            workspace_key == *blocked_key
                || workspace_key
                    .strip_prefix(blocked_key)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
    });
}

fn apply_session_limit_per_provider(sessions: &mut Vec<AgentSession>, limit: usize) {
    let mut provider_counts: HashMap<String, usize> = HashMap::new();
    sessions.retain(|session| {
        let count = provider_counts.entry(session.provider.clone()).or_default();
        if *count >= limit {
            return false;
        }
        *count += 1;
        true
    });
}

// ---------- per-session usage aggregation ----------

// 每轮扫描最多全量聚合多少个未缓存的 JSONL 会话文件；超出的本轮 usage 置 None，
// 由后续扫描渐进补齐，避免首次扫描出现秒级停顿。
/// 用量渐进填充的时间预算：冷启动首轮宽裕（用户在等首屏，一次填满全部
/// 会话；15s 足够数百个 JSONL 文件），后续每轮扫描只允许 800ms，防止
/// 15 秒轮询周期出现秒级卡顿。取代旧的「每轮 10 个文件」计数预算——
/// 232 会话规模下旧预算要 ~3.5 分钟才填满。
const USAGE_AGGREGATION_FIRST_SCAN_BUDGET_MS: u64 = 15_000;
const USAGE_AGGREGATION_TIME_BUDGET_MS: u64 = 800;
const JSONL_USAGE_CACHE_CAPACITY: usize = 1024;
const CODEX_ROLLOUT_INDEX_TTL_MS: u64 = 5_000;

#[derive(Debug, Clone)]
struct CachedJsonlUsage {
    size: u64,
    modified_ms: u64,
    usage: SessionUsage,
    top_tools: Vec<(String, u32)>,
}

static JSONL_USAGE_CACHE: OnceLock<Mutex<HashMap<String, CachedJsonlUsage>>> = OnceLock::new();
static JSONL_USAGE_DETAIL_BY_SESSION: OnceLock<Mutex<HashMap<String, CachedJsonlUsage>>> =
    OnceLock::new();
static JSONL_USAGE_BUDGET_USED: AtomicUsize = AtomicUsize::new(0);
static JSONL_USAGE_PROCESS_START: OnceLock<Instant> = OnceLock::new();
static JSONL_USAGE_SCAN_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
static JSONL_USAGE_FIRST_SCAN_PENDING: AtomicBool = AtomicBool::new(true);
type CodexRolloutIndexCache = Mutex<Option<(u64, HashMap<String, Vec<PathBuf>>)>>;
static CODEX_ROLLOUT_INDEX_CACHE: OnceLock<CodexRolloutIndexCache> = OnceLock::new();

fn jsonl_usage_cache() -> &'static Mutex<HashMap<String, CachedJsonlUsage>> {
    JSONL_USAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn jsonl_usage_detail_by_session() -> &'static Mutex<HashMap<String, CachedJsonlUsage>> {
    JSONL_USAGE_DETAIL_BY_SESSION.get_or_init(|| Mutex::new(HashMap::new()))
}

fn usage_process_now_ms() -> u64 {
    JSONL_USAGE_PROCESS_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis() as u64
}

fn reset_usage_scan_budget() {
    let budget_ms = if JSONL_USAGE_FIRST_SCAN_PENDING.swap(false, Ordering::Relaxed) {
        USAGE_AGGREGATION_FIRST_SCAN_BUDGET_MS
    } else {
        USAGE_AGGREGATION_TIME_BUDGET_MS
    };
    JSONL_USAGE_BUDGET_USED.store(0, Ordering::Relaxed);
    JSONL_USAGE_SCAN_DEADLINE_MS.store(
        usage_process_now_ms().saturating_add(budget_ms),
        Ordering::Relaxed,
    );
}

fn usage_scan_budget_try_consume() -> bool {
    usage_process_now_ms() < JSONL_USAGE_SCAN_DEADLINE_MS.load(Ordering::Relaxed)
}

fn cached_jsonl_usage_for_path<F>(path: &Path, compute: F) -> Option<CachedJsonlUsage>
where
    F: FnOnce(&str) -> Option<(SessionUsage, Vec<(String, u32)>)>,
{
    let metadata = fs::metadata(path).ok()?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)?;
    let cache_key = path_to_string(path);
    {
        let cache = jsonl_usage_cache().lock().ok()?;
        if let Some(hit) = cache.get(&cache_key) {
            if hit.size == metadata.len() && hit.modified_ms == modified_ms {
                return Some(hit.clone());
            }
        }
    }
    if !usage_scan_budget_try_consume() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let (usage, top_tools) = compute(&text)?;
    let entry = CachedJsonlUsage {
        size: metadata.len(),
        modified_ms,
        usage,
        top_tools,
    };
    let mut cache = jsonl_usage_cache().lock().ok()?;
    if cache.len() >= JSONL_USAGE_CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(cache_key, entry.clone());
    Some(entry)
}

/// 预算外版本：命中缓存直接复用，未命中也现读并回填缓存。
/// 供用户显式动作（如子代理发现）使用，避免 10 文件/轮的扫描预算
/// 截断多子代理会话的用量归集。
fn cached_jsonl_usage_for_path_unbudgeted<F>(path: &Path, compute: F) -> Option<CachedJsonlUsage>
where
    F: FnOnce(&str) -> Option<(SessionUsage, Vec<(String, u32)>)>,
{
    let metadata = fs::metadata(path).ok()?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)?;
    let cache_key = path_to_string(path);
    {
        let cache = jsonl_usage_cache().lock().ok()?;
        if let Some(hit) = cache.get(&cache_key) {
            if hit.size == metadata.len() && hit.modified_ms == modified_ms {
                return Some(hit.clone());
            }
        }
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let (usage, top_tools) = compute(&text)?;
    let entry = CachedJsonlUsage {
        size: metadata.len(),
        modified_ms,
        usage,
        top_tools,
    };
    let mut cache = jsonl_usage_cache().lock().ok()?;
    if cache.len() >= JSONL_USAGE_CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(cache_key, entry.clone());
    Some(entry)
}

fn store_jsonl_usage_detail(session_key: &str, entry: &CachedJsonlUsage) {
    if let Ok(mut cache) = jsonl_usage_detail_by_session().lock() {
        if cache.len() >= JSONL_USAGE_CACHE_CAPACITY {
            cache.clear();
        }
        cache.insert(session_key.to_string(), entry.clone());
    }
}

fn jsonl_usage_detail_for_session(session_key: &str) -> Option<CachedJsonlUsage> {
    jsonl_usage_detail_by_session()
        .lock()
        .ok()
        .and_then(|cache| cache.get(session_key).cloned())
}

/// 单会话生命周期时序的懒加载缓存：只在用户点开分析视图时按文件现读，
/// 不进扫描热路径（CachedJsonlUsage 每轮扫描逐会话 clone，塞进逐调用点
/// 会放大内存与拷贝）。失效条件与用量缓存一致：路径 + 大小 + 修改时间。
#[derive(Debug, Clone)]
struct CachedJsonlTimeline {
    size: u64,
    modified_ms: u64,
    calls: Vec<LifecycleCallPoint>,
    turn_timestamps: Vec<u64>,
    tool_timestamps: Vec<u64>,
    context_window_tokens: Option<u64>,
    orchestration: Vec<OrchestrationEvent>,
}

static JSONL_TIMELINE_CACHE: OnceLock<Mutex<HashMap<String, CachedJsonlTimeline>>> =
    OnceLock::new();

fn jsonl_timeline_cache() -> &'static Mutex<HashMap<String, CachedJsonlTimeline>> {
    JSONL_TIMELINE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_jsonl_timeline_for_path<F>(path: &Path, compute: F) -> Option<CachedJsonlTimeline>
where
    F: FnOnce(&str) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)>,
{
    let metadata = fs::metadata(path).ok()?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)?;
    let cache_key = path_to_string(path);
    {
        let cache = jsonl_timeline_cache().lock().ok()?;
        if let Some(hit) = cache.get(&cache_key) {
            if hit.size == metadata.len() && hit.modified_ms == modified_ms {
                return Some(hit.clone());
            }
        }
    }
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let (calls, turn_timestamps, tool_timestamps, context_window_tokens, orchestration) =
        compute(&text)?;
    let mut sorted_calls = calls;
    sorted_calls.sort_by_key(|point| point.t_ms);
    let mut turns = turn_timestamps;
    turns.sort_unstable();
    let mut tools = tool_timestamps;
    tools.sort_unstable();
    let mut events = orchestration;
    events.sort_by_key(|event| event.t_ms);
    let entry = CachedJsonlTimeline {
        size: metadata.len(),
        modified_ms,
        calls: sorted_calls,
        turn_timestamps: turns,
        tool_timestamps: tools,
        context_window_tokens,
        orchestration: events,
    };
    let mut cache = jsonl_timeline_cache().lock().ok()?;
    if cache.len() >= JSONL_USAGE_CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(cache_key, entry.clone());
    Some(entry)
}

fn sorted_top_tools(tool_counts: &HashMap<String, u32>) -> Vec<(String, u32)> {
    let mut items: Vec<(String, u32)> = tool_counts
        .iter()
        .map(|(name, count)| (name.clone(), *count))
        .collect();
    items.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    items.truncate(5);
    items
}

fn push_usage_model(models: &mut Vec<String>, model: &str) {
    let model = model.trim();
    if model.is_empty() {
        return;
    }
    if !models.iter().any(|existing| existing == model) {
        models.push(model.to_string());
    }
}

fn jsonl_duration_ms(first_ms: Option<u64>, last_ms: Option<u64>) -> Option<u64> {
    match (first_ms, last_ms) {
        (Some(first), Some(last)) if last >= first => Some(last - first),
        _ => None,
    }
}

/// 活跃时长的空闲阈值：相邻内容事件间隔超过它算一段空闲，不计入活跃。
/// 取 5 分钟，落在状态机的文件窗口（3 分钟）与内容窗口（10 分钟）之间。
const USAGE_ACTIVE_GAP_THRESHOLD_MS: u64 = 5 * 60 * 1000;

/// 活跃时长 = Σ 活动段跨度：把内容时间戳按空闲阈值切成连续段，
/// 每段取首尾差求和。总跨度减去超过阈值的空闲间隔即得此值。
fn active_duration_ms_from_timestamps(timestamps: &[u64]) -> Option<u64> {
    if timestamps.is_empty() {
        return None;
    }
    let mut sorted = timestamps.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut active_ms = 0_u64;
    let mut burst_start = sorted[0];
    let mut previous = sorted[0];
    for &stamp in &sorted[1..] {
        if stamp.saturating_sub(previous) > USAGE_ACTIVE_GAP_THRESHOLD_MS {
            active_ms = active_ms.saturating_add(previous - burst_start);
            burst_start = stamp;
        }
        previous = stamp;
    }
    active_ms = active_ms.saturating_add(previous - burst_start);
    Some(active_ms)
}

fn empty_usage_result() -> Option<(SessionUsage, Vec<(String, u32)>)> {
    Some((SessionUsage::default(), Vec::new()))
}

fn jsonl_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with('{')
    })
}

fn value_as_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|number| number.is_finite() && *number >= 0.0)
                .map(|number| number as u64)
        })
}

fn map_pointer<'a>(
    request: &'a serde_json::Map<String, Value>,
    keys: &[&str],
) -> Option<&'a Value> {
    let mut current = request.get(*keys.first()?)?;
    for key in &keys[1..] {
        current = current.get(*key)?;
    }
    Some(current)
}

fn count_value_u64(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(value_as_u64).unwrap_or(0)
}

fn codex_injected_user_text(text: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "<recommended_plugins>",
        "<environment_context>",
        "<environment",
        "<in-app-browser-context",
        "<user_instructions>",
        "<turn_aborted",
        "# AGENTS.md instructions",
        "<user_instructions",
    ];
    const SUBSTRINGS: [&str; 1] = ["<!-- AUTO"];
    let trimmed = text.trim_start();
    PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix))
        || SUBSTRINGS.iter().any(|needle| trimmed.contains(needle))
}

fn parse_codex_usage(text: &str) -> Option<(SessionUsage, Vec<(String, u32)>)> {
    let mut usage = SessionUsage::default();
    let mut total_input = 0_u64;
    let mut total_output = 0_u64;
    let mut have_totals = false;
    let mut context_tokens: Option<u64> = None;
    let mut user_turns = 0_u32;
    let mut tool_calls = 0_u32;
    let mut model_calls = 0_u32;
    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut first_ms: Option<u64> = None;
    let mut last_ms: Option<u64> = None;
    let mut activity_timestamps: Vec<u64> = Vec::new();

    for line in jsonl_lines(text) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(timestamp_ms) = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(iso_timestamp_ms)
        {
            first_ms = Some(first_ms.map_or(timestamp_ms, |current| current.min(timestamp_ms)));
            last_ms = Some(last_ms.map_or(timestamp_ms, |current| current.max(timestamp_ms)));
            activity_timestamps.push(timestamp_ms);
        }
        let line_type = value.get("type").and_then(Value::as_str);
        let payload = match value.get("payload") {
            Some(payload) if !payload.is_null() => payload,
            _ => continue,
        };
        let payload_type = payload.get("type").and_then(Value::as_str);
        match (line_type, payload_type) {
            (Some("event_msg"), Some("token_count")) => {
                model_calls = model_calls.saturating_add(1);
                if let Some(info) = payload.get("info") {
                    if let Some(total) = info.get("total_token_usage") {
                        // Codex 的 input_tokens 是毛口径，cached_input_tokens 是其子集
                        // （total = input + output），只有 cache_write 在 input 之外。
                        let input = count_value_u64(total, "input_tokens")
                            .saturating_add(count_value_u64(total, "cache_write_input_tokens"));
                        let output = count_value_u64(total, "output_tokens")
                            .saturating_add(count_value_u64(total, "reasoning_output_tokens"));
                        if input.saturating_add(output) > 0 {
                            total_input = input;
                            total_output = output;
                            have_totals = true;
                            usage.cached_input_tokens =
                                Some(count_value_u64(total, "cached_input_tokens"));
                        }
                    }
                    if let Some(last) = info.get("last_token_usage") {
                        let input = count_value_u64(last, "input_tokens")
                            .saturating_add(count_value_u64(last, "cache_write_input_tokens"));
                        // 压缩摘要调用会产生全零 input 的 token_count 事件，
                        // 它不代表真实上下文，取上下文时必须跳过。
                        if input > 0 {
                            context_tokens =
                                Some(input.saturating_add(count_value_u64(last, "output_tokens")));
                        }
                    }
                    let window = value_as_u64(info.get("model_context_window").unwrap_or(&Value::Null))
                        .unwrap_or(0);
                    if window > 0 {
                        usage.context_window_tokens = Some(window);
                    }
                }
            }
            (Some("response_item"), Some("function_call")) | (Some("response_item"), Some("custom_tool_call")) => {
                tool_calls = tool_calls.saturating_add(1);
                if let Some(name) = payload.get("name").and_then(Value::as_str) {
                    if !name.is_empty() {
                        *tool_counts.entry(name.to_string()).or_insert(0) += 1;
                    }
                }
            }
            (Some("response_item"), Some("message")) => {
                if payload.get("role").and_then(Value::as_str) == Some("user") {
                    if let Some(content) = payload.get("content").and_then(Value::as_array) {
                        let text = content
                            .iter()
                            .filter(|item| item.get("type").and_then(Value::as_str) == Some("input_text"))
                            .filter_map(|item| item.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !text.trim().is_empty() && !codex_injected_user_text(&text) {
                            user_turns = user_turns.saturating_add(1);
                        }
                    }
                }
            }
            (Some("turn_context"), _) => {
                if let Some(model) = payload.get("model").and_then(Value::as_str) {
                    push_usage_model(&mut usage.models, model);
                }
            }
            _ => {}
        }
    }

    if !have_totals && model_calls == 0 && tool_calls == 0 && user_turns == 0 {
        return empty_usage_result();
    }
    usage.total_input_tokens = have_totals.then_some(total_input);
    usage.total_output_tokens = have_totals.then_some(total_output);
    usage.context_tokens = context_tokens;
    usage.user_turns = Some(user_turns);
    usage.tool_calls = Some(tool_calls);
    usage.model_calls = Some(model_calls);
    usage.duration_ms = jsonl_duration_ms(first_ms, last_ms);
    usage.active_duration_ms = active_duration_ms_from_timestamps(&activity_timestamps);
    Some((usage, sorted_top_tools(&tool_counts)))
}

/// Claude 的逐调用时间轴：与 parse_claude_usage 同一套事件选择与去重规则
/// （message.id 去重、isSidechain/isMeta/压缩摘要过滤），产出每个 API 调用
/// 一个点，毛输入 = input+cache_creation+cache_read，当前上下文同口径。
fn parse_claude_timeline(
    text: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    let mut turn_timestamps: Vec<u64> = Vec::new();
    let mut tool_timestamps: Vec<u64> = Vec::new();
    let mut seen_message_ids: HashSet<String> = HashSet::new();

    for line in jsonl_lines(text) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(iso_timestamp_ms);
        match value.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if value.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(message) = value.get("message").filter(|message| !message.is_null())
                else {
                    continue;
                };
                let message_id = message.get("id").and_then(Value::as_str);
                let is_new_call = match message_id {
                    Some(id) => seen_message_ids.insert(id.to_string()),
                    None => true,
                };
                if is_new_call {
                    if let Some(usage_json) = message.get("usage").filter(|u| !u.is_null()) {
                        let input = count_value_u64(usage_json, "input_tokens");
                        let cache_creation =
                            count_value_u64(usage_json, "cache_creation_input_tokens");
                        let cache_read = count_value_u64(usage_json, "cache_read_input_tokens");
                        let output = count_value_u64(usage_json, "output_tokens");
                        let gross_input = input
                            .saturating_add(cache_creation)
                            .saturating_add(cache_read);
                        if gross_input.saturating_add(output) > 0 {
                            if let Some(t_ms) = timestamp_ms {
                                calls.push(LifecycleCallPoint {
                                    t_ms,
                                    model: message
                                        .get("model")
                                        .and_then(Value::as_str)
                                        .map(str::to_string),
                                    input_tokens: gross_input,
                                    cached_input_tokens: Some(cache_read),
                                    output_tokens: output,
                                    context_tokens: Some(gross_input),
                                    // 逐轮审计：请求模型与档位在顶层记录上，思考 token
                                    // 在 usage.output_tokens_details.thinking_tokens。
                                    model_requested: value
                                        .get("requestedModel")
                                        .and_then(Value::as_str)
                                        .filter(|text| !text.is_empty())
                                        .map(str::to_string),
                                    effort_or_variant: value
                                        .get("perTurnEffort")
                                        .or_else(|| value.get("effort"))
                                        .and_then(Value::as_str)
                                        .filter(|text| !text.is_empty())
                                        .map(str::to_string),
                                    reasoning_tokens: usage_json
                                        .pointer("/output_tokens_details/thinking_tokens")
                                        .and_then(Value::as_u64),
                                    ..Default::default()
                                });
                            }
                        }
                    }
                }
                if let Some(content) = message.get("content").and_then(Value::as_array) {
                    for item in content {
                        if item.get("type").and_then(Value::as_str) == Some("tool_use") {
                            if let Some(t_ms) = timestamp_ms {
                                tool_timestamps.push(t_ms);
                            }
                        }
                    }
                }
            }
            Some("user") => {
                if value.get("isSidechain").and_then(Value::as_bool) == Some(true)
                    || value.get("isMeta").and_then(Value::as_bool) == Some(true)
                    || value.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                if claude_user_turn_text(&value).is_some() {
                    if let Some(t_ms) = timestamp_ms {
                        turn_timestamps.push(t_ms);
                    }
                }
            }
            _ => {}
        }
    }

    if calls.is_empty() && turn_timestamps.is_empty() && tool_timestamps.is_empty() {
        return None;
    }
    Some((
        calls,
        turn_timestamps,
        tool_timestamps,
        None,
        Vec::new(),
    ))
}

fn claude_user_turn_text(value: &Value) -> Option<String> {
    const NOISE_PREFIXES: [&str; 6] = [
        "<task-notification>",
        "This session is being continued",
        "<local-command-stdout>",
        "Caveat: ",
        "<command-name>",
        "<system-reminder>",
    ];
    // content 可能出现在顶层、message.content（真实会话常态）或 message 本身是字符串
    let content = value
        .pointer("/message/content")
        .or_else(|| value.get("content"))
        .or_else(|| value.get("message").filter(|message| message.is_string()))?;
    let text = match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let has_tool_result = items
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str) == Some("tool_result"));
            if has_tool_result {
                return None;
            }
            let parts: Vec<&str> = items
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|item| item.get("text").and_then(Value::as_str))
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }?;
    let trimmed = text.trim();
    if trimmed.is_empty() || NOISE_PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_claude_usage(text: &str) -> Option<(SessionUsage, Vec<(String, u32)>)> {
    let mut usage = SessionUsage::default();
    let mut seen_message_ids: HashSet<String> = HashSet::new();
    let mut sum_input = 0_u64;
    let mut sum_cache_creation = 0_u64;
    let mut sum_cache_read = 0_u64;
    let mut sum_output = 0_u64;
    let mut context_tokens: Option<u64> = None;
    let mut user_turns = 0_u32;
    let mut tool_calls = 0_u32;
    let mut model_calls = 0_u32;
    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut first_ms: Option<u64> = None;
    let mut last_ms: Option<u64> = None;
    let mut activity_timestamps: Vec<u64> = Vec::new();

    for line in jsonl_lines(text) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(timestamp_ms) = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(iso_timestamp_ms)
        {
            first_ms = Some(first_ms.map_or(timestamp_ms, |current| current.min(timestamp_ms)));
            last_ms = Some(last_ms.map_or(timestamp_ms, |current| current.max(timestamp_ms)));
            activity_timestamps.push(timestamp_ms);
        }
        match value.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                if value.get("isSidechain").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let Some(message) = value.get("message").filter(|message| !message.is_null())
                else {
                    continue;
                };
                if let Some(model) = message.get("model").and_then(Value::as_str) {
                    push_usage_model(&mut usage.models, model);
                }
                // 同一次 API 调用按 content block 拆成多条记录，usage 完全相同，
                // 必须按 message.id 去重，否则累计 token 会虚高约 2.75 倍。
                let message_id = message.get("id").and_then(Value::as_str);
                let is_new_call = match message_id {
                    Some(id) => seen_message_ids.insert(id.to_string()),
                    None => true,
                };
                if is_new_call {
                    if let Some(usage_json) = message.get("usage").filter(|u| !u.is_null()) {
                        let input = count_value_u64(usage_json, "input_tokens");
                        let cache_creation =
                            count_value_u64(usage_json, "cache_creation_input_tokens");
                        let cache_read = count_value_u64(usage_json, "cache_read_input_tokens");
                        let output = count_value_u64(usage_json, "output_tokens");
                        sum_input = sum_input.saturating_add(input);
                        sum_cache_creation = sum_cache_creation.saturating_add(cache_creation);
                        sum_cache_read = sum_cache_read.saturating_add(cache_read);
                        sum_output = sum_output.saturating_add(output);
                        context_tokens = Some(
                            input
                                .saturating_add(cache_creation)
                                .saturating_add(cache_read),
                        );
                        model_calls = model_calls.saturating_add(1);
                    }
                }
                if let Some(content) = message.get("content").and_then(Value::as_array) {
                    for item in content {
                        if item.get("type").and_then(Value::as_str) == Some("tool_use") {
                            tool_calls = tool_calls.saturating_add(1);
                            if let Some(name) = item.get("name").and_then(Value::as_str) {
                                if !name.is_empty() {
                                    *tool_counts.entry(name.to_string()).or_insert(0) += 1;
                                }
                            }
                        }
                    }
                }
            }
            Some("user") => {
                if value.get("isSidechain").and_then(Value::as_bool) == Some(true)
                    || value.get("isMeta").and_then(Value::as_bool) == Some(true)
                    || value.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                if claude_user_turn_text(&value).is_some() {
                    user_turns = user_turns.saturating_add(1);
                }
            }
            _ => {}
        }
    }

    usage.total_input_tokens = Some(
        sum_input
            .saturating_add(sum_cache_creation)
            .saturating_add(sum_cache_read),
    );
    usage.cached_input_tokens = Some(sum_cache_read);
    usage.total_output_tokens = Some(sum_output);
    usage.context_tokens = context_tokens;
    usage.user_turns = Some(user_turns);
    usage.tool_calls = Some(tool_calls);
    usage.model_calls = Some(model_calls);
    usage.duration_ms = jsonl_duration_ms(first_ms, last_ms);
    usage.active_duration_ms = active_duration_ms_from_timestamps(&activity_timestamps);
    if usage.is_empty() {
        return empty_usage_result();
    }
    Some((usage, sorted_top_tools(&tool_counts)))
}

/// Copilot Chat 的键值补丁日志折叠成 requests 快照：首行全量（kind 0）、
/// 全量重写（kind 2）重建整表，单点补丁（kind 1）落到对应 request 字段。
/// 聚合器与时间轴解析共用这一步。
fn copilot_chat_collapsed_requests(
    text: &str,
) -> Option<BTreeMap<u64, serde_json::Map<String, Value>>> {
    let mut requests: BTreeMap<u64, serde_json::Map<String, Value>> = BTreeMap::new();
    let mut saw_requests = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(kind) = value.get("kind").and_then(Value::as_u64) else {
            continue;
        };
        let replace_requests = |items: &[Value],
                                requests: &mut BTreeMap<u64, serde_json::Map<String, Value>>| {
            requests.clear();
            for (index, item) in items.iter().enumerate() {
                if let Some(map) = item.as_object() {
                    requests.insert(index as u64, map.clone());
                }
            }
        };
        match kind {
            0 => {
                if let Some(items) = value.pointer("/v/requests").and_then(Value::as_array) {
                    saw_requests = true;
                    replace_requests(items, &mut requests);
                }
            }
            2 => {
                let targets_requests = value
                    .get("k")
                    .and_then(Value::as_array)
                    .and_then(|keys| keys.first())
                    .and_then(Value::as_str)
                    == Some("requests");
                if targets_requests {
                    if let Some(items) = value.get("v").and_then(Value::as_array) {
                        saw_requests = true;
                        replace_requests(items, &mut requests);
                    }
                }
            }
            1 => {
                let Some(keys) = value.get("k").and_then(Value::as_array) else {
                    continue;
                };
                if keys.first().and_then(Value::as_str) != Some("requests") || keys.len() != 3 {
                    continue;
                }
                let (Some(index), Some(field)) = (
                    keys.get(1).and_then(value_as_u64),
                    keys.get(2).and_then(Value::as_str),
                ) else {
                    continue;
                };
                if let Some(item) = value.get("v") {
                    requests
                        .entry(index)
                        .or_default()
                        .insert(field.to_string(), item.clone());
                }
            }
            _ => {}
        }
    }

    if !saw_requests && requests.is_empty() {
        return None;
    }
    Some(requests)
}

/// Copilot Chat 的逐轮时间轴：每轮一个点，输入 = promptTokens（上下文快照、
/// 计费口径），输出 = completionTokens，上下文 = 同一轮的 promptTokens。
/// 工具调用没有独立时间戳，按所属轮的 timestamp 计入密度。
fn parse_copilot_chat_timeline(
    text: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let requests = copilot_chat_collapsed_requests(text)?;
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    let mut turn_timestamps: Vec<u64> = Vec::new();
    let mut tool_timestamps: Vec<u64> = Vec::new();

    for request in requests.into_values() {
        let timestamp_ms = request.get("timestamp").and_then(value_as_u64);
        let prompt = request.get("promptTokens").and_then(value_as_u64);
        let completion = request.get("completionTokens").and_then(value_as_u64);
        if let Some(t_ms) = timestamp_ms {
            if prompt.unwrap_or(0).saturating_add(completion.unwrap_or(0)) > 0 {
                // 实际模型优先取 result.metadata.resolvedModel（解析后的真实模型），
                // 请求模型取 modelId 去掉 copilot/ 前缀，两者可直接比对。
                let resolved_model = request
                    .get("result")
                    .and_then(|result| result.pointer("/metadata/resolvedModel"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty());
                let requested_model = request
                    .get("modelId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .map(|model_id| {
                        model_id
                            .split_once('/')
                            .map(|(_, rest)| rest.to_string())
                            .unwrap_or(model_id)
                    });
                calls.push(LifecycleCallPoint {
                    t_ms,
                    model: resolved_model
                        .map(str::to_string)
                        .or_else(|| requested_model.clone()),
                    input_tokens: prompt.unwrap_or(0),
                    cached_input_tokens: None,
                    output_tokens: completion.unwrap_or(0),
                    context_tokens: prompt,
                    model_requested: requested_model,
                    ..Default::default()
                });
            }
            let is_system_initiated = request
                .get("isSystemInitiated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let has_user_text = map_pointer(&request, &["message", "text"])
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty());
            if !is_system_initiated && has_user_text {
                turn_timestamps.push(t_ms);
            }
            if let Some(rounds) = map_pointer(&request, &["result", "metadata", "toolCallRounds"])
                .and_then(Value::as_array)
            {
                for round in rounds {
                    let count = round
                        .get("toolCalls")
                        .and_then(Value::as_array)
                        .map(|calls| calls.len() as u64)
                        .unwrap_or(0);
                    for _ in 0..count {
                        tool_timestamps.push(t_ms);
                    }
                }
            }
        }
    }

    if calls.is_empty() && turn_timestamps.is_empty() && tool_timestamps.is_empty() {
        return None;
    }
    Some((
        calls,
        turn_timestamps,
        tool_timestamps,
        None,
        Vec::new(),
    ))
}

fn parse_copilot_chat_usage(text: &str) -> Option<(SessionUsage, Vec<(String, u32)>)> {
    let requests = copilot_chat_collapsed_requests(text)?;

    let mut usage = SessionUsage::default();
    let mut sum_input = 0_u64;
    let mut sum_output = 0_u64;
    let mut credits_sum = 0_f64;
    let mut has_credits = false;
    let mut context_tokens: Option<u64> = None;
    let mut user_turns = 0_u32;
    let mut tool_calls = 0_u32;
    let mut model_calls = 0_u32;
    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut first_ms: Option<u64> = None;
    let mut last_ms: Option<u64> = None;
    let mut activity_timestamps: Vec<u64> = Vec::new();

    for request in requests.into_values() {
        let timestamp_ms = request.get("timestamp").and_then(value_as_u64);
        let completed_ms = map_pointer(&request, &["modelState", "completedAt"])
            .and_then(value_as_u64);
        for stamp in [timestamp_ms, completed_ms].into_iter().flatten() {
            first_ms = Some(first_ms.map_or(stamp, |current| current.min(stamp)));
            last_ms = Some(last_ms.map_or(stamp, |current| current.max(stamp)));
            activity_timestamps.push(stamp);
        }
        // promptTokens 是每轮的上下文快照：求和得到计费口径的毛输入，
        // 最后一轮的值即当前上下文占用。
        if let Some(prompt) = request.get("promptTokens").and_then(value_as_u64) {
            sum_input = sum_input.saturating_add(prompt);
            context_tokens = Some(prompt);
        }
        if let Some(completion) = request.get("completionTokens").and_then(value_as_u64) {
            sum_output = sum_output.saturating_add(completion);
        }
        if let Some(credits) = request.get("copilotCredits").and_then(Value::as_f64) {
            credits_sum += credits;
            has_credits = true;
        }
        let is_system_initiated = request
            .get("isSystemInitiated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_user_text = map_pointer(&request, &["message", "text"])
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty());
        if !is_system_initiated && has_user_text {
            user_turns = user_turns.saturating_add(1);
        }
        let mut round_count = 0_u32;
        if let Some(rounds) = map_pointer(&request, &["result", "metadata", "toolCallRounds"])
            .and_then(Value::as_array)
        {
            round_count = rounds.len() as u32;
            for round in rounds {
                if let Some(calls) = round.get("toolCalls").and_then(Value::as_array) {
                    for call in calls {
                        tool_calls = tool_calls.saturating_add(1);
                        let name = ["toolName", "toolId", "name"]
                            .iter()
                            .find_map(|key| call.get(*key).and_then(Value::as_str));
                        if let Some(name) = name.filter(|name| !name.is_empty()) {
                            *tool_counts.entry(name.to_string()).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        let has_result = request
            .get("result")
            .map(|result| !result.is_null())
            .unwrap_or(false);
        if round_count > 0 {
            model_calls = model_calls.saturating_add(round_count);
        } else if has_result {
            model_calls = model_calls.saturating_add(1);
        }
        if let Some(model) = request.get("modelId").and_then(Value::as_str) {
            push_usage_model(&mut usage.models, model);
        }
        if let Some(model) = map_pointer(&request, &["result", "metadata", "resolvedModel"])
            .and_then(Value::as_str)
        {
            push_usage_model(&mut usage.models, model);
        }
    }

    usage.total_input_tokens = (sum_input > 0).then_some(sum_input);
    usage.total_output_tokens = (sum_output > 0).then_some(sum_output);
    usage.context_tokens = context_tokens;
    usage.user_turns = Some(user_turns);
    usage.tool_calls = Some(tool_calls);
    usage.model_calls = Some(model_calls);
    usage.copilot_credits = has_credits.then_some(credits_sum);
    usage.duration_ms = jsonl_duration_ms(first_ms, last_ms);
    usage.active_duration_ms = active_duration_ms_from_timestamps(&activity_timestamps);
    if usage.is_empty() {
        return empty_usage_result();
    }
    Some((usage, sorted_top_tools(&tool_counts)))
}

fn codex_rollout_file_index() -> Option<HashMap<String, Vec<PathBuf>>> {
    let now_ms = current_time_ms();
    {
        let cache = CODEX_ROLLOUT_INDEX_CACHE.get_or_init(|| Mutex::new(None)).lock().ok()?;
        if let Some((captured_ms, index)) = cache.as_ref() {
            if now_ms.saturating_sub(*captured_ms) <= CODEX_ROLLOUT_INDEX_TTL_MS {
                return Some(index.clone());
            }
        }
    }
    let user_profile_path = user_home()?;
    let sessions_root = PathBuf::from(user_profile_path)
        .join(".codex")
        .join("sessions");
    let index = build_codex_rollout_index(&sessions_root);
    let mut cache = CODEX_ROLLOUT_INDEX_CACHE.get_or_init(|| Mutex::new(None)).lock().ok()?;
    if cache
        .as_ref()
        .is_some_and(|(_, index)| index.len() >= JSONL_USAGE_CACHE_CAPACITY)
    {
        *cache = None;
    }
    *cache = Some((now_ms, index.clone()));
    Some(index)
}

/// 同一个 thread id 可能对应多个 rollout 文件（resume/fork 副本文件名是
/// `<原名>_<新uuid>.jsonl`，session_meta 仍写原 thread id）。索引每个 id
/// 指向它的全部片段文件，按修改时间从旧到新排序，usage 沿链条聚合。
fn build_codex_rollout_index(sessions_root: &Path) -> HashMap<String, Vec<PathBuf>> {
    let mut segments_by_id: HashMap<String, Vec<(PathBuf, u64)>> = HashMap::new();
    let mut pending_dirs = vec![sessions_root.to_path_buf()];
    while let Some(directory_path) = pending_dirs.pop() {
        for entry in read_directory(&directory_path) {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                pending_dirs.push(entry_path);
                continue;
            }
            if !has_extension(&entry_path, "jsonl") {
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&entry);
            for session_id in codex_rollout_session_id_candidates(&entry_path) {
                segments_by_id
                    .entry(session_id)
                    .or_default()
                    .push((entry_path.clone(), modified_ms));
            }
        }
    }
    segments_by_id
        .into_iter()
        .map(|(session_id, mut segments)| {
            segments.sort_by_key(|(_, modified_ms)| *modified_ms);
            (
                session_id,
                segments
                    .into_iter()
                    .map(|(path, _)| path)
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

/// rollout 文件名里的 uuid 索引键：普通文件只有尾部一个 uuid；resume 副本
/// `<时间戳>-<原uuid>_<新uuid>.jsonl`（可连续叠加）按顺序返回链条上每个 uuid。
fn codex_rollout_session_id_candidates(session_path: &Path) -> Vec<String> {
    let Some(file_name) = codex_file_base_name(session_path) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for segment in file_name.split('_') {
        if let Some(session_id) = codex_uuid_tail(segment) {
            if !candidates.contains(&session_id) {
                candidates.push(session_id);
            }
        }
    }
    candidates
}

fn codex_uuid_tail(text: &str) -> Option<String> {
    let index = text.char_indices().rev().nth(35).map(|(index, _)| index)?;
    let uuid_tail = &text[index..];
    looks_like_uuid(uuid_tail).then(|| uuid_tail.to_string())
}

fn codex_thread_usage(thread_id: &str) -> Option<CachedJsonlUsage> {
    let index = codex_rollout_file_index()?;
    let chain_paths = index.get(thread_id)?;
    let mut merged: Option<CachedJsonlUsage> = None;
    for rollout_path in chain_paths {
        let Some(entry) = cached_jsonl_usage_for_path(rollout_path, parse_codex_usage) else {
            continue;
        };
        merged = Some(match merged {
            None => entry,
            Some(previous) => merge_codex_usage_segments(previous, entry),
        });
    }
    merged
}

/// 悬停/分析等用户显式动作走的无预算版本：绕开渐进填充预算直读链文件。
fn codex_thread_usage_unbudgeted(thread_id: &str) -> Option<CachedJsonlUsage> {
    let index = codex_rollout_file_index()?;
    let chain_paths = index.get(thread_id)?;
    let mut merged: Option<CachedJsonlUsage> = None;
    for rollout_path in chain_paths {
        let Some(entry) = cached_jsonl_usage_for_path_unbudgeted(rollout_path, parse_codex_usage)
        else {
            continue;
        };
        merged = Some(match merged {
            None => entry,
            Some(previous) => merge_codex_usage_segments(previous, entry),
        });
    }
    merged
}

/// Codex 用量后台回填：扫描里没聚合完的链文件由独立线程无预算补齐，
/// 卡片随前端 15 秒轮询陆续点亮。大文件在 debug 构建下单个就要数秒，
/// 800ms 的轮内预算对 Codex 完全不够（实测长驻进程 0/80）。
static CODEX_USAGE_BACKFILL_QUEUE: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
static CODEX_USAGE_BACKFILL_RUNNING: AtomicBool = AtomicBool::new(false);

fn enqueue_codex_usage_backfill(sessions: &[AgentSession]) {
    let running = CODEX_USAGE_BACKFILL_RUNNING.load(Ordering::Relaxed);
    if !running {
        let mut pending = Vec::new();
        if let Some(index) = codex_rollout_file_index() {
            for session in sessions {
                if session.provider != "codex" || session.usage.is_some() {
                    continue;
                }
                let Some(thread_id) = session.id.strip_prefix("codex:") else {
                    continue;
                };
                if let Some(paths) = index.get(thread_id) {
                    pending.extend(paths.iter().cloned());
                }
            }
        }
        if pending.is_empty() {
            return;
        }
        if let Ok(mut queue) = CODEX_USAGE_BACKFILL_QUEUE
            .get_or_init(|| Mutex::new(Vec::new()))
            .lock()
        {
            queue.extend(pending);
        }
        if !CODEX_USAGE_BACKFILL_RUNNING.swap(true, Ordering::Relaxed) {
            std::thread::spawn(|| {
                let mut processed = 0_usize;
                while processed < 400 {
                    let next = CODEX_USAGE_BACKFILL_QUEUE
                        .get_or_init(|| Mutex::new(Vec::new()))
                        .lock()
                        .ok()
                        .and_then(|mut queue| queue.pop());
                    let Some(path) = next else { break };
                    let _ = cached_jsonl_usage_for_path_unbudgeted(&path, parse_codex_usage);
                    processed += 1;
                }
                CODEX_USAGE_BACKFILL_RUNNING.store(false, Ordering::Relaxed);
            });
        }
    }
}

/// resume 链条上每个 rollout 片段只记自己那段的事件，token 总量是累计口径。
/// 合并规则：事件计数（轮次/工具/模型调用/时长）求和；token、上下文等
/// 累计字段取最新片段（其缺席时回退旧片段）；模型名与 top 工具合并。
fn merge_codex_usage_segments(
    older: CachedJsonlUsage,
    newer: CachedJsonlUsage,
) -> CachedJsonlUsage {
    let mut usage = newer.usage.clone();
    usage.user_turns = sum_optional_counts(older.usage.user_turns, usage.user_turns);
    usage.tool_calls = sum_optional_counts(older.usage.tool_calls, usage.tool_calls);
    usage.model_calls = sum_optional_counts(older.usage.model_calls, usage.model_calls);
    usage.duration_ms = sum_optional_u64(older.usage.duration_ms, usage.duration_ms);
    usage.active_duration_ms =
        sum_optional_u64(older.usage.active_duration_ms, usage.active_duration_ms);
    usage.total_input_tokens = newer.usage.total_input_tokens.or(older.usage.total_input_tokens);
    usage.total_output_tokens =
        newer.usage.total_output_tokens.or(older.usage.total_output_tokens);
    usage.cached_input_tokens =
        newer.usage.cached_input_tokens.or(older.usage.cached_input_tokens);
    usage.context_tokens = newer.usage.context_tokens.or(older.usage.context_tokens);
    usage.context_window_tokens = newer
        .usage
        .context_window_tokens
        .or(older.usage.context_window_tokens);
    for model in older.usage.models {
        if !usage.models.contains(&model) {
            usage.models.push(model);
        }
    }

    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    for (name, count) in older.top_tools.iter().chain(newer.top_tools.iter()) {
        *tool_counts.entry(name.clone()).or_insert(0) += *count;
    }

    CachedJsonlUsage {
        size: newer.size,
        modified_ms: newer.modified_ms,
        usage,
        top_tools: sorted_top_tools(&tool_counts),
    }
}

/// Codex 的逐调用时间轴：与 parse_codex_usage 同一套事件选择，每个
/// token_count 事件一个点。输入/输出取 last_token_usage（input+cache_write、
/// output+reasoning），压缩摘要产生的全零 input 事件按既有口径跳过，
/// 上下文 = 非零 input+output。模型名跟随最近一次 turn_context。
fn parse_codex_timeline(
    text: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    let mut turn_timestamps: Vec<u64> = Vec::new();
    let mut tool_timestamps: Vec<u64> = Vec::new();
    let mut context_window_tokens: Option<u64> = None;
    let mut current_model: Option<String> = None;
    let mut current_effort: Option<String> = None;
    let mut orchestration: Vec<OrchestrationEvent> = Vec::new();

    for line in jsonl_lines(text) {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let timestamp_ms = value
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(iso_timestamp_ms);
        let line_type = value.get("type").and_then(Value::as_str);
        let Some(payload) = value.get("payload").filter(|payload| !payload.is_null()) else {
            continue;
        };
        let payload_type = payload.get("type").and_then(Value::as_str);
        match (line_type, payload_type) {
            (Some("event_msg"), Some("token_count")) => {
                let Some(info) = payload.get("info") else {
                    continue;
                };
                let last = info.get("last_token_usage");
                let input = last
                    .map(|last| {
                        count_value_u64(last, "input_tokens")
                            .saturating_add(count_value_u64(last, "cache_write_input_tokens"))
                    })
                    .unwrap_or(0);
                let output = last
                    .map(|last| {
                        count_value_u64(last, "output_tokens")
                            .saturating_add(count_value_u64(last, "reasoning_output_tokens"))
                    })
                    .unwrap_or(0);
                let cached = last
                    .map(|last| count_value_u64(last, "cached_input_tokens"))
                    .filter(|value| *value > 0);
                let context_tokens = (input > 0).then_some(input.saturating_add(output));
                // 压缩摘要调用 input 全零：不代表真实请求，不进时间轴
                if input > 0 {
                    if let Some(t_ms) = timestamp_ms {
                        calls.push(LifecycleCallPoint {
                            t_ms,
                            model: current_model.clone(),
                            input_tokens: input,
                            cached_input_tokens: cached,
                            output_tokens: output,
                            context_tokens,
                            // 逐轮审计：reasoning 已并入输出，档位跟随最近一次 turn_context。
                            effort_or_variant: current_effort.clone(),
                            reasoning_tokens: last
                                .map(|last| count_value_u64(last, "reasoning_output_tokens"))
                                .filter(|value| *value > 0),
                            ..Default::default()
                        });
                    }
                }
                if let Some(window) = info.get("model_context_window").and_then(value_as_u64) {
                    if window > 0 {
                        context_window_tokens = Some(window);
                    }
                }
            }
            (Some("response_item"), Some("function_call"))
            | (Some("response_item"), Some("custom_tool_call")) => {
                if let Some(t_ms) = timestamp_ms {
                    tool_timestamps.push(t_ms);
                }
                // 多智能体编排调用单列：spawn_agent / send_message / wait_agent
                let kind = match payload.get("name").and_then(Value::as_str) {
                    Some("spawn_agent") => Some("spawn"),
                    Some("send_message") => Some("send"),
                    Some("wait_agent") | Some("wait") => Some("wait"),
                    _ => None,
                };
                if let (Some(kind), Some(t_ms)) = (kind, timestamp_ms) {
                    orchestration.push(OrchestrationEvent {
                        t_ms,
                        kind: kind.to_string(),
                    });
                }
            }
            (Some("response_item"), Some("message")) => {
                if payload.get("role").and_then(Value::as_str) == Some("user") {
                    if let Some(content) = payload.get("content").and_then(Value::as_array) {
                        let text = content
                            .iter()
                            .filter(|item| {
                                item.get("type").and_then(Value::as_str) == Some("input_text")
                            })
                            .filter_map(|item| item.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !text.trim().is_empty() && !codex_injected_user_text(&text) {
                            if let Some(t_ms) = timestamp_ms {
                                turn_timestamps.push(t_ms);
                            }
                        }
                    }
                }
            }
            (Some("turn_context"), _) => {
                if let Some(model) = payload.get("model").and_then(Value::as_str) {
                    current_model = Some(model.to_string());
                }
                if let Some(effort) = payload.get("effort").and_then(Value::as_str) {
                    current_effort = Some(effort.to_string());
                }
            }
            _ => {}
        }
    }

    if calls.is_empty() && turn_timestamps.is_empty() && tool_timestamps.is_empty() {
        return None;
    }
    Some((
        calls,
        turn_timestamps,
        tool_timestamps,
        context_window_tokens,
        orchestration,
    ))
}

fn sum_optional_counts(older: Option<u32>, newer: Option<u32>) -> Option<u32> {
    match (older, newer) {
        (None, None) => None,
        (older_count, newer_count) => Some(older_count.unwrap_or(0).saturating_add(newer_count.unwrap_or(0))),
    }
}

fn sum_optional_u64(older: Option<u64>, newer: Option<u64>) -> Option<u64> {
    match (older, newer) {
        (None, None) => None,
        (older_value, newer_value) => Some(
            older_value
                .unwrap_or(0)
                .saturating_add(newer_value.unwrap_or(0)),
        ),
    }
}

/// 调用区间的并集总时长：按起点排序后合并重叠区间再求和。
/// 并行调用（如 ZCode 的辅助请求、子代理）区间重叠，直接对 duration_ms 求和
/// 会把同一段墙钟加多次，得到「活跃 > 跨度」的矛盾结果；并集才是真实忙时。
fn unioned_interval_ms(intervals: &[(u64, u64)]) -> u64 {
    let mut sorted = intervals.to_vec();
    sorted.sort();
    let mut total_ms = 0_u64;
    let mut current: Option<(u64, u64)> = None;
    for (start_ms, end_ms) in sorted {
        if end_ms <= start_ms {
            continue;
        }
        match current {
            Some((merged_start, merged_end)) if start_ms <= merged_end => {
                current = Some((merged_start, merged_end.max(end_ms)));
            }
            Some((merged_start, merged_end)) => {
                total_ms = total_ms.saturating_add(merged_end - merged_start);
                current = Some((start_ms, end_ms));
            }
            None => current = Some((start_ms, end_ms)),
        }
    }
    if let Some((merged_start, merged_end)) = current {
        total_ms = total_ms.saturating_add(merged_end - merged_start);
    }
    total_ms
}


fn opencode_usage_detail(session_id: &str) -> SessionUsageDetail {
    let mut detail = SessionUsageDetail {
        usage: None,
        top_tools: Vec::new(),
    };
    let Some(db_path) = opencode_db_path() else {
        return detail;
    };
    if !db_path.exists() {
        return detail;
    }
    let Ok(connection) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return detail;
    };
    let _ = connection.busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");

    // 老 schema 没有 cost 列（1.2.x），占位 0 让查询照常返回时间跨度。
    let cost_column = if sqlite_table_has_column(&connection, "session", "cost") {
        "coalesce(cost, 0)"
    } else {
        "0"
    };
    let Ok(mut usage) = connection
        .query_row(
            &format!(
                "select {cost_column}, time_created, time_updated \
                 from session where id = ?1"
            ),
            [session_id],
            |row| {
                let cost: Option<f64> = row.get(0)?;
                let created: i64 = row.get(1)?;
                let updated: i64 = row.get(2)?;
                Ok((cost.unwrap_or(0.0), created, updated))
            },
        )
        .map(|(cost, created, updated)| SessionUsage {
            cost_usd: (cost > 0.0).then_some(cost),
            duration_ms: (updated > created && created > 0).then_some((updated - created) as u64),
            ..SessionUsage::default()
        })
    else {
        return detail;
    };

    if let Ok((user_messages, assistant_messages)) = connection.query_row(
        "select \
            (select count(*) from message where session_id = ?1 and json_extract(data, '$.role') = 'user'), \
            (select count(*) from message where session_id = ?1 and json_extract(data, '$.role') = 'assistant')",
        [session_id],
        |row| {
            Ok((
                row.get::<_, i64>(0).unwrap_or(0),
                row.get::<_, i64>(1).unwrap_or(0),
            ))
        },
    ) {
        usage.user_turns = Some(u32::try_from(user_messages.max(0)).unwrap_or(u32::MAX));
        usage.model_calls = Some(u32::try_from(assistant_messages.max(0)).unwrap_or(u32::MAX));
    }

    if let Ok((context_total, model_id)) = connection.query_row(
        "select json_extract(data, '$.tokens.total'), json_extract(data, '$.modelID') \
         from message \
         where session_id = ?1 \
           and json_extract(data, '$.role') = 'assistant' \
           and json_extract(data, '$.tokens.total') is not null \
         order by time_created desc limit 1",
        [session_id],
        |row| {
            Ok((
                row.get::<_, Option<i64>>(0).unwrap_or(None).unwrap_or(0),
                row.get::<_, Option<String>>(1)?,
            ))
        },
    ) {
        if context_total > 0 {
            usage.context_tokens = Some(context_total as u64);
        }
        if let Some(model_id) = model_id {
            usage.models = vec![model_id];
        }
    }

    // OpenCode 没有 per-call 时长表，活跃时长用消息时间戳按空闲阈值聚类得出。
    if let Ok(mut statement) = connection.prepare(
        "select time_created from message \
         where session_id = ?1 and time_created > 0 \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| row.get::<_, i64>(0)) {
            let timestamps: Vec<u64> = rows
                .filter_map(Result::ok)
                .filter(|value| *value > 0)
                .map(|value| value as u64)
                .collect();
            usage.active_duration_ms = active_duration_ms_from_timestamps(&timestamps);
        }
    }

    if let Ok(tool_total) = connection.query_row(
        "select count(*) from part where session_id = ?1 and type = 'tool'",
        [session_id],
        |row| row.get::<_, i64>(0),
    ) {
        usage.tool_calls = Some(u32::try_from(tool_total.max(0)).unwrap_or(u32::MAX));
        if let Ok(mut statement) = connection.prepare(
            "select coalesce(json_extract(data, '$.tool'), json_extract(data, '$.toolName'), 'unknown') as tool_name, \
                    count(*) \
             from part \
             where session_id = ?1 and type = 'tool' \
             group by tool_name \
             order by count(*) desc \
             limit 5",
        ) {
            if let Ok(rows) = statement.query_map([session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            }) {
                detail.top_tools = rows
                    .filter_map(Result::ok)
                    .filter(|(name, _)| !name.is_empty() && name != "unknown")
                    .map(|(name, count)| UsageToolCount {
                        name,
                        count: u32::try_from(count.max(0)).unwrap_or(u32::MAX),
                    })
                    .collect();
            }
        }
    }

    if !usage.is_empty() {
        detail.usage = Some(usage);
    }
    detail
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_session_usage_detail(id: String) -> SessionUsageDetail {
    session_usage_detail(id)
}

pub fn session_usage_detail(id: String) -> SessionUsageDetail {
    let trimmed = id.trim();
    if let Some(session_id) = trimmed.strip_prefix("zcode:") {
        return zcode_usage_detail(session_id);
    }
    if let Some(session_id) = trimmed.strip_prefix("opencode:") {
        return opencode_usage_detail(session_id);
    }
    if let Some(session_id) = trimmed.strip_prefix("antigravity:") {
        return antigravity_usage_detail(session_id);
    }
    if let Some(session_id) = trimmed.strip_prefix("workbuddy:") {
        let mut detail = jsonl_usage_detail_for_session(trimmed).map_or_else(
            || SessionUsageDetail { usage: None, top_tools: Vec::new() },
            |entry| SessionUsageDetail {
                usage: (!entry.usage.is_empty()).then_some(entry.usage),
                top_tools: entry
                    .top_tools
                    .into_iter()
                    .map(|(name, count)| UsageToolCount { name, count })
                    .collect(),
            },
        );
        if detail.usage.is_none() {
            // 悬停是用户显式动作：绕开渐进预算直读，避免全量扫描把共享预算
            // 花光后 WorkBuddy（扫描顺序排在最后）迟迟没有用量
            if let Some(path) = workbuddy_transcript_paths().get(session_id) {
                if let Some(entry) =
                    cached_jsonl_usage_for_path_unbudgeted(path, parse_workbuddy_usage)
                {
                    if !entry.usage.is_empty() {
                        store_jsonl_usage_detail(trimmed, &entry);
                        detail.usage = Some(entry.usage);
                        detail.top_tools = entry
                            .top_tools
                            .into_iter()
                            .map(|(name, count)| UsageToolCount { name, count })
                            .collect();
                    }
                }
            }
        }
        return detail;
    }
    if let Some(session_id) = trimmed.strip_prefix("codex:") {
        let mut detail = jsonl_usage_detail_for_session(trimmed).map_or_else(
            || SessionUsageDetail { usage: None, top_tools: Vec::new() },
            |entry| SessionUsageDetail {
                usage: (!entry.usage.is_empty()).then_some(entry.usage),
                top_tools: entry
                    .top_tools
                    .into_iter()
                    .map(|(name, count)| UsageToolCount { name, count })
                    .collect(),
            },
        );
        if detail.usage.is_none() {
            // 悬停是用户显式动作：绕开渐进预算直读，避免大文件会话
            // 在长驻进程里迟迟没有用量
            if let Some(entry) = codex_thread_usage_unbudgeted(session_id) {
                if !entry.usage.is_empty() {
                    detail.usage = Some(entry.usage);
                    detail.top_tools = entry
                        .top_tools
                        .into_iter()
                        .map(|(name, count)| UsageToolCount { name, count })
                        .collect();
                }
            }
        }
        return detail;
    }
    if let Some(entry) = jsonl_usage_detail_for_session(trimmed) {
        let usage = (!entry.usage.is_empty()).then_some(entry.usage);
        return SessionUsageDetail {
            usage,
            top_tools: entry
                .top_tools
                .into_iter()
                .map(|(name, count)| UsageToolCount { name, count })
                .collect(),
        };
    }
    SessionUsageDetail {
        usage: None,
        top_tools: Vec::new(),
    }
}

/// 子代理发现预算：超过后按毛输入截断并在返回上标记 truncated。
/// 2026-10 实测跨天 swarm 单会话 spawn 可达 139，40 不够用。
const CODEX_SUBAGENT_BUDGET: usize = 200;

/// 天数→公历（Howard Hinnant 算法）；子代理发现按日期目录枚举用。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 覆盖时间窗的候选目录：父片段自身目录（保底，兼容扁平布局）+
/// sessions 根下从起始日到结束日的每个日期目录。跨月/跨年由日期步进天然处理。
fn codex_subagent_scan_dirs(
    parent_directory: &Path,
    window_start_ms: u64,
    window_end_ms: u64,
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![parent_directory.to_path_buf()];
    // sessions/YYYY/MM/DD 布局：片段目录向上三层是 sessions 根
    let Some(sessions_root) = parent_directory.ancestors().nth(3) else {
        return dirs;
    };
    let start_day = window_start_ms as i64 / 86_400_000;
    let end_day = (window_end_ms as i64 / 86_400_000).min(start_day + 400);
    if end_day < start_day {
        return dirs;
    }
    for day in start_day..=end_day {
        let (year, month, day_of_month) = civil_from_days(day);
        dirs.push(
            sessions_root
                .join(format!("{:04}", year))
                .join(format!("{:02}", month))
                .join(format!("{:02}", day_of_month)),
        );
    }
    dirs
}
const CODEX_SUBAGENT_TAIL_BYTES: u64 = 64 * 1024;

/// 只读 rollout 首行（session_meta），带 64KB 上限防御超长行。
fn rollout_first_meta(path: &Path) -> Option<Value> {
    use std::io::Read;
    let mut file = fs::File::open(path).ok()?;
    let mut buf = vec![0_u8; CODEX_SUBAGENT_TAIL_BYTES as usize];
    let read = file.read(&mut buf).ok()?;
    let end = buf[..read]
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(read);
    let line = String::from_utf8_lossy(&buf[..end]);
    serde_json::from_str::<Value>(line.trim()).ok()
}

/// 时间跨度取首行时间戳 + 尾部最后一个可解析时间戳（尾行可能是超大压缩行，
/// 找不到就退回首行时间戳）。文件级精度对泳道足够。
fn rollout_time_bounds(path: &Path) -> Option<(u64, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let first = rollout_first_meta(path)?;
    let first_ms = first
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(iso_timestamp_ms)?;
    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let tail_len = len.min(CODEX_SUBAGENT_TAIL_BYTES);
    let mut file = fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(len - tail_len)).ok()?;
    let mut buf = Vec::with_capacity(tail_len as usize);
    file.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let mut last_ms = first_ms;
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            if let Some(stamp) = value
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(iso_timestamp_ms)
            {
                if stamp >= first_ms {
                    last_ms = stamp;
                    break;
                }
            }
        }
    }
    Some((first_ms, last_ms))
}

/// 子代理归属：thread_spawn 按 parent_thread_id 精确；guardian 按 cwd 相同
/// 且首条时间戳落在父会话窗口（前后各放宽）近似，approximated 置位。
fn codex_subagents(
    parent_thread_id: &str,
    parent_segments: &[PathBuf],
    parent_cwd: &str,
    parent_start_ms: u64,
    parent_end_ms: u64,
) -> (Vec<TrajectoryAgent>, bool) {
    let mut agents: Vec<TrajectoryAgent> = Vec::new();
    let Some(parent_directory) = parent_segments.first().and_then(|path| path.parent()) else {
        return (agents, false);
    };
    let window_low = parent_start_ms.saturating_sub(5 * 60_000);
    let window_high = parent_end_ms.saturating_add(10 * 60_000);
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for directory in codex_subagent_scan_dirs(parent_directory, window_low, window_high) {
    for entry in read_directory(&directory) {
        let path = entry.path();
        if !has_extension(&path, "jsonl")
            || parent_segments.iter().any(|s| s == &path)
            || !seen_paths.insert(path.clone())
        {
            continue;
        }
        let Some(meta) = rollout_first_meta(&path) else {
            continue;
        };
        let payload = meta.get("payload");
        let source = payload
            .and_then(|payload| payload.get("source"))
            .filter(|source| source.is_object());
        let subagent = source
            .and_then(|source| source.get("subagent"))
            .filter(|value| value.is_object());
        let Some(subagent) = subagent else {
            continue;
        };
        let first_ms = meta
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(iso_timestamp_ms)
            .unwrap_or(0);
        let spawn_parent = subagent
            .get("thread_spawn")
            .and_then(|spawn| spawn.get("parent_thread_id"))
            .and_then(Value::as_str);
        let (role, approximated) = match spawn_parent {
            Some(parent) if parent == parent_thread_id => ("worker", false),
            _ => {
                let guardian = subagent
                    .get("other")
                    .and_then(Value::as_str)
                    .is_some_and(|role| role == "guardian");
                if !guardian {
                    continue;
                }
                let cwd_matches = payload
                    .and_then(|payload| payload.get("cwd"))
                    .and_then(Value::as_str)
                    .is_some_and(|cwd| cwd == parent_cwd);
                let in_window = first_ms >= window_low && first_ms <= window_high;
                if !(cwd_matches && in_window) {
                    continue;
                }
                ("guardian", true)
            }
        };
        let Some((start_ms, end_ms)) = rollout_time_bounds(&path) else {
            continue;
        };
        // 子代理发现是用户点开分析时的按需动作，不走每轮扫描 10 文件的预算；
        // 与扫描共用同一份缓存（同键），只是预算外允许现读。
        let usage = cached_jsonl_usage_for_path_unbudgeted(&path, parse_codex_usage)
            .map(|entry| entry.usage)
            .unwrap_or_default();
        let id = codex_rollout_session_id_candidates(&path)
            .pop()
            .map(|thread| format!("codex:{}", thread))
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        agents.push(TrajectoryAgent {
            id,
            role: role.to_string(),
            model: usage.models.first().cloned(),
            start_ms,
            end_ms,
            input_tokens: usage.total_input_tokens,
            output_tokens: usage.total_output_tokens,
            turns: usage.user_turns,
            tool_calls: usage.tool_calls,
            approximated,
        });
    }
    }
    agents.sort_by(|left, right| {
        right
            .input_tokens
            .unwrap_or(0)
            .cmp(&left.input_tokens.unwrap_or(0))
    });
    let truncated = agents.len() > CODEX_SUBAGENT_BUDGET;
    agents.truncate(CODEX_SUBAGENT_BUDGET);
    (agents, truncated)
}

/// 估算等待区间：每个 wait 事件回溯最近一次 spawn，间隔 30 分钟内算阻塞段。
fn codex_wait_intervals(orchestration: &[OrchestrationEvent]) -> Vec<(u64, u64)> {
    let mut intervals = Vec::new();
    let mut last_spawn: Option<u64> = None;
    for event in orchestration {
        match event.kind.as_str() {
            "spawn" => last_spawn = Some(event.t_ms),
            "wait" => {
                if let Some(spawn) = last_spawn {
                    if event.t_ms > spawn && event.t_ms - spawn <= 30 * 60_000 {
                        intervals.push((spawn, event.t_ms));
                    }
                }
            }
            _ => {}
        }
    }
    intervals
}

/// 单会话生命周期分发：前端带 id + provider + sessionPath（来自扫描结果，
/// 与 open_session 同一来源约定）。JSONL 源逐文件现读并进时序缓存；
/// Codex 按 rollout 链拼接；SQLite 源会话内查询；Copilot CLI 数据源没有
/// 用量字段，返回只有 usage/时序全空的降级结果。逐调用点超过预算时降采样。
fn session_lifecycle(request: SessionLifecycleRequest) -> SessionLifecycle {
    let id = request.id.trim().to_string();
    let provider = request
        .provider
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let mut lifecycle = SessionLifecycle {
        id: id.clone(),
        provider: provider.clone(),
        usage: None,
        calls: Vec::new(),
        turn_timestamps: Vec::new(),
        tool_timestamps: Vec::new(),
        context_window_tokens: None,
        degraded: false,
        agents: Vec::new(),
        agents_truncated: false,
        orchestration: Vec::new(),
        wait_intervals: Vec::new(),
        turn_audit: Vec::new(),
    };

    let mut codex_segments: Vec<PathBuf> = Vec::new();
    let timeline = if let Some(session_id) = id.strip_prefix("zcode:") {
        zcode_session_timeline(session_id)
    } else if let Some(session_id) = id.strip_prefix("opencode:") {
        opencode_session_timeline(session_id)
    } else if provider == "codex" || id.starts_with("codex:") {
        let thread_id = id.strip_prefix("codex:").unwrap_or(&id).to_string();
        let session_path = request.session_path.as_deref().map(Path::new);
        codex_segments = match session_path {
            Some(path) => vec![path.to_path_buf()],
            None => codex_rollout_file_index()
                .and_then(|index| index.get(&thread_id).cloned())
                .unwrap_or_default(),
        };
        codex_thread_timeline(&thread_id, session_path)
    } else if provider == "copilot-cli" || id.starts_with("copilot-cli:") {
        None
    } else {
        let parse = if provider == "claude" || id.starts_with("claude:") {
            parse_claude_timeline
        } else {
            parse_copilot_chat_timeline
        };
        request
            .session_path
            .as_deref()
            .map(Path::new)
            .and_then(|path| cached_jsonl_timeline_for_path(path, parse))
            .map(|entry| {
                (
                    entry.calls,
                    entry.turn_timestamps,
                    entry.tool_timestamps,
                    entry.context_window_tokens,
                    entry.orchestration,
                )
            })
    };

    if let Some((calls, turns, tools, context_window, orchestration)) = timeline {
        let (calls, degraded) = downsample_lifecycle_calls(calls, TIMELINE_POINT_BUDGET);
        lifecycle.calls = calls;
        lifecycle.turn_timestamps = turns;
        lifecycle.tool_timestamps = tools;
        lifecycle.context_window_tokens = context_window;
        lifecycle.degraded = degraded;
        lifecycle.orchestration = orchestration;

        // 轨迹泳道：Codex 会话在同目录里发现子代理并估算等待区间
        if !codex_segments.is_empty() {
            let thread_id = id.strip_prefix("codex:").unwrap_or(&id).to_string();
            let parent_cwd = codex_segments
                .first()
                .and_then(|path| rollout_first_meta(path))
                .and_then(|meta| {
                    meta.pointer("/payload/cwd")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let mut stamps: Vec<u64> = lifecycle.turn_timestamps.clone();
            stamps.extend(lifecycle.tool_timestamps.iter().copied());
            if let Some(first) = lifecycle.calls.first() {
                stamps.push(first.t_ms);
            }
            if let Some(last) = lifecycle.calls.last() {
                stamps.push(last.t_ms);
            }
            let window_start = stamps.iter().min().copied().unwrap_or(0);
            let window_end = stamps.iter().max().copied().unwrap_or(0);
            let (agents, truncated) = codex_subagents(
                &thread_id,
                &codex_segments,
                &parent_cwd,
                window_start,
                window_end,
            );
            lifecycle.agents = agents;
            lifecycle.agents_truncated = truncated;
            lifecycle.wait_intervals = codex_wait_intervals(&lifecycle.orchestration);
        }
    }

    // 指标行沿用既有的 usage 聚合口径（卡片/预览同源），时间轴只负责分布。
    let detail = session_usage_detail(id.clone());
    lifecycle.usage = detail.usage;
    // 逐轮审计在降采样之后的点位上聚合：降级时信号只基于已采到的点。
    lifecycle.turn_audit = build_turn_audit(&lifecycle.calls, &lifecycle.turn_timestamps);
    lifecycle
}

/// Codex 的时序沿 resume 链拼接：每个 rollout 片段各自进时序缓存，
/// 按修改时间从旧到新连接；有显式 sessionPath 时只读那一个片段。
fn codex_thread_timeline(
    thread_id: &str,
    session_path: Option<&Path>,
) -> Option<(
    Vec<LifecycleCallPoint>,
    Vec<u64>,
    Vec<u64>,
    Option<u64>,
    Vec<OrchestrationEvent>,
)> {
    let segment_paths: Vec<PathBuf> = if let Some(path) = session_path {
        vec![path.to_path_buf()]
    } else {
        codex_rollout_file_index()?.get(thread_id).cloned()?
    };
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    let mut turns: Vec<u64> = Vec::new();
    let mut tools: Vec<u64> = Vec::new();
    let mut context_window_tokens: Option<u64> = None;
    let mut orchestration: Vec<OrchestrationEvent> = Vec::new();
    for path in segment_paths {
        let entry = cached_jsonl_timeline_for_path(&path, parse_codex_timeline)?;
        calls.extend(entry.calls);
        turns.extend(entry.turn_timestamps);
        tools.extend(entry.tool_timestamps);
        orchestration.extend(entry.orchestration);
        if entry.context_window_tokens.is_some() {
            context_window_tokens = entry.context_window_tokens;
        }
    }
    if calls.is_empty() && turns.is_empty() && tools.is_empty() {
        return None;
    }
    Some((
        calls,
        turns,
        tools,
        context_window_tokens,
        orchestration,
    ))
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_session_lifecycle(request: SessionLifecycleRequest) -> SessionLifecycle {
    session_lifecycle(request)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_performance_snapshot(options: Option<PerformanceSnapshotOptions>) -> PerformanceSnapshot {
    let captured_ms = current_time_ms();
    let include_agent_clients = options
        .as_ref()
        .and_then(|options| options.include_agent_clients)
        .unwrap_or(false);
    let mut processes = collect_performance_processes(captured_ms, include_agent_clients);
    processes.sort_by(|left, right| {
        right
            .cpu_percent
            .partial_cmp(&left.cpu_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                right
                    .working_set_mb
                    .partial_cmp(&left.working_set_mb)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let process = PerformanceProcessTotals {
        cpu_percent: round_metric(processes.iter().map(|process| process.cpu_percent).sum()),
        working_set_mb: round_metric(processes.iter().map(|process| process.working_set_mb).sum()),
        private_mb: round_metric(processes.iter().map(|process| process.private_mb).sum()),
        process_count: processes.len(),
    };
    let scan = performance_scan_snapshot();

    PerformanceSnapshot {
        captured_ms,
        include_agent_clients,
        process,
        processes,
        scan,
        gpu: None,
        gpu_note: if include_agent_clients {
            "Advanced mode samples compatible agent client process trees; GPU remains disabled to keep diagnostics lightweight."
        } else {
            "Per-process GPU sampling is disabled in lightweight diagnostics mode"
        }
        .to_string(),
    }
}

fn performance_scan_snapshot() -> PerformanceScanSnapshot {
    PERFORMANCE_LAST_SCAN
        .get_or_init(|| Mutex::new(PerformanceScanSnapshot::default()))
        .lock()
        .map(|snapshot| snapshot.clone())
        .unwrap_or_default()
}

fn update_performance_scan_snapshot(sessions: &[AgentSession], duration: Duration) {
    let mut provider_counts = PerformanceProviderCounts::default();
    for session in sessions {
        match session.provider.as_str() {
            "copilot" => provider_counts.copilot += 1,
            "copilot-cli" => provider_counts.copilot_cli += 1,
            "claude" => provider_counts.claude += 1,
            "codex" => provider_counts.codex += 1,
            "opencode" => provider_counts.opencode += 1,
            "zcode" => provider_counts.zcode += 1,
            "antigravity" => provider_counts.antigravity += 1,
            "chatgpt" => provider_counts.chatgpt += 1,
            "workbuddy" => provider_counts.workbuddy += 1,
            _ => {}
        }
    }

    let snapshot = PerformanceScanSnapshot {
        updated_ms: current_time_ms(),
        duration_ms: duration.as_millis().min(u128::from(u64::MAX)) as u64,
        total_sessions: sessions.len(),
        provider_counts,
        codex_turn_requests: PERFORMANCE_CODEX_TURN_REQUESTS.load(Ordering::Relaxed),
        codex_turns_returned: PERFORMANCE_CODEX_TURNS_RETURNED.load(Ordering::Relaxed),
    };

    if let Ok(mut last_scan) = PERFORMANCE_LAST_SCAN
        .get_or_init(|| Mutex::new(PerformanceScanSnapshot::default()))
        .lock()
    {
        *last_scan = snapshot;
    }
}

#[cfg(target_os = "windows")]
fn collect_performance_processes(
    captured_ms: u64,
    include_agent_clients: bool,
) -> Vec<PerformanceProcessSnapshot> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    #[derive(Debug, Clone)]
    struct ProcessEntry {
        pid: u32,
        parent_pid: u32,
        name: String,
        image_path: String,
    }

    #[derive(Debug, Clone)]
    struct ProcessRole {
        role: String,
        root_pid: u32,
        root_name: String,
    }

    fn display_process_name(entry: &ProcessEntry) -> String {
        if entry.name.is_empty() {
            format!("pid-{}", entry.pid)
        } else {
            entry.name.clone()
        }
    }

    let snapshot_handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot_handle == INVALID_HANDLE_VALUE {
        return Vec::new();
    }

    let mut entries = Vec::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot_handle, &mut entry) } != 0 {
        loop {
            entries.push(ProcessEntry {
                pid: entry.th32ProcessID,
                parent_pid: entry.th32ParentProcessID,
                name: wide_null_string(&entry.szExeFile),
                image_path: String::new(),
            });

            entry = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32NextW(snapshot_handle, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snapshot_handle);
    }

    if include_agent_clients {
        for entry in &mut entries {
            entry.image_path = performance_process_image_path(entry.pid).unwrap_or_default();
        }
    }

    let current_pid = unsafe { GetCurrentProcessId() };
    let mut included_processes: HashMap<u32, ProcessRole> = HashMap::new();
    let current_entry = entries
        .iter()
        .find(|entry| entry.pid == current_pid)
        .cloned()
        .unwrap_or(ProcessEntry {
            pid: current_pid,
            parent_pid: 0,
            name: "agentwatcher.exe".to_string(),
            image_path: String::new(),
        });

    let seed_process_tree =
        |root: &ProcessEntry, role: &str, included: &mut HashMap<u32, ProcessRole>| {
            let root_name = display_process_name(root);
            let root_pid = root.pid;
            included.entry(root_pid).or_insert_with(|| ProcessRole {
                role: role.to_string(),
                root_pid,
                root_name: root_name.clone(),
            });

            let mut changed = true;
            while changed {
                changed = false;
                for entry in &entries {
                    let Some(parent_role) = included.get(&entry.parent_pid) else {
                        continue;
                    };
                    if parent_role.root_pid != root_pid || included.contains_key(&entry.pid) {
                        continue;
                    }
                    included.insert(
                        entry.pid,
                        ProcessRole {
                            role: role.to_string(),
                            root_pid,
                            root_name: root_name.clone(),
                        },
                    );
                    changed = true;
                }
            }
        };

    seed_process_tree(&current_entry, "AgentWatcher", &mut included_processes);

    if include_agent_clients {
        for entry in &entries {
            if included_processes.contains_key(&entry.pid) {
                continue;
            }
            if let Some(role) = performance_agent_process_role(&entry.name, &entry.image_path) {
                seed_process_tree(entry, role, &mut included_processes);
            }
        }
    }

    let cpu_count = std::thread::available_parallelism()
        .map(|count| count.get() as f64)
        .unwrap_or(1.0)
        .max(1.0);
    let mut snapshots = Vec::new();
    let mut seen_pids = HashSet::new();
    let mut cpu_samples = match PERFORMANCE_PROCESS_SAMPLES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        Ok(samples) => samples,
        Err(_) => return Vec::new(),
    };

    for entry in entries
        .into_iter()
        .filter(|entry| included_processes.contains_key(&entry.pid))
    {
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                0,
                entry.pid,
            )
        };
        if handle.is_null() {
            continue;
        }
        let process_role = included_processes
            .get(&entry.pid)
            .cloned()
            .unwrap_or(ProcessRole {
                role: "Agent".to_string(),
                root_pid: entry.pid,
                root_name: display_process_name(&entry),
            });

        let mut memory_counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        memory_counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let memory_ok = unsafe {
            GetProcessMemoryInfo(
                handle,
                &mut memory_counters,
                std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        } != 0;

        let cpu_time_100ns = process_cpu_time_100ns(handle);
        let cpu_percent = cpu_time_100ns
            .and_then(|cpu_time| {
                let previous = cpu_samples.get(&entry.pid)?;
                if captured_ms <= previous.sampled_ms || cpu_time < previous.cpu_time_100ns {
                    return None;
                }
                let wall_delta_100ns =
                    captured_ms.saturating_sub(previous.sampled_ms) as f64 * 10_000.0;
                if wall_delta_100ns <= 0.0 {
                    return None;
                }
                let cpu_delta_100ns = cpu_time.saturating_sub(previous.cpu_time_100ns) as f64;
                Some((cpu_delta_100ns / (wall_delta_100ns * cpu_count)) * 100.0)
            })
            .unwrap_or(0.0);

        if let Some(cpu_time) = cpu_time_100ns {
            cpu_samples.insert(
                entry.pid,
                ProcessCpuSample {
                    sampled_ms: captured_ms,
                    cpu_time_100ns: cpu_time,
                },
            );
        }

        let working_set_mb = if memory_ok {
            bytes_to_mb(memory_counters.WorkingSetSize as u64)
        } else {
            0.0
        };
        let private_mb = if memory_ok {
            bytes_to_mb(memory_counters.PagefileUsage as u64)
        } else {
            0.0
        };

        snapshots.push(PerformanceProcessSnapshot {
            pid: entry.pid,
            parent_pid: entry.parent_pid,
            name: display_process_name(&entry),
            role: process_role.role,
            root_pid: process_role.root_pid,
            root_name: process_role.root_name,
            cpu_percent: round_metric(cpu_percent.max(0.0)),
            working_set_mb: round_metric(working_set_mb),
            private_mb: round_metric(private_mb),
        });
        seen_pids.insert(entry.pid);

        unsafe {
            CloseHandle(handle);
        }
    }

    cpu_samples.retain(|pid, _| seen_pids.contains(pid));
    snapshots
}

#[cfg(target_os = "windows")]
fn performance_process_image_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    let mut buffer = vec![0u16; 1024];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) } != 0;
    unsafe {
        CloseHandle(handle);
    }

    if !ok || size == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..size as usize]))
}

#[cfg(target_os = "windows")]
fn performance_agent_process_role(process_name: &str, image_path: &str) -> Option<&'static str> {
    let normalized = process_name.to_ascii_lowercase();
    let normalized_path = image_path.replace('/', "\\").to_ascii_lowercase();
    if normalized_path.contains("\\openai\\codex\\") {
        return Some("Codex Desktop");
    }
    if normalized_path.contains("\\opencode\\")
        || normalized_path.contains("\\opencode-ai\\")
        || normalized_path.contains("\\opencode-windows-")
    {
        return Some("OpenCode");
    }
    if normalized_path.contains("\\anthropicclaude\\") || normalized_path.contains("\\claude\\") {
        return Some("Claude");
    }
    if normalized_path.contains("\\github copilot\\") {
        return Some("Copilot");
    }
    if normalized_path.contains("\\microsoft vs code\\")
        || normalized_path.contains("\\code - insiders\\")
        || normalized_path.contains("\\vscodium\\")
    {
        return Some("VS Code");
    }

    match normalized.as_str() {
        "code.exe" => Some("VS Code"),
        "code - insiders.exe" => Some("VS Code Insiders"),
        "code - exploration.exe" => Some("VS Code Exploration"),
        "vscodium.exe" | "codium.exe" => Some("VS Code Compatible"),
        "codex.exe" | "codex-cli.exe" | "openai-codex.exe" => Some("Codex"),
        "opencode.exe" | "opencode.cmd" => Some("OpenCode"),
        "claude.exe" | "claude-code.exe" | "claude_desktop.exe" | "claude desktop.exe" => {
            Some("Claude")
        }
        "copilot.exe" | "copilot-cli.exe" | "github.copilot.exe" => Some("Copilot"),
        _ => None,
    }
}

#[cfg(not(target_os = "windows"))]
fn collect_performance_processes(
    _captured_ms: u64,
    _include_agent_clients: bool,
) -> Vec<PerformanceProcessSnapshot> {
    Vec::new()
}

#[cfg(target_os = "windows")]
fn process_cpu_time_100ns(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;

    let mut creation_time: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit_time: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel_time: FILETIME = unsafe { std::mem::zeroed() };
    let mut user_time: FILETIME = unsafe { std::mem::zeroed() };

    if unsafe {
        GetProcessTimes(
            handle,
            &mut creation_time,
            &mut exit_time,
            &mut kernel_time,
            &mut user_time,
        )
    } == 0
    {
        return None;
    }

    Some(filetime_to_u64(kernel_time).saturating_add(filetime_to_u64(user_time)))
}

#[cfg(target_os = "windows")]
fn filetime_to_u64(file_time: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    ((file_time.dwHighDateTime as u64) << 32) | file_time.dwLowDateTime as u64
}

#[cfg(target_os = "windows")]
fn wide_null_string(buffer: &[u16]) -> String {
    let len = buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

#[cfg(target_os = "windows")]
fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / 1_048_576.0
}

fn round_metric(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[cfg(feature = "gui")]
#[tauri::command]
fn open_session(session: OpenSessionRequest) -> Result<(), String> {
    if clean_option(session.provider.as_deref()) == Some("codex") {
        return open_codex_session(&session);
    }
    if clean_option(session.provider.as_deref()) == Some("opencode") {
        return open_opencode_session(&session);
    }
    if clean_option(session.provider.as_deref()) == Some("zcode") {
        return open_zcode_session(&session);
    }
    if clean_option(session.provider.as_deref()) == Some("antigravity") {
        return open_antigravity_session(&session);
    }
    if clean_option(session.provider.as_deref()) == Some("workbuddy") {
        return open_workbuddy_session(&session);
    }

    if bridge_extension_installed() && request_session_resource(&session).is_some() {
        let session_deep_link = session_deep_link(&session).map(|text| text.to_string());
        match open_session_with_bridge(&session) {
            Ok(()) => return Ok(()),
            Err(bridge_error) => {
                if session_deep_link.is_none() {
                    return open_agents_page(session.workspace_path.as_deref()).map_err(
                        |fallback_error| {
                            format!(
                                "Bridge session launch failed ({}); fallback failed ({})",
                                bridge_error, fallback_error
                            )
                        },
                    );
                }
            }
        }
    }

    if let Some(deep_link) = session_deep_link(&session) {
        match open_vscode_deep_link(&deep_link) {
            Ok(()) => return Ok(()),
            Err(exact_error) => {
                return open_agents_page(session.workspace_path.as_deref()).map_err(
                    |fallback_error| {
                        format!(
                            "Exact session launch failed ({}); fallback failed ({})",
                            exact_error, fallback_error
                        )
                    },
                );
            }
        }
    }

    open_agents_page(session.workspace_path.as_deref())
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn launch_handoff(request: HandoffLaunchRequest) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || launch_handoff_blocking(request))
        .await
        .map_err(|error| format!("Failed to wait for handoff launch task: {}", error))?
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn prepare_handoff_source_context(
    request: HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    tauri::async_runtime::spawn_blocking(move || prepare_handoff_source_context_blocking(request))
        .await
        .map_err(|error| format!("Failed to wait for handoff source context task: {}", error))?
}

pub fn prepare_handoff_source_context_blocking(
    request: HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    let provider = clean_option(request.provider.as_deref()).unwrap_or("unknown");
    if provider == "opencode" {
        return prepare_opencode_handoff_source_context(&request);
    }
    if provider == "antigravity" {
        return prepare_antigravity_handoff_source_context(&request);
    }
    if provider == "zcode" {
        return prepare_zcode_handoff_source_context(&request);
    }
    if provider == "chatgpt" {
        return prepare_chatgpt_handoff_source_context(&request);
    }

    Ok(HandoffSourceContext {
        provider: provider.to_string(),
        session_id: raw_request_session_id(request.id.as_deref()).map(str::to_string),
        primary_source_file: request
            .session_path
            .as_deref()
            .and_then(|path| clean_option(Some(path)))
            .map(str::to_string),
        inline_summary: None,
        message_count: 0,
        warning: None,
    })
}

/// 把完整记录窗口里已经拿到的 Markdown 存成接续来源文件，不再启动 Chrome 读一次。
pub fn save_chatgpt_markdown(id: &str, markdown: &str) -> Result<PathBuf, String> {
    let conversation_id = clean_option(Some(id))
        .and_then(chatgpt_thread_id_from_session_id)
        .ok_or_else(|| "Missing ChatGPT source conversation id".to_string())?;
    if markdown.trim().is_empty() {
        return Err("没有可导出的内容".to_string());
    }
    write_handoff_source_markdown("chatgpt", conversation_id, current_time_ms(), markdown)
}

/// ChatGPT 云端对话做接续来源：带着用户的登录读一次对话，导出成 Markdown，来源文件指向它。
/// 这一步会启动一次无窗口的 Chrome、访问一次 ChatGPT，不是纯读。
fn prepare_chatgpt_handoff_source_context(
    request: &HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    let conversation_id = clean_option(request.id.as_deref())
        .and_then(chatgpt_thread_id_from_session_id)
        .ok_or_else(|| "Missing ChatGPT source conversation id".to_string())?
        .to_string();
    let paths = chatgpt_paths_from_env().map_err(chatgpt_browser::chatgpt_access_error_text)?;
    let (transcript, path) =
        chatgpt_browser::export_chatgpt_conversation(&paths, &conversation_id)?;
    Ok(HandoffSourceContext {
        provider: "chatgpt".to_string(),
        session_id: Some(conversation_id),
        primary_source_file: Some(path_to_cli_string(&path)),
        inline_summary: None,
        message_count: transcript.message_count,
        warning: None,
    })
}

/// 命令行和接续导出让用户指定登录档和 Chrome 位置的办法：两个环境变量，
/// `AGENTWATCHER_CHATGPT_PROFILE` 和 `AGENTWATCHER_CHATGPT_CHROME`；没给就按默认顺序找。
fn chatgpt_paths_from_env(
) -> Result<chatgpt_browser::ChatgptBrowserPaths, chatgpt_browser::ChatgptAccessError> {
    let profile_dir = std::env::var("AGENTWATCHER_CHATGPT_PROFILE").ok();
    let chrome_path = std::env::var("AGENTWATCHER_CHATGPT_CHROME").ok();
    chatgpt_browser::resolve_chatgpt_paths(profile_dir.as_deref(), chrome_path.as_deref())
}

/// 从会话编号里取对话编号，只认 `chatgpt:` 开头的。
fn chatgpt_thread_id_from_session_id(id: &str) -> Option<&str> {
    let thread_id = id.trim().strip_prefix("chatgpt:")?.trim();
    (!thread_id.is_empty()).then_some(thread_id)
}

// ---------- 会话交接包（跨电脑打包传递） ----------
// 包结构：manifest.json + HANDOFF.md（短定位块）+ raw/（原始会话内容，全量）。
// 契约见 workflow/会话卡片右键打包整个会话跨电脑交接/contract.md。

const SESSION_PACKAGE_SCHEMA: &str = "agentwatcher-session-package/1";
/// `%TEMP%\AgentWatcher` 下 session-packages 与 handoff-sources 产物的保留期：
/// 导出动作时顺手清掉超过这个时长的旧文件（与 Windows 存储感知的临时文件口径一致）。
const AGENTWATCHER_TEMP_ARTIFACT_MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionPackageExport {
    path: String,
    clipboard_written: bool,
    file_count: u32,
    total_bytes: u64,
}

#[derive(Debug)]
struct SessionPackageEntry {
    zip_path: String,
    source_path: Option<String>,
    source_kind: &'static str,
    payload: SessionPackagePayload,
}

#[derive(Debug)]
enum SessionPackagePayload {
    /// 原始文件原样进包。
    File(PathBuf),
    /// .jsonl.zst 归档解压后的内容，zip 内用去掉 .zst 的文件名。
    ZstDecompressed(PathBuf),
    /// SQLite 行导出等生成内容。
    Bytes(Vec<u8>),
}

struct SessionPackageInfo {
    provider: String,
    session_id: String,
    title: String,
    workspace_path: String,
    exported_at_ms: u64,
    /// 工作区是 git 仓库时的代码锚点（repo/branch/head/uncommittedChanges/unpushedCommits）。
    /// 只记元数据，代码本体走 git 正交通道，不进包。
    git: Option<Value>,
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn export_session_package(
    request: HandoffSourceContextRequest,
) -> Result<SessionPackageExport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut export = export_session_package_blocking(&request)?;
        export.clipboard_written = copy_file_to_clipboard(Path::new(&export.path));
        if !export.clipboard_written {
            let _ = tauri_plugin_opener::reveal_item_in_dir(&export.path);
        }
        Ok(export)
    })
    .await
    .map_err(|error| format!("Failed to wait for session package task: {}", error))?
}

fn export_session_package_blocking(
    request: &HandoffSourceContextRequest,
) -> Result<SessionPackageExport, String> {
    let provider = clean_option(request.provider.as_deref())
        .ok_or_else(|| "Missing provider for session package".to_string())?;
    let session_id = clean_option(request.id.as_deref())
        .ok_or_else(|| "Missing session id for session package".to_string())?;
    let entries = collect_session_package_entries(request)?;
    let mut entries = entries;
    // 逐轮降智审计随包导出：复用会话分析的同一解析路径，纯元数据无正文；
    // 数据源没有逐轮数据（如 Copilot CLI）时不加这个文件。
    {
        let lifecycle = session_lifecycle(SessionLifecycleRequest {
            id: session_id.to_string(),
            provider: Some(provider.to_string()),
            session_path: request.session_path.clone(),
        });
        if !lifecycle.turn_audit.is_empty() {
            let mut audit_ndjson = String::new();
            for row in &lifecycle.turn_audit {
                if let Ok(line) = serde_json::to_string(row) {
                    audit_ndjson.push_str(&line);
                    audit_ndjson.push('\n');
                }
            }
            entries.push(SessionPackageEntry {
                zip_path: "audit/turns.ndjson".to_string(),
                source_path: None,
                source_kind: "turn-audit",
                payload: SessionPackagePayload::Bytes(audit_ndjson.into_bytes()),
            });
        }
    }
    let workspace_path = clean_option(request.workspace_path.as_deref())
        .unwrap_or("")
        .to_string();
    let info = SessionPackageInfo {
        provider: provider.to_string(),
        session_id: session_id.to_string(),
        title: clean_option(request.title.as_deref()).unwrap_or("").to_string(),
        git: session_package_git_anchor(&workspace_path),
        workspace_path,
        exported_at_ms: current_time_ms(),
    };
    let output_path = session_package_output_path(&info.provider, &info.session_id);
    let (file_count, total_bytes) = write_session_package_zip(&entries, &info, &output_path)?;
    cleanup_agentwatcher_temp_artifacts(current_time_ms());
    Ok(SessionPackageExport {
        path: path_to_string(&output_path),
        clipboard_written: false,
        file_count,
        total_bytes,
    })
}

/// 清理 `%TEMP%\AgentWatcher` 下 session-packages 与 handoff-sources 两个子目录里
/// 超过保留期的旧产物。只扫这两个目录，删除失败忽略，不影响调用方主流程。
fn cleanup_agentwatcher_temp_artifacts(now_ms: u64) {
    let base = env::temp_dir().join("AgentWatcher");
    for subdirectory in ["session-packages", "handoff-sources"] {
        cleanup_stale_files_under(&base.join(subdirectory), now_ms);
    }
}

/// 递归删除 root 下最后修改时间早于保留期的文件；目录保留，删除尽力而为。
fn cleanup_stale_files_under(root: &Path, now_ms: u64) {
    let deadline_ms = now_ms.saturating_sub(AGENTWATCHER_TEMP_ARTIFACT_MAX_AGE_MS);
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory_path) = pending.pop() {
        for entry in read_directory(&directory_path) {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                pending.push(entry_path);
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&entry);
            if modified_ms < deadline_ms {
                let _ = fs::remove_file(&entry_path);
            }
        }
    }
}

fn session_package_output_path(provider: &str, session_id: &str) -> PathBuf {
    let token = safe_file_name_token(&format!(
        "{}-{}-{}",
        provider,
        raw_request_session_id(Some(session_id)).unwrap_or(session_id),
        current_time_ms()
    ));
    env::temp_dir()
        .join("AgentWatcher")
        .join("session-packages")
        .join(format!("{}.zip", token))
}

/// 会话工作区是 git 仓库时，用只读 git 命令取代码锚点：远端、分支、HEAD、
/// 未提交修改数、未推送提交数。git 不存在或工作区不是仓库时返回 None，
/// 静默省略——锚点是增强信息，不构成打包的成败条件。
fn session_package_git_anchor(workspace_path: &str) -> Option<Value> {
    let workspace = PathBuf::from(workspace_path);
    if workspace_path.trim().is_empty() || !workspace.is_dir() {
        return None;
    }
    let run_git = |args: &[&str]| -> Option<String> {
        let mut command = Command::new("git");
        command.arg("-C").arg(&workspace).args(args).stdin(Stdio::null());
        // GUI 子系统进程拉起控制台程序必须带 CREATE_NO_WINDOW，否则每个
        // git 子进程都会闪一个终端窗口（用户实测打包时连续弹黑窗）。
        #[cfg(target_os = "windows")]
        {
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = command.output().ok()?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let head = run_git(&["rev-parse", "HEAD"])?;
    let branch = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|| "HEAD".to_string());
    let repo = run_git(&["config", "--get", "remote.origin.url"]);
    // -uno 跳过未跟踪文件：大仓库（如 UE 工程）上全量 status 可能秒级卡顿。
    let uncommitted = run_git(&["status", "--porcelain", "-uno"])
        .map(|text| text.lines().filter(|line| !line.trim().is_empty()).count())
        .unwrap_or(0);
    let unpushed = run_git(&["rev-list", "--count", "@{upstream}..HEAD"])
        .and_then(|text| text.parse::<u64>().ok());
    Some(json!({
        "repo": repo,
        "branch": branch,
        "head": head,
        "uncommittedChanges": uncommitted,
        "unpushedCommits": unpushed,
    }))
}

fn collect_session_package_entries(
    request: &HandoffSourceContextRequest,
) -> Result<Vec<SessionPackageEntry>, String> {
    let provider = clean_option(request.provider.as_deref())
        .ok_or_else(|| "Missing provider for session package".to_string())?;
    match provider {
        "claude" => claude_package_entries(request),
        "copilot" => copilot_package_entries(request),
        "copilot-cli" => {
            let key = package_session_key(request, "copilot-cli")?;
            copilot_cli_package_entries_from_env(request, &key)
        }
        "codex" => {
            let key = package_session_key(request, "codex")?;
            let codex_home = codex_home_path()
                .ok_or_else(|| "Missing USERPROFILE for Codex session package".to_string())?;
            codex_package_entries(&codex_home, &key)
        }
        "opencode" => {
            let key = raw_request_session_id(request.id.as_deref())
                .map(str::to_string)
                .or_else(|| {
                    request
                        .session_resource
                        .as_deref()
                        .and_then(opencode_session_id_from_resource)
                })
                .ok_or_else(|| "Missing OpenCode source session id".to_string())?;
            let db_path = opencode_db_path()
                .filter(|path| path.exists())
                .ok_or_else(|| "OpenCode database not found".to_string())?;
            sqlite_session_package_entries("opencode", &db_path, &key)
        }
        "zcode" => {
            let key = package_session_key(request, "zcode")?;
            let db_path = zcode_db_path()
                .filter(|path| path.exists())
                .ok_or_else(|| "ZCode database not found".to_string())?;
            sqlite_session_package_entries("zcode", &db_path, &key)
        }
        "workbuddy" => workbuddy_package_entries(request),
        "antigravity" => antigravity_package_entries(request),
        other => Err(format!("Unsupported session package provider: {}", other)),
    }
}

/// WorkBuddy 打包：正文是 projects/<工作区>/<会话 id>.jsonl 单文件，原样进包；
/// UI 传来的 sessionPath 缺失时按文件名在 projects 下重新定位（与 Claude 同款兜底）。
fn workbuddy_package_entries(
    request: &HandoffSourceContextRequest,
) -> Result<Vec<SessionPackageEntry>, String> {
    let key = package_session_key(request, "workbuddy")?;
    let path = clean_option(request.session_path.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            workbuddy_home_dir().map(|home| {
                locate_session_file_under(&home.join("projects"), &format!("{key}.jsonl"))
            })?
        })
        .ok_or_else(|| {
            format!(
                "WorkBuddy session file not found for {}; no {}.jsonl under ~/.workbuddy/projects",
                key, key
            )
        })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "WorkBuddy session file has no file name".to_string())?;
    Ok(vec![SessionPackageEntry {
        zip_path: format!("raw/workbuddy/{}", file_name),
        source_path: Some(path_to_string(&path)),
        source_kind: "file",
        payload: SessionPackagePayload::File(path),
    }])
}

fn package_session_key(request: &HandoffSourceContextRequest, provider: &str) -> Result<String, String> {
    let id = clean_option(request.id.as_deref())
        .ok_or_else(|| format!("Missing {} session id", provider))?;
    Ok(raw_request_session_id(Some(id))
        .map(str::to_string)
        .unwrap_or_else(|| id.trim().to_string()))
}

fn codex_home_path() -> Option<PathBuf> {
    user_home().map(|profile| profile.join(".codex"))
}

fn claude_package_entries(request: &HandoffSourceContextRequest) -> Result<Vec<SessionPackageEntry>, String> {
    let key = package_session_key(request, "claude")?;
    let path = clean_option(request.session_path.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| locate_claude_session_file(&key))
        .ok_or_else(|| {
            format!(
                "Claude session file not found for {}; no {}*.jsonl under ~/.claude/projects",
                key, key
            )
        })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "Claude session file has no file name".to_string())?;
    Ok(vec![SessionPackageEntry {
        zip_path: format!("raw/claude/{}", file_name),
        source_path: Some(path_to_string(&path)),
        source_kind: "file",
        payload: SessionPackagePayload::File(path),
    }])
}

/// UI 传来的 sessionPath 可能缺失（waiting 快照、DOM 兜底、sessions-index 无路径条目）：
/// 按 <会话id>.jsonl 的文件名在 ~/.claude/projects 下重新定位，取修改时间最新的一条。
fn locate_claude_session_file(key: &str) -> Option<PathBuf> {
    let user_profile_path = user_home()?;
    let projects_root = PathBuf::from(user_profile_path).join(".claude").join("projects");
    locate_session_file_under(&projects_root, &format!("{}.jsonl", key))
}

/// 在 root 下递归找与 file_name 同名（大小写不敏感）的文件，多命中取修改时间最新。
fn locate_session_file_under(root: &Path, file_name: &str) -> Option<PathBuf> {
    let expected = file_name.to_ascii_lowercase();
    let mut best: Option<(PathBuf, u64)> = None;
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory_path) = pending.pop() {
        for entry in read_directory(&directory_path) {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                pending.push(entry_path);
                continue;
            }
            let matches = entry_path
                .file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase() == expected)
                .unwrap_or(false);
            if !matches {
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&entry);
            if best.as_ref().is_none_or(|(_, current)| modified_ms > *current) {
                best = Some((entry_path, modified_ms));
            }
        }
    }
    best.map(|(path, _)| path)
}

fn copilot_package_entries(request: &HandoffSourceContextRequest) -> Result<Vec<SessionPackageEntry>, String> {
    let key = package_session_key(request, "copilot")?;
    let path = clean_option(request.session_path.as_deref())
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| locate_copilot_chat_session_file(&key))
        .ok_or_else(|| {
            format!(
                "Copilot session file not found for {}; no chatSessions/{}.jsonl in workspaceStorage",
                key, key
            )
        })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| "Copilot session file has no file name".to_string())?;
    let mut entries = vec![SessionPackageEntry {
        zip_path: format!("raw/copilot/chat-session/{}", file_name),
        source_path: Some(path_to_string(&path)),
        source_kind: "file",
        payload: SessionPackagePayload::File(path.clone()),
    }];
    if let Some(transcript_path) = copilot_transcript_path(&path) {
        if transcript_path.is_file() {
            let transcript_name = transcript_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| file_name.clone());
            entries.push(SessionPackageEntry {
                zip_path: format!("raw/copilot/transcript/{}", transcript_name),
                source_path: Some(path_to_string(&transcript_path)),
                source_kind: "file",
                payload: SessionPackagePayload::File(transcript_path),
            });
        }
    }
    Ok(entries)
}

/// 同一 thread id 的全部 rollout 片段：sessions 目录的活跃链 + archived_sessions
/// 的归档副本（.jsonl 与 .jsonl.zst），按修改时间从旧到新，zip 内按来源分目录。
fn codex_package_entries(codex_home: &Path, thread_id: &str) -> Result<Vec<SessionPackageEntry>, String> {
    let mut fragments: Vec<(PathBuf, bool)> = Vec::new();
    for (root, archived) in [
        (codex_home.join("sessions"), false),
        (codex_home.join("archived_sessions"), true),
    ] {
        let mut pending = vec![root];
        while let Some(directory_path) = pending.pop() {
            for entry in read_directory(&directory_path) {
                let entry_path = entry.path();
                if entry_path.is_dir() {
                    pending.push(entry_path);
                    continue;
                }
                let is_zst = has_extension(&entry_path, "zst");
                if !has_extension(&entry_path, "jsonl") && !is_zst {
                    continue;
                }
                if codex_rollout_session_id_candidates(&entry_path)
                    .iter()
                    .any(|candidate| candidate == thread_id)
                {
                    fragments.push((entry_path, archived));
                }
            }
        }
    }
    if fragments.is_empty() {
        return Err(format!(
            "No local Codex rollout files for session {}; this thread has no local transcript to package",
            thread_id
        ));
    }
    fragments.sort_by_key(|(path, _)| {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0)
    });

    let mut entries = Vec::new();
    for (path, archived) in fragments {
        let is_zst = has_extension(&path, "zst");
        let mut file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_zst {
            file_name = file_name
                .strip_suffix(".zst")
                .map(str::to_string)
                .unwrap_or(file_name);
        }
        let source_kind = if is_zst { "zst-decompressed" } else { "file" };
        let bucket = if archived { "archived" } else { "sessions" };
        if file_name.trim().is_empty() {
            continue;
        }
        entries.push(SessionPackageEntry {
            zip_path: format!("raw/codex/{}/{}", bucket, file_name),
            source_path: Some(path_to_string(&path)),
            source_kind,
            payload: if is_zst {
                SessionPackagePayload::ZstDecompressed(path)
            } else {
                SessionPackagePayload::File(path)
            },
        });
    }
    Ok(entries)
}

fn copilot_cli_package_entries_from_env(
    request: &HandoffSourceContextRequest,
    session_key: &str,
) -> Result<Vec<SessionPackageEntry>, String> {
    let mut db_candidates: Vec<PathBuf> = Vec::new();
    if let Some(db_path) = clean_option(request.session_path.as_deref()) {
        let path = PathBuf::from(db_path);
        if path.is_file() {
            db_candidates.push(path);
        }
    }
    for path in copilot_cli_session_store_paths() {
        if !db_candidates.contains(&path) {
            db_candidates.push(path);
        }
    }
    for db_path in db_candidates {
        let Ok(connection) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let _ = connection.busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
        let _ = connection.pragma_update(None, "query_only", "ON");
        if sqlite_table_has_row(&connection, "sessions", session_key) {
            return copilot_cli_package_entries_from_connection(&connection, session_key);
        }
    }
    Err(format!(
        "Copilot CLI session {} not found in any session store",
        session_key
    ))
}

fn copilot_cli_package_entries_from_connection(
    connection: &Connection,
    session_key: &str,
) -> Result<Vec<SessionPackageEntry>, String> {
    let session_dump = dump_sqlite_rows_as_ndjson(
        connection,
        "select * from sessions where id = ?1 limit 1",
        vec![session_key.to_string()],
    )?;
    if session_dump.is_empty() {
        return Err(format!("Copilot CLI session {} not found", session_key));
    }
    let turns_dump = dump_sqlite_rows_as_ndjson(
        connection,
        "select * from turns where session_id = ?1 order by turn_index asc, id asc",
        vec![session_key.to_string()],
    )?;
    Ok(vec![
        SessionPackageEntry {
            zip_path: "raw/copilot-cli/session.ndjson".to_string(),
            source_path: None,
            source_kind: "sqlite-export",
            payload: SessionPackagePayload::Bytes(session_dump),
        },
        SessionPackageEntry {
            zip_path: "raw/copilot-cli/turns.ndjson".to_string(),
            source_path: None,
            source_kind: "sqlite-export",
            payload: SessionPackagePayload::Bytes(turns_dump),
        },
    ])
}

/// OpenCode / ZCode：session 行 + message/part 全量行导出为 NDJSON。
fn sqlite_session_package_entries(
    provider: &str,
    db_path: &Path,
    session_key: &str,
) -> Result<Vec<SessionPackageEntry>, String> {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Failed to open {} database: {}", provider, error))?;
    let _ = connection.busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");
    sqlite_session_package_entries_from_connection(provider, &connection, session_key)
}

fn sqlite_session_package_entries_from_connection(
    provider: &str,
    connection: &Connection,
    session_key: &str,
) -> Result<Vec<SessionPackageEntry>, String> {
    if !sqlite_table_has_row(connection, "session", session_key) {
        return Err(format!("Session {} not found in {} database", session_key, provider));
    }
    let session_dump = dump_sqlite_rows_as_ndjson(
        connection,
        "select * from session where id = ?1 limit 1",
        vec![session_key.to_string()],
    )?;
    let messages_dump = dump_sqlite_rows_as_ndjson(
        connection,
        "select * from message where session_id = ?1 order by time_created asc, time_updated asc, id asc",
        vec![session_key.to_string()],
    )?;
    let parts_dump = dump_sqlite_rows_as_ndjson(
        connection,
        "select * from part where session_id = ?1 order by time_created asc, time_updated asc, id asc",
        vec![session_key.to_string()],
    )?;
    Ok(vec![
        SessionPackageEntry {
            zip_path: format!("raw/{}/session.ndjson", provider),
            source_path: None,
            source_kind: "sqlite-export",
            payload: SessionPackagePayload::Bytes(session_dump),
        },
        SessionPackageEntry {
            zip_path: format!("raw/{}/messages.ndjson", provider),
            source_path: None,
            source_kind: "sqlite-export",
            payload: SessionPackagePayload::Bytes(messages_dump),
        },
        SessionPackageEntry {
            zip_path: format!("raw/{}/parts.ndjson", provider),
            source_path: None,
            source_kind: "sqlite-export",
            payload: SessionPackagePayload::Bytes(parts_dump),
        },
    ])
}

fn sqlite_table_has_row(connection: &Connection, table: &str, session_key: &str) -> bool {
    connection
        .query_row(
            &format!("select 1 from {} where id = ?1 limit 1", table),
            rusqlite::params![session_key],
            |_| Ok(()),
        )
        .is_ok()
}

fn dump_sqlite_rows_as_ndjson(
    connection: &Connection,
    sql: &str,
    params: Vec<String>,
) -> Result<Vec<u8>, String> {
    let mut statement = connection
        .prepare(sql)
        .map_err(|error| format!("Failed to prepare package export query: {}", error))?;
    let column_names = statement
        .column_names()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut rows = statement
        .query(rusqlite::params_from_iter(params.iter()))
        .map_err(|error| format!("Failed to run package export query: {}", error))?;
    let mut output = String::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| format!("Failed to read package export row: {}", error))?
    {
        let mut object = serde_json::Map::new();
        for (index, name) in column_names.iter().enumerate() {
            let value = row
                .get_ref(index)
                .map_err(|error| format!("Failed to read package export column: {}", error))?;
            object.insert(name.clone(), sqlite_value_to_json(value));
        }
        output.push_str(
            &serde_json::to_string(&Value::Object(object))
                .map_err(|error| format!("Failed to serialize package export row: {}", error))?,
        );
        output.push('\n');
    }
    Ok(output.into_bytes())
}

fn sqlite_value_to_json(value: rusqlite::types::ValueRef<'_>) -> Value {
    match value {
        rusqlite::types::ValueRef::Null => Value::Null,
        rusqlite::types::ValueRef::Integer(number) => Value::from(number),
        rusqlite::types::ValueRef::Real(number) => Value::from(number),
        rusqlite::types::ValueRef::Text(text) => {
            Value::from(String::from_utf8_lossy(text).into_owned())
        }
        rusqlite::types::ValueRef::Blob(bytes) => Value::from(hex_encode_bytes(bytes)),
    }
}

fn hex_encode_bytes(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push_str(&format!("{:02x}", byte));
    }
    output
}

/// 写交接包：HANDOFF.md + raw 条目 + manifest.json（最后写，含逐文件 SHA256）。
/// 先写 .tmp 再原子替换，失败不产出半截 zip。
fn write_session_package_zip(
    entries: &[SessionPackageEntry],
    info: &SessionPackageInfo,
    output_path: &Path,
) -> Result<(u32, u64), String> {
    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Failed to create session package directory: {}", error))?;
    }
    let temp_path = output_path.with_extension("zip.tmp");
    let file = File::create(&temp_path)
        .map_err(|error| format!("Failed to create session package file: {}", error))?;
    let mut zip_writer = ZipWriter::new(std::io::BufWriter::new(file));
    let zip_options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);

    let mut file_records: Vec<Value> = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut write_error: Option<String> = None;

    let handoff_markdown = render_session_package_handoff(entries, info, &[]);
    if let Err(error) = zip_writer.start_file("HANDOFF.md", zip_options) {
        write_error = Some(format!("Failed to write HANDOFF.md: {}", error));
    } else if let Err(error) = zip_writer.write_all(handoff_markdown.as_bytes()) {
        write_error = Some(format!("Failed to write HANDOFF.md: {}", error));
    }

    if write_error.is_none() {
        let readme_markdown = render_session_package_readme(&info.provider);
        if let Err(error) = zip_writer.start_file("README.md", zip_options) {
            write_error = Some(format!("Failed to write README.md: {}", error));
        } else if let Err(error) = zip_writer.write_all(readme_markdown.as_bytes()) {
            write_error = Some(format!("Failed to write README.md: {}", error));
        }
    }

    for entry in entries {
        if write_error.is_some() {
            break;
        }
        let mut payload_reader: Box<dyn Read> = match &entry.payload {
            SessionPackagePayload::File(path) => match File::open(path) {
                Ok(file) => Box::new(std::io::BufReader::new(file)),
                Err(error) => {
                    write_error = Some(format!(
                        "Failed to read source file {}: {}",
                        path.display(),
                        error
                    ));
                    break;
                }
            },
            SessionPackagePayload::ZstDecompressed(path) => match File::open(path)
                .map_err(|error| error.to_string())
                .and_then(|file| {
                    ruzstd::decoding::StreamingDecoder::new(file)
                        .map_err(|error| error.to_string())
                })
            {
                Ok(decoder) => Box::new(decoder),
                Err(error) => {
                    write_error = Some(format!(
                        "Failed to decompress archived source {}: {}",
                        path.display(),
                        error
                    ));
                    break;
                }
            },
            SessionPackagePayload::Bytes(data) => Box::new(std::io::Cursor::new(data.clone())),
        };

        if let Err(error) = zip_writer.start_file(entry.zip_path.clone(), zip_options) {
            write_error = Some(format!("Failed to write package entry: {}", error));
            break;
        }
        let mut hasher = Sha256::new();
        let mut byte_count: u64 = 0;
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            match payload_reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read_bytes) => {
                    hasher.update(&buffer[..read_bytes]);
                    byte_count += read_bytes as u64;
                    if let Err(error) = zip_writer.write_all(&buffer[..read_bytes]) {
                        write_error = Some(format!("Failed to write package entry: {}", error));
                        break;
                    }
                }
                Err(error) => {
                    write_error = Some(format!(
                        "Failed to read package source {}: {}",
                        entry.zip_path, error
                    ));
                    break;
                }
            }
            if write_error.is_some() {
                break;
            }
        }
        if write_error.is_some() {
            break;
        }
        total_bytes += byte_count;
        file_records.push(json!({
            "path": entry.zip_path,
            "bytes": byte_count,
            "sha256": format!("{:x}", hasher.finalize()),
            "sourceKind": entry.source_kind,
            "sourcePath": entry.source_path.clone().unwrap_or_default(),
        }));
    }

    if write_error.is_none() {
        let manifest = build_session_package_manifest(entries, info, &file_records);
        let manifest_text = serde_json::to_string_pretty(&manifest)
            .map_err(|error| format!("Failed to serialize manifest: {}", error))?;
        if let Err(error) = zip_writer.start_file("manifest.json", zip_options) {
            write_error = Some(format!("Failed to write manifest.json: {}", error));
        } else if let Err(error) = zip_writer.write_all(manifest_text.as_bytes()) {
            write_error = Some(format!("Failed to write manifest.json: {}", error));
        }
    }

    if let Some(error) = write_error {
        drop(zip_writer);
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    zip_writer
        .finish()
        .map_err(|error| format!("Failed to finalize session package: {}", error))?;
    if output_path.exists() {
        fs::remove_file(output_path)
            .map_err(|error| format!("Failed to replace session package: {}", error))?;
    }
    fs::rename(&temp_path, output_path)
        .map_err(|error| format!("Failed to finalize session package: {}", error))?;
    Ok((entries.len() as u32, total_bytes))
}

fn build_session_package_manifest(
    _entries: &[SessionPackageEntry],
    info: &SessionPackageInfo,
    file_records: &[Value],
) -> Value {
    json!({
        "schema": SESSION_PACKAGE_SCHEMA,
        "provider": info.provider,
        "sessionId": info.session_id,
        "title": info.title,
        "workspacePath": info.workspace_path,
        "git": info.git,
        "exportedAtMs": info.exported_at_ms,
        "exportedAt": format_utc_timestamp_ms(info.exported_at_ms),
        "exportedBy": format!("AgentWatcher {}", env!("CARGO_PKG_VERSION")),
        "files": file_records,
    })
}

/// HANDOFF.md 只放定位块（用户拍板：不额外携带上下文，细节读 raw/ 原始文件）。
fn render_session_package_handoff(
    entries: &[SessionPackageEntry],
    info: &SessionPackageInfo,
    _file_records: &[Value],
) -> String {
    let mut lines = vec![
        "# 会话交接包".to_string(),
        String::new(),
        format!("- 会话提供方：{}", info.provider),
        format!("- 会话 ID：{}", info.session_id),
        format!("- 标题：{}", info.title),
        format!("- 工作区：{}", info.workspace_path),
    ];
    if let Some(anchor_line) = session_package_git_anchor_line(&info.git) {
        lines.push(anchor_line);
    }
    lines.push(format!(
        "- 导出时间：{}（AgentWatcher {}）",
        format_utc_timestamp_ms(info.exported_at_ms),
        env!("CARGO_PKG_VERSION")
    ));
    lines.push(String::new());
    lines.push("## 文件清单".to_string());
    for entry in entries {
        let source_note = match entry.source_kind {
            "zst-decompressed" => "（zst 归档解压）",
            "sqlite-export" => "（SQLite 表全量导出）",
            _ => "（原始文件）",
        };
        lines.push(format!("- {}{}", entry.zip_path, source_note));
    }
    lines.push(String::new());
    lines.push("> 注意：包内含完整对话正文，请只发给信任的对象。".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// HANDOFF 里的代码锚点一行：接替方据此知道对话对着哪个提交；代码本体走 git，不在包里。
fn session_package_git_anchor_line(git: &Option<Value>) -> Option<String> {
    let git = git.as_ref()?;
    let head = git.get("head").and_then(Value::as_str).unwrap_or("");
    if head.is_empty() {
        return None;
    }
    let repo = git
        .get("repo")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or("（无远端）");
    let branch = git.get("branch").and_then(Value::as_str).unwrap_or("HEAD");
    let head_short = &head[..head.len().min(10)];
    let mut line = format!("- 代码锚点：{} @ {}（{}）", repo, branch, head_short);
    if let Some(unpushed) = git.get("unpushedCommits").and_then(Value::as_u64) {
        if unpushed > 0 {
            line.push_str(&format!("，{} 个未推送提交", unpushed));
        }
    }
    Some(line)
}

/// README.md 只讲数据格式，不含会话正文（契约决策 7：外部评审实证跨 agent 需要格式说明）。
fn render_session_package_readme(provider: &str) -> String {
    let mut text = String::from(
        concat!(
            "# AgentWatcher 会话交接包\n\n",
            "这是某个 AI 助手会话在导出时刻的完整快照，给另一台电脑上的人或 agent 阅读。\n\n",
            "## 包结构\n\n",
            "- `HANDOFF.md`：定位块（会话 ID、工作区、代码锚点、文件清单）。\n",
            "- `manifest.json`：元数据与逐文件 SHA256，`exportedAt` 即快照时刻，会话此后继续的话以重新导出的包为准。\n",
            "- `README.md`：本文件。\n",
            "- `raw/`：原始会话数据，全量。\n\n",
            "## raw/ 里是什么（按来源）\n\n",
            "- Claude / Copilot：原始 JSONL 原样（Copilot 另带 transcripts 覆盖文件）。\n",
            "- Codex：同 thread 的全部 rollout 片段；`archived/` 下是 `.jsonl.zst` 归档解压后的内容。\n",
            "- OpenCode / ZCode / Copilot CLI：SQLite 表行的 NDJSON 导出，每行一个 JSON 对象即一行表记录。",
        ),
    );
    if ["opencode", "zcode", "copilot-cli"].contains(&provider) {
        text.push_str("其中 `data` 列是字符串化的 JSON，需要二次解析。");
    }
    text.push_str(concat!(
        "\n\n## 校验\n\n",
        "`manifest.json` 的 `files[].sha256` 可与解包后文件比对，例如：\n",
        "`certutil -hashfile <文件> SHA256`（Windows）。\n",
    ));
    text
}

/// epoch 毫秒 → "YYYY-MM-DD HH:MM:SS UTC"，避免为此引 chrono；天数换算复用 civil_from_days。
fn format_utc_timestamp_ms(ms: u64) -> String {
    let seconds = ms / 1000;
    let days = (seconds / 86_400) as i64;
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        year,
        month,
        day,
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

/// 把单个文件以 CF_HDROP 写进系统剪贴板：IM/资源管理器里 Ctrl+V 直接粘贴出发送。
/// 失败返回 false，由调用方退回"显示路径 + 揭示位置"。
#[cfg(target_os = "windows")]
fn copy_file_to_clipboard(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GlobalFree, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };

    #[repr(C)]
    struct DropFiles {
        file_list_offset: u32,
        drop_point_x: i32,
        drop_point_y: i32,
        fake_client_area: i32,
        wide_chars: i32,
    }

    const CF_HDROP: u32 = 15;
    const CLIPBOARD_OPEN_ATTEMPTS: usize = 8;

    let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let header_size = std::mem::size_of::<DropFiles>();
    let total_bytes = header_size + (wide_path.len() + 1) * 2;

    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, total_bytes);
        if handle.is_null() {
            return false;
        }
        let base = GlobalLock(handle) as *mut u8;
        if base.is_null() {
            let _ = GlobalFree(handle);
            return false;
        }
        std::ptr::write_bytes(base, 0, total_bytes);
        (base as *mut DropFiles).write(DropFiles {
            file_list_offset: header_size as u32,
            drop_point_x: 0,
            drop_point_y: 0,
            fake_client_area: 0,
            wide_chars: 1,
        });
        std::ptr::copy_nonoverlapping(
            wide_path.as_ptr(),
            base.add(header_size) as *mut u16,
            wide_path.len(),
        );
        let _ = GlobalUnlock(handle);

        let mut opened = false;
        for _ in 0..CLIPBOARD_OPEN_ATTEMPTS {
            if OpenClipboard(HWND::default()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !opened {
            let _ = GlobalFree(handle);
            return false;
        }
        let data_handle = if EmptyClipboard() != 0 {
            SetClipboardData(CF_HDROP, handle as windows_sys::Win32::Foundation::HANDLE)
        } else {
            std::ptr::null_mut()
        };
        let succeeded = !data_handle.is_null();
        if !succeeded {
            let _ = GlobalFree(handle);
        }
        let _ = CloseClipboard();
        succeeded
    }
}

#[cfg(not(target_os = "windows"))]
fn copy_file_to_clipboard(path: &Path) -> bool {
    // macOS：把文件以 POSIX file 写进剪贴板（Finder/IM 可直接 Cmd+V 粘贴出发送），
    // 对齐 Windows CF_HDROP 的语义。失败由调用方走 reveal-in-Finder 降级。
    let Some(path_text) = path.to_str() else {
        return false;
    };
    let mut command = Command::new("osascript");
    command.args([
        "-e",
        &format!(
            "set the clipboard to (POSIX file {})",
            applescript_string(path_text)
        ),
    ]);
    spawn_hidden(command)
        .map(|_| true)
        .unwrap_or(false)
}


#[cfg(feature = "gui")]
fn launch_handoff_blocking(request: HandoffLaunchRequest) -> Result<(), String> {
    let mode = clean_option(Some(request.mode.as_str()))
        .ok_or_else(|| "Missing handoff launch mode".to_string())?;
    let workspace_path = clean_option(request.workspace_path.as_deref())
        .ok_or_else(|| "Missing target workspace path".to_string())?;
    let target = resolve_workspace_launch_target(workspace_path)?;
    let wait_for_ack = request.wait_for_ack.unwrap_or(true);

    match mode {
        "agents" => open_vscode_command_in_workspace(
            &target.argument_path,
            "workbench.action.chat.openNewSessionEditor.local",
            true,
            wait_for_ack,
        ),
        "code-chat" => open_vscode_command_in_workspace(
            &target.argument_path,
            "workbench.action.chat.openNewSessionEditor.copilotcli",
            true,
            wait_for_ack,
        ),
        "claude-panel" => open_vscode_command_in_workspace(
            &target.argument_path,
            "claude-vscode.editor.open",
            true,
            wait_for_ack,
        ),
        "codex-app" => {
            let prompt = clean_option(request.prompt.as_deref())
                .ok_or_else(|| "Missing handoff prompt".to_string())?;
            launch_codex_handoff(&target.argument_path, prompt).map(|_| ())
        }
        "opencode-cli" => {
            let prompt = clean_option(request.prompt.as_deref())
                .ok_or_else(|| "Missing handoff prompt".to_string())?;
            launch_opencode_handoff(&target.argument_path, prompt).map(|_| ())
        }
        other => Err(format!("Unsupported handoff launch mode: {}", other)),
    }
}

fn resolve_workspace_launch_target(workspace_path: &str) -> Result<WorkspaceLaunchTarget, String> {
    let raw_path = PathBuf::from(workspace_path);
    if !raw_path.is_absolute() {
        return Err("Target workspace path must be absolute".to_string());
    }

    let canonical_path = fs::canonicalize(&raw_path)
        .map_err(|error| format!("Target workspace path is not accessible: {}", error))?;

    if canonical_path.is_dir() {
        return Ok(WorkspaceLaunchTarget {
            argument_path: path_to_cli_string(&canonical_path),
        });
    }

    let is_code_workspace = canonical_path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case("code-workspace"))
        .unwrap_or(false);

    if canonical_path.is_file() && is_code_workspace {
        return Ok(WorkspaceLaunchTarget {
            argument_path: path_to_cli_string(&canonical_path),
        });
    }

    Err("Target workspace path must be a folder or .code-workspace file".to_string())
}

fn path_to_cli_string(path: &Path) -> String {
    let path_text = path.to_string_lossy().into_owned();
    #[cfg(target_os = "windows")]
    {
        if let Some(stripped) = path_text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{}", stripped);
        }
        if let Some(stripped) = path_text.strip_prefix(r"\\?\") {
            return stripped.to_string();
        }
    }
    path_text
}

#[cfg(feature = "gui")]
fn open_vscode_command_in_workspace(
    workspace_path: &str,
    command: &str,
    insert_prompt: bool,
    wait_for_ack: bool,
) -> Result<(), String> {
    ensure_bridge_command_route_available()?;
    let ack_target = if insert_prompt && wait_for_ack {
        Some(create_handoff_ack_target()?)
    } else {
        None
    };
    open_workspace_in_new_window(workspace_path)?;

    let command_link = if insert_prompt {
        if let Some((ack_path, ack_token)) = ack_target.as_ref() {
            bridge_handoff_link(command, Some(ack_path.as_path()), Some(ack_token.as_str()))
        } else {
            bridge_handoff_link(command, None, None)
        }
    } else {
        bridge_command_link(command)
    };

    std::thread::sleep(Duration::from_millis(450));
    open_vscode_deep_link(&command_link)?;

    if let Some((ack_path, ack_token)) = ack_target {
        wait_for_handoff_ack(&ack_path, &ack_token)?;
    }

    Ok(())
}

fn create_handoff_ack_target() -> Result<(PathBuf, String), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("System clock error: {}", error))?
        .as_millis();
    let token = format!("{}-{}", std::process::id(), now);
    let dir = env::temp_dir().join("AgentWatcher").join("handoff-acks");
    fs::create_dir_all(&dir)
        .map_err(|error| format!("Failed to prepare handoff ack directory: {}", error))?;
    Ok((dir.join(format!("{}.json", token)), token))
}

fn wait_for_handoff_ack(ack_path: &Path, token: &str) -> Result<(), String> {
    wait_for_bridge_ack(
        ack_path,
        token,
        Duration::from_secs(8),
        "handoff prompt insertion",
    )
}

fn wait_for_session_open_ack(ack_path: &Path, token: &str) -> Result<(), String> {
    wait_for_bridge_ack(ack_path, token, Duration::from_secs(5), "session open")
}

fn wait_for_bridge_ack(
    ack_path: &Path,
    token: &str,
    timeout: Duration,
    action_label: &str,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        if ack_path.exists() {
            let text = fs::read_to_string(ack_path)
                .map_err(|error| format!("Failed to read bridge acknowledgement: {}", error))?;
            let ack: HandoffAck = serde_json::from_str(&text)
                .map_err(|error| format!("Invalid bridge acknowledgement: {}", error))?;

            if ack.token.as_deref() != Some(token) {
                return Err("Bridge acknowledgement token mismatch".to_string());
            }

            let _ = fs::remove_file(ack_path);
            if ack.ok {
                return Ok(());
            }

            return Err(ack
                .message
                .filter(|message| !message.trim().is_empty())
                .unwrap_or_else(|| format!("VS Code Bridge reported {} failure", action_label)));
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    Err(format!(
        "VS Code Bridge did not confirm {} before timeout",
        action_label
    ))
}

fn bridge_session_open_error_should_retry(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("workspace mismatch")
        || lower.contains("target workspace")
        || lower.contains("session open before timeout")
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_todo_state() -> Result<Value, String> {
    let path = todo_state_path()?;
    read_todo_state_from_path(&path)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn save_todo_state(state: Value) -> Result<(), String> {
    let path = todo_state_path()?;
    write_todo_state_to_path(&path, &state)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn scan_plugins() -> Result<plugin_catalog::AwPluginCatalogSnapshot, String> {
    let (mount_store, installed_root) = plugin_catalog_paths()?;
    let mut snapshot = plugin_catalog::scan_catalog(&mount_store, &installed_root);
    let state_path = plugin_state_path()?;
    for plugin in &mut snapshot.plugins {
        plugin.enabled =
            plugin_state::get_plugin_runtime_state(&state_path, &plugin.descriptor.name)?.enabled;
    }
    Ok(snapshot)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn mount_plugin(plugin_path: String) -> Result<plugin_catalog::AwDiscoveredPlugin, String> {
    let path = PathBuf::from(plugin_path.trim());
    let (mount_store, _) = plugin_catalog_paths()?;
    let plugin = plugin_catalog::mount_plugin(&mount_store, &path)?;
    plugin_state::record_plugin_audit(
        &plugin_state_path()?,
        &plugin.descriptor.name,
        "mount",
        Some(format!("mounted external plugin from {}", plugin.root_path)),
    )?;
    Ok(plugin)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn unmount_plugin(plugin_name: String) -> Result<bool, String> {
    ensure_plugin_exists(&plugin_name)?;
    let (mount_store, _) = plugin_catalog_paths()?;
    let changed = plugin_catalog::unmount_plugin(&mount_store, &plugin_name)?;
    if changed {
        plugin_state::record_plugin_audit(
            &plugin_state_path()?,
            &plugin_name,
            "unmount",
            Some("unmounted external plugin".to_string()),
        )?;
    }
    Ok(changed)
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn invoke_plugin_command(
    request: plugin_catalog::AwPluginInvokeRequest,
) -> Result<plugin_catalog::AwPluginInvokeResponse, String> {
    ensure_plugin_enabled(&request.plugin_name)?;
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = scan_plugin_catalog()?;
        let plugin = plugin_catalog::find_plugin(&snapshot, &request.plugin_name)?;
        plugin_catalog::invoke_plugin(plugin, &request)
    })
    .await
    .map_err(|error| format!("failed to wait for plugin command: {error}"))?
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_plugin_runtime_state(
    plugin_name: String,
) -> Result<plugin_state::AwPluginRuntimeState, String> {
    ensure_plugin_exists(&plugin_name)?;
    let path = plugin_state_path()?;
    plugin_state::get_plugin_runtime_state(&path, &plugin_name)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn set_plugin_enabled(
    plugin_name: String,
    enabled: bool,
) -> Result<plugin_state::AwPluginRuntimeState, String> {
    ensure_plugin_exists(&plugin_name)?;
    let path = plugin_state_path()?;
    plugin_state::set_plugin_enabled(
        &path,
        &plugin_name,
        enabled,
        Some("设置面板插件开关".to_string()),
    )
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_orchestration_status() -> Result<orchestration::AwOrchestrationStatus, String> {
    let current_dir = env::current_dir()
        .map_err(|error| format!("Failed to determine AgentWatcher runtime directory: {error}"))?;
    orchestration::get_orchestration_status(&current_dir)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DebugRuntimeState {
    silent_debug: bool,
}

fn agentwatcher_silent_debug_enabled() -> bool {
    env::var("AGENTWATCHER_DEBUG_SILENT")
        .ok()
        .map(|value| {
            let normalized = value.trim().to_ascii_lowercase();
            matches!(normalized.as_str(), "1" | "true" | "yes" | "on")
        })
        .unwrap_or(false)
}

#[cfg(feature = "gui")]
#[tauri::command]
fn get_debug_runtime_state() -> DebugRuntimeState {
    DebugRuntimeState {
        silent_debug: agentwatcher_silent_debug_enabled(),
    }
}

fn ensure_plugin_exists(plugin_name: &str) -> Result<(), String> {
    let snapshot = scan_plugin_catalog()?;
    plugin_catalog::find_plugin(&snapshot, plugin_name).map(|_| ())
}

fn ensure_plugin_enabled(plugin_name: &str) -> Result<(), String> {
    let path = plugin_state_path()?;
    let state = plugin_state::get_plugin_runtime_state(&path, plugin_name)?;
    if state.enabled {
        Ok(())
    } else {
        Err(format!("Plugin is disabled: {plugin_name}"))
    }
}

fn plugin_state_path() -> Result<PathBuf, String> {
    let appdata = app_data_root().ok_or_else(|| {
        "无法定位应用数据目录（APPDATA / HOME 都不可用）；插件状态无法存取".to_string()
    })?;
    Ok(plugin_state::plugin_state_path_from_appdata(&appdata))
}

fn plugin_catalog_paths() -> Result<(PathBuf, PathBuf), String> {
    let appdata = app_data_root().ok_or_else(|| {
        "无法定位应用数据目录（APPDATA / HOME 都不可用）；插件挂载无法存取".to_string()
    })?;
    let localappdata = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| appdata.clone());
    Ok((
        plugin_catalog::mount_store_path_from_appdata(&appdata),
        plugin_catalog::installed_plugin_root_from_localappdata(&localappdata),
    ))
}

fn scan_plugin_catalog() -> Result<plugin_catalog::AwPluginCatalogSnapshot, String> {
    let (mount_store, installed_root) = plugin_catalog_paths()?;
    Ok(plugin_catalog::scan_catalog(&mount_store, &installed_root))
}

fn todo_state_path() -> Result<PathBuf, String> {
    let appdata = app_data_root().ok_or_else(|| {
        "无法定位应用数据目录（APPDATA / HOME 都不可用）；todo 状态无法存取".to_string()
    })?;
    Ok(todo_state_path_from_appdata(&appdata))
}

fn todo_state_path_from_appdata(appdata: &Path) -> PathBuf {
    appdata.join("AgentWatcher").join("todos.v1.json")
}

fn default_todo_state() -> Value {
    serde_json::json!({
        "version": 1,
        "workspaces": {}
    })
}

fn read_todo_state_from_path(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(default_todo_state());
    }

    let text = fs::read_to_string(path)
        .map_err(|error| format!("Failed to read todo state: {}", error))?;
    if text.trim().is_empty() {
        return Ok(default_todo_state());
    }

    serde_json::from_str(&text).map_err(|error| format!("Invalid todo state JSON: {}", error))
}

fn truncate_value_string(value: &mut Value, limit: usize) {
    if let Some(text) = value.as_str() {
        if text.len() > limit {
            *value = Value::String(text.chars().take(limit).collect());
        }
    }
}

fn trim_array_to_last(value: &mut Value, limit: usize) {
    if let Some(items) = value.as_array_mut() {
        if items.len() > limit {
            let remove_count = items.len() - limit;
            items.drain(0..remove_count);
        }
    }
}

fn sanitize_todo_dispatch(dispatch: &mut Value) {
    let Some(object) = dispatch.as_object_mut() else {
        return;
    };
    for key in ["lastPrompt", "launchError"] {
        if let Some(value) = object.get_mut(key) {
            truncate_value_string(value, TODO_LONG_TEXT_LIMIT);
        }
    }
    for key in ["sessionPath", "transcriptPath", "sessionResource"] {
        if let Some(value) = object.get_mut(key) {
            truncate_value_string(value, TODO_LONG_TEXT_LIMIT);
        }
    }
}

fn sanitize_todo_task(task: &mut Value) {
    let Some(object) = task.as_object_mut() else {
        return;
    };
    if let Some(dispatches) = object.get_mut("dispatches") {
        trim_array_to_last(dispatches, TODO_DISPATCH_HISTORY_LIMIT);
        if let Some(items) = dispatches.as_array_mut() {
            for dispatch in items {
                sanitize_todo_dispatch(dispatch);
            }
        }
    }
    if let Some(events) = object
        .get_mut("pluginWorkflowLifecycle")
        .and_then(|value| value.get_mut("events"))
    {
        trim_array_to_last(events, TODO_PLUGIN_WORKFLOW_EVENT_LIMIT);
    }
    if let Some(stdout) = object
        .get_mut("execution")
        .and_then(|value| value.get_mut("result"))
        .and_then(|value| value.get_mut("stdoutExcerpt"))
    {
        truncate_value_string(stdout, TODO_SHORT_TEXT_LIMIT);
    }
    if let Some(stderr) = object
        .get_mut("execution")
        .and_then(|value| value.get_mut("result"))
        .and_then(|value| value.get_mut("stderrExcerpt"))
    {
        truncate_value_string(stderr, TODO_SHORT_TEXT_LIMIT);
    }
}

fn sanitize_todo_state_for_write(state: &Value) -> Value {
    let mut sanitized = state.clone();
    if let Some(workspaces) = sanitized
        .get_mut("workspaces")
        .and_then(Value::as_object_mut)
    {
        for workspace in workspaces.values_mut() {
            if let Some(tasks) = workspace.get_mut("tasks").and_then(Value::as_array_mut) {
                for task in tasks {
                    sanitize_todo_task(task);
                }
            }
        }
    }
    sanitized
}

fn write_todo_state_to_path(path: &Path, state: &Value) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Todo state path has no parent directory".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Failed to prepare todo storage directory: {}", error))?;

    let sanitized = sanitize_todo_state_for_write(state);
    let text = serde_json::to_string_pretty(&sanitized)
        .map_err(|error| format!("Failed to encode todo state: {}", error))?;
    let temp_path = path.with_extension("json.tmp");
    fs::write(&temp_path, text)
        .map_err(|error| format!("Failed to write todo state: {}", error))?;
    if path.exists() {
        fs::remove_file(path)
            .map_err(|error| format!("Failed to replace previous todo state: {}", error))?;
    }
    fs::rename(&temp_path, path).map_err(|error| format!("Failed to replace todo state: {}", error))
}

#[cfg(feature = "gui")]
fn ensure_bridge_command_route_available() -> Result<(), String> {
    if bridge_command_route_available() {
        return Ok(());
    }

    install_bridge()?;

    if bridge_command_route_available() {
        Ok(())
    } else {
        Err("VS Code Bridge is not available after installation".to_string())
    }
}

fn bridge_command_route_available() -> bool {
    let code_path = find_code_cli_path();
    let inventory = get_bridge_extension_inventory(code_path.as_deref());

    if !inventory.legacy_ids.is_empty() {
        return false;
    }

    let Some(installed_version) = inventory.stable_version.as_deref() else {
        return false;
    };

    !bridge_version_needs_update(&get_local_bridge_version(), installed_version)
}

fn open_agents_page(workspace_path: Option<&str>) -> Result<(), String> {
    let workspace_path = clean_option(workspace_path);
    let mut arguments = Vec::new();
    if let Some(workspace_path) = workspace_path {
        arguments.push("--agents".to_string());
        arguments.push(workspace_path.to_string());
    } else {
        arguments.push("--agents".to_string());
    }

    spawn_code_cli(&arguments)
}

fn session_deep_link(session: &OpenSessionRequest) -> Option<String> {
    let workspace_path = clean_option(session.workspace_path.as_deref())?;
    let session_resource = request_session_resource(session)?;
    let workspace_url_path = vscode_file_url_path(workspace_path)?;
    let session_query = percent_encode_query_component(&session_resource);

    Some(format!(
        "vscode://file{}?windowId=_blank&session={}",
        workspace_url_path, session_query
    ))
}

fn session_bridge_link(
    session: &OpenSessionRequest,
    ack_path: Option<&Path>,
    ack_token: Option<&str>,
) -> Option<String> {
    let session_resource = request_session_resource(session)?;
    let mut link = format!(
        "vscode://{}/open?target=editor&scopedResource={}",
        bridge_extension_id(),
        percent_encode_query_component(&session_resource)
    );

    if let Some(workspace_path) = clean_option(session.workspace_path.as_deref()) {
        link.push_str("&workspacePath=");
        link.push_str(&percent_encode_query_component(workspace_path));
    }

    append_bridge_ack_query(&mut link, ack_path, ack_token);
    Some(link)
}

fn bridge_command_link(command: &str) -> String {
    format!(
        "vscode://{}/command?command={}",
        bridge_extension_id(),
        percent_encode_query_component(command)
    )
}

fn bridge_handoff_link(command: &str, ack_path: Option<&Path>, ack_token: Option<&str>) -> String {
    let mut link = format!(
        "vscode://{}/handoff?command={}&insertPrompt=1",
        bridge_extension_id(),
        percent_encode_query_component(command)
    );

    append_bridge_ack_query(&mut link, ack_path, ack_token);
    link
}

fn append_bridge_ack_query(link: &mut String, ack_path: Option<&Path>, ack_token: Option<&str>) {
    if let Some(ack_path) = ack_path {
        link.push_str("&ackPath=");
        link.push_str(&percent_encode_query_component(&path_to_cli_string(
            ack_path,
        )));
    }

    if let Some(ack_token) = ack_token {
        link.push_str("&ackToken=");
        link.push_str(&percent_encode_query_component(ack_token));
    }
}

fn request_session_resource(session: &OpenSessionRequest) -> Option<String> {
    clean_option(session.session_resource.as_deref())
        .map(str::to_string)
        .or_else(|| session_resource_from_request(session))
}

fn open_session_with_bridge(session: &OpenSessionRequest) -> Result<(), String> {
    if let Some(workspace_path) = clean_option(session.workspace_path.as_deref()) {
        open_workspace(workspace_path)?;
    }

    const BRIDGE_OPEN_ATTEMPTS: usize = 4;
    const BRIDGE_OPEN_INITIAL_DELAY_MS: u64 = 1200;
    const BRIDGE_OPEN_RETRY_DELAY_MS: u64 = 900;

    let mut last_error = None;
    for attempt in 0..BRIDGE_OPEN_ATTEMPTS {
        let (ack_path, ack_token) = create_handoff_ack_target()?;
        let bridge_link = session_bridge_link(session, Some(ack_path.as_path()), Some(&ack_token))
            .ok_or_else(|| "Missing AgentWatcher session resource.".to_string())?;

        let delay_ms = if attempt == 0 {
            BRIDGE_OPEN_INITIAL_DELAY_MS
        } else {
            BRIDGE_OPEN_RETRY_DELAY_MS
        };
        std::thread::sleep(Duration::from_millis(delay_ms));
        open_vscode_deep_link(&bridge_link)?;

        match wait_for_session_open_ack(&ack_path, &ack_token) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let should_retry = bridge_session_open_error_should_retry(&error)
                    && attempt + 1 < BRIDGE_OPEN_ATTEMPTS;
                last_error = Some(error);
                if !should_retry {
                    break;
                }
            }
        }
    }

    Err(last_error.unwrap_or_else(|| "VS Code Bridge did not confirm session open.".to_string()))
}

fn open_workspace(workspace_path: &str) -> Result<(), String> {
    let arguments = vec![workspace_path.to_string()];
    spawn_code_cli(&arguments)
}

fn open_workspace_in_new_window(workspace_path: &str) -> Result<(), String> {
    let arguments = vec!["--new-window".to_string(), workspace_path.to_string()];
    spawn_code_cli(&arguments)
}

fn bridge_extension_installed() -> bool {
    let code_path = find_code_cli_path();
    get_bridge_extension_inventory(code_path.as_deref())
        .stable_version
        .is_some()
}

fn open_vscode_deep_link(deep_link: &str) -> Result<(), String> {
    match open_system_url(deep_link) {
        Ok(()) => Ok(()),
        Err(protocol_error) => {
            let arguments = vec!["--open-url".to_string(), deep_link.to_string()];
            spawn_code_cli(&arguments).map_err(|code_error| {
                format!(
                    "protocol launch failed ({}); VS Code CLI launch failed ({})",
                    protocol_error, code_error
                )
            })
        }
    }
}

fn session_resource_from_request(session: &OpenSessionRequest) -> Option<String> {
    let provider = clean_option(session.provider.as_deref())?;
    let session_id = raw_request_session_id(session.id.as_deref())?;

    match provider {
        "copilot" => Some(copilot_session_resource(session_id)),
        "claude" => Some(provider_session_resource("claude-code", session_id)),
        "opencode" => Some(opencode_session_resource(session_id)),
        _ => None,
    }
}

fn raw_request_session_id(id: Option<&str>) -> Option<&str> {
    let id = clean_option(id)?;
    clean_option(Some(
        id.split_once(':').map(|(_, raw_id)| raw_id).unwrap_or(id),
    ))
}

fn copilot_session_resource(session_id: &str) -> String {
    format!(
        "vscode-chat-session://local/{}",
        base64_url_no_padding(session_id.as_bytes())
    )
}

fn provider_session_resource(provider_type: &str, session_id: &str) -> String {
    format!(
        "{}:/{}",
        provider_type,
        percent_encode_path_segment(session_id)
    )
}

fn vscode_file_url_path(workspace_path: &str) -> Option<String> {
    let mut path_text = workspace_path.trim().replace('\\', "/");
    if path_text.is_empty() {
        return None;
    }

    if is_windows_drive_path(&path_text) || !path_text.starts_with('/') {
        path_text.insert(0, '/');
    }

    Some(percent_encode_url_path(&path_text))
}

fn is_windows_drive_path(path_text: &str) -> bool {
    let path_bytes = path_text.as_bytes();
    path_bytes.len() >= 2 && path_bytes[1] == b':' && path_bytes[0].is_ascii_alphabetic()
}

fn base64_url_no_padding(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut index = 0usize;

    while index + 3 <= bytes.len() {
        let first = bytes[index];
        let second = bytes[index + 1];
        let third = bytes[index + 2];
        output.push(ALPHABET[(first >> 2) as usize] as char);
        output.push(ALPHABET[(((first << 4) | (second >> 4)) & 63) as usize] as char);
        output.push(ALPHABET[(((second << 2) | (third >> 6)) & 63) as usize] as char);
        output.push(ALPHABET[(third & 63) as usize] as char);
        index += 3;
    }

    match bytes.len() - index {
        1 => {
            let first = bytes[index];
            output.push(ALPHABET[(first >> 2) as usize] as char);
            output.push(ALPHABET[((first << 4) & 63) as usize] as char);
        }
        2 => {
            let first = bytes[index];
            let second = bytes[index + 1];
            output.push(ALPHABET[(first >> 2) as usize] as char);
            output.push(ALPHABET[(((first << 4) | (second >> 4)) & 63) as usize] as char);
            output.push(ALPHABET[((second << 2) & 63) as usize] as char);
        }
        _ => {}
    }

    output
}

fn percent_encode_url_path(path_text: &str) -> String {
    percent_encode_with(path_text, |byte_value| {
        byte_value.is_ascii_alphanumeric()
            || matches!(byte_value, b'/' | b':' | b'-' | b'_' | b'.' | b'~')
    })
}

fn percent_encode_path_segment(path_segment: &str) -> String {
    percent_encode_with(path_segment, |byte_value| {
        byte_value.is_ascii_alphanumeric() || matches!(byte_value, b'-' | b'_' | b'.' | b'~')
    })
}

fn percent_encode_query_component(query_text: &str) -> String {
    percent_encode_with(query_text, |byte_value| {
        byte_value.is_ascii_alphanumeric() || matches!(byte_value, b'-' | b'_' | b'.' | b'~')
    })
}

fn percent_encode_with<F>(input_text: &str, is_allowed: F) -> String
where
    F: Fn(u8) -> bool,
{
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::new();

    for byte_value in input_text.as_bytes() {
        if is_allowed(*byte_value) {
            output.push(*byte_value as char);
        } else {
            output.push('%');
            output.push(HEX[(byte_value >> 4) as usize] as char);
            output.push(HEX[(byte_value & 15) as usize] as char);
        }
    }

    output
}

fn clean_option(text: Option<&str>) -> Option<&str> {
    text.map(str::trim)
        .filter(|text_value| !text_value.is_empty())
}

fn scan_codex_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let limit = codex_thread_list_limit(options);
    let mut params = json!({
        "limit": limit,
        "sortKey": "updated_at",
        "sortDirection": "desc"
    });

    if options.hide_archived {
        params["archived"] = Value::Bool(false);
    }

    let threads = with_codex_app_server_client(|client| {
        let response = client.request("thread/list", params)?;
        let Some(thread_items) = response.get("data").and_then(Value::as_array) else {
            return Ok(Vec::new());
        };
        let thread_items = dedup_codex_thread_items(thread_items.clone(), scan_time_ms);

        let mut scanned_threads = Vec::with_capacity(thread_items.len());
        let mut turn_fetch_budget = codex_scan_turn_fetch_budget(options);
        for thread_json in &thread_items {
            let Some(thread_id) = clean_option(string_at(thread_json, &["/id", "/sessionId"]))
            else {
                continue;
            };
            let updated_ms = codex_thread_updated_ms(thread_json, scan_time_ms);
            if !is_active_session(updated_ms, scan_time_ms, options) {
                continue;
            }

            let mut turn_summary = cached_codex_turn_summary(thread_id, updated_ms);
            if turn_summary.is_none() && turn_fetch_budget > 0 {
                turn_fetch_budget -= 1;
                if let Some(fetched_summary) =
                    fetch_codex_turn_summary(client, thread_id, updated_ms, scan_time_ms)
                {
                    cache_codex_turn_summary(thread_id, fetched_summary.clone());
                    turn_summary = Some(fetched_summary);
                }
            }

            scanned_threads.push((thread_json.clone(), turn_summary));
        }
        Ok(scanned_threads)
    })
    .unwrap_or_default();

    let mut sessions: Vec<AgentSession> = threads
        .iter()
        .filter_map(|(thread_json, turn_summary)| {
            read_codex_thread_with_summary(
                thread_json,
                scan_time_ms,
                options,
                turn_summary.as_ref(),
            )
        })
        .collect();

    let mut seen_thread_ids: HashSet<String> = sessions
        .iter()
        .filter_map(|session| session.id.strip_prefix("codex:").map(str::to_string))
        .collect();

    for session in scan_codex_file_sessions(scan_time_ms, options) {
        let Some(thread_id) = session.id.strip_prefix("codex:") else {
            sessions.push(session);
            continue;
        };
        if seen_thread_ids.insert(thread_id.to_string()) {
            sessions.push(session);
        }
    }

    enqueue_codex_usage_backfill(&sessions);
    sessions
}

/// Codex app-server 的 thread/list 按 rollout 文件索引：resume/fork 会另开一个
/// rollout 副本文件，session_meta 里保留原 thread id，于是同 id 会出现两条条目。
/// 这里按 id 去重，保留 updatedAt 最新的一条；时间相同则保留先出现的一条。
fn dedup_codex_thread_items(thread_items: Vec<Value>, scan_time_ms: u64) -> Vec<Value> {
    let mut newest_updated_by_id: HashMap<String, u64> = HashMap::new();
    for thread_json in &thread_items {
        let Some(thread_id) = clean_option(string_at(thread_json, &["/id", "/sessionId"])) else {
            continue;
        };
        let updated_ms = codex_thread_updated_ms(thread_json, scan_time_ms);
        newest_updated_by_id
            .entry(thread_id.to_string())
            .and_modify(|kept| *kept = (*kept).max(updated_ms))
            .or_insert(updated_ms);
    }

    let mut emitted_ids: HashSet<String> = HashSet::new();
    thread_items
        .into_iter()
        .filter(|thread_json| {
            let Some(thread_id) = clean_option(string_at(thread_json, &["/id", "/sessionId"]))
            else {
                return false;
            };
            let updated_ms = codex_thread_updated_ms(thread_json, scan_time_ms);
            if newest_updated_by_id.get(thread_id) != Some(&updated_ms) {
                return false;
            }
            emitted_ids.insert(thread_id.to_string())
        })
        .collect()
}

fn scan_codex_file_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(user_profile_path) = user_home() else {
        return Vec::new();
    };

    let codex_home = PathBuf::from(user_profile_path).join(".codex");
    let mut roots = vec![codex_home.join("sessions")];
    if !options.hide_archived {
        roots.push(codex_home.join("archived_sessions"));
    }

    let mut candidates = Vec::new();
    for root in roots {
        collect_codex_jsonl_candidates(&root, scan_time_ms, options, &mut candidates);
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    candidates
        .into_iter()
        .take(candidate_scan_limit(options))
        .filter_map(|(session_path, _)| {
            read_codex_jsonl_session(&session_path, scan_time_ms, options)
        })
        .collect()
}

fn collect_codex_jsonl_candidates(
    root_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    candidates: &mut Vec<(PathBuf, u64)>,
) {
    let mut pending_dirs = vec![root_path.to_path_buf()];
    while let Some(directory_path) = pending_dirs.pop() {
        for entry in read_directory(&directory_path) {
            let entry_path = entry.path();
            if entry_path.is_dir() {
                pending_dirs.push(entry_path);
                continue;
            }
            if !(has_extension(&entry_path, "jsonl") || has_extension(&entry_path, "zst")) {
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&entry);
            if !is_active_session(
                fallback_updated_ms_from_modified(modified_ms, scan_time_ms),
                scan_time_ms,
                options,
            ) {
                continue;
            }
            candidates.push((entry_path, modified_ms));
        }
    }
}

fn codex_thread_list_limit(options: &ResolvedScanOptions) -> usize {
    options
        .max_sessions
        .saturating_mul(2)
        .max(options.max_sessions + 20)
        .clamp(40, 120)
}

fn codex_scan_turn_fetch_budget(options: &ResolvedScanOptions) -> usize {
    CODEX_SCAN_TURN_FETCH_BUDGET.min(options.max_sessions)
}

fn codex_thread_updated_ms(thread_json: &Value, scan_time_ms: u64) -> u64 {
    timestamp_ms_from_json(thread_json)
        .or_else(|| {
            thread_json
                .pointer("/createdAt")
                .and_then(timestamp_ms_from_value)
        })
        .unwrap_or(scan_time_ms)
}

fn is_codex_subagent_thread_json(thread_json: &Value) -> bool {
    is_codex_subagent_metadata(
        clean_option(string_at(
            thread_json,
            &["/thread_source", "/threadSource", "/payload/thread_source"],
        )),
        clean_option(string_at(
            thread_json,
            &[
                "/parent_thread_id",
                "/parentThreadId",
                "/payload/parent_thread_id",
            ],
        )),
        thread_json
            .pointer("/source")
            .or_else(|| thread_json.pointer("/payload/source")),
    )
}

fn is_codex_subagent_metadata(
    thread_source: Option<&str>,
    parent_thread_id: Option<&str>,
    source_json: Option<&Value>,
) -> bool {
    if thread_source
        .map(|source| source.eq_ignore_ascii_case("subagent"))
        .unwrap_or(false)
    {
        return true;
    }

    let has_subagent_source = source_json
        .and_then(Value::as_object)
        .map(|source| source.contains_key("subagent"))
        .unwrap_or(false);
    has_subagent_source && parent_thread_id.is_some()
}

fn cached_codex_turn_summary(thread_id: &str, updated_ms: u64) -> Option<CodexTurnSummary> {
    CODEX_TURN_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|cache| cache.get(thread_id).cloned())
        .filter(|summary| summary.thread_updated_ms == updated_ms)
}

fn cache_codex_turn_summary(thread_id: &str, summary: CodexTurnSummary) {
    if let Ok(mut cache) = CODEX_TURN_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cache.insert(thread_id.to_string(), summary);
        if cache.len() > 512 {
            let mut entries: Vec<(String, u64)> = cache
                .iter()
                .map(|(cached_thread_id, summary)| (cached_thread_id.clone(), summary.fetched_ms))
                .collect();
            entries.sort_by_key(|(_, fetched_ms)| *fetched_ms);
            let prune_count = cache.len().saturating_sub(512);
            for (cached_thread_id, _) in entries.into_iter().take(prune_count) {
                cache.remove(&cached_thread_id);
            }
        }
    }
}

fn fetch_codex_turn_summary(
    client: &mut CodexWsClient,
    thread_id: &str,
    updated_ms: u64,
    fetched_ms: u64,
) -> Option<CodexTurnSummary> {
    PERFORMANCE_CODEX_TURN_REQUESTS.fetch_add(1, Ordering::Relaxed);
    let turns_response = client
        .request(
            "thread/turns/list",
            json!({
                "threadId": thread_id,
                "limit": CODEX_TURN_FETCH_LIMIT
            }),
        )
        .ok()?;
    let turns = turns_response.get("data").and_then(Value::as_array)?;
    PERFORMANCE_CODEX_TURNS_RETURNED.fetch_add(turns.len() as u64, Ordering::Relaxed);

    let mut summary = codex_turn_summary_from_turns(turns);
    summary.thread_updated_ms = updated_ms;
    summary.fetched_ms = fetched_ms;
    Some(summary)
}

#[cfg(feature = "gui")]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            scan_sessions,
            send_zcode_message,
            send_codex_message,
            send_opencode_message,
            set_zcode_auto_answer,
            set_auto_reply,
            get_auto_reply,
            regenerate_suggestion,
            dismiss_suggestion,
            get_session_usage_detail,
            get_session_lifecycle,
            get_performance_snapshot,
            open_session,
            launch_handoff,
            prepare_handoff_source_context,
            export_session_package,
            get_todo_state,
            save_todo_state,
            scan_plugins,
            mount_plugin,
            unmount_plugin,
            invoke_plugin_command,
            get_plugin_runtime_state,
            set_plugin_enabled,
            get_orchestration_status,
            get_bridge_status,
            install_bridge,
            get_debug_runtime_state,
            set_window_always_on_top
        ])
        .setup(|app| {
            let show = tauri::menu::MenuItem::with_id(app,"show-main","打开 AgentWatcher",true,None::<&str>)?;
            let exit = tauri::menu::MenuItem::with_id(app,"exit-agentwatcher","退出 AgentWatcher（施工会话继续）",true,None::<&str>)?;
            let menu = tauri::menu::Menu::with_items(app,&[&show,&exit])?;
            let mut tray = tauri::tray::TrayIconBuilder::with_id("agentwatcher-tray")
                .tooltip("AgentWatcher")
                .menu(&menu)
                .on_menu_event(|app,event|match event.id.as_ref(){
                    "show-main"=>{if let Some(window)=app.get_webview_window("main"){let _=window.show();let _=window.set_focus();}},
                    "exit-agentwatcher"=>{let _=workflow::service::stop(&workflow::default_home());app.exit(0);},
                    _=>{},
                });
            if let Some(icon)=runtime_window_icon(){tray=tray.icon(icon);}
            tray.build(app)?;
            if let Some(window) = app.get_webview_window("main") {
                if let Some(icon) = runtime_window_icon() {
                    let _ = window.set_icon(icon);
                }
                #[cfg(target_os = "windows")]
                apply_native_window_icons(&window);
                #[cfg(target_os = "windows")]
                {
                    let icon_refresh_window = window.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(800));
                        apply_native_window_icons(&icon_refresh_window);
                    });
                }
                let _ = window.set_always_on_top(!agentwatcher_silent_debug_enabled());
                let _ = window.set_decorations(false);
                let _ = window.set_resizable(true);
            }

            auto_install_bridge_on_startup();
            start_session_file_watcher(app.handle().clone());

            Ok(())
        })
        .on_window_event(|window,event|{
            if window.label()=="main" {
                if let tauri::WindowEvent::CloseRequested{api,..}=event {
                    api.prevent_close();let _=window.hide();
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building AgentWatcher");

    app.run(|_app_handle, event| {
        if matches!(
            event,
            tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }
        ) {
            shutdown_codex_app_server();
            shutdown_opencode_web_server();
        }
    });
}

#[cfg(test)]
fn codex_thread_with_turns(client: &mut CodexWsClient, thread_json: &Value) -> Value {
    let mut enriched_thread = thread_json.clone();
    let Some(thread_id) = clean_option(string_at(thread_json, &["/id", "/sessionId"])) else {
        return enriched_thread;
    };

    PERFORMANCE_CODEX_TURN_REQUESTS.fetch_add(1, Ordering::Relaxed);
    let Ok(turns_response) = client.request(
        "thread/turns/list",
        json!({
            "threadId": thread_id,
            "limit": CODEX_TURN_FETCH_LIMIT
        }),
    ) else {
        return enriched_thread;
    };

    if let Some(turns) = turns_response.get("data").and_then(Value::as_array) {
        PERFORMANCE_CODEX_TURNS_RETURNED.fetch_add(turns.len() as u64, Ordering::Relaxed);
        if let Some(object) = enriched_thread.as_object_mut() {
            object.insert("turns".to_string(), Value::Array(turns.clone()));
        }
    }

    enriched_thread
}

#[cfg(test)]
fn read_codex_thread(
    thread_json: &Value,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    let turn_summary = codex_turn_summary_from_thread(thread_json);
    read_codex_thread_with_summary(thread_json, scan_time_ms, options, Some(&turn_summary))
}

fn read_codex_thread_with_summary(
    thread_json: &Value,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    turn_summary: Option<&CodexTurnSummary>,
) -> Option<AgentSession> {
    let thread_id = clean_option(
        string_at(thread_json, &["/id"]).or_else(|| string_at(thread_json, &["/sessionId"])),
    )?;
    let updated_ms = codex_thread_updated_ms(thread_json, scan_time_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }
    if is_codex_subagent_thread_json(thread_json) {
        return None;
    }

    let workspace_path = clean_option(string_at(thread_json, &["/cwd"])).map(str::to_string);
    let thread_path = clean_option(string_at(thread_json, &["/path"])).map(str::to_string);
    let preview = clean_option(string_at(thread_json, &["/preview"])).and_then(clean_preview_text);
    let turn_summary = turn_summary.cloned().unwrap_or_default();
    let last_user_raw = turn_summary.last_user_message.clone();
    let last_ai_raw = turn_summary.last_ai_message.clone();
    let message_count = turn_summary.message_count;
    let (last_user_message, last_user_message_truncated) = apply_user_preview_budget(last_user_raw);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(last_ai_raw);
    let title = clean_option(string_at(thread_json, &["/name"]))
        .and_then(title_candidate_from_text)
        .or_else(|| preview.as_deref().and_then(title_candidate_from_text))
        .unwrap_or_else(|| {
            fallback_session_title(
                "Codex",
                workspace_path.as_deref().unwrap_or("Codex"),
                thread_id,
            )
        });
    let status = codex_status_from_thread_with_turn_status(
        thread_json,
        updated_ms,
        scan_time_ms,
        turn_summary.latest_turn_status.as_deref(),
    );
    let session_resource = codex_thread_resource(thread_id);
    let workspace_hint = workspace_path
        .as_deref()
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .unwrap_or_else(|| "Codex".to_string());
    let workspace_identity = build_workspace_identity(
        "codex",
        thread_id,
        &workspace_hint,
        workspace_path.as_deref(),
        thread_path.as_deref(),
        Some(&session_resource),
    );
    let mut todo_ids = Vec::new();
    for text in [
        Some(title.as_str()),
        preview.as_deref(),
        last_user_message.as_deref(),
        last_ai_message.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        collect_todo_ids_from_text(text, &mut todo_ids);
    }

    let plugin_workflow = detect_plugin_workflow_session_marker(
        "codex",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let usage = codex_thread_usage(thread_id).map(|entry| {
        store_jsonl_usage_detail(&format!("codex:{}", thread_id), &entry);
        entry.usage
    });

    Some(AgentSession {
        id: format!("codex:{}", thread_id),
        provider: "codex".to_string(),
        provider_label: "CX".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: thread_path,
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

// .zst 归档的读取深度：头部流式解压便宜，尾部要全流解压。
// 全历史列表扫描只取头部（千级文件全解压要分钟级），定向 show/export 才走全量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexZstDepth {
    HeadOnly,
    Full,
}

fn codex_scan_zst_depth(session_path: &Path, options: &ResolvedScanOptions) -> CodexZstDepth {
    if is_full_history(options) && has_extension(session_path, "zst") {
        CodexZstDepth::HeadOnly
    } else {
        CodexZstDepth::Full
    }
}

fn read_codex_jsonl_session(
    session_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    let depth = codex_scan_zst_depth(session_path, options);
    read_codex_jsonl_session_at_depth(session_path, scan_time_ms, options, depth)
}

fn read_codex_jsonl_session_at_depth(
    session_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    depth: CodexZstDepth,
) -> Option<AgentSession> {
    let fingerprint = jsonl_fingerprint(session_path)?;
    let fallback_updated_ms = fallback_updated_ms(&fingerprint, scan_time_ms);
    if !is_active_session(fallback_updated_ms, scan_time_ms, options) {
        return None;
    }

    let summary = cached_or_read_codex_file_session(session_path, &fingerprint, depth)?;
    if options.hide_archived && summary.archived {
        return None;
    }

    let CodexFileSessionSummary {
        session_id,
        is_subagent,
        workspace_path,
        title,
        latest_timestamp_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        todo_ids,
        ..
    } = summary;
    if is_subagent {
        return None;
    }

    let (updated_ms, activity_source) =
        latest_activity_ms(latest_timestamp_ms, fallback_updated_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let status = status_from_activity(updated_ms, scan_time_ms, activity_source, None);
    let workspace_path = workspace_path.filter(|path_text| !path_text.trim().is_empty());
    let workspace = workspace_path
        .as_deref()
        .map(Path::new)
        .and_then(display_name_from_path)
        .or_else(|| session_path.parent().and_then(display_name_from_path))
        .unwrap_or_else(|| "Codex".to_string());
    // 会话名称优先取 state_5.sqlite 的 threads.name（Codex 桌面端生成的名称，
    // 与 app-server 分支的 /name 同源）；没有名称时退回首条真实 user 消息标题。
    let title = codex_state_thread_name(&session_id)
        .and_then(|name| title_candidate_from_text(&name))
        .or(title)
        .unwrap_or_else(|| fallback_session_title("Codex", &workspace, &session_id));
    let session_path_text = path_to_string(session_path);
    let session_resource = codex_thread_resource(&session_id);
    let workspace_identity = build_workspace_identity(
        "codex",
        &session_id,
        &workspace,
        workspace_path.as_deref(),
        Some(&session_path_text),
        Some(&session_resource),
    );
    let plugin_workflow = detect_plugin_workflow_session_marker(
        "codex",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    // HeadOnly 模式跳过 usage：parse_codex_usage 也要读尾部，等于把省下的全流解压又花回去。
    let usage_entry = if depth == CodexZstDepth::Full {
        codex_thread_usage(&session_id)
            .or_else(|| cached_jsonl_usage_for_path(session_path, parse_codex_usage))
    } else {
        codex_thread_usage(&session_id)
    };
    let usage = usage_entry.as_ref().map(|entry| entry.usage.clone());
    if let Some(entry) = &usage_entry {
        store_jsonl_usage_detail(&format!("codex:{}", session_id), entry);
    }

    Some(AgentSession {
        id: format!("codex:{}", session_id),
        provider: "codex".to_string(),
        provider_label: "CX".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: Some(session_path_text),
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

fn cached_or_read_codex_file_session(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
    depth: CodexZstDepth,
) -> Option<CodexFileSessionSummary> {
    let path_key = path_to_string(session_path);
    if let Some(summary) = cached_jsonl_summary(&CODEX_FILE_SESSION_CACHE, &path_key, fingerprint) {
        return Some(summary);
    }

    let summary = read_codex_file_session_summary(session_path, fingerprint, depth)?;
    // 缓存里只放全量摘要：HeadOnly 的薄摘要一旦落缓存，定向 show 会拿到没有尾部的预览。
    if depth == CodexZstDepth::Full {
        store_jsonl_summary(
            &CODEX_FILE_SESSION_CACHE,
            path_key,
            fingerprint,
            summary.clone(),
        );
    }
    Some(summary)
}

fn read_codex_file_session_summary(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
    depth: CodexZstDepth,
) -> Option<CodexFileSessionSummary> {
    let mut session_id =
        codex_session_id_from_path(session_path).unwrap_or_else(|| "unknown".to_string());
    let mut is_subagent = false;
    let mut workspace_path = None;
    let mut title = None;
    let mut latest_timestamp_ms = None;
    let mut first_user_message = None;
    let mut last_user_message = None;
    let mut last_ai_message = None;
    let mut todo_ids = Vec::new();
    let mut archived = false;
    let mut head_message_count = 0u32;
    let mut tail_message_count = 0u32;

    visit_jsonl_head_values(
        session_path,
        fingerprint.len,
        COPILOT_TITLE_SAMPLE_LINES,
        |_, json_value| {
            if is_archived_json(json_value) {
                archived = true;
            }
            latest_timestamp_ms =
                newest_timestamp_ms(latest_timestamp_ms, timestamp_ms_from_json(json_value));
            if string_at(json_value, &["/type"]) == Some("session_meta") {
                if let Some(next_session_id) =
                    string_at(json_value, &["/payload/id", "/payload/sessionId"])
                {
                    session_id = clean_label(next_session_id, 96);
                }
                if is_codex_subagent_metadata(
                    clean_option(string_at(
                        json_value,
                        &["/payload/thread_source", "/payload/threadSource"],
                    )),
                    clean_option(string_at(
                        json_value,
                        &["/payload/parent_thread_id", "/payload/parentThreadId"],
                    )),
                    json_value.pointer("/payload/source"),
                ) {
                    is_subagent = true;
                }
            }
            if workspace_path.is_none() {
                workspace_path = string_at(json_value, &["/payload/cwd", "/cwd"])
                    .filter(|path_text| !path_text.trim().is_empty())
                    .map(str::to_string);
            }
            if let Some(user_text) = codex_jsonl_user_text(json_value) {
                head_message_count = head_message_count.saturating_add(1);
                collect_todo_ids_from_text(&user_text, &mut todo_ids);
                if !is_codex_context_user_text(&user_text) {
                    if title.is_none() {
                        title = title_candidate_from_text(&user_text);
                    }
                    if first_user_message.is_none() {
                        first_user_message = Some(user_text);
                    }
                }
            } else if codex_jsonl_ai_text(json_value).is_some() {
                head_message_count = head_message_count.saturating_add(1);
            }
        },
    )?;

    // zst 的 fingerprint.len 是压缩长度，推不出解压后是否被尾样本覆盖，一律按未覆盖算。
    let tail_covers_file =
        !has_extension(session_path, "zst") && tail_sample_covers_file(fingerprint.len);
    if depth == CodexZstDepth::Full {
        // Codex 尾扫用「凑够消息即停」的指数扩窗：见 CODEX_TAIL_SAMPLE_BYTES 的稀释说明。
        let _ = visit_codex_tail_values_until_messages(session_path, fingerprint.len, |json_value| {
            if is_archived_json(json_value) {
                archived = true;
            }
            latest_timestamp_ms =
                newest_timestamp_ms(latest_timestamp_ms, timestamp_ms_from_json(json_value));
            if let Some(user_text) = codex_jsonl_user_text(json_value) {
                tail_message_count = tail_message_count.saturating_add(1);
                collect_todo_ids_from_text(&user_text, &mut todo_ids);
                if !is_user_system_error_text(&user_text) && !is_codex_context_user_text(&user_text) {
                    if title.is_none() {
                        title = title_candidate_from_text(&user_text);
                    }
                    last_user_message = Some(user_text);
                }
            } else if let Some(ai_text) = codex_jsonl_ai_text(json_value) {
                tail_message_count = tail_message_count.saturating_add(1);
                collect_todo_ids_from_text(&ai_text, &mut todo_ids);
                if !is_ai_model_noise_text(&ai_text) {
                    last_ai_message = Some(ai_text);
                }
            }
        });
    }

    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(last_user_message.or(first_user_message));
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(last_ai_message);

    Some(CodexFileSessionSummary {
        session_id,
        is_subagent,
        workspace_path,
        title,
        latest_timestamp_ms,
        message_count: sampled_message_count(
            head_message_count,
            tail_message_count,
            tail_covers_file,
        ),
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        archived,
        todo_ids,
    })
}

fn codex_session_id_from_path(session_path: &Path) -> Option<String> {
    let file_name = codex_file_base_name(session_path)?;
    if file_name.chars().count() < 36 {
        return None;
    }
    codex_uuid_tail(&file_name).or_else(|| Some(clean_label(&file_name, 96)))
}

// Codex 会话文件名有两种后缀：`.jsonl` 和归档目录的 `.jsonl.zst`。
// Path::file_stem 只剥一层，`.jsonl.zst` 会剩下 `…<uuid>.jsonl`，UUID 提取就断了。
fn codex_file_base_name(session_path: &Path) -> Option<String> {
    let mut file_name = file_stem(session_path)?;
    if has_extension(Path::new(&file_name), "jsonl") {
        file_name = Path::new(&file_name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| !stem.trim().is_empty())?;
    }
    Some(file_name)
}

fn looks_like_uuid(text: &str) -> bool {
    if text.len() != 36 {
        return false;
    }
    text.chars().enumerate().all(|(index, ch)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            ch == '-'
        } else {
            ch.is_ascii_hexdigit()
        }
    })
}

fn codex_jsonl_user_text(json_value: &Value) -> Option<String> {
    if string_at(json_value, &["/type"]) == Some("event_msg")
        && string_at(json_value, &["/payload/type"]) == Some("user_message")
    {
        return string_at(json_value, &["/payload/message"]).and_then(clean_preview_text);
    }

    let payload = json_value.pointer("/payload")?;
    if string_at(json_value, &["/type"]) == Some("response_item")
        && string_at(payload, &["/type"]) == Some("message")
        && string_at(payload, &["/role"]) == Some("user")
    {
        return codex_response_message_text(payload);
    }

    None
}

fn codex_jsonl_ai_text(json_value: &Value) -> Option<String> {
    if string_at(json_value, &["/type"]) == Some("event_msg") {
        match string_at(json_value, &["/payload/type"]) {
            Some("agent_message") => {
                return string_at(json_value, &["/payload/message"]).and_then(clean_preview_text);
            }
            Some("task_complete") => {
                return string_at(json_value, &["/payload/last_agent_message"])
                    .and_then(clean_preview_text);
            }
            _ => {}
        }
    }

    let payload = json_value.pointer("/payload")?;
    if string_at(json_value, &["/type"]) == Some("response_item")
        && string_at(payload, &["/type"]) == Some("message")
        && string_at(payload, &["/role"]) == Some("assistant")
    {
        return codex_response_message_text(payload);
    }

    None
}

fn codex_response_message_text(message_payload: &Value) -> Option<String> {
    if let Some(text) = string_at(message_payload, &["/content"]) {
        return clean_preview_text(text);
    }

    let content_items = json_array_at(message_payload, &["/content"])?;
    let mut parts = Vec::new();
    for content_item in content_items {
        match string_at(content_item, &["/type"]) {
            Some("input_text") | Some("output_text") | Some("text") => {
                if let Some(text) = string_at(content_item, &["/text"]) {
                    if let Some(clean) = clean_preview_text(text) {
                        parts.push(clean);
                    }
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return None;
    }
    clean_preview_text(&parts.join("\n"))
}

/// Codex 桌面端会往 user 轮里塞各种命名空间注入块（环境、技能、多代理协作、
/// 浏览器标签快照等）。它们不是用户的真实输入，不能当标题/预览。
/// 名单来自 2026-11 Mac/Windows 双端 rollout 的实测统计（按出现频次收录）；
/// `<class` 这类可能是用户手贴 HTML 的形态刻意不收。
fn is_codex_context_user_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("# AGENTS.md instructions")
        || trimmed.starts_with("Current task state:")
        || trimmed.contains("\n<environment_context>")
        || CODEX_CONTEXT_INJECTION_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
}

const CODEX_CONTEXT_INJECTION_PREFIXES: &[&str] = &[
    "<environment_context",
    "<external_browser_tabs",
    "<in-app-browser-context",
    "<codex_internal_context",
    "<codex_apps_client_time_context",
    "<send_user_message_question_reply",
    "<skills_instructions",
    "<multi_agent_role",
    "<multi_agent_mode",
    "<collaboration_mode",
    "<recommended_plugins",
    "<app-context",
    "<agent-context",
    "<user_goal",
    "<system-reminder",
    "<permissions",
    "<tools",
    "<image_resize_notice",
];

#[cfg(test)]
fn codex_turn_summary_from_thread(thread_json: &Value) -> CodexTurnSummary {
    let Some(turns) = thread_json.get("turns").and_then(Value::as_array) else {
        return CodexTurnSummary::default();
    };
    codex_turn_summary_from_turns(turns)
}

fn codex_turn_summary_from_turns(turns: &[Value]) -> CodexTurnSummary {
    let mut last_user_message = None;
    let mut last_ai_message = None;
    let mut message_count = 0u32;
    let mut latest_turn_status = None;

    let mut sorted_turns: Vec<&Value> = turns.iter().collect();
    sorted_turns.sort_by_key(|turn| codex_turn_timestamp_ms(turn).unwrap_or(0));
    for turn in sorted_turns {
        if let Some(status) = string_at(turn, &["/status"]) {
            latest_turn_status = Some(status.to_string());
        }
        if let Some(items) = turn.get("items").and_then(Value::as_array) {
            for item in items {
                match string_at(item, &["/type"]) {
                    Some("userMessage") => {
                        if let Some(text) = codex_user_message_text(item) {
                            last_user_message = Some(text);
                            message_count = message_count.saturating_add(1);
                        }
                    }
                    Some("agentMessage") => {
                        if let Some(text) = string_at(item, &["/text"]).and_then(clean_preview_text)
                        {
                            last_ai_message = Some(text);
                            message_count = message_count.saturating_add(1);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    CodexTurnSummary {
        last_user_message,
        last_ai_message,
        message_count,
        latest_turn_status,
        ..CodexTurnSummary::default()
    }
}

fn codex_turn_timestamp_ms(turn_json: &Value) -> Option<u64> {
    timestamp_ms_from_json(turn_json)
        .or_else(|| {
            turn_json
                .pointer("/startedAt")
                .and_then(timestamp_ms_from_value)
        })
        .or_else(|| {
            turn_json
                .pointer("/completedAt")
                .and_then(timestamp_ms_from_value)
        })
}

fn codex_user_message_text(item: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(content_items) = item.get("content").and_then(Value::as_array) {
        for content_item in content_items {
            if let Some(text) = string_at(content_item, &["/text"]) {
                if let Some(clean) = clean_preview_text(text) {
                    parts.push(clean);
                }
            }
        }
    }

    if parts.is_empty() {
        return string_at(item, &["/text"]).and_then(clean_preview_text);
    }

    clean_preview_text(&parts.join("\n"))
}

#[cfg(test)]
fn codex_status_from_thread(thread_json: &Value, updated_ms: u64, scan_time_ms: u64) -> String {
    let latest_turn_status = codex_latest_turn_status(thread_json).map(str::to_string);
    codex_status_from_thread_with_turn_status(
        thread_json,
        updated_ms,
        scan_time_ms,
        latest_turn_status.as_deref(),
    )
}

fn codex_status_from_thread_with_turn_status(
    thread_json: &Value,
    updated_ms: u64,
    scan_time_ms: u64,
    latest_turn_status: Option<&str>,
) -> String {
    let status_value = thread_json.get("status").unwrap_or(&Value::Null);
    let status_type = status_value
        .get("type")
        .and_then(Value::as_str)
        .or_else(|| status_value.as_str())
        .unwrap_or("idle");

    if status_type.eq_ignore_ascii_case("active") {
        let active_flags = status_value
            .get("activeFlags")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if active_flags.iter().any(|flag| {
            flag.as_str()
                .map(|flag_text| {
                    flag_text.eq_ignore_ascii_case("waitingOnApproval")
                        || flag_text.eq_ignore_ascii_case("waitingOnUserInput")
                })
                .unwrap_or(false)
        }) {
            return "waiting".to_string();
        }
        return "running".to_string();
    }

    if let Some(latest_turn_status) = latest_turn_status {
        if codex_turn_status_is_waiting(latest_turn_status) {
            return "waiting".to_string();
        }
        if codex_turn_status_is_running(latest_turn_status) {
            return "running".to_string();
        }
        if codex_turn_status_is_finished(latest_turn_status) {
            return "idle".to_string();
        }
    }

    if status_type.eq_ignore_ascii_case("running") {
        "running".to_string()
    } else if status_type.eq_ignore_ascii_case("waiting") {
        "waiting".to_string()
    } else if scan_time_ms.saturating_sub(updated_ms) <= STATUS_RECENT_CONTENT_WINDOW_MS {
        "running".to_string()
    } else {
        "idle".to_string()
    }
}

#[cfg(test)]
fn codex_latest_turn_status(thread_json: &Value) -> Option<&str> {
    let turns = thread_json.get("turns").and_then(Value::as_array)?;
    turns
        .iter()
        .max_by_key(|turn| codex_turn_timestamp_ms(turn).unwrap_or(0))
        .and_then(|turn| string_at(turn, &["/status"]))
}

fn codex_turn_status_is_waiting(status_text: &str) -> bool {
    matches!(
        status_text.to_ascii_lowercase().as_str(),
        "waiting" | "waiting_on_user" | "waiting_on_user_input" | "waiting_on_approval"
    )
}

fn codex_turn_status_is_running(status_text: &str) -> bool {
    matches!(
        status_text.to_ascii_lowercase().as_str(),
        "active" | "running" | "in_progress" | "queued" | "pending"
    )
}

fn codex_turn_status_is_finished(status_text: &str) -> bool {
    matches!(
        status_text.to_ascii_lowercase().as_str(),
        "completed" | "failed" | "cancelled" | "canceled"
    )
}

fn codex_thread_resource(thread_id: &str) -> String {
    format!("codex://threads/{}", percent_encode_path_segment(thread_id))
}

fn scan_opencode_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(db_path) = opencode_db_path() else {
        return Vec::new();
    };
    if !db_path.exists() {
        return Vec::new();
    }
    if let Some(cached_sessions) = cached_opencode_scan(scan_time_ms, options) {
        return cached_sessions;
    }

    let Some(connection) = open_readonly_sqlite(&db_path, OPENCODE_SQLITE_BUSY_TIMEOUT_MS) else {
        return Vec::new();
    };

    let mut statement = match connection.prepare(&format!(
        "{} \
         from session \
         where (?2 = 0 or time_updated >= ?2 or time_created >= ?2) \
           and (?3 = 0 or time_archived is null) \
         order by time_updated desc \
         limit ?1",
        opencode_session_scan_select(&connection)
    )) {
        Ok(statement) => statement,
        Err(error) => {
            // 扫描失败要留痕：schema 变更（列名对不上）或库损坏时曾静默返回空列表，
            // 用户只会看到「opencode 没会话」而无处排查。
            eprintln!("opencode scan prepare failed: {error}");
            return Vec::new();
        }
    };

    let active_cutoff_ms = scan_time_ms.saturating_sub(options.active_window_ms) as i64;
    let hide_archived = if options.hide_archived { 1_i64 } else { 0_i64 };
    let rows = match statement.query_map(
        rusqlite::params![
            sqlite_session_scan_limit(options, OPENCODE_SESSION_SCAN_LIMIT_MAX) as i64,
            active_cutoff_ms,
            hide_archived
        ],
        opencode_session_row_from_sql,
    ) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    let mut candidate_rows: Vec<OpenCodeSessionRow> = Vec::new();
    for row in rows {
        let row = match row {
            Ok(row) => row,
            Err(error) => {
                eprintln!("opencode scan row read failed: {error}");
                continue;
            }
        };
        if options.hide_archived && row.time_archived.is_some() {
            continue;
        }
        let row_updated_ms = row.time_updated.max(row.time_created);
        if !is_active_session(row_updated_ms, scan_time_ms, options) {
            continue;
        }
        candidate_rows.push(row);
    }

    // 全历史模式下摘要预算只够前几行，messageCount 用一条批量查询补齐真值；
    // 预算耗尽的行在默认模式里维持 0（未采样口径），与 GUI 现状一致。
    let batch_counts = if is_full_history(options) {
        batch_message_counts(
            &connection,
            candidate_rows
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
        )
    } else {
        HashMap::new()
    };

    let mut sessions = Vec::new();
    let mut summary_fetch_budget = OPENCODE_SUMMARY_FETCH_BUDGET.min(options.max_sessions);
    for row in candidate_rows {
        let batch_message_count = batch_counts.get(&row.id).copied();
        let summary = cached_or_read_opencode_session_summary(
            &connection,
            &row,
            &mut summary_fetch_budget,
            batch_message_count,
        );
        if let Some(session) = read_opencode_session_row(&row, summary, scan_time_ms, options) {
            sessions.push(session);
            if sessions.len() >= options.max_sessions {
                break;
            }
        }
    }

    cache_opencode_scan(scan_time_ms, options, &sessions);
    sessions
}

fn opencode_db_path() -> Option<PathBuf> {
    user_home()
        .map(PathBuf::from)
        .map(|user_profile| {
            user_profile
                .join(".local")
                .join("share")
                .join("opencode")
                .join("opencode.db")
        })
}

fn sqlite_session_scan_limit(options: &ResolvedScanOptions, hard_max: usize) -> usize {
    // 240 行硬上限是给 GUI 的响应速度定的；全历史模式（CLI 显式 --active-days 0）
    // 解除到 max_sessions 的三倍（给 subagent/归档行过滤留裕量），
    // 否则上万会话的库永远只能看见最近 240 行。
    let raw = options
        .max_sessions
        .saturating_mul(3)
        .max(options.max_sessions + 20);
    if is_full_history(options) {
        raw.max(40)
    } else {
        raw.clamp(40, hard_max)
    }
}

fn is_full_history(options: &ResolvedScanOptions) -> bool {
    options.active_window_ms == u64::MAX
}

fn sqlite_millis_to_u64(value: i64) -> u64 {
    if value > 0 {
        value as u64
    } else {
        0
    }
}

fn cached_opencode_scan(
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<Vec<AgentSession>> {
    let key = opencode_scan_cache_key(options);
    OPENCODE_SCAN_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|cache| cache.clone())
        .filter(|cached| {
            cached.key == key
                && scan_time_ms.saturating_sub(cached.captured_ms) <= OPENCODE_SCAN_CACHE_TTL_MS
        })
        .map(|cached| refresh_cached_session_time_labels(&cached.sessions, scan_time_ms))
}

fn cache_opencode_scan(
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    sessions: &[AgentSession],
) {
    if let Ok(mut cache) = OPENCODE_SCAN_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *cache = Some(CachedOpenCodeScan {
            captured_ms: scan_time_ms,
            key: opencode_scan_cache_key(options),
            sessions: sessions.to_vec(),
        });
    }
}

fn opencode_scan_cache_key(options: &ResolvedScanOptions) -> OpenCodeScanCacheKey {
    OpenCodeScanCacheKey {
        max_sessions: options.max_sessions,
        active_window_ms: options.active_window_ms,
        hide_archived: options.hide_archived,
    }
}

fn clear_opencode_scan_cache() {
    if let Ok(mut cache) = OPENCODE_SCAN_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *cache = None;
    }
}

fn refresh_cached_session_time_labels(
    sessions: &[AgentSession],
    scan_time_ms: u64,
) -> Vec<AgentSession> {
    sessions
        .iter()
        .cloned()
        .map(|mut session| {
            session.time_label = time_label(session.updated_ms, scan_time_ms);
            session
        })
        .collect()
}

fn cached_or_read_opencode_session_summary(
    connection: &Connection,
    row: &OpenCodeSessionRow,
    summary_fetch_budget: &mut usize,
    batch_message_count: Option<u32>,
) -> OpenCodeSessionSummary {
    if let Some(summary) = cached_opencode_session_summary(&row.id, row.time_updated) {
        return summary;
    }

    if *summary_fetch_budget == 0 {
        let mut summary = lightweight_opencode_session_summary(row);
        summary.message_count = batch_message_count.unwrap_or(summary.message_count);
        return summary;
    }
    *summary_fetch_budget = summary_fetch_budget.saturating_sub(1);

    let summary = opencode_session_summary(connection, &row.id);
    cache_opencode_session_summary(&row.id, row.time_updated, summary.clone());
    summary
}

// 一条聚合查询拿一批会话的消息数，代替逐会话的摘要查询（后者单个约 9ms，全历史库要分钟级）。
fn batch_message_counts(connection: &Connection, session_ids: Vec<&str>) -> HashMap<String, u32> {
    let mut counts: HashMap<String, u32> = HashMap::new();
    if session_ids.is_empty() {
        return counts;
    }
    let Ok(ids_json) = serde_json::to_string(&session_ids) else {
        return counts;
    };
    let Ok(mut statement) = connection.prepare(
        "select session_id, count(*) \
         from message \
         where session_id in (select value from json_each(?1)) \
         group by session_id",
    ) else {
        return counts;
    };
    let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    }) else {
        return counts;
    };
    for (session_id, count) in rows.filter_map(Result::ok) {
        counts.insert(session_id, u32::try_from(count.max(0)).unwrap_or(u32::MAX));
    }
    counts
}

fn lightweight_opencode_session_summary(row: &OpenCodeSessionRow) -> OpenCodeSessionSummary {
    OpenCodeSessionSummary {
        latest_part_ms: row.time_updated.max(row.time_created),
        ..OpenCodeSessionSummary::default()
    }
}

fn cached_opencode_session_summary(
    session_id: &str,
    session_updated_ms: u64,
) -> Option<OpenCodeSessionSummary> {
    OPENCODE_SESSION_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|cache| cache.get(session_id).cloned())
        .filter(|cached| cached.session_updated_ms == session_updated_ms)
        .map(|cached| cached.summary)
}

fn cache_opencode_session_summary(
    session_id: &str,
    session_updated_ms: u64,
    summary: OpenCodeSessionSummary,
) {
    if let Ok(mut cache) = OPENCODE_SESSION_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cache.insert(
            session_id.to_string(),
            CachedOpenCodeSummary {
                session_updated_ms,
                summary,
            },
        );
        if cache.len() > 512 {
            let mut entries: Vec<(String, u64)> = cache
                .iter()
                .map(|(cached_session_id, cached)| {
                    (cached_session_id.clone(), cached.session_updated_ms)
                })
                .collect();
            entries.sort_by_key(|(_, updated_ms)| *updated_ms);
            let prune_count = cache.len().saturating_sub(512);
            for (cached_session_id, _) in entries.into_iter().take(prune_count) {
                cache.remove(&cached_session_id);
            }
        }
    }
}

fn read_opencode_session_row(
    row: &OpenCodeSessionRow,
    summary: OpenCodeSessionSummary,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    let updated_ms = row
        .time_updated
        .max(row.time_created)
        .max(summary.latest_part_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let workspace_path = clean_option(Some(row.directory.as_str())).map(str::to_string);
    let session_path = row
        .path
        .as_deref()
        .and_then(|path_text| clean_option(Some(path_text)))
        .map(str::to_string);
    let session_resource = opencode_session_resource(&row.id);
    let workspace_hint = workspace_path
        .as_deref()
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .or_else(|| {
            session_path
                .as_deref()
                .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        })
        .unwrap_or_else(|| "OpenCode".to_string());
    let title = clean_option(Some(row.title.as_str()))
        .and_then(title_candidate_from_text)
        .or_else(|| {
            summary
                .last_user_message
                .as_deref()
                .and_then(title_candidate_from_text)
        })
        .unwrap_or_else(|| fallback_session_title("OpenCode", &workspace_hint, &row.id));
    let status = status_from_activity(
        updated_ms,
        scan_time_ms,
        ActivitySource::ContentTimestamp,
        summary.status_hint,
    );
    let workspace_identity = build_workspace_identity(
        "opencode",
        &row.id,
        &workspace_hint,
        workspace_path.as_deref(),
        session_path.as_deref(),
        Some(&session_resource),
    );
    let mut todo_ids = summary.todo_ids;
    collect_todo_ids_from_text(&title, &mut todo_ids);
    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(summary.last_user_message);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(summary.last_ai_message);

    let plugin_workflow = detect_plugin_workflow_session_marker(
        "opencode",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );

    // session 表的汇总列是现成的滚动合计；OpenCode 的 cacheRead 不含在 input 里，
    // 毛输入要自己加回去。上下文/轮次/工具明细留给 get_session_usage_detail 懒加载。
    let mut usage = SessionUsage::default();
    if row.tokens_input > 0 || row.tokens_output > 0 || row.tokens_cache_read > 0 {
        usage.total_input_tokens = Some(
            row.tokens_input
                .saturating_add(row.tokens_cache_read)
                .saturating_add(row.tokens_cache_write),
        );
        usage.cached_input_tokens = Some(row.tokens_cache_read);
        usage.total_output_tokens = Some(row.tokens_output);
    }
    usage.cost_usd = (row.cost > 0.0).then_some(row.cost);
    let usage = (!usage.is_empty()).then_some(usage);

    Some(AgentSession {
        id: format!("opencode:{}", row.id),
        provider: "opencode".to_string(),
        provider_label: "OC".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path,
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count: summary.message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

fn opencode_session_summary(connection: &Connection, session_id: &str) -> OpenCodeSessionSummary {
    let mut summary = OpenCodeSessionSummary::default();
    let mut message_json_by_id: HashMap<String, Value> = HashMap::new();

    if let Ok(mut statement) = connection.prepare(
        "select id, time_updated, data \
         from message \
         where session_id = ?1 \
         order by time_updated desc \
         limit ?2",
    ) {
        if let Ok(rows) = statement.query_map(
            rusqlite::params![session_id, OPENCODE_PART_SCAN_LIMIT as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            for (message_id, time_updated, message_data) in rows.filter_map(Result::ok) {
                summary.latest_part_ms = summary.latest_part_ms.max(time_updated);
                summary.message_count = summary.message_count.saturating_add(1);
                if let Ok(message_json) = serde_json::from_str::<Value>(&message_data) {
                    merge_session_status_hint(
                        &mut summary.status_hint,
                        assistant_message_status_hint(&message_json),
                    );
                    message_json_by_id.insert(message_id, message_json);
                }
            }
        }
    }

    if let Ok(mut statement) = connection.prepare(
        "select message_id, time_updated, data \
         from part \
         where session_id = ?1 \
         order by time_updated desc \
         limit ?2",
    ) {
        if let Ok(rows) = statement.query_map(
            rusqlite::params![session_id, OPENCODE_PART_SCAN_LIMIT as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            for (message_id, time_updated, part_data) in rows.filter_map(Result::ok) {
                summary.latest_part_ms = summary.latest_part_ms.max(time_updated);
                let Ok(part_json) = serde_json::from_str::<Value>(&part_data) else {
                    continue;
                };
                let message_json = message_json_by_id.get(&message_id);
                merge_session_status_hint(
                    &mut summary.status_hint,
                    agent_part_status_hint(&part_json),
                );

                if let Some(text) = string_at(&part_json, &["/text"]) {
                    collect_todo_ids_from_text(text, &mut summary.todo_ids);
                }

                if string_at(&part_json, &["/type"]) != Some("text") {
                    continue;
                }
                let Some(text) = string_at(&part_json, &["/text"]).and_then(clean_preview_text)
                else {
                    continue;
                };
                match message_json.and_then(|message| string_at(message, &["/role"])) {
                    Some("user") if summary.last_user_message.is_none() => {
                        summary.last_user_message = Some(text);
                    }
                    Some("assistant")
                        if summary.last_ai_message.is_none() && !is_ai_model_noise_text(&text) =>
                    {
                        summary.last_ai_message = Some(text);
                    }
                    _ => {}
                }
            }
        }
    }

    summary
}

fn prepare_opencode_handoff_source_context(
    request: &HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    let session_id = raw_request_session_id(request.id.as_deref())
        .map(str::to_string)
        .or_else(|| {
            request
                .session_resource
                .as_deref()
                .and_then(opencode_session_id_from_resource)
        })
        .ok_or_else(|| "Missing OpenCode source session id".to_string())?;
    let db_path = opencode_db_path()
        .filter(|path| path.exists())
        .ok_or_else(|| "OpenCode database not found".to_string())?;
    let connection = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Failed to open OpenCode database: {}", error))?;
    let _ = connection.busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");
    let row = read_opencode_session_metadata(&connection, &session_id, request)?;
    let messages = read_opencode_transcript_messages(&connection, &session_id)?;
    let markdown = render_opencode_handoff_source_markdown(&row, &messages);
    let path = write_handoff_source_markdown(
        "opencode",
        &row.id,
        row.time_updated.max(row.time_created),
        &markdown,
    )?;
    let inline_summary = handoff_inline_summary("OpenCode", &row.id, &messages);

    Ok(HandoffSourceContext {
        provider: "opencode".to_string(),
        session_id: Some(session_id),
        primary_source_file: Some(path_to_cli_string(&path)),
        inline_summary,
        message_count: messages.len() as u32,
        warning: None,
    })
}

fn read_opencode_session_metadata(
    connection: &Connection,
    session_id: &str,
    request: &HandoffSourceContextRequest,
) -> Result<OpenCodeSessionRow, String> {
    let mut statement = connection
        .prepare(&format!(
            "{} \
             from session \
             where id = ?1 \
             limit 1",
            if sqlite_table_has_column(connection, "session", "path") {
                "select id, title, directory, path, time_created, time_updated, time_archived"
            } else {
                "select id, title, directory, null as path, time_created, time_updated, time_archived"
            }
        ))
        .map_err(|error| format!("Failed to prepare OpenCode session query: {}", error))?;

    let result = statement.query_row(rusqlite::params![session_id], |row| {
        let time_archived: Option<i64> = row.get(6)?;
        Ok(OpenCodeSessionRow {
            id: row.get(0)?,
            title: row.get(1)?,
            directory: row.get(2)?,
            path: row.get(3)?,
            time_created: sqlite_millis_to_u64(row.get::<_, i64>(4)?),
            time_updated: sqlite_millis_to_u64(row.get::<_, i64>(5)?),
            time_archived: time_archived.map(sqlite_millis_to_u64),
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        })
    });

    match result {
        Ok(row) => Ok(row),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(OpenCodeSessionRow {
            id: session_id.to_string(),
            title: request
                .title
                .as_deref()
                .and_then(|title| clean_option(Some(title)))
                .unwrap_or("OpenCode source session")
                .to_string(),
            directory: request
                .workspace_path
                .as_deref()
                .and_then(|path| clean_option(Some(path)))
                .unwrap_or("")
                .to_string(),
            path: request
                .session_path
                .as_deref()
                .and_then(|path| clean_option(Some(path)))
                .map(str::to_string),
            time_created: current_time_ms(),
            time_updated: current_time_ms(),
            time_archived: None,
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        }),
        Err(error) => Err(format!(
            "Failed to read OpenCode session metadata: {}",
            error
        )),
    }
}

fn read_opencode_transcript_messages(
    connection: &Connection,
    session_id: &str,
) -> Result<Vec<HandoffTranscriptMessage>, String> {
    let mut messages = Vec::new();
    let mut message_index_by_id = HashMap::new();
    let mut statement = connection
        .prepare(
            "select id, time_created, time_updated, data \
             from message \
             where session_id = ?1 \
             order by time_created asc, time_updated asc, id asc",
        )
        .map_err(|error| format!("Failed to prepare OpenCode message query: {}", error))?;
    let rows = statement
        .query_map(rusqlite::params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                sqlite_millis_to_u64(row.get::<_, i64>(2)?),
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("Failed to read OpenCode messages: {}", error))?;

    for (message_id, time_created, time_updated, message_data) in rows.filter_map(Result::ok) {
        let role = serde_json::from_str::<Value>(&message_data)
            .ok()
            .and_then(|json| string_at(&json, &["/role"]).map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string());
        message_index_by_id.insert(message_id.clone(), messages.len());
        messages.push(HandoffTranscriptMessage {
            id: message_id,
            role,
            time_ms: time_updated.max(time_created),
            parts: Vec::new(),
        });
    }

    let mut part_statement = connection
        .prepare(
            "select message_id, time_created, time_updated, data \
             from part \
             where session_id = ?1 \
             order by time_created asc, time_updated asc, id asc",
        )
        .map_err(|error| format!("Failed to prepare OpenCode part query: {}", error))?;
    let part_rows = part_statement
        .query_map(rusqlite::params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                sqlite_millis_to_u64(row.get::<_, i64>(2)?),
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("Failed to read OpenCode parts: {}", error))?;

    for (message_id, time_created, time_updated, part_data) in part_rows.filter_map(Result::ok) {
        let Some(part) = handoff_transcript_part_from_data(&part_data) else {
            continue;
        };
        if let Some(index) = message_index_by_id.get(&message_id).copied() {
            messages[index].time_ms = messages[index].time_ms.max(time_updated.max(time_created));
            messages[index].parts.push(part);
        }
    }

    Ok(messages)
}

fn handoff_transcript_part_from_data(part_data: &str) -> Option<HandoffTranscriptPart> {
    let part_json = serde_json::from_str::<Value>(part_data).ok()?;
    let part_type = string_at(&part_json, &["/type"]).unwrap_or("unknown");
    match part_type {
        "text" => string_at(&part_json, &["/text"])
            .and_then(clean_handoff_part_text)
            .map(|text| HandoffTranscriptPart {
                label: "text".to_string(),
                text,
            }),
        "tool" => handoff_tool_part_text(&part_json).map(|text| HandoffTranscriptPart {
            label: "tool".to_string(),
            text,
        }),
        "reasoning" => Some(HandoffTranscriptPart {
            label: "reasoning".to_string(),
            text: "[reasoning omitted from portable handoff context]".to_string(),
        }),
        "step-start" | "step-finish" => Some(HandoffTranscriptPart {
            label: part_type.to_string(),
            text: compact_json_for_handoff(&part_json, 2_000),
        }),
        _ => Some(HandoffTranscriptPart {
            label: part_type.to_string(),
            text: compact_json_for_handoff(&part_json, 8_000),
        }),
    }
}

fn handoff_tool_part_text(part_json: &Value) -> Option<String> {
    let tool = string_at(part_json, &["/tool"]).unwrap_or("unknown");
    let status = string_at(part_json, &["/state/status"]).unwrap_or("unknown");
    let call_id = string_at(part_json, &["/callID"]).unwrap_or("");
    let mut lines = vec![format!(
        "[tool: {} status={} callID={}]",
        tool, status, call_id
    )];

    if let Some(input) = part_json.pointer("/state/input") {
        if !input.is_null() {
            lines.push("input:".to_string());
            lines.push(compact_json_for_handoff(input, 12_000));
        }
    }
    if let Some(error) = string_at(part_json, &["/state/error"]).and_then(clean_handoff_part_text) {
        lines.push("error:".to_string());
        lines.push(error);
    }
    if let Some(raw) = string_at(part_json, &["/state/raw"]).and_then(clean_handoff_part_text) {
        lines.push("raw output:".to_string());
        lines.push(raw);
    }

    clean_handoff_part_text(&lines.join("\n"))
}

fn clean_handoff_part_text(raw_text: &str) -> Option<String> {
    let cleaned = clean_preview_text(raw_text)?;
    Some(limit_chars(&cleaned, HANDOFF_PART_MAX_CHARS))
}

fn compact_json_for_handoff(value: &Value, max_chars: usize) -> String {
    let text = serde_json::to_string(value).unwrap_or_else(|_| value.to_string());
    limit_chars(&text, max_chars)
}

fn limit_chars(text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    let mut truncated = false;
    for (index, character) in text.chars().enumerate() {
        if index >= max_chars {
            truncated = true;
            break;
        }
        output.push(character);
    }
    if truncated {
        output.push_str("\n[truncated]");
    }
    output
}

fn render_opencode_handoff_source_markdown(
    row: &OpenCodeSessionRow,
    messages: &[HandoffTranscriptMessage],
) -> String {
    let mut output = String::new();
    output.push_str("# AgentWatcher OpenCode Source Session\n\n");
    output.push_str("This file is generated by AgentWatcher for cross-provider handoff. Source session A is reference context only; the new task in session B has priority.\n\n");
    output.push_str("## Metadata\n\n");
    output.push_str("- Provider: OpenCode\n");
    output.push_str(&format!("- Session ID: {}\n", row.id));
    output.push_str(&format!("- Title: {}\n", row.title));
    output.push_str(&format!("- Workspace: {}\n", row.directory));
    output.push_str(&format!(
        "- Session resource: {}\n",
        opencode_session_resource(&row.id)
    ));
    output.push_str(&format!("- Message count: {}\n", messages.len()));
    output.push_str(&render_handoff_transcript_body(
        "OpenCode",
        messages,
    ));
    output
}

fn render_handoff_transcript_body(
    provider_name: &str,
    messages: &[HandoffTranscriptMessage],
) -> String {
    let mut output = String::from("\n## Transcript\n\n");
    if messages.is_empty() {
        output.push_str(&format!(
            "_No {} message/part rows were readable from the local SQLite database._\n",
            provider_name
        ));
        return output;
    }

    for message in messages {
        output.push_str(&format!(
            "### {} · {} · {}\n\n",
            message.role, message.id, message.time_ms
        ));
        if message.parts.is_empty() {
            output.push_str("_No readable parts._\n\n");
            continue;
        }
        for part in &message.parts {
            output.push_str(&format!("#### {}\n\n", part.label));
            output.push_str(&part.text);
            output.push_str("\n\n");
        }
    }

    output
}

fn write_handoff_source_markdown(
    provider: &str,
    file_stem: &str,
    timestamp_ms: u64,
    markdown: &str,
) -> Result<PathBuf, String> {
    let dir = env::temp_dir()
        .join("AgentWatcher")
        .join("handoff-sources")
        .join(provider);
    fs::create_dir_all(&dir)
        .map_err(|error| format!("Failed to prepare handoff source directory: {}", error))?;
    let file_name = format!("{}-{}.md", safe_file_name_token(file_stem), timestamp_ms);
    let path = dir.join(file_name);
    let temp_path = path.with_extension("md.tmp");
    fs::write(&temp_path, markdown)
        .map_err(|error| format!("Failed to write {} handoff source: {}", provider, error))?;
    if path.exists() {
        fs::remove_file(&path)
            .map_err(|error| format!("Failed to replace {} handoff source: {}", provider, error))?;
    }
    fs::rename(&temp_path, &path)
        .map_err(|error| format!("Failed to finalize {} handoff source: {}", provider, error))?;
    cleanup_agentwatcher_temp_artifacts(current_time_ms());
    Ok(path)
}

fn handoff_inline_summary(
    provider_name: &str,
    session_id: &str,
    messages: &[HandoffTranscriptMessage],
) -> Option<String> {
    let last_user = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .and_then(|message| message.parts.iter().find(|part| part.label == "text"))
        .map(|part| limit_chars(&part.text, 700));
    let last_assistant = messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .and_then(|message| message.parts.iter().find(|part| part.label == "text"))
        .map(|part| limit_chars(&part.text, 1_200));
    let mut lines = vec![
        format!(
            "{} source file was exported from SQLite for session {}.",
            provider_name, session_id
        ),
        format!("Exported message count: {}.", messages.len()),
    ];
    if let Some(last_user) = last_user {
        lines.push(format!("Latest user text in export: {}", last_user));
    }
    if let Some(last_assistant) = last_assistant {
        lines.push(format!(
            "Latest assistant text in export: {}",
            last_assistant
        ));
    }
    clean_preview_text(&lines.join("\n"))
}

fn scan_zcode_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(db_path) = zcode_db_path() else {
        return Vec::new();
    };
    if !db_path.exists() {
        return Vec::new();
    }
    if let Some(cached_sessions) = cached_zcode_scan(scan_time_ms, options) {
        return cached_sessions;
    }

    let Some(connection) = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS) else {
        return Vec::new();
    };

    let mut statement = match connection.prepare(
        "select id, title, directory, task_type, time_created, time_updated, time_archived \
         from session \
         where (?2 = 0 or time_updated >= ?2 or time_created >= ?2) \
           and (?3 = 0 or time_archived is null) \
           and task_type <> 'subagent_child' \
         order by time_updated desc \
         limit ?1",
    ) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };

    let active_cutoff_ms = scan_time_ms.saturating_sub(options.active_window_ms) as i64;
    let hide_archived = if options.hide_archived { 1_i64 } else { 0_i64 };
    let rows = match statement.query_map(
        rusqlite::params![
            sqlite_session_scan_limit(options, ZCODE_SESSION_SCAN_LIMIT_MAX) as i64,
            active_cutoff_ms,
            hide_archived
        ],
        zcode_session_row_from_sql,
    ) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    let mut candidate_rows: Vec<ZcodeSessionRow> = Vec::new();
    for row in rows.filter_map(Result::ok) {
        if options.hide_archived && row.time_archived.is_some() {
            continue;
        }
        if row.task_type.as_deref() == Some("subagent_child") {
            continue;
        }
        let row_updated_ms = row.time_updated.max(row.time_created);
        if !is_active_session(row_updated_ms, scan_time_ms, options) {
            continue;
        }
        candidate_rows.push(row);
    }
    let usage_by_session = zcode_usage_by_session(
        &connection,
        &candidate_rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
    );
    let batch_counts = if is_full_history(options) {
        batch_message_counts(
            &connection,
            candidate_rows
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
        )
    } else {
        HashMap::new()
    };

    let mut sessions = Vec::new();
    let mut summary_fetch_budget = ZCODE_SUMMARY_FETCH_BUDGET.min(options.max_sessions);
    for row in &candidate_rows {
        let summary = cached_or_read_zcode_session_summary(
            &connection,
            row,
            &mut summary_fetch_budget,
            batch_counts.get(&row.id).copied(),
        );
        let usage = usage_by_session.get(&row.id).cloned();
        if let Some(session) = read_zcode_session_row(row, summary, scan_time_ms, options, usage) {
            sessions.push(session);
            if sessions.len() >= options.max_sessions {
                break;
            }
        }
    }

    cache_zcode_scan(scan_time_ms, options, &sessions);
    sessions
}

fn zcode_db_path() -> Option<PathBuf> {
    user_home().map(|user_profile| {
        user_profile
            .join(".zcode")
            .join("cli")
            .join("db")
            .join("db.sqlite")
    })
}

fn zcode_usage_by_session(
    connection: &Connection,
    session_ids: &[String],
) -> HashMap<String, SessionUsage> {
    let mut usage_by_session: HashMap<String, SessionUsage> = HashMap::new();
    if session_ids.is_empty() {
        return usage_by_session;
    }
    let Ok(ids_json) = serde_json::to_string(session_ids) else {
        return usage_by_session;
    };

    // model_usage/tool_usage 是 ZCode 0.15.0+ 的观测表；旧库缺表时整体降级为无用量。
    // input_tokens 是毛口径、已包含 cache_read，直接求和，不再叠加缓存列。
    if let Ok(mut statement) = connection.prepare(
        "select session_id, count(*), sum(input_tokens), sum(output_tokens), \
                sum(cache_read_input_tokens) \
         from model_usage \
         where session_id in (select value from json_each(?1)) \
         group by session_id",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        }) {
            for (session_id, calls, input, output, cache_read) in rows.filter_map(Result::ok) {
                let entry = usage_by_session.entry(session_id).or_default();
                entry.model_calls = Some(u32::try_from(calls.max(0)).unwrap_or(u32::MAX));
                entry.total_input_tokens =
                    input.filter(|value| *value > 0).map(|value| value as u64);
                entry.total_output_tokens =
                    output.filter(|value| *value > 0).map(|value| value as u64);
                entry.cached_input_tokens = cache_read
                    .filter(|value| *value > 0)
                    .map(|value| value as u64);
            }
        }
    }

    // 活跃时长用调用区间并集：并行调用对 duration_ms 求和会超过墙钟跨度。
    // 行按 started_at/completed_at 落区间，缺 completed_at 时退回 started_at+duration_ms。
    if let Ok(mut statement) = connection.prepare(
        "select session_id, started_at, completed_at, duration_ms \
         from model_usage \
         where session_id in (select value from json_each(?1)) \
           and started_at > 0",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        }) {
            let mut intervals_by_session: HashMap<String, Vec<(u64, u64)>> = HashMap::new();
            for (session_id, started_at, completed_at, duration_ms) in rows.filter_map(Result::ok)
            {
                let Some(start_ms) = started_at.filter(|value| *value > 0) else {
                    continue;
                };
                let start_ms = start_ms as u64;
                let end_ms = completed_at
                    .filter(|value| *value > start_ms as i64)
                    .map(|value| value as u64)
                    .unwrap_or_else(|| {
                        start_ms.saturating_add(duration_ms.unwrap_or(0).max(0) as u64)
                    });
                intervals_by_session
                    .entry(session_id)
                    .or_default()
                    .push((start_ms, end_ms));
            }
            for (session_id, intervals) in intervals_by_session {
                let union_ms = unioned_interval_ms(&intervals);
                if union_ms > 0 {
                    usage_by_session
                        .entry(session_id)
                        .or_default()
                        .active_duration_ms = Some(union_ms);
                }
            }
        }
    }

    if let Ok(mut statement) = connection.prepare(
        "select session_id, count(*) \
         from tool_usage \
         where session_id in (select value from json_each(?1)) \
         group by session_id",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        }) {
            for (session_id, calls) in rows.filter_map(Result::ok) {
                let entry = usage_by_session.entry(session_id).or_default();
                entry.tool_calls = Some(u32::try_from(calls.max(0)).unwrap_or(u32::MAX));
            }
        }
    }

    if let Ok(mut statement) = connection.prepare(
        "select session_id, model_id \
         from model_usage \
         where session_id in (select value from json_each(?1)) \
         group by session_id, model_id",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for (session_id, model_id) in rows.filter_map(Result::ok) {
                if let Some(entry) = usage_by_session.get_mut(&session_id) {
                    push_usage_model(&mut entry.models, &model_id);
                }
            }
        }
    }

    // 用户轮次与当前上下文只能从 message JSON 拿；按时间升序扫一遍，
    // 每个会话留下的就是最后一次 assistant 消息的值。
    if let Ok(mut statement) = connection.prepare(
        "select session_id, \
                json_extract(data, '$.role'), \
                json_extract(data, '$.tokens.input'), \
                json_extract(data, '$.semantics.origin') \
         from message \
         where session_id in (select value from json_each(?1)) \
         order by time_created asc",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        }) {
            for (session_id, role, context_input, origin) in rows.filter_map(Result::ok) {
                let Some(entry) = usage_by_session.get_mut(&session_id) else {
                    continue;
                };
                if role.as_deref() == Some("user") && origin.as_deref() == Some("real_user") {
                    entry.user_turns = Some(entry.user_turns.unwrap_or(0).saturating_add(1));
                }
                // in-flight 消息 input=0，跳过，只认真实请求。
                if role.as_deref() == Some("assistant") {
                    if let Some(context) = context_input.filter(|value| *value > 0) {
                        entry.context_tokens = Some(context as u64);
                    }
                }
            }
        }
    }

    usage_by_session.retain(|_, usage| !usage.is_empty());
    usage_by_session
}

fn zcode_usage_detail(session_id: &str) -> SessionUsageDetail {
    let mut detail = SessionUsageDetail {
        usage: None,
        top_tools: Vec::new(),
    };
    let Some(db_path) = zcode_db_path() else {
        return detail;
    };
    let Ok(connection) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return detail;
    };
    let _ = connection.busy_timeout(Duration::from_millis(ZCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");

    let usage_map =
        zcode_usage_by_session(&connection, &[session_id.to_string()]);
    if let Some(mut usage) = usage_map.get(session_id).cloned() {
        if let Ok(mut statement) = connection.prepare(
            "select tool_name, count(*) \
             from tool_usage \
             where session_id = ?1 \
             group by tool_name \
             order by count(*) desc \
             limit 5",
        ) {
            if let Ok(rows) = statement.query_map([session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            }) {
                detail.top_tools = rows
                    .filter_map(Result::ok)
                    .map(|(name, count)| UsageToolCount {
                        name,
                        count: u32::try_from(count.max(0)).unwrap_or(u32::MAX),
                    })
                    .collect();
            }
        }
        if let Ok(mut statement) = connection.prepare(
            "select started_at, completed_at, duration_ms \
             from model_usage where session_id = ?1 and started_at > 0",
        ) {
            if let Ok(rows) = statement.query_map([session_id], |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            }) {
                let intervals: Vec<(u64, u64)> = rows
                    .filter_map(Result::ok)
                    .filter_map(|(started_at, completed_at, duration_ms)| {
                        let start_ms = started_at.filter(|value| *value > 0)? as u64;
                        let end_ms = completed_at
                            .filter(|value| *value > start_ms as i64)
                            .map(|value| value as u64)
                            .unwrap_or_else(|| {
                                start_ms.saturating_add(duration_ms.unwrap_or(0).max(0) as u64)
                            });
                        Some((start_ms, end_ms))
                    })
                    .collect();
                let union_ms = unioned_interval_ms(&intervals);
                if union_ms > 0 {
                    usage.active_duration_ms = Some(union_ms);
                }
            }
        }
        detail.usage = Some(usage);
    }
    detail
}

fn cached_zcode_scan(
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<Vec<AgentSession>> {
    let key = zcode_scan_cache_key(options);
    ZCODE_SCAN_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|cache| cache.clone())
        .filter(|cached| {
            cached.key == key
                && scan_time_ms.saturating_sub(cached.captured_ms) <= ZCODE_SCAN_CACHE_TTL_MS
        })
        .map(|cached| refresh_cached_session_time_labels(&cached.sessions, scan_time_ms))
}

/// ZCode 的逐调用时间轴：model_usage 每行就是一次模型请求，带 started_at
/// 与 input/output/cache 分列；当前上下文取该次调用的毛输入。工具时间点
/// 走 part 表 data.tool，用户轮次走 message 的 semantics.origin='real_user'。
fn zcode_session_timeline(
    session_id: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let db_path = zcode_db_path().filter(|path| path.exists())?;
    let Ok(connection) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return None;
    };
    let _ = connection.busy_timeout(Duration::from_millis(ZCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");
    zcode_session_timeline_on(&connection, session_id)
}

fn zcode_session_timeline_on(
    connection: &Connection,
    session_id: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    // 逐轮审计列与用量列同查：variant 是档位，重试、错误、上下文超限与
    // 首 token 时延只在 model_usage 表里有。
    if let Ok(mut statement) = connection.prepare(
        "select started_at, model_id, input_tokens, output_tokens, cache_read_input_tokens, \
                variant, reasoning_tokens, time_to_first_token_ms, retry_count, \
                error_type, context_exceeded \
         from model_usage \
         where session_id = ?1 and started_at > 0 \
         order by started_at",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| {
            Ok((
                row.get::<_, Option<i64>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<i64>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<i64>>(10)?,
            ))
        }) {
            for (started_at, model_id, input, output, cache_read, variant, reasoning, ttft, retries, error_type, context_exceeded) in
                rows.filter_map(Result::ok)
            {
                let Some(start_ms) = started_at.filter(|value| *value > 0) else {
                    continue;
                };
                let input_tokens = input.unwrap_or(0).max(0) as u64;
                let output_tokens = output.unwrap_or(0).max(0) as u64;
                if input_tokens.saturating_add(output_tokens) == 0 {
                    continue;
                }
                calls.push(LifecycleCallPoint {
                    t_ms: start_ms as u64,
                    model: model_id.filter(|value| !value.is_empty()),
                    input_tokens,
                    cached_input_tokens: cache_read
                        .filter(|value| *value > 0)
                        .map(|value| value as u64),
                    output_tokens,
                    context_tokens: (input_tokens > 0).then_some(input_tokens),
                    effort_or_variant: variant.filter(|value| !value.is_empty()),
                    reasoning_tokens: reasoning.filter(|value| *value > 0).map(|value| value as u64),
                    ttft_ms: ttft.filter(|value| *value > 0).map(|value| value as u64),
                    retries: retries.filter(|value| *value > 0).map(|value| value as u32),
                    error_type: error_type.filter(|value| !value.is_empty()),
                    context_exceeded: context_exceeded.unwrap_or(0) != 0,
                    ..Default::default()
                });
            }
        }
    }

    let mut turn_timestamps: Vec<u64> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select time_created from message \
         where session_id = ?1 and time_created > 0 \
           and json_extract(data, '$.semantics.origin') = 'real_user' \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| row.get::<_, i64>(0)) {
            for stamp in rows.filter_map(Result::ok) {
                if stamp > 0 {
                    turn_timestamps.push(stamp as u64);
                }
            }
        }
    }

    let mut tool_timestamps: Vec<u64> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select time_created from part \
         where session_id = ?1 and time_created > 0 \
           and json_extract(data, '$.tool') is not null \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| row.get::<_, i64>(0)) {
            for stamp in rows.filter_map(Result::ok) {
                if stamp > 0 {
                    tool_timestamps.push(stamp as u64);
                }
            }
        }
    }

    if calls.is_empty() && turn_timestamps.is_empty() && tool_timestamps.is_empty() {
        return None;
    }
    Some((
        calls,
        turn_timestamps,
        tool_timestamps,
        None,
        Vec::new(),
    ))
}

/// OpenCode 的逐调用时间轴：assistant 消息逐条带 tokens 与 modelID。
/// OpenCode 的 tokens.total = input+output+reasoning+cacheRead（cacheRead
/// 不含在 input 里，与 ZCode 相反），当前上下文取 total。
fn opencode_session_timeline(
    session_id: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let db_path = opencode_db_path().filter(|path| path.exists())?;
    let Ok(connection) = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return None;
    };
    let _ = connection
        .busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");
    opencode_session_timeline_on(&connection, session_id)
}

fn opencode_session_timeline_on(
    connection: &Connection,
    session_id: &str,
) -> Option<(Vec<LifecycleCallPoint>, Vec<u64>, Vec<u64>, Option<u64>, Vec<OrchestrationEvent>)> {
    let mut calls: Vec<LifecycleCallPoint> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select time_created, \
                json_extract(data, '$.tokens.input'), \
                json_extract(data, '$.tokens.output'), \
                json_extract(data, '$.tokens.cacheRead'), \
                json_extract(data, '$.tokens.total'), \
                json_extract(data, '$.modelID'), \
                json_extract(data, '$.variant'), \
                json_extract(data, '$.tokens.reasoning'), \
                json_extract(data, '$.cost') \
         from message \
         where session_id = ?1 and time_created > 0 \
           and json_extract(data, '$.role') = 'assistant' \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<i64>>(7)?,
                row.get::<_, Option<f64>>(8)?,
            ))
        }) {
            for (time_created, input, output, cache_read, total, model_id, variant, reasoning, cost) in
                rows.filter_map(Result::ok)
            {
                if time_created <= 0 {
                    continue;
                }
                let input_tokens = input.unwrap_or(0).max(0) as u64;
                let output_tokens = output.unwrap_or(0).max(0) as u64;
                if input_tokens.saturating_add(output_tokens) == 0 && total.unwrap_or(0) <= 0 {
                    continue;
                }
                calls.push(LifecycleCallPoint {
                    t_ms: time_created as u64,
                    model: model_id.filter(|value| !value.is_empty()),
                    input_tokens,
                    cached_input_tokens: cache_read
                        .filter(|value| *value > 0)
                        .map(|value| value as u64),
                    output_tokens,
                    context_tokens: total.filter(|value| *value > 0).map(|value| value as u64),
                    // 逐轮审计：OpenCode 的 data 里有 variant（档位）、reasoning
                    // token 与美元成本；没有重试与错误列。
                    effort_or_variant: variant.filter(|value| !value.is_empty()),
                    reasoning_tokens: reasoning
                        .filter(|value| *value > 0)
                        .map(|value| value as u64),
                    cost_usd: cost.filter(|value| *value > 0.0),
                    ..Default::default()
                });
            }
        }
    }

    let mut turn_timestamps: Vec<u64> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select time_created from message \
         where session_id = ?1 and time_created > 0 \
           and json_extract(data, '$.role') = 'user' \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| row.get::<_, i64>(0)) {
            for stamp in rows.filter_map(Result::ok) {
                if stamp > 0 {
                    turn_timestamps.push(stamp as u64);
                }
            }
        }
    }

    let mut tool_timestamps: Vec<u64> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select time_created from part \
         where session_id = ?1 and time_created > 0 and type = 'tool' \
         order by time_created",
    ) {
        if let Ok(rows) = statement.query_map([session_id], |row| row.get::<_, i64>(0)) {
            for stamp in rows.filter_map(Result::ok) {
                if stamp > 0 {
                    tool_timestamps.push(stamp as u64);
                }
            }
        }
    }

    if calls.is_empty() && turn_timestamps.is_empty() && tool_timestamps.is_empty() {
        return None;
    }
    Some((
        calls,
        turn_timestamps,
        tool_timestamps,
        None,
        Vec::new(),
    ))
}

fn cache_zcode_scan(
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    sessions: &[AgentSession],
) {
    if let Ok(mut cache) = ZCODE_SCAN_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *cache = Some(CachedZcodeScan {
            captured_ms: scan_time_ms,
            key: zcode_scan_cache_key(options),
            sessions: sessions.to_vec(),
        });
    }
}

fn zcode_scan_cache_key(options: &ResolvedScanOptions) -> ZcodeScanCacheKey {
    ZcodeScanCacheKey {
        max_sessions: options.max_sessions,
        active_window_ms: options.active_window_ms,
        hide_archived: options.hide_archived,
    }
}

fn clear_zcode_scan_cache() {
    if let Ok(mut cache) = ZCODE_SCAN_CACHE.get_or_init(|| Mutex::new(None)).lock() {
        *cache = None;
    }
}

fn cached_or_read_zcode_session_summary(
    connection: &Connection,
    row: &ZcodeSessionRow,
    summary_fetch_budget: &mut usize,
    batch_message_count: Option<u32>,
) -> ZcodeSessionSummary {
    if let Some(cached) = cached_zcode_session_summary(&row.id, row.time_updated) {
        return cached;
    }
    if *summary_fetch_budget == 0 {
        let mut summary = lightweight_zcode_session_summary(row);
        summary.message_count = batch_message_count.unwrap_or(summary.message_count);
        return summary;
    }
    *summary_fetch_budget = summary_fetch_budget.saturating_sub(1);
    let summary = zcode_session_summary(connection, &row.id);
    cache_zcode_session_summary(&row.id, row.time_updated, summary.clone());
    summary
}

fn lightweight_zcode_session_summary(row: &ZcodeSessionRow) -> ZcodeSessionSummary {
    ZcodeSessionSummary {
        latest_part_ms: row.time_updated.max(row.time_created),
        ..ZcodeSessionSummary::default()
    }
}

fn cached_zcode_session_summary(
    session_id: &str,
    session_updated_ms: u64,
) -> Option<ZcodeSessionSummary> {
    ZCODE_SESSION_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|cache| cache.get(session_id).cloned())
        .filter(|cached| cached.session_updated_ms == session_updated_ms)
        .map(|cached| cached.summary)
}

fn cache_zcode_session_summary(
    session_id: &str,
    session_updated_ms: u64,
    summary: ZcodeSessionSummary,
) {
    if let Ok(mut cache) = ZCODE_SESSION_SUMMARY_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        cache.insert(
            session_id.to_string(),
            CachedZcodeSummary {
                session_updated_ms,
                summary,
            },
        );
        if cache.len() > 512 {
            let mut entries: Vec<(String, u64)> = cache
                .iter()
                .map(|(cached_session_id, cached)| {
                    (cached_session_id.clone(), cached.session_updated_ms)
                })
                .collect();
            entries.sort_by_key(|(_, updated_ms)| *updated_ms);
            let prune_count = cache.len().saturating_sub(512);
            for (cached_session_id, _) in entries.into_iter().take(prune_count) {
                cache.remove(&cached_session_id);
            }
        }
    }
}

fn zcode_session_summary(connection: &Connection, session_id: &str) -> ZcodeSessionSummary {
    let mut summary = ZcodeSessionSummary::default();
    let mut message_json_by_id: HashMap<String, Value> = HashMap::new();

    if let Ok(count) = connection.query_row(
        "select count(*) from message where session_id = ?1",
        rusqlite::params![session_id],
        |row| row.get::<_, i64>(0),
    ) {
        summary.message_count = count.max(0) as u32;
    }

    if let Ok(mut statement) = connection.prepare(
        "select id, time_updated, data \
         from message \
         where session_id = ?1 \
         order by time_updated desc \
         limit ?2",
    ) {
        if let Ok(rows) = statement.query_map(
            rusqlite::params![session_id, ZCODE_PART_SCAN_LIMIT as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            for (message_id, time_updated, message_data) in rows.filter_map(Result::ok) {
                summary.latest_part_ms = summary.latest_part_ms.max(time_updated);
                if let Ok(message_json) = serde_json::from_str::<Value>(&message_data) {
                    merge_session_status_hint(
                        &mut summary.status_hint,
                        assistant_message_status_hint(&message_json),
                    );
                    message_json_by_id.insert(message_id, message_json);
                }
            }
        }
    }

    if let Ok(mut statement) = connection.prepare(
        "select message_id, time_updated, data \
         from part \
         where session_id = ?1 \
         order by time_updated desc \
         limit ?2",
    ) {
        if let Ok(rows) = statement.query_map(
            rusqlite::params![session_id, ZCODE_PART_SCAN_LIMIT as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            for (message_id, time_updated, part_data) in rows.filter_map(Result::ok) {
                summary.latest_part_ms = summary.latest_part_ms.max(time_updated);
                let Ok(part_json) = serde_json::from_str::<Value>(&part_data) else {
                    continue;
                };
                let message_json = message_json_by_id.get(&message_id);
                merge_session_status_hint(
                    &mut summary.status_hint,
                    agent_part_status_hint(&part_json),
                );

                if let Some(text) = string_at(&part_json, &["/text"]) {
                    collect_todo_ids_from_text(text, &mut summary.todo_ids);
                }

                if string_at(&part_json, &["/type"]) != Some("text") {
                    continue;
                }
                let Some(text) = string_at(&part_json, &["/text"]).and_then(clean_preview_text)
                else {
                    continue;
                };
                match message_json.and_then(|message| string_at(message, &["/role"])) {
                    Some("user") if summary.last_user_message.is_none() => {
                        summary.last_user_message = Some(text);
                    }
                    Some("assistant")
                        if summary.last_ai_message.is_none() && !is_ai_model_noise_text(&text) =>
                    {
                        summary.last_ai_message = Some(text);
                    }
                    _ => {}
                }
            }
        }
    }

    summary
}

fn read_zcode_session_row(
    row: &ZcodeSessionRow,
    summary: ZcodeSessionSummary,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    usage: Option<SessionUsage>,
) -> Option<AgentSession> {
    let updated_ms = row
        .time_updated
        .max(row.time_created)
        .max(summary.latest_part_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let workspace_path = clean_option(Some(row.directory.as_str())).map(str::to_string);
    let workspace_hint = workspace_path
        .as_deref()
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .unwrap_or_else(|| "ZCode".to_string());
    let title = clean_option(Some(row.title.as_str()))
        .and_then(title_candidate_from_text)
        .or_else(|| {
            summary
                .last_user_message
                .as_deref()
                .and_then(title_candidate_from_text)
        })
        .unwrap_or_else(|| fallback_session_title("ZCode", &workspace_hint, &row.id));
    // session.time_updated 是亚秒级心跳，空闲时可能空刷；状态机的新鲜度必须用
    // message/part 的内容时间戳，否则空闲会话会被误判为 running。
    let status = status_from_activity(
        summary.latest_part_ms.max(row.time_created),
        scan_time_ms,
        ActivitySource::ContentTimestamp,
        summary.status_hint,
    );
    let workspace_identity = build_workspace_identity(
        "zcode",
        &row.id,
        &workspace_hint,
        workspace_path.as_deref(),
        None,
        None,
    );
    let mut todo_ids = summary.todo_ids;
    collect_todo_ids_from_text(&title, &mut todo_ids);
    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(summary.last_user_message);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(summary.last_ai_message);

    let plugin_workflow = detect_plugin_workflow_session_marker(
        "zcode",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let mut zcode_usage = usage;
    if let Some(zcode_usage) = zcode_usage.as_mut() {
        if zcode_usage.duration_ms.is_none() {
            zcode_usage.duration_ms = row
                .time_updated
                .checked_sub(row.time_created)
                .filter(|duration| *duration > 0);
        }
    }

    Some(AgentSession {
        id: format!("zcode:{}", row.id),
        provider: "zcode".to_string(),
        provider_label: "ZC".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: None,
        session_resource: None,
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count: summary.message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage: zcode_usage,
    })
}

fn open_zcode_session(session: &OpenSessionRequest) -> Result<(), String> {
    let _ = raw_request_session_id(session.id.as_deref());
    let _ = clean_option(session.workspace_path.as_deref());
    // 跳转暂不实现（用户拍板）：ZCode 官方无会话级深链（feedback#465 待响应）、
    // 桌面发行版不含 @zcode/tui、独立 CLI 未公开分发。扫描/悬浮预览/接续上下文导出不受影响。
    Err("ZCode session jump is not supported yet: 官方暂无会话级深链与可用的独立 CLI；悬浮预览与接续上下文导出可用".to_string())
}

fn prepare_zcode_handoff_source_context(
    request: &HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    let session_id = raw_request_session_id(request.id.as_deref())
        .map(str::to_string)
        .ok_or_else(|| "Missing ZCode source session id".to_string())?;
    let db_path = zcode_db_path()
        .filter(|path| path.exists())
        .ok_or_else(|| "ZCode database not found".to_string())?;
    let connection = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Failed to open ZCode database: {}", error))?;
    let _ = connection.busy_timeout(Duration::from_millis(ZCODE_SQLITE_BUSY_TIMEOUT_MS));
    let _ = connection.pragma_update(None, "query_only", "ON");
    let row = read_zcode_session_metadata(&connection, &session_id, request)?;
    let messages = read_zcode_transcript_messages(&connection, &session_id)?;
    let markdown = render_zcode_handoff_source_markdown(&row, &messages);
    let path = write_handoff_source_markdown(
        "zcode",
        &row.id,
        row.time_updated.max(row.time_created),
        &markdown,
    )?;
    let inline_summary = handoff_inline_summary("ZCode", &row.id, &messages);

    Ok(HandoffSourceContext {
        provider: "zcode".to_string(),
        session_id: Some(session_id),
        primary_source_file: Some(path_to_cli_string(&path)),
        inline_summary,
        message_count: messages.len() as u32,
        warning: None,
    })
}

fn read_zcode_session_metadata(
    connection: &Connection,
    session_id: &str,
    request: &HandoffSourceContextRequest,
) -> Result<ZcodeSessionRow, String> {
    let mut statement = connection
        .prepare(
            "select id, title, directory, task_type, time_created, time_updated, time_archived \
             from session \
             where id = ?1 \
             limit 1",
        )
        .map_err(|error| format!("Failed to prepare ZCode session query: {}", error))?;

    let result = statement.query_row(rusqlite::params![session_id], |row| {
        let time_archived: Option<i64> = row.get(6)?;
        Ok(ZcodeSessionRow {
            id: row.get(0)?,
            title: row.get(1)?,
            directory: row.get(2)?,
            task_type: row.get(3)?,
            time_created: sqlite_millis_to_u64(row.get::<_, i64>(4)?),
            time_updated: sqlite_millis_to_u64(row.get::<_, i64>(5)?),
            time_archived: time_archived.map(sqlite_millis_to_u64),
        })
    });

    match result {
        Ok(row) => Ok(row),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(ZcodeSessionRow {
            id: session_id.to_string(),
            title: request
                .title
                .as_deref()
                .and_then(|title| clean_option(Some(title)))
                .unwrap_or("ZCode source session")
                .to_string(),
            directory: request
                .workspace_path
                .as_deref()
                .and_then(|path| clean_option(Some(path)))
                .unwrap_or("")
                .to_string(),
            task_type: Some("interactive".to_string()),
            time_created: current_time_ms(),
            time_updated: current_time_ms(),
            time_archived: None,
        }),
        Err(error) => Err(format!("Failed to read ZCode session metadata: {}", error)),
    }
}

fn read_zcode_transcript_messages(
    connection: &Connection,
    session_id: &str,
) -> Result<Vec<HandoffTranscriptMessage>, String> {
    let mut messages = Vec::new();
    let mut message_index_by_id = HashMap::new();
    let mut statement = connection
        .prepare(
            "select id, time_created, time_updated, data \
             from message \
             where session_id = ?1 \
             order by sequence asc, time_created asc, id asc",
        )
        .map_err(|error| format!("Failed to prepare ZCode message query: {}", error))?;
    let rows = statement
        .query_map(rusqlite::params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                sqlite_millis_to_u64(row.get::<_, i64>(2)?),
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("Failed to read ZCode messages: {}", error))?;

    for (message_id, time_created, time_updated, message_data) in rows.filter_map(Result::ok) {
        let role = serde_json::from_str::<Value>(&message_data)
            .ok()
            .and_then(|json| string_at(&json, &["/role"]).map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string());
        message_index_by_id.insert(message_id.clone(), messages.len());
        messages.push(HandoffTranscriptMessage {
            id: message_id,
            role,
            time_ms: time_updated.max(time_created),
            parts: Vec::new(),
        });
    }

    let mut part_statement = connection
        .prepare(
            "select message_id, time_created, time_updated, data \
             from part \
             where session_id = ?1 \
             order by sequence asc, time_created asc, id asc",
        )
        .map_err(|error| format!("Failed to prepare ZCode part query: {}", error))?;
    let part_rows = part_statement
        .query_map(rusqlite::params![session_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                sqlite_millis_to_u64(row.get::<_, i64>(1)?),
                sqlite_millis_to_u64(row.get::<_, i64>(2)?),
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("Failed to read ZCode parts: {}", error))?;

    for (message_id, time_created, time_updated, part_data) in part_rows.filter_map(Result::ok) {
        let Some(part) = handoff_transcript_part_from_data(&part_data) else {
            continue;
        };
        if let Some(index) = message_index_by_id.get(&message_id).copied() {
            messages[index].time_ms = messages[index].time_ms.max(time_updated.max(time_created));
            messages[index].parts.push(part);
        }
    }

    Ok(messages)
}

fn render_zcode_handoff_source_markdown(
    row: &ZcodeSessionRow,
    messages: &[HandoffTranscriptMessage],
) -> String {
    let mut output = String::new();
    output.push_str("# AgentWatcher ZCode Source Session\n\n");
    output.push_str("This file is generated by AgentWatcher for cross-provider handoff. Source session A is reference context only; the new task in session B has priority.\n\n");
    output.push_str("## Metadata\n\n");
    output.push_str("- Provider: ZCode\n");
    output.push_str(&format!("- Session ID: {}\n", row.id));
    output.push_str(&format!("- Title: {}\n", row.title));
    output.push_str(&format!("- Workspace: {}\n", row.directory));
    output.push_str(&format!("- Message count: {}\n", messages.len()));
    output.push_str(&render_handoff_transcript_body("ZCode", messages));
    output
}

fn merge_session_status_hint(
    current_hint: &mut Option<SessionStatusHint>,
    candidate_hint: Option<SessionStatusHint>,
) {
    match candidate_hint {
        Some(SessionStatusHint::Waiting) => *current_hint = Some(SessionStatusHint::Waiting),
        Some(SessionStatusHint::Running) if current_hint.is_none() => {
            *current_hint = Some(SessionStatusHint::Running)
        }
        _ => {}
    }
}

fn assistant_message_status_hint(message_json: &Value) -> Option<SessionStatusHint> {
    if string_at(message_json, &["/role"]) == Some("assistant")
        && !assistant_message_finished(message_json)
    {
        Some(SessionStatusHint::Running)
    } else {
        None
    }
}

fn assistant_message_finished(message_json: &Value) -> bool {
    message_json.pointer("/time/completed").is_some()
        || clean_option(string_at(message_json, &["/finish"])).is_some()
        || message_json.pointer("/error").is_some()
}

fn agent_part_status_hint(part_json: &Value) -> Option<SessionStatusHint> {
    let part_type = string_at(part_json, &["/type"])
        .unwrap_or_default()
        .to_ascii_lowercase();
    let state_status = string_at(part_json, &["/state/status", "/status"])
        .unwrap_or_default()
        .to_ascii_lowercase();

    if part_status_is_waiting(&state_status) {
        return Some(SessionStatusHint::Waiting);
    }
    if part_status_is_running(&state_status) {
        return if part_mentions_user_control(part_json) {
            Some(SessionStatusHint::Waiting)
        } else {
            Some(SessionStatusHint::Running)
        };
    }

    if part_type == "tool" && !tool_part_finished(part_json) {
        if part_mentions_user_control(part_json) {
            Some(SessionStatusHint::Waiting)
        } else {
            Some(SessionStatusHint::Running)
        }
    } else {
        None
    }
}

fn part_status_is_waiting(status_text: &str) -> bool {
    matches!(
        status_text,
        "waiting" | "blocked" | "needs_user_input" | "requires_action" | "requires_approval"
    )
}

fn part_status_is_running(status_text: &str) -> bool {
    matches!(
        status_text,
        "pending" | "queued" | "running" | "started" | "in_progress" | "submitted"
    )
}

fn tool_part_finished(part_json: &Value) -> bool {
    let status = string_at(part_json, &["/state/status", "/status"])
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        status.as_str(),
        "completed" | "success" | "failed" | "error" | "cancelled" | "canceled" | "skipped"
    ) || part_json.pointer("/state/time/end").is_some()
        || part_json.pointer("/time/end").is_some()
}

fn part_mentions_user_control(part_json: &Value) -> bool {
    for text in [
        string_at(part_json, &["/type"]),
        string_at(part_json, &["/tool"]),
        string_at(part_json, &["/state/title", "/title"]),
        string_at(part_json, &["/permission"]),
        string_at(part_json, &["/state/permission"]),
    ]
    .into_iter()
    .flatten()
    {
        let lower_text = text.to_ascii_lowercase();
        if lower_text.contains("permission")
            || lower_text.contains("approval")
            || lower_text.contains("question")
            || lower_text.contains("ask")
            || lower_text.contains("control")
        {
            return true;
        }
    }
    false
}

fn opencode_session_resource(session_id: &str) -> String {
    format!(
        "opencode://sessions/{}",
        percent_encode_path_segment(session_id)
    )
}

fn open_codex_session(session: &OpenSessionRequest) -> Result<(), String> {
    if let Some(resource) = clean_option(session.session_resource.as_deref()) {
        if resource.starts_with("codex://") {
            match open_system_url(resource) {
                Ok(()) => return Ok(()),
                Err(open_error) => {
                    if let Some(workspace_path) = clean_option(session.workspace_path.as_deref()) {
                        return open_codex_workspace(workspace_path).map_err(|fallback_error| {
                            format!(
                                "Codex thread launch failed ({}); workspace fallback failed ({})",
                                open_error, fallback_error
                            )
                        });
                    }
                    return Err(open_error);
                }
            }
        }
    }

    if let Some(raw_id) = raw_request_session_id(session.id.as_deref()) {
        let link = codex_thread_resource(raw_id);
        match open_system_url(&link) {
            Ok(()) => return Ok(()),
            Err(open_error) => {
                if let Some(workspace_path) = clean_option(session.workspace_path.as_deref()) {
                    return open_codex_workspace(workspace_path).map_err(|fallback_error| {
                        format!(
                            "Codex thread launch failed ({}); workspace fallback failed ({})",
                            open_error, fallback_error
                        )
                    });
                }
                return Err(open_error);
            }
        }
    }

    open_codex_workspace(
        clean_option(session.workspace_path.as_deref())
            .ok_or_else(|| "Missing Codex workspace path".to_string())?,
    )
}

fn launch_codex_handoff(workspace_path: &str, prompt: &str) -> Result<String, String> {
    let thread_id = with_codex_app_server_client(|client| {
        let start_response = client.request(
            "thread/start",
            json!({
                "cwd": workspace_path,
                "threadSource": "user"
            }),
        )?;
        let thread_id = string_at(&start_response, &["/thread/id"])
            .ok_or_else(|| "Codex app-server did not return a thread id".to_string())?
            .to_string();
        client.request(
            "turn/start",
            json!({
                "threadId": thread_id,
                "input": [
                    {
                        "type": "text",
                        "text": prompt
                    }
                ]
            }),
        )?;
        Ok(thread_id)
    })?;

    let _ = open_system_url(&codex_thread_resource(&thread_id));
    Ok(thread_id)
}

fn open_opencode_session(session: &OpenSessionRequest) -> Result<(), String> {
    let workspace_path = clean_option(session.workspace_path.as_deref())
        .ok_or_else(|| "Missing OpenCode workspace path".to_string())?;
    let session_id = raw_request_session_id(session.id.as_deref())
        .map(str::to_string)
        .or_else(|| {
            clean_option(session.session_resource.as_deref())
                .and_then(opencode_session_id_from_resource)
        })
        .ok_or_else(|| "Missing OpenCode session id".to_string())?;

    let port = ensure_opencode_web_server()?;
    open_system_url(&opencode_web_session_url(port, workspace_path, &session_id))
        .map_err(|error| format!("Failed to open OpenCode Web session: {}", error))
}

fn opencode_session_id_from_resource(resource: &str) -> Option<String> {
    let encoded_id = resource.strip_prefix("opencode://sessions/")?;
    clean_option(Some(&percent_decode(encoded_id))).map(str::to_string)
}

fn opencode_web_session_url(port: u16, workspace_path: &str, session_id: &str) -> String {
    format!(
        "http://127.0.0.1:{}/{}/session/{}",
        port,
        opencode_web_directory_slug(workspace_path),
        percent_encode_path_segment(session_id)
    )
}

fn opencode_web_directory_slug(workspace_path: &str) -> String {
    base64_url_no_padding(workspace_path.as_bytes())
}

fn ensure_opencode_web_server() -> Result<u16, String> {
    if let Some(port) = current_owned_opencode_web_server_port() {
        return Ok(port);
    }

    for port in discover_opencode_web_server_ports() {
        if probe_opencode_web_server(port) {
            return Ok(port);
        }
    }

    start_owned_opencode_web_server()
}

fn current_owned_opencode_web_server_port() -> Option<u16> {
    let mut server_guard = OPENCODE_WEB_SERVER
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()?;
    let server = server_guard.as_mut()?;
    if server.child.try_wait().ok().flatten().is_some() {
        *server_guard = None;
        return None;
    }
    if probe_opencode_web_server(server.port) {
        Some(server.port)
    } else {
        None
    }
}

fn start_owned_opencode_web_server() -> Result<u16, String> {
    let opencode_cli =
        find_opencode_cli_path().ok_or_else(|| "OpenCode CLI not found".to_string())?;
    let port = reserve_localhost_port()?;
    let mut command = Command::new(opencode_cli);
    command.args([
        "serve",
        "--hostname",
        "127.0.0.1",
        "--port",
        &port.to_string(),
    ]);
    command.stdin(Stdio::null());
    command.stdout(Stdio::null());
    command.stderr(Stdio::null());
    let (mut child, job) = spawn_in_kill_on_close_job(command)
        .map_err(|error| format!("Failed to start OpenCode Web server: {}", error))?;

    let start = Instant::now();
    while start.elapsed() <= Duration::from_millis(6_000) {
        if probe_opencode_web_server(port) {
            if let Ok(mut server_guard) =
                OPENCODE_WEB_SERVER.get_or_init(|| Mutex::new(None)).lock()
            {
                *server_guard = Some(OpenCodeWebServerProcess {
                    port,
                    child,
                    job: Some(job),
                });
            }
            return Ok(port);
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let _ = child.kill();
    let _ = child.wait();
    drop(job);
    Err(format!(
        "OpenCode Web server did not become ready on port {}",
        port
    ))
}

fn reserve_localhost_port() -> Result<u16, String> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .map_err(|error| format!("Failed to reserve local port: {}", error))
}

fn probe_opencode_web_server(port: u16) -> bool {
    let Ok(addr) = format!("127.0.0.1:{}", port).parse() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(180)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(220)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));
    if stream
        .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }

    let mut buffer = [0u8; 4096];
    let Ok(read_len) = stream.read(&mut buffer) else {
        return false;
    };
    if read_len == 0 {
        return false;
    }
    let response = String::from_utf8_lossy(&buffer[..read_len]);
    response.contains(" 200 ") && response.contains("OpenCode")
}

#[cfg(target_os = "windows")]
fn discover_opencode_web_server_ports() -> Vec<u16> {
    let opencode_process_ids = opencode_process_ids();
    if opencode_process_ids.is_empty() {
        return Vec::new();
    }
    let mut command = Command::new("netstat.exe");
    command.args(["-ano", "-p", "tcp"]);
    let Ok(output) = spawn_hidden_with_output(command) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    opencode_web_server_ports_from_netstat_output(
        &String::from_utf8_lossy(&output.stdout),
        &opencode_process_ids,
    )
}

/// macOS/Linux：lsof 一趟拿全 LISTEN 套接字（含属主 PID），不用先枚举进程再对端口。
#[cfg(not(target_os = "windows"))]
fn discover_opencode_web_server_ports() -> Vec<u16> {
    let mut command = Command::new("lsof");
    command.args(["-nP", "-iTCP", "-sTCP:LISTEN"]);
    let Ok(output) = spawn_hidden_with_output(command) else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    opencode_web_server_ports_from_lsof_output(&String::from_utf8_lossy(&output.stdout))
}

/// lsof 行：`COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME`，NAME 形如
/// `127.0.0.1:4096`。命令名带 opencode（TUI/server）或 PID 属于 opencode 进程
/// （桌面端包一层 Electron 之类）都算。
#[cfg(not(target_os = "windows"))]
fn opencode_web_server_ports_from_lsof_output(output: &str) -> Vec<u16> {
    opencode_web_server_ports_from_lsof_output_with_ids(output, &opencode_process_ids())
}

#[cfg(not(target_os = "windows"))]
fn opencode_web_server_ports_from_lsof_output_with_ids(
    output: &str,
    opencode_process_ids: &HashSet<u32>,
) -> Vec<u16> {
    let mut ports = Vec::new();
    for line in output.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        // NAME 是第 9 列（index 8）；少于 9 列的是表头或异常行。
        if columns.len() < 9 || !columns[8].contains(':') {
            continue;
        }
        let command_name = columns[0].to_ascii_lowercase();
        let pid_match = columns[1]
            .parse::<u32>()
            .map(|pid| opencode_process_ids.contains(&pid))
            .unwrap_or(false);
        if !command_name.contains("opencode") && !pid_match {
            continue;
        }
        if let Some(port) = port_from_netstat_endpoint(columns[8]) {
            if !ports.contains(&port) {
                ports.push(port);
            }
        }
    }
    ports
}

#[cfg(target_os = "windows")]
fn opencode_web_server_ports_from_netstat_output(
    output: &str,
    opencode_process_ids: &HashSet<u32>,
) -> Vec<u16> {
    let mut ports = Vec::new();
    for line in output.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 5
            || !columns[0].eq_ignore_ascii_case("TCP")
            || !columns[3].eq_ignore_ascii_case("LISTENING")
        {
            continue;
        }
        let Some(pid) = columns[4].parse::<u32>().ok() else {
            continue;
        };
        if !opencode_process_ids.contains(&pid) {
            continue;
        }
        let Some(port) = port_from_netstat_endpoint(columns[1]) else {
            continue;
        };
        if !ports.contains(&port) {
            ports.push(port);
        }
    }
    ports.sort_unstable();
    ports
}

fn port_from_netstat_endpoint(endpoint: &str) -> Option<u16> {
    endpoint
        .rsplit_once(':')
        .and_then(|(_, port)| port.trim_matches(']').parse::<u16>().ok())
}

#[cfg(target_os = "windows")]
fn opencode_process_ids() -> HashSet<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot_handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot_handle == INVALID_HANDLE_VALUE {
        return HashSet::new();
    }

    let mut ids = HashSet::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot_handle, &mut entry) } != 0 {
        loop {
            if wide_null_string(&entry.szExeFile).eq_ignore_ascii_case("opencode.exe") {
                ids.insert(entry.th32ProcessID);
            }

            entry = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32NextW(snapshot_handle, &mut entry) } == 0 {
                break;
            }
        }
    }

    unsafe {
        CloseHandle(snapshot_handle);
    }
    ids
}

#[cfg(not(target_os = "windows"))]
fn opencode_process_ids() -> HashSet<u32> {
    // Unix 无 ToolHelp 快照；pgrep -f 覆盖 TUI/桌面端/server 各种启动形态。
    let mut command = Command::new("pgrep");
    command.arg("-f").arg("opencode");
    let mut ids = HashSet::new();
    if let Ok(output) = spawn_hidden_with_output(command) {
        if output.status.success() {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                if let Ok(pid) = line.trim().parse::<u32>() {
                    ids.insert(pid);
                }
            }
        }
    }
    ids
}

fn opencode_desktop_is_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("tasklist.exe");
        command.args(["/FI", "IMAGENAME eq OpenCode.exe", "/NH"]);
        spawn_hidden_with_output(command)
            .ok()
            .filter(|output| output.status.success())
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .to_ascii_lowercase()
                    .contains("opencode.exe")
            })
            .unwrap_or(false)
    }

    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(test)]
fn opencode_open_project_deep_link(workspace_path: &str) -> String {
    format!(
        "opencode://open-project?directory={}",
        percent_encode_query_component(workspace_path)
    )
}

fn opencode_new_session_deep_link(workspace_path: &str, prompt: &str) -> String {
    let mut link = format!(
        "opencode://new-session?directory={}",
        percent_encode_query_component(workspace_path)
    );
    if let Some(prompt_text) = clean_option(Some(prompt)) {
        link.push_str("&prompt=");
        link.push_str(&percent_encode_query_component(prompt_text));
    }
    link
}

fn spawn_visible_terminal(
    title: &str,
    executable: &str,
    arguments: &[&str],
) -> std::io::Result<Child> {
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "start", title, executable]);
        command.args(arguments);
        command.spawn()
    }
    #[cfg(not(target_os = "windows"))]
    {
        // macOS：Terminal 不接受命令行参数，经 osascript 的 do script 起一条
        // 前台 shell；标题跟随 Terminal 会话名，参数做单引号转义。
        let mut script = format!("cd ~ && printf '\\e]0;{}\\a' && exec ", title.replace('\'', ""));
        script.push_str(&shell_quote(executable));
        for argument in arguments {
            script.push(' ');
            script.push_str(&shell_quote(argument));
        }
        let mut command = Command::new("osascript");
        command.args([
            "-e",
            &format!(
                "tell application \"Terminal\" to do script {}",
                applescript_string(&script)
            ),
        ]);
        command.spawn()
    }
}

/// POSIX 单引号转义：'…' 内无法出现单引号，用 '\'' 拼接。
#[cfg(not(target_os = "windows"))]
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// AppleScript 字符串字面量转义（反斜杠与双引号）。
#[cfg(not(target_os = "windows"))]
fn applescript_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn opencode_cli_run_supports_interactive(opencode_cli: &str) -> bool {
    let mut command = Command::new(opencode_cli);
    command.args(["run", "--help"]);
    spawn_hidden_with_output(command)
        .ok()
        .map(|output| {
            let mut help_text = String::from_utf8_lossy(&output.stdout).into_owned();
            help_text.push_str(&String::from_utf8_lossy(&output.stderr));
            help_text.contains("--interactive")
        })
        .unwrap_or(false)
}

fn launch_opencode_cli_handoff(workspace_path: &str, prompt: &str) -> Result<String, String> {
    let opencode_cli =
        find_opencode_cli_path().ok_or_else(|| "OpenCode CLI not found".to_string())?;
    if opencode_cli_run_supports_interactive(&opencode_cli) {
        spawn_visible_terminal(
            "AgentWatcher OpenCode",
            &opencode_cli,
            &[
                "run",
                "--dir",
                workspace_path,
                "--title",
                "AgentWatcher Handoff",
                "--interactive",
                prompt,
            ],
        )
        .map(|_| "opencode-cli".to_string())
        .map_err(|error| format!("Failed to launch OpenCode run: {}", error))
    } else {
        spawn_visible_terminal(
            "AgentWatcher OpenCode",
            &opencode_cli,
            &[
                "run",
                "--dir",
                workspace_path,
                "--title",
                "AgentWatcher Handoff",
                prompt,
            ],
        )
        .map(|_| "opencode-cli".to_string())
        .map_err(|error| format!("Failed to launch OpenCode run: {}", error))
    }
}

fn launch_opencode_handoff(workspace_path: &str, prompt: &str) -> Result<String, String> {
    if opencode_desktop_is_running() {
        let link = opencode_new_session_deep_link(workspace_path, prompt);
        return open_system_url(&link)
            .map(|_| "opencode-desktop".to_string())
            .or_else(|desktop_error| {
                launch_opencode_cli_handoff(workspace_path, prompt).map_err(|cli_error| {
                    format!(
                        "OpenCode Desktop handoff failed ({}); CLI fallback failed ({})",
                        desktop_error, cli_error
                    )
                })
            });
    }

    launch_opencode_cli_handoff(workspace_path, prompt)
}

fn find_opencode_cli_path() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(appdata_path) = env::var_os("APPDATA") {
        let npm_root = PathBuf::from(appdata_path).join("npm");
        candidates.push(path_to_string(
            &npm_root
                .join("node_modules")
                .join("opencode-ai")
                .join("bin")
                .join("opencode.exe"),
        ));
        candidates.push(path_to_string(&npm_root.join("opencode.cmd")));
        candidates.push(path_to_string(&npm_root.join("opencode.ps1")));
        candidates.push(path_to_string(
            &npm_root
                .join("node_modules")
                .join("opencode-ai")
                .join("node_modules")
                .join("opencode-windows-x64")
                .join("bin")
                .join("opencode.exe"),
        ));
        candidates.push(path_to_string(
            &npm_root
                .join("node_modules")
                .join("opencode-ai")
                .join("node_modules")
                .join("opencode-windows-x64-baseline")
                .join("bin")
                .join("opencode.exe"),
        ));
    }
    // npm 全局装的 opencode 常常因为跳过 postinstall 而损坏（bin 是占位脚本），
    // 而独立前缀目录下的安装是完整的。这类旁路目录一并探测。
    if let Some(user_profile) = user_home() {
        let profile_root = PathBuf::from(user_profile);
        for relative in [
            ".workbuddy/binaries/opencode/node_modules/opencode-ai/bin/opencode.exe",
            ".local/bin/opencode",
            ".opencode/bin/opencode",
        ] {
            candidates.push(path_to_string(&profile_root.join(relative)));
        }
    }
    // macOS / Linux：homebrew 与系统 npm 前缀的 bin 和包内平台二进制。
    for prefix in ["/opt/homebrew", "/usr/local"] {
        candidates.push(format!("{prefix}/bin/opencode"));
        candidates.push(format!(
            "{prefix}/lib/node_modules/opencode-ai/bin/opencode"
        ));
        candidates.push(format!(
            "{prefix}/lib/node_modules/opencode-ai/node_modules/opencode-darwin-arm64/bin/opencode"
        ));
    }
    candidates.extend(
        ["opencode.exe", "opencode.cmd", "opencode.ps1", "opencode"]
            .iter()
            .map(|candidate| candidate.to_string()),
    );

    for candidate in candidates {
        let mut command = Command::new(&candidate);
        command.arg("--version");
        if spawn_hidden_with_output(command)
            .map(|output| output.status.success())
            .unwrap_or(false)
        {
            return Some(candidate);
        }
    }
    None
}

fn with_codex_app_server_client<F, T>(operation: F) -> Result<T, String>
where
    F: FnOnce(&mut CodexWsClient) -> Result<T, String>,
{
    let port = ensure_codex_app_server()?;
    let mut client = CodexWsClient::connect(port)?;
    client.initialize()?;
    operation(&mut client)
}

/// 进程级开关：命令行模式禁止拉起常驻 Codex app-server。
/// 关掉后 scan_codex_sessions 走本地会话文件兜底，进程退出不留后台服务。
static CODEX_APP_SERVER_DISABLED: AtomicBool = AtomicBool::new(false);

pub fn set_codex_app_server_disabled(disabled: bool) {
    CODEX_APP_SERVER_DISABLED.store(disabled, Ordering::Relaxed);
}

/// 常驻 server 的公共启动逻辑。`extra_args` 是额外的 `-c key=value` 配置：
/// 扫描用的 server 不带覆盖（handoff 要在默认档跑），建议用的 server 带
/// `service_tier=priority` 与 `mcp_servers={}`。
fn ensure_codex_server(
    slot: &'static OnceLock<Mutex<Option<CodexAppServerProcess>>>,
    extra_args: &[String],
) -> Result<u16, String> {
    if CODEX_APP_SERVER_DISABLED.load(Ordering::Relaxed) {
        return Err("Codex app-server is disabled for this process".to_string());
    }
    let server_mutex = slot.get_or_init(|| Mutex::new(None));
    let mut server_guard = server_mutex
        .lock()
        .map_err(|_| "Codex app-server lock poisoned".to_string())?;

    if let Some(server) = server_guard.as_mut() {
        if server.child.try_wait().ok().flatten().is_none() && codex_app_server_ready(server.port) {
            return Ok(server.port);
        }
        stop_codex_app_server(server);
        *server_guard = None;
    }

    let codex_cli = find_codex_cli_path().ok_or_else(|| "Codex CLI not found".to_string())?;
    let mut last_error = None;
    for _ in 0..CODEX_APP_SERVER_START_ATTEMPTS {
        let port = reserve_loopback_port()?;
        let listen_url = format!("ws://127.0.0.1:{}", port);
        let mut command = Command::new(&codex_cli);
        command
            .args(["app-server", "--listen", &listen_url])
            .args(extra_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        match spawn_in_kill_on_close_job(command) {
            Ok((mut child, job)) => {
                if wait_for_codex_app_server_ready(port, CODEX_APP_SERVER_READY_TIMEOUT_MS) {
                    *server_guard = Some(CodexAppServerProcess {
                        port,
                        child,
                        job: Some(job),
                    });
                    return Ok(port);
                }
                let _ = child.kill();
                let _ = child.wait();
                drop(job);
                last_error = Some(format!(
                    "Codex app-server did not become ready on {}",
                    listen_url
                ));
            }
            Err(error) => {
                last_error = Some(format!("Failed to start Codex app-server: {}", error));
            }
        }
    }

    Err(last_error.unwrap_or_else(|| "Unable to start Codex app-server".to_string()))
}

fn ensure_codex_app_server() -> Result<u16, String> {
    ensure_codex_server(&CODEX_APP_SERVER, &[])
}

/// 建议专用常驻 server：与扫描/handoff 分开，避免 priority 档波及普通 turn 的计费。
/// 它不跑工具，所以直接关掉 MCP（省启动时间与内存）。
fn ensure_codex_suggestion_server() -> Result<u16, String> {
    let args = vec![
        "-c".to_string(),
        "mcp_servers={}".to_string(),
        "-c".to_string(),
        format!("service_tier={}", codex_service_tier()),
    ];
    ensure_codex_server(&CODEX_SUGGESTION_SERVER, &args)
}

fn stop_codex_app_server(server: &mut CodexAppServerProcess) {
    terminate_server_tree(&mut server.child, &mut server.job);
}

pub fn shutdown_codex_app_server() {
    for slot in [&CODEX_APP_SERVER, &CODEX_SUGGESTION_SERVER] {
        let Some(server_mutex) = slot.get() else {
            continue;
        };
        let Ok(mut server_guard) = server_mutex.lock() else {
            continue;
        };
        if let Some(mut server) = server_guard.take() {
            stop_codex_app_server(&mut server);
        }
    }
}

fn shutdown_opencode_web_server() {
    let Some(server_mutex) = OPENCODE_WEB_SERVER.get() else {
        return;
    };
    let Ok(mut server_guard) = server_mutex.lock() else {
        return;
    };
    if let Some(mut server) = server_guard.take() {
        terminate_server_tree(&mut server.child, &mut server.job);
    }
}

fn reserve_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("Failed to reserve loopback port: {}", error))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|error| format!("Failed to read reserved loopback port: {}", error))
}

fn wait_for_codex_app_server_ready(port: u16, timeout_ms: u64) -> bool {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if codex_app_server_ready(port) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    false
}

fn codex_app_server_ready(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(750)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(750)));
    let request = format!(
        "GET /readyz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        port
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = [0u8; 96];
    stream
        .read(&mut response)
        .map(|count| String::from_utf8_lossy(&response[..count]).contains("200 OK"))
        .unwrap_or(false)
}

struct CodexWsClient {
    stream: TcpStream,
    next_id: u64,
}

impl CodexWsClient {
    fn connect(port: u16) -> Result<Self, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .map_err(|error| format!("Failed to connect to Codex app-server: {}", error))?;
        let timeout = Duration::from_millis(CODEX_APP_SERVER_RPC_TIMEOUT_MS);
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        websocket_handshake(&mut stream, port)?;
        Ok(Self { stream, next_id: 1 })
    }

    fn initialize(&mut self) -> Result<(), String> {
        self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "agentwatcher",
                    "title": "AgentWatcher",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "capabilities": {
                    "experimentalApi": true
                }
            }),
        )?;
        self.notify("initialized", json!({}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.request_with_timeout(method, params, CODEX_APP_SERVER_RPC_TIMEOUT_MS)
    }

    /// 长请求（thread/sample 要等模型出字）用这个：socket 读超时与等待上限一起放宽。
    fn request_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let timeout = Duration::from_millis(timeout_ms);
        let _ = self.stream.set_read_timeout(Some(timeout));
        let _ = self.stream.set_write_timeout(Some(timeout));
        let request_id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        websocket_send_text(
            &mut self.stream,
            &json!({
                "method": method,
                "id": request_id,
                "params": params
            })
            .to_string(),
        )?;

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let message = websocket_read_text(&mut self.stream)?;
            let Some(response_json) = serde_json::from_str::<Value>(&message).ok() else {
                continue;
            };
            if response_json.get("id").and_then(Value::as_u64) != Some(request_id) {
                continue;
            }
            if let Some(error_value) = response_json.get("error") {
                let message = string_at(error_value, &["/message"])
                    .unwrap_or("Codex app-server request failed");
                return Err(message.to_string());
            }
            return Ok(response_json.get("result").cloned().unwrap_or(Value::Null));
        }

        Err(format!("Codex app-server request timed out: {}", method))
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        websocket_send_text(
            &mut self.stream,
            &json!({
                "method": method,
                "params": params
            })
            .to_string(),
        )
    }
}

impl Drop for CodexWsClient {
    fn drop(&mut self) {
        let _ = websocket_send_close(&mut self.stream);
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// 给 Codex app-server 用的握手：路径固定是根。
fn websocket_handshake(stream: &mut TcpStream, port: u16) -> Result<(), String> {
    websocket_handshake_at(stream, port, "/")
}

/// 连本机端口上的 WebSocket，路径由调用方给（Chrome 调试端口的标签页和浏览器各是一条路径）。
/// 应答只看状态行是不是 101。
fn websocket_handshake_at(stream: &mut TcpStream, port: u16, path: &str) -> Result<(), String> {
    let seed = current_time_ms() ^ (u64::from(std::process::id()) << 16) ^ u64::from(port);
    let mut key_bytes = [0u8; 16];
    key_bytes[..8].copy_from_slice(&seed.to_be_bytes());
    key_bytes[8..12].copy_from_slice(&std::process::id().to_be_bytes());
    key_bytes[12..14].copy_from_slice(&port.to_be_bytes());
    key_bytes[14..].copy_from_slice(&(seed as u16).rotate_left(5).to_be_bytes());
    let websocket_key = base64_standard(&key_bytes);
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {websocket_key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("Failed to write Codex WebSocket handshake: {}", error))?;

    let mut response = Vec::new();
    let mut buffer = [0u8; 1];
    while response.len() < 8192 {
        stream
            .read_exact(&mut buffer)
            .map_err(|error| format!("Failed to read Codex WebSocket handshake: {}", error))?;
        response.push(buffer[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let response_text = String::from_utf8_lossy(&response);
    if response_text.starts_with("HTTP/1.1 101") || response_text.starts_with("HTTP/1.0 101") {
        Ok(())
    } else {
        Err(format!(
            "Codex WebSocket handshake failed: {}",
            response_text.lines().next().unwrap_or("empty response")
        ))
    }
}

fn websocket_send_text(stream: &mut TcpStream, text: &str) -> Result<(), String> {
    websocket_send_frame(stream, 0x1, text.as_bytes())
}

fn websocket_send_close(stream: &mut TcpStream) -> Result<(), String> {
    websocket_send_frame(stream, 0x8, &[])
}

fn websocket_send_pong(stream: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
    websocket_send_frame(stream, 0xA, payload)
}

fn websocket_send_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) -> Result<(), String> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0F));
    let mask_bit = 0x80;
    if payload.len() <= 125 {
        frame.push(mask_bit | payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        frame.push(mask_bit | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(mask_bit | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    let mask = codex_ws_mask();
    frame.extend_from_slice(&mask);
    for (index, byte_value) in payload.iter().enumerate() {
        frame.push(byte_value ^ mask[index % 4]);
    }
    stream
        .write_all(&frame)
        .map_err(|error| format!("Failed to write Codex WebSocket frame: {}", error))
}

fn websocket_read_text(stream: &mut TcpStream) -> Result<String, String> {
    loop {
        let mut header = [0u8; 2];
        stream
            .read_exact(&mut header)
            .map_err(|error| format!("Failed to read Codex WebSocket frame: {}", error))?;
        let opcode = header[0] & 0x0F;
        let masked = (header[1] & 0x80) != 0;
        let mut payload_len = u64::from(header[1] & 0x7F);
        if payload_len == 126 {
            let mut extended = [0u8; 2];
            stream.read_exact(&mut extended).map_err(|error| {
                format!("Failed to read Codex WebSocket frame length: {}", error)
            })?;
            payload_len = u64::from(u16::from_be_bytes(extended));
        } else if payload_len == 127 {
            let mut extended = [0u8; 8];
            stream.read_exact(&mut extended).map_err(|error| {
                format!("Failed to read Codex WebSocket frame length: {}", error)
            })?;
            payload_len = u64::from_be_bytes(extended);
        }
        if payload_len > 16 * 1024 * 1024 {
            return Err("Codex WebSocket frame is too large".to_string());
        }
        let mut mask = [0u8; 4];
        if masked {
            stream
                .read_exact(&mut mask)
                .map_err(|error| format!("Failed to read Codex WebSocket mask: {}", error))?;
        }
        let mut payload = vec![0u8; payload_len as usize];
        stream
            .read_exact(&mut payload)
            .map_err(|error| format!("Failed to read Codex WebSocket payload: {}", error))?;
        if masked {
            for (index, byte_value) in payload.iter_mut().enumerate() {
                *byte_value ^= mask[index % 4];
            }
        }
        match opcode {
            0x1 => {
                return String::from_utf8(payload)
                    .map_err(|error| format!("Codex WebSocket payload was not UTF-8: {}", error));
            }
            0x8 => return Err("Codex app-server closed the WebSocket".to_string()),
            0x9 => {
                websocket_send_pong(stream, &payload)?;
            }
            0xA => {}
            _ => {}
        }
    }
}

fn codex_ws_mask() -> [u8; 4] {
    let seed = current_time_ms() ^ u64::from(std::process::id());
    [
        (seed & 0xFF) as u8,
        ((seed >> 8) & 0xFF) as u8,
        ((seed >> 16) & 0xFF) as u8,
        ((seed >> 24) & 0xFF) as u8,
    ]
}

fn base64_standard(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut index = 0usize;
    while index + 3 <= bytes.len() {
        let first = bytes[index];
        let second = bytes[index + 1];
        let third = bytes[index + 2];
        output.push(ALPHABET[(first >> 2) as usize] as char);
        output.push(ALPHABET[(((first << 4) | (second >> 4)) & 63) as usize] as char);
        output.push(ALPHABET[(((second << 2) | (third >> 6)) & 63) as usize] as char);
        output.push(ALPHABET[(third & 63) as usize] as char);
        index += 3;
    }
    match bytes.len() - index {
        1 => {
            let first = bytes[index];
            output.push(ALPHABET[(first >> 2) as usize] as char);
            output.push(ALPHABET[((first << 4) & 63) as usize] as char);
            output.push('=');
            output.push('=');
        }
        2 => {
            let first = bytes[index];
            let second = bytes[index + 1];
            output.push(ALPHABET[(first >> 2) as usize] as char);
            output.push(ALPHABET[(((first << 4) | (second >> 4)) & 63) as usize] as char);
            output.push(ALPHABET[((second << 2) & 63) as usize] as char);
            output.push('=');
        }
        _ => {}
    }
    output
}

fn find_codex_cli_path() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(appdata_path) = env::var_os("APPDATA") {
        candidates.push(path_to_string(
            &PathBuf::from(appdata_path).join("npm").join("codex.cmd"),
        ));
    }
    // macOS / Linux：npm 全局前缀常见落点（homebrew node 的 /opt/homebrew、
    // /usr/local、用户自设 ~/.npm-global），再加上裸名交给 PATH 解析。
    if let Some(home) = user_home() {
        candidates.push(path_to_string(
            &home.join(".npm-global").join("bin").join("codex"),
        ));
    }
    candidates.push("/opt/homebrew/bin/codex".to_string());
    candidates.push("/usr/local/bin/codex".to_string());
    candidates.extend(
        ["codex.cmd", "codex.exe", "codex"]
            .iter()
            .map(|candidate| candidate.to_string()),
    );

    for candidate in candidates {
        let mut command = Command::new(&candidate);
        command.arg("--version");
        if spawn_hidden_with_output(command)
            .map(|output| output.status.success())
            .unwrap_or(false)
        {
            return Some(candidate);
        }
    }
    None
}

fn open_codex_workspace(workspace_path: &str) -> Result<(), String> {
    let codex_cli = find_codex_cli_path().ok_or_else(|| "Codex CLI not found".to_string())?;
    let mut command = Command::new(codex_cli);
    command.args(["app", workspace_path]);
    spawn_hidden(command)
        .map(|_| ())
        .map_err(|error| format!("Failed to open Codex workspace: {}", error))
}

/// 经系统打开 URL scheme 深链（vscode://、workbuddy://、codex thread 等）。
/// Windows 走 rundll32 FileProtocolHandler，macOS/Linux 走 `open`/`xdg-open`。
fn open_system_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let mut protocol_command = Command::new("rundll32.exe");
        protocol_command.args(["url.dll,FileProtocolHandler", url]);
        return spawn_hidden(protocol_command)
            .map(|_| ())
            .map_err(|error| format!("Windows protocol launch failed: {}", error));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        let mut command = Command::new(opener);
        command.arg(url);
        spawn_hidden(command)
            .map(|_| ())
            .map_err(|error| format!("{opener} launch failed: {}", error))
    }
}

fn scan_copilot_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(appdata_path) = app_data_root() else {
        return Vec::new();
    };

    let storage_root = appdata_path.join("Code").join("User").join("workspaceStorage");

    let mut candidates: Vec<(PathBuf, WorkspaceInfo, u64)> = Vec::new();
    for storage_entry in read_directory(&storage_root) {
        let storage_path = storage_entry.path();
        if !storage_path.is_dir() {
            continue;
        }

        let workspace_info = read_workspace_info(&storage_path.join("workspace.json"));
        let chat_sessions_path = storage_path.join("chatSessions");
        for session_entry in read_directory(&chat_sessions_path) {
            let session_path = session_entry.path();
            if !has_extension(&session_path, "jsonl") {
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&session_entry);
            if !is_active_session(
                fallback_updated_ms_from_modified(modified_ms, scan_time_ms),
                scan_time_ms,
                options,
            ) {
                continue;
            }
            candidates.push((session_path, workspace_info.clone(), modified_ms));
        }
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.2));
    candidates
        .into_iter()
        .take(candidate_scan_limit(options))
        .filter_map(|(session_path, workspace_info, _)| {
            read_copilot_session(&session_path, &workspace_info, scan_time_ms, options)
        })
        .collect()
}

fn copilot_cli_session_store_paths() -> Vec<PathBuf> {
    let Some(appdata_path) = app_data_root() else {
        return Vec::new();
    };
    ["Code", "Code - Insiders"]
        .iter()
        .map(|product_folder| {
            appdata_path
                .join(product_folder)
                .join("User")
                .join("globalStorage")
                .join("github.copilot-chat")
                .join("session-store.db")
        })
        .filter(|path| path.exists())
        .collect()
}

fn scan_copilot_cli_sessions(
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Vec<AgentSession> {
    let mut sessions = Vec::new();
    for db_path in copilot_cli_session_store_paths() {
        let Ok(connection) = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let _ = connection.busy_timeout(Duration::from_millis(OPENCODE_SQLITE_BUSY_TIMEOUT_MS));
        let _ = connection.pragma_update(None, "query_only", "ON");
        sessions.extend(scan_copilot_cli_sessions_from_connection(
            &connection,
            &db_path,
            scan_time_ms,
            options,
        ));
    }
    sessions
}

fn scan_copilot_cli_sessions_from_connection(
    connection: &Connection,
    db_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Vec<AgentSession> {
    let mut statement = match connection.prepare(
        "select s.id, s.cwd, s.branch, s.summary, s.created_at, s.updated_at, \
                count(t.id), max(t.timestamp), \
                (select user_message from turns where session_id = s.id and trim(coalesce(user_message, '')) <> '' order by turn_index desc limit 1), \
                (select assistant_response from turns where session_id = s.id and trim(coalesce(assistant_response, '')) <> '' order by turn_index desc limit 1), \
                (select user_message from turns where session_id = s.id and trim(coalesce(user_message, '')) <> '' order by turn_index asc limit 1) \
         from sessions s \
         left join turns t on t.session_id = s.id \
         where lower(trim(coalesce(s.agent_name, ''))) = 'copilotcli' \
         group by s.id \
         order by s.updated_at desc \
         limit ?1",
    ) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows = match statement.query_map([candidate_scan_limit(options) as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, Option<String>>(10)?,
        ))
    }) {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };

    rows.filter_map(Result::ok)
        .filter_map(
            |(
                session_id,
                workspace_path,
                branch,
                summary,
                created_at,
                updated_at,
                turn_count,
                last_turn_at,
                last_user_message,
                last_ai_message,
                first_user_message,
            )| {
                let updated_ms = [
                    updated_at.as_deref(),
                    last_turn_at.as_deref(),
                    created_at.as_deref(),
                ]
                .into_iter()
                .flatten()
                .filter_map(iso_timestamp_ms)
                .max()?;
                if !is_active_session(updated_ms, scan_time_ms, options) {
                    return None;
                }
                let workspace_path = workspace_path.filter(|path| !path.trim().is_empty());
                let workspace = workspace_path
                    .as_deref()
                    .map(Path::new)
                    .and_then(display_name_from_path)
                    .unwrap_or_else(|| "Copilot CLI".to_string());
                let title = summary
                    .as_deref()
                    .and_then(title_candidate_from_text)
                    .or_else(|| {
                        first_user_message
                            .as_deref()
                            .and_then(title_candidate_from_text)
                    })
                    .unwrap_or_else(|| {
                        fallback_session_title("Copilot CLI", &workspace, &session_id)
                    });
                let (last_user_message, last_user_message_truncated) =
                    apply_user_preview_budget(last_user_message.or(summary));
                let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
                    apply_ai_preview_budget(last_ai_message);
                let session_path = path_to_string(db_path);
                let session_resource = copilot_session_resource(&session_id);
                let workspace_identity = build_workspace_identity(
                    "copilot",
                    &session_id,
                    &workspace,
                    workspace_path.as_deref(),
                    Some(&session_path),
                    Some(&session_resource),
                );
                let plugin_workflow = detect_plugin_workflow_session_marker(
                    "copilot",
                    &[last_user_message.as_deref(), last_ai_message.as_deref()],
                );
                // session-store.db 没有任何 token/模型字段，能给的只有轮次与时长。
                let duration_ms = match (
                    created_at.as_deref().and_then(iso_timestamp_ms),
                    updated_at.as_deref().and_then(iso_timestamp_ms),
                ) {
                    (Some(created), Some(updated)) if updated >= created => Some(updated - created),
                    _ => None,
                };
                let cli_usage = SessionUsage {
                    user_turns: Some(u32::try_from(turn_count.max(0)).unwrap_or(u32::MAX)),
                    duration_ms,
                    ..SessionUsage::default()
                };
                let usage = (!cli_usage.is_empty()).then_some(cli_usage);

                Some(AgentSession {
                    id: format!("copilot-cli:{}", session_id),
                    provider: "copilot-cli".to_string(),
                    provider_label: "GH›".to_string(),
                    title,
                    workspace,
                    workspace_path,
                    workspace_key: workspace_identity.key,
                    workspace_name: workspace_identity.name,
                    workspace_label: workspace_identity.label,
                    workspace_group: workspace_identity.group,
                    workspace_discriminator: workspace_identity.discriminator,
                    session_path: Some(session_path),
                    session_resource: Some(session_resource),
                    status: status_from_activity(
                        updated_ms,
                        scan_time_ms,
                        ActivitySource::ContentTimestamp,
                        None,
                    ),
                    time_label: time_label(updated_ms, scan_time_ms),
                    updated_ms,
                    message_count: u32::try_from(turn_count.max(0)).unwrap_or(u32::MAX),
                    last_user_message,
                    last_user_message_truncated,
                    last_ai_message,
                    last_ai_message_truncated,
                    last_ai_message_excerpt_kind,
                    branch,
                    todo_ids: Vec::new(),
                    plugin_workflow,
                    usage,
                })
            },
        )
        .collect()
}

fn read_copilot_session(
    session_path: &Path,
    workspace_info: &WorkspaceInfo,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    let fingerprint = jsonl_fingerprint(session_path)?;
    let fallback_updated_ms = fallback_updated_ms(&fingerprint, scan_time_ms);
    if !is_active_session(fallback_updated_ms, scan_time_ms, options) {
        return None;
    }

    let summary = cached_or_read_copilot_session(session_path, &fingerprint)?;
    let CopilotSessionSummary {
        session_id,
        title,
        mut status_hint,
        mut latest_timestamp_ms,
        message_count,
        mut last_user_message,
        mut last_user_message_truncated,
        mut last_ai_message,
        mut last_ai_message_truncated,
        mut last_ai_message_excerpt_kind,
        archived,
        mut todo_ids,
    } = summary;
    if options.hide_archived && archived {
        return None;
    }

    if let Some(overlay) = read_copilot_transcript_overlay(session_path) {
        latest_timestamp_ms = newest_timestamp_ms(latest_timestamp_ms, overlay.latest_timestamp_ms);
        let overlay_status_hint = if overlay.status_hint == Some(SessionStatusHint::Waiting)
            || copilot_unstarted_ask_is_recent(&overlay, scan_time_ms)
        {
            Some(SessionStatusHint::Waiting)
        } else {
            overlay.status_hint
        };
        if overlay_status_hint.is_some() {
            status_hint = overlay_status_hint;
        }
        if overlay.last_user_message.is_some() {
            let (message, truncated) = apply_user_preview_budget(overlay.last_user_message);
            last_user_message = message;
            last_user_message_truncated = truncated;
        }
        for todo_id in overlay.todo_ids {
            push_unique_todo_id(&mut todo_ids, todo_id);
        }
        if overlay.last_ai_message.is_some() {
            let (message, truncated, excerpt_kind) =
                apply_ai_preview_budget(overlay.last_ai_message);
            last_ai_message = message;
            last_ai_message_truncated = truncated;
            last_ai_message_excerpt_kind = excerpt_kind;
        }
    }

    let (updated_ms, activity_source) =
        latest_activity_ms(latest_timestamp_ms, fallback_updated_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let status = status_from_activity(updated_ms, scan_time_ms, activity_source, status_hint);
    let title = title.unwrap_or_else(|| {
        fallback_session_title("Copilot", &workspace_info.display_name, &session_id)
    });
    let session_resource = copilot_session_resource(&session_id);
    let session_path_text = path_to_string(session_path);
    let workspace_identity = build_workspace_identity(
        "copilot",
        &session_id,
        &workspace_info.display_name,
        workspace_info.path_text.as_deref(),
        Some(&session_path_text),
        Some(&session_resource),
    );

    let plugin_workflow = detect_plugin_workflow_session_marker(
        "copilot",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let usage_entry = cached_jsonl_usage_for_path(session_path, parse_copilot_chat_usage);
    let usage = usage_entry.as_ref().map(|entry| entry.usage.clone());
    if let Some(entry) = &usage_entry {
        store_jsonl_usage_detail(&format!("copilot:{}", session_id), entry);
    }

    Some(AgentSession {
        id: format!("copilot:{}", session_id),
        provider: "copilot".to_string(),
        provider_label: "GH".to_string(),
        title,
        workspace: workspace_info.display_name.clone(),
        workspace_path: workspace_info.path_text.clone(),
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: Some(session_path_text),
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

fn scan_claude_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(user_profile_path) = user_home() else {
        return Vec::new();
    };

    let projects_root = PathBuf::from(user_profile_path)
        .join(".claude")
        .join("projects");

    let mut project_paths = Vec::new();
    let mut candidates: Vec<(PathBuf, u64)> = Vec::new();
    for project_entry in read_directory(&projects_root) {
        let project_path = project_entry.path();
        if !project_path.is_dir() {
            continue;
        }
        project_paths.push(project_path.clone());
        for session_entry in read_directory(&project_path) {
            let session_path = session_entry.path();
            if !has_extension(&session_path, "jsonl") {
                continue;
            }
            let modified_ms = dir_entry_modified_ms(&session_entry);
            if !is_active_session(
                fallback_updated_ms_from_modified(modified_ms, scan_time_ms),
                scan_time_ms,
                options,
            ) {
                continue;
            }
            candidates.push((session_path, modified_ms));
        }
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.1));
    let mut sessions: Vec<AgentSession> = candidates
        .into_iter()
        .take(candidate_scan_limit(options))
        .filter_map(|(session_path, _)| {
            read_claude_jsonl_session(&session_path, scan_time_ms, options)
        })
        .collect();

    let mut known_session_paths: HashSet<String> = sessions
        .iter()
        .filter_map(|session| session.session_path.clone())
        .collect();
    for project_path in project_paths {
        for indexed_session in read_claude_index(
            &project_path.join("sessions-index.json"),
            scan_time_ms,
            options,
        ) {
            let is_known = indexed_session
                .session_path
                .as_ref()
                .map(|session_path| known_session_paths.contains(session_path))
                .unwrap_or(false);
            if !is_known {
                if let Some(session_path) = indexed_session.session_path.clone() {
                    known_session_paths.insert(session_path);
                }
                sessions.push(indexed_session);
            }
        }
    }

    sessions
}

fn read_claude_jsonl_session(
    session_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    let fingerprint = jsonl_fingerprint(session_path)?;
    let fallback_updated_ms = fallback_updated_ms(&fingerprint, scan_time_ms);
    if !is_active_session(fallback_updated_ms, scan_time_ms, options) {
        return None;
    }

    let summary = cached_or_read_claude_session(session_path, &fingerprint)?;
    let session_id = file_stem(session_path).unwrap_or_else(|| "unknown".to_string());
    let ClaudeSessionSummary {
        title,
        workspace_path,
        branch,
        status_hint,
        latest_timestamp_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        archived,
        todo_ids,
    } = summary;
    if options.hide_archived && archived {
        return None;
    }

    let (updated_ms, activity_source) =
        latest_activity_ms(latest_timestamp_ms, fallback_updated_ms);
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let status = status_from_activity(updated_ms, scan_time_ms, activity_source, status_hint);
    let workspace_path = workspace_path.filter(|path_text| !path_text.trim().is_empty());
    let workspace = workspace_path
        .as_deref()
        .map(Path::new)
        .and_then(display_name_from_path)
        .or_else(|| session_path.parent().and_then(display_name_from_path))
        .unwrap_or_else(|| "Claude".to_string());
    let title = title.unwrap_or_else(|| fallback_session_title("Claude", &workspace, &session_id));
    let session_path_text = path_to_string(session_path);
    let session_resource = provider_session_resource("claude-code", &session_id);
    let workspace_identity = build_workspace_identity(
        "claude",
        &session_id,
        &workspace,
        workspace_path.as_deref(),
        Some(&session_path_text),
        Some(&session_resource),
    );

    let plugin_workflow = detect_plugin_workflow_session_marker(
        "claude",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let usage_entry = cached_jsonl_usage_for_path(session_path, parse_claude_usage);
    let usage = usage_entry.as_ref().map(|entry| entry.usage.clone());
    if let Some(entry) = &usage_entry {
        store_jsonl_usage_detail(&format!("claude:{}", session_id), entry);
    }

    Some(AgentSession {
        id: format!("claude:{}", session_id),
        provider: "claude".to_string(),
        provider_label: "C".to_string(),
        title,
        workspace,
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: Some(session_path_text),
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

fn cached_or_read_copilot_session(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
) -> Option<CopilotSessionSummary> {
    let path_key = path_to_string(session_path);
    if let Some(summary) = cached_jsonl_summary(&COPILOT_SESSION_CACHE, &path_key, fingerprint) {
        return Some(summary);
    }

    let summary = read_copilot_session_summary(session_path, fingerprint)?;
    store_jsonl_summary(
        &COPILOT_SESSION_CACHE,
        path_key,
        fingerprint,
        summary.clone(),
    );
    Some(summary)
}

fn read_copilot_session_summary(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
) -> Option<CopilotSessionSummary> {
    let mut session_id = file_stem(session_path).unwrap_or_else(|| "unknown".to_string());
    let mut alias_title = None;
    let mut prompt_title = None;
    let mut status_hint = None;
    let mut archived = false;
    let mut latest_timestamp_ms = None;
    let mut last_user_message = None;
    let mut last_ai_message = None;
    let mut todo_ids = Vec::new();
    let mut head_message_count = 0u32;
    let mut tail_message_count = 0u32;

    visit_jsonl_head_values(
        session_path,
        fingerprint.len,
        COPILOT_TITLE_SAMPLE_LINES,
        |_, json_value| {
            collect_todo_ids_from_copilot_requests(json_value, &mut todo_ids);
            if is_archived_json(json_value) {
                archived = true;
            }
            if let Some(next_session_id) = string_at(json_value, &["/v/sessionId", "/sessionId"]) {
                session_id = clean_label(next_session_id, 96);
            }
            if is_copilot_message_event(json_value) {
                head_message_count = head_message_count.saturating_add(1);
            }
            if let Some(next_title) =
                copilot_alias_title_text(json_value).and_then(title_candidate_from_text)
            {
                alias_title = Some(next_title);
            }
            if prompt_title.is_none() {
                prompt_title = copilot_title_text(json_value).and_then(title_candidate_from_text);
            }
        },
    )?;

    let tail_covers_file = tail_sample_covers_file(fingerprint.len);
    let _ = visit_jsonl_tail_values(session_path, fingerprint.len, |json_value| {
        collect_todo_ids_from_copilot_requests(json_value, &mut todo_ids);
        if is_archived_json(json_value) {
            archived = true;
        }
        latest_timestamp_ms =
            newest_timestamp_ms(latest_timestamp_ms, timestamp_ms_from_json(json_value));
        if is_copilot_message_event(json_value) {
            tail_message_count = tail_message_count.saturating_add(1);
        }
        let next_user = copilot_interactive_user_text(json_value)
            .or_else(|| copilot_request_user_text(json_value));
        if let Some(next_user_message) = next_user {
            if !is_user_system_error_text(&next_user_message) {
                last_user_message = Some(next_user_message);
            }
        }
        if let Some(next_ai_message) = copilot_response_preview_text(json_value) {
            if !is_ai_model_noise_text(&next_ai_message) {
                last_ai_message = Some(next_ai_message);
            }
        }
        update_copilot_status_hint(&mut status_hint, json_value);
        if let Some(next_title) =
            copilot_alias_title_text(json_value).and_then(title_candidate_from_text)
        {
            alias_title = Some(next_title);
        }
    });

    if last_user_message.is_none() {
        last_user_message = read_latest_copilot_user_message(session_path, fingerprint.len);
    }
    if last_ai_message.is_none() {
        last_ai_message = read_latest_copilot_ai_message(session_path, fingerprint.len);
    }

    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(last_user_message);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(last_ai_message);
    Some(CopilotSessionSummary {
        session_id,
        title: alias_title.or(prompt_title),
        status_hint,
        latest_timestamp_ms,
        message_count: sampled_message_count(
            head_message_count,
            tail_message_count,
            tail_covers_file,
        ),
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        archived,
        todo_ids,
    })
}

fn cached_or_read_claude_session(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
) -> Option<ClaudeSessionSummary> {
    let path_key = path_to_string(session_path);
    if let Some(summary) = cached_jsonl_summary(&CLAUDE_SESSION_CACHE, &path_key, fingerprint) {
        return Some(summary);
    }

    let summary = read_claude_session_summary(session_path, fingerprint)?;
    store_jsonl_summary(
        &CLAUDE_SESSION_CACHE,
        path_key,
        fingerprint,
        summary.clone(),
    );
    Some(summary)
}

fn read_claude_session_summary(
    session_path: &Path,
    fingerprint: &JsonlFingerprint,
) -> Option<ClaudeSessionSummary> {
    let mut alias_title = None;
    let mut slug_title = None;
    let mut prompt_title = None;
    let mut workspace_path = None;
    let mut branch = None;
    let mut status_hint = None;
    let mut first_user_message = None;
    let mut last_user_message = None;
    let mut last_ai_message = None;
    let mut todo_ids = Vec::new();
    let mut pending_ask_user_question_ids = HashSet::new();
    let mut archived = false;
    let mut latest_timestamp_ms = None;
    let mut head_message_count = 0u32;
    let mut tail_message_count = 0u32;

    visit_jsonl_head_values(
        session_path,
        fingerprint.len,
        CLAUDE_TITLE_SAMPLE_LINES,
        |_, json_value| {
            if is_archived_json(json_value) {
                archived = true;
            }
            if workspace_path.is_none() {
                workspace_path = string_at(json_value, &["/cwd"]).map(str::to_string);
            }
            if branch.is_none() {
                branch = string_at(json_value, &["/gitBranch", "/branch"])
                    .filter(|branch_text| !branch_text.trim().is_empty())
                    .map(|branch_text| clean_label(branch_text, 48));
            }

            let event_type = string_at(json_value, &["/type"]);
            if is_claude_message_event(json_value) {
                head_message_count = head_message_count.saturating_add(1);
            }
            if let Some(next_title) =
                claude_alias_title_text(json_value).and_then(title_candidate_from_text)
            {
                alias_title = Some(next_title);
            } else if slug_title.is_none() {
                slug_title = string_at(json_value, &["/slug"]).and_then(title_candidate_from_text);
            }
            if event_type == Some("user") {
                if let Some(clean_text) = claude_clean_user_text(json_value) {
                    collect_todo_ids_from_text(&clean_text, &mut todo_ids);
                    if prompt_title.is_none() {
                        prompt_title = title_candidate_from_text(&clean_text);
                    }
                    if first_user_message.is_none() {
                        first_user_message = Some(clean_text);
                    }
                }
            } else if event_type == Some("last-prompt") {
                if let Some(lp_text) = string_at(json_value, &["/lastPrompt"]) {
                    if prompt_title.is_none() {
                        prompt_title = title_candidate_from_text(lp_text);
                    }
                }
            }
        },
    )?;

    let tail_covers_file = tail_sample_covers_file(fingerprint.len);
    let _ = visit_jsonl_tail_values(session_path, fingerprint.len, |json_value| {
        if is_archived_json(json_value) {
            archived = true;
        }
        latest_timestamp_ms =
            newest_timestamp_ms(latest_timestamp_ms, timestamp_ms_from_json(json_value));
        if is_claude_message_event(json_value) {
            tail_message_count = tail_message_count.saturating_add(1);
        }
        match string_at(json_value, &["/type"]) {
            Some("user") => {
                let next = claude_interactive_user_text(json_value)
                    .or_else(|| claude_clean_user_text(json_value));
                if let Some(next_user_message) = next {
                    collect_todo_ids_from_text(&next_user_message, &mut todo_ids);
                    if !is_user_system_error_text(&next_user_message) {
                        last_user_message = Some(next_user_message);
                    }
                }
            }
            Some("assistant") => {
                if let Some(next_ai_message) = claude_assistant_text(json_value) {
                    if !is_ai_model_noise_text(&next_ai_message) {
                        last_ai_message = Some(next_ai_message);
                    }
                }
            }
            Some("last-prompt") => {
                // Only used for title/fallback; do not overwrite real user messages here.
            }
            _ => {}
        }
        update_claude_status_hint(
            &mut status_hint,
            &mut pending_ask_user_question_ids,
            json_value,
        );
        if let Some(next_title) =
            claude_alias_title_text(json_value).and_then(title_candidate_from_text)
        {
            alias_title = Some(next_title);
        } else if slug_title.is_none() {
            slug_title = string_at(json_value, &["/slug"]).and_then(title_candidate_from_text);
        }
    });

    if last_user_message.is_none() {
        last_user_message = read_latest_claude_user_message(session_path, fingerprint.len);
    }
    if last_ai_message.is_none() {
        last_ai_message = read_latest_claude_ai_message(session_path, fingerprint.len);
    }

    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(last_user_message.or(first_user_message));
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(last_ai_message);
    Some(ClaudeSessionSummary {
        title: alias_title.or(slug_title).or(prompt_title),
        workspace_path,
        branch,
        status_hint,
        latest_timestamp_ms,
        message_count: sampled_message_count(
            head_message_count,
            tail_message_count,
            tail_covers_file,
        ),
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        archived,
        todo_ids,
    })
}

fn read_latest_copilot_user_message(session_path: &Path, file_len: u64) -> Option<String> {
    let text = read_file_suffix_text(session_path, file_len, COPILOT_PROMPT_SCAN_BYTES)?;
    for line_text in text.lines().rev() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            if let Some(msg) = copilot_interactive_user_text(&json_value) {
                if !is_user_system_error_text(&msg) {
                    return Some(msg);
                }
                continue;
            }
            if let Some(user_message) = copilot_request_user_text(&json_value) {
                if !is_user_system_error_text(&user_message) {
                    return Some(user_message);
                }
            }
        }
    }
    None
}

fn read_latest_copilot_ai_message(session_path: &Path, file_len: u64) -> Option<String> {
    let text = read_file_suffix_text(session_path, file_len, COPILOT_PROMPT_SCAN_BYTES)?;
    for line_text in text.lines().rev() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            if let Some(ai_message) = copilot_response_preview_text(&json_value) {
                if !is_ai_model_noise_text(&ai_message) {
                    return Some(ai_message);
                }
            }
        }
    }
    None
}

fn push_unique_todo_id(todo_ids: &mut Vec<String>, todo_id: String) {
    if !todo_ids.iter().any(|existing| existing == &todo_id) {
        todo_ids.push(todo_id);
    }
}

fn collect_todo_ids_from_text(text: &str, todo_ids: &mut Vec<String>) {
    let lower_text = text.to_ascii_lowercase();
    let bytes = lower_text.as_bytes();
    let mut index = 0usize;

    while index + 5 <= bytes.len() {
        let Some(offset) = lower_text[index..].find("todo-") else {
            break;
        };
        let start = index + offset;
        if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
            index = start + 5;
            continue;
        }

        let mut cursor = start + 5;
        let first_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_alphanumeric() {
            cursor += 1;
        }
        if cursor == first_start || cursor >= bytes.len() || bytes[cursor] != b'-' {
            index = start + 5;
            continue;
        }

        cursor += 1;
        let second_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_alphanumeric() {
            cursor += 1;
        }
        if cursor == second_start {
            index = start + 5;
            continue;
        }
        if cursor < bytes.len() && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'-')
        {
            index = cursor;
            continue;
        }

        push_unique_todo_id(todo_ids, lower_text[start..cursor].to_string());
        index = cursor;
    }
}

fn collect_todo_ids_from_copilot_requests(json_value: &Value, todo_ids: &mut Vec<String>) {
    if let Some(input_text) = input_text_from_copilot_event(json_value) {
        collect_todo_ids_from_text(input_text, todo_ids);
    }

    if let Some(requests) = copilot_event_requests(json_value) {
        for request in requests {
            if is_copilot_system_request(request) {
                continue;
            }
            if let Some(text) = copilot_request_message_text(request) {
                collect_todo_ids_from_text(text, todo_ids);
            }
        }
    }
}

fn read_copilot_transcript_overlay(session_path: &Path) -> Option<CopilotTranscriptOverlay> {
    let transcript_path = copilot_transcript_path(session_path)?;
    let fingerprint = jsonl_fingerprint(&transcript_path)?;
    let path_key = path_to_string(&transcript_path);
    if let Some(overlay) = cached_jsonl_summary(&COPILOT_TRANSCRIPT_CACHE, &path_key, &fingerprint)
    {
        return Some(overlay);
    }
    let text = read_file_suffix_text(
        &transcript_path,
        fingerprint.len,
        COPILOT_TRANSCRIPT_SCAN_BYTES,
    )?;
    let overlay = copilot_transcript_overlay_from_text(&text)?;
    store_jsonl_summary(
        &COPILOT_TRANSCRIPT_CACHE,
        path_key,
        &fingerprint,
        overlay.clone(),
    );
    Some(overlay)
}

fn copilot_unstarted_ask_is_recent(overlay: &CopilotTranscriptOverlay, scan_time_ms: u64) -> bool {
    overlay
        .unstarted_ask_timestamp_ms
        .map(|timestamp_ms| {
            scan_time_ms.saturating_sub(timestamp_ms) <= COPILOT_UNSTARTED_ASK_WAITING_WINDOW_MS
        })
        .unwrap_or(false)
}

fn copilot_transcript_path(session_path: &Path) -> Option<PathBuf> {
    let session_id = file_stem(session_path)?;
    let storage_path = session_path.parent()?.parent()?;
    Some(
        storage_path
            .join("GitHub.copilot-chat")
            .join("transcripts")
            .join(format!("{}.jsonl", session_id)),
    )
}

/// Claude 同理：chatSessions 路径缺失时按 <会话id>.jsonl 在 workspaceStorage 下重定位。
fn locate_copilot_chat_session_file(key: &str) -> Option<PathBuf> {
    let appdata = app_data_root()?;
    for product_folder in ["Code", "Code - Insiders"] {
        let storage_root = appdata
            .join(product_folder)
            .join("User")
            .join("workspaceStorage");
        if let Some(path) = locate_session_file_under(
            &storage_root.join("chatSessions"),
            &format!("{}.jsonl", key),
        ) {
            return Some(path);
        }
    }
    None
}

fn copilot_transcript_overlay_from_text(text: &str) -> Option<CopilotTranscriptOverlay> {
    let mut overlay = CopilotTranscriptOverlay::default();
    let mut started_ask_tool_ids: HashSet<String> = HashSet::new();
    let mut unstarted_ask_tool_ids: HashSet<String> = HashSet::new();
    let mut unstarted_ask_timestamp_ms: Option<u64> = None;
    let mut saw_activity = false;

    for line_text in text.lines() {
        let Some(json_value) = json_value_from_jsonl_line(line_text) else {
            continue;
        };
        overlay.latest_timestamp_ms = newest_timestamp_ms(
            overlay.latest_timestamp_ms,
            timestamp_ms_from_json(&json_value),
        );

        match string_at(&json_value, &["/type"]) {
            Some("user.message") => {
                started_ask_tool_ids.clear();
                unstarted_ask_tool_ids.clear();
                unstarted_ask_timestamp_ms = None;
                if let Some(raw_content) = string_at(&json_value, &["/data/content"]) {
                    collect_todo_ids_from_text(raw_content, &mut overlay.todo_ids);
                }
                if let Some(content) =
                    string_at(&json_value, &["/data/content"]).and_then(clean_preview_text)
                {
                    overlay.last_user_message = Some(content);
                    saw_activity = true;
                }
            }
            Some("assistant.message") => {
                started_ask_tool_ids.clear();
                unstarted_ask_tool_ids.clear();
                unstarted_ask_timestamp_ms = None;
                let mut parts = Vec::new();
                if let Some(content) =
                    string_at(&json_value, &["/data/content"]).and_then(clean_preview_text)
                {
                    parts.push(content);
                }
                if collect_copilot_transcript_ask_requests(
                    json_value.pointer("/data/toolRequests"),
                    &mut unstarted_ask_tool_ids,
                    &mut parts,
                ) {
                    unstarted_ask_timestamp_ms = timestamp_ms_from_json(&json_value);
                }
                if let Some(message) = clean_preview_text(&parts.join("\n")) {
                    overlay.last_ai_message = Some(message);
                    saw_activity = true;
                }
            }
            Some("tool.execution_start") => {
                if copilot_transcript_tool_name(&json_value) == Some("vscode_askQuestions") {
                    if let Some(tool_call_id) = string_at(&json_value, &["/data/toolCallId"]) {
                        unstarted_ask_tool_ids.remove(tool_call_id);
                        started_ask_tool_ids.insert(tool_call_id.to_string());
                    }
                    if let Some(message) = question_tool_preview_text(
                        json_value.pointer("/data/arguments").unwrap_or(&json_value),
                    ) {
                        overlay.last_ai_message = Some(message);
                    }
                }
                saw_activity = true;
            }
            Some("tool.execution_complete") => {
                if let Some(tool_call_id) = string_at(&json_value, &["/data/toolCallId"]) {
                    started_ask_tool_ids.remove(tool_call_id);
                    unstarted_ask_tool_ids.remove(tool_call_id);
                }
                saw_activity = true;
            }
            Some("assistant.message_delta")
            | Some("assistant.turn_end")
            | Some("assistant.turn_start") => {
                saw_activity = true;
            }
            _ => {}
        }
    }

    overlay.status_hint = if started_ask_tool_ids.is_empty() {
        saw_activity.then_some(SessionStatusHint::Running)
    } else {
        Some(SessionStatusHint::Waiting)
    };
    if !unstarted_ask_tool_ids.is_empty() {
        overlay.unstarted_ask_timestamp_ms = unstarted_ask_timestamp_ms;
    }

    if overlay.latest_timestamp_ms.is_some()
        || overlay.last_user_message.is_some()
        || overlay.last_ai_message.is_some()
        || !overlay.todo_ids.is_empty()
        || overlay.status_hint.is_some()
    {
        Some(overlay)
    } else {
        None
    }
}

fn collect_copilot_transcript_ask_requests(
    tool_requests: Option<&Value>,
    unstarted_ask_tool_ids: &mut HashSet<String>,
    parts: &mut Vec<String>,
) -> bool {
    let Some(tool_requests) = tool_requests.and_then(Value::as_array) else {
        return false;
    };
    let mut found_ask_request = false;
    for request in tool_requests {
        if string_at(request, &["/name"]) != Some("vscode_askQuestions") {
            continue;
        }
        found_ask_request = true;
        if let Some(tool_call_id) = string_at(request, &["/toolCallId"]) {
            unstarted_ask_tool_ids.insert(tool_call_id.to_string());
        }
        if let Some(message) =
            question_tool_preview_text(request.pointer("/arguments").unwrap_or(request))
        {
            parts.push(message);
        }
    }
    found_ask_request
}

fn copilot_transcript_tool_name(json_value: &Value) -> Option<&str> {
    string_at(json_value, &["/data/toolName"])
}

fn read_latest_claude_user_message(session_path: &Path, file_len: u64) -> Option<String> {
    let text = read_file_suffix_text(session_path, file_len, CLAUDE_PROMPT_SCAN_BYTES)?;
    let mut last_prompt_fallback: Option<String> = None;
    for line_text in text.lines().rev() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            match string_at(&json_value, &["/type"]) {
                Some("last-prompt") if last_prompt_fallback.is_none() => {
                    if let Some(lp_text) = string_at(&json_value, &["/lastPrompt"]) {
                        last_prompt_fallback = clean_preview_text(lp_text);
                    }
                }
                Some("user") => {
                    let found = claude_interactive_user_text(&json_value)
                        .or_else(|| claude_clean_user_text(&json_value));
                    if let Some(clean) = found {
                        if !is_user_system_error_text(&clean) {
                            return Some(clean);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    last_prompt_fallback
}

fn read_latest_claude_ai_message(session_path: &Path, file_len: u64) -> Option<String> {
    let text = read_file_suffix_text(session_path, file_len, CLAUDE_PROMPT_SCAN_BYTES)?;
    for line_text in text.lines().rev() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            if string_at(&json_value, &["/type"]) != Some("assistant") {
                continue;
            }
            if let Some(ai_message) = claude_assistant_text(&json_value) {
                if !is_ai_model_noise_text(&ai_message) {
                    return Some(ai_message);
                }
            }
        }
    }
    None
}

fn cached_jsonl_summary<T: Clone>(
    cache_cell: &OnceLock<Mutex<HashMap<String, CachedJsonlSummary<T>>>>,
    path_key: &str,
    fingerprint: &JsonlFingerprint,
) -> Option<T> {
    let cache = cache_cell.get_or_init(|| Mutex::new(HashMap::new()));
    let cache_guard = cache.lock().ok()?;
    cache_guard
        .get(path_key)
        .filter(|cached_summary| {
            cached_summary.len == fingerprint.len
                && cached_summary.modified_ms == fingerprint.modified_ms
        })
        .map(|cached_summary| cached_summary.summary.clone())
}

fn store_jsonl_summary<T>(
    cache_cell: &OnceLock<Mutex<HashMap<String, CachedJsonlSummary<T>>>>,
    path_key: String,
    fingerprint: &JsonlFingerprint,
    summary: T,
) {
    let cache = cache_cell.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut cache_guard) = cache.lock() {
        cache_guard.insert(
            path_key,
            CachedJsonlSummary {
                len: fingerprint.len,
                modified_ms: fingerprint.modified_ms,
                summary,
            },
        );
    }
}

fn jsonl_fingerprint(session_path: &Path) -> Option<JsonlFingerprint> {
    let metadata = fs::metadata(session_path).ok()?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(system_time_ms)
        .unwrap_or(0);

    Some(JsonlFingerprint {
        len: metadata.len(),
        modified_ms,
    })
}

fn fallback_updated_ms(fingerprint: &JsonlFingerprint, scan_time_ms: u64) -> u64 {
    fallback_updated_ms_from_modified(fingerprint.modified_ms, scan_time_ms)
}

fn fallback_updated_ms_from_modified(modified_ms: u64, scan_time_ms: u64) -> u64 {
    if modified_ms == 0 {
        scan_time_ms
    } else {
        modified_ms
    }
}

fn dir_entry_modified_ms(entry: &fs::DirEntry) -> u64 {
    entry
        .metadata()
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(system_time_ms)
        .unwrap_or(0)
}

fn candidate_scan_limit(options: &ResolvedScanOptions) -> usize {
    options
        .max_sessions
        .saturating_mul(4)
        .max(options.max_sessions + 20)
        .max(120)
}

fn latest_activity_ms(
    latest_timestamp_ms: Option<u64>,
    fallback_updated_ms: u64,
) -> (u64, ActivitySource) {
    match latest_timestamp_ms {
        Some(timestamp_ms) if timestamp_ms >= fallback_updated_ms => {
            (timestamp_ms, ActivitySource::ContentTimestamp)
        }
        _ => (fallback_updated_ms, ActivitySource::FileModified),
    }
}

fn visit_jsonl_head_values<F>(
    session_path: &Path,
    file_len: u64,
    max_lines: usize,
    mut visit: F,
) -> Option<()>
where
    F: FnMut(usize, &Value),
{
    let head_text = read_file_prefix_text(session_path, file_len, JSONL_HEAD_SAMPLE_BYTES)?;
    for (line_number, line_text) in head_text.lines().take(max_lines).enumerate() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            visit(line_number, &json_value);
        }
    }

    Some(())
}

fn visit_jsonl_tail_values<F>(session_path: &Path, file_len: u64, mut visit: F) -> Option<()>
where
    F: FnMut(&Value),
{
    visit_jsonl_tail_values_with_budget(session_path, file_len, JSONL_TAIL_SAMPLE_BYTES, visit)
}

fn visit_jsonl_tail_values_with_budget<F>(
    session_path: &Path,
    file_len: u64,
    max_bytes: usize,
    mut visit: F,
) -> Option<()>
where
    F: FnMut(&Value),
{
    let tail_text = read_file_suffix_text(session_path, file_len, max_bytes)?;
    for line_text in tail_text.lines() {
        if let Some(json_value) = json_value_from_jsonl_line(line_text) {
            visit(&json_value);
        }
    }

    Some(())
}

/// Codex 专用尾扫：固定窗口在活跃大文件（实测 94MB）上会被高频小事件瞬时挤穿，
/// message 行滑出窗口导致预览闪空。这里按 2MB → 8MB → 32MB → 64MB 指数扩窗，
/// 凑够 4 条 user/ai 消息行即停；计数遍用子串预筛避免整窗 JSON 反序列化。
fn visit_codex_tail_values_until_messages<F>(
    session_path: &Path,
    file_len: u64,
    mut visit: F,
) -> Option<()>
where
    F: FnMut(&Value),
{
    const CODEX_TAIL_MIN_MESSAGES: usize = 4;
    const CODEX_TAIL_MAX_WINDOW: usize = 64 * 1024 * 1024;
    let mut window = CODEX_TAIL_SAMPLE_BYTES;
    loop {
        let mut messages = 0usize;
        if let Some(tail_text) = read_file_suffix_text(session_path, file_len, window) {
            for line_text in tail_text.lines() {
                // 轻量预筛：message 行必然带这两个子串，避免无关大行的完整 parse。
                if line_text.contains("\"role\":\"user\"")
                    || line_text.contains("\"role\":\"assistant\"")
                {
                    if let Some(json_value) = json_value_from_jsonl_line(line_text) {
                        if codex_jsonl_user_text(&json_value).is_some()
                            || codex_jsonl_ai_text(&json_value).is_some()
                        {
                            messages += 1;
                        }
                    }
                }
            }
        }
        if messages >= CODEX_TAIL_MIN_MESSAGES || window >= CODEX_TAIL_MAX_WINDOW {
            break;
        }
        window = (window * 4).min(CODEX_TAIL_MAX_WINDOW);
    }
    visit_jsonl_tail_values_with_budget(session_path, file_len, window, visit)
}

fn read_file_prefix_text(session_path: &Path, file_len: u64, max_bytes: usize) -> Option<String> {
    if has_extension(session_path, "zst") {
        let (mut bytes, truncated) = read_zst_prefix_bytes(session_path, max_bytes)?;
        if truncated && !bytes.ends_with(b"\n") {
            truncate_after_last_newline(&mut bytes);
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }

    let mut file = File::open(session_path).ok()?;
    let read_len = file_len.min(max_bytes as u64);
    let mut bytes = Vec::with_capacity(read_len as usize);
    Read::by_ref(&mut file)
        .take(read_len)
        .read_to_end(&mut bytes)
        .ok()?;

    if file_len > max_bytes as u64 && !bytes.ends_with(b"\n") {
        truncate_after_last_newline(&mut bytes);
    }

    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_file_suffix_text(session_path: &Path, file_len: u64, max_bytes: usize) -> Option<String> {
    if has_extension(session_path, "zst") {
        let (mut bytes, dropped_earlier_bytes) = read_zst_suffix_bytes(session_path, max_bytes)?;
        if dropped_earlier_bytes {
            drop_partial_first_line(&mut bytes);
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }

    let mut file = File::open(session_path).ok()?;
    let read_len = file_len.min(max_bytes as u64);
    let start_offset = file_len.saturating_sub(read_len);
    file.seek(SeekFrom::Start(start_offset)).ok()?;

    let mut bytes = Vec::with_capacity(read_len as usize);
    Read::by_ref(&mut file)
        .take(read_len)
        .read_to_end(&mut bytes)
        .ok()?;

    if start_offset > 0 {
        drop_partial_first_line(&mut bytes);
    }

    Some(String::from_utf8_lossy(&bytes).into_owned())
}

// Codex 归档目录里的 .jsonl.zst：头部走流式解压，解够 max_bytes 就停；
// 尾部没有便宜的向后定位，全流解压 + 滚动窗口只保留最后 max_bytes，内存有界。
fn read_zst_prefix_bytes(session_path: &Path, max_bytes: usize) -> Option<(Vec<u8>, bool)> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(File::open(session_path).ok()?).ok()?;
    let mut bytes = vec![0u8; max_bytes];
    let mut filled = 0usize;
    while filled < max_bytes {
        let read = decoder.read(&mut bytes[filled..]).ok()?;
        if read == 0 {
            bytes.truncate(filled);
            return Some((bytes, false));
        }
        filled += read;
    }
    let mut probe = [0u8; 1];
    let extra = decoder.read(&mut probe).ok()?;
    Some((bytes, extra > 0))
}

fn read_zst_suffix_bytes(session_path: &Path, max_bytes: usize) -> Option<(Vec<u8>, bool)> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(File::open(session_path).ok()?).ok()?;
    let mut window: Vec<u8> = Vec::with_capacity(max_bytes.saturating_mul(2));
    let mut chunk = vec![0u8; 64 * 1024];
    let mut dropped_earlier_bytes = false;
    loop {
        let read = decoder.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        window.extend_from_slice(&chunk[..read]);
        if window.len() > max_bytes {
            let excess = window.len() - max_bytes;
            window.drain(..excess);
            dropped_earlier_bytes = true;
        }
    }
    Some((window, dropped_earlier_bytes))
}

fn truncate_after_last_newline(bytes: &mut Vec<u8>) {
    if let Some(newline_index) = bytes.iter().rposition(|byte_value| *byte_value == b'\n') {
        bytes.truncate(newline_index + 1);
    } else {
        bytes.clear();
    }
}

fn drop_partial_first_line(bytes: &mut Vec<u8>) {
    if let Some(newline_index) = bytes.iter().position(|byte_value| *byte_value == b'\n') {
        bytes.drain(..=newline_index);
    } else {
        bytes.clear();
    }
}

fn json_value_from_jsonl_line(line_text: &str) -> Option<Value> {
    let trimmed_line = line_text.trim();
    if trimmed_line.is_empty() {
        return None;
    }

    serde_json::from_str::<Value>(trimmed_line).ok()
}

fn tail_sample_covers_file(file_len: u64) -> bool {
    file_len <= JSONL_TAIL_SAMPLE_BYTES as u64
}

fn sampled_message_count(
    head_message_count: u32,
    tail_message_count: u32,
    tail_covers_file: bool,
) -> u32 {
    if tail_covers_file {
        tail_message_count
    } else {
        head_message_count.saturating_add(tail_message_count)
    }
}

fn update_copilot_status_hint(status_hint: &mut Option<SessionStatusHint>, json_value: &Value) {
    if let Some(response_hint) = copilot_response_status_hint(json_value) {
        *status_hint = Some(response_hint);
    } else if copilot_request_finished_status_hint(json_value)
        || input_text_from_copilot_event(json_value).is_some()
    {
        *status_hint = Some(SessionStatusHint::Running);
    }
}

fn copilot_request_finished_status_hint(json_value: &Value) -> bool {
    if key_path_ends_with(json_value, &["result"])
        || key_path_ends_with(json_value, &["followups"])
        || key_path_ends_with(json_value, &["elapsedMs"])
    {
        return true;
    }

    if !key_path_ends_with(json_value, &["modelState"]) {
        return false;
    }

    json_value
        .get("v")
        .or_else(|| json_value.pointer("/data/v"))
        .and_then(|model_state| model_state.pointer("/completedAt"))
        .is_some()
}

fn copilot_response_status_hint(json_value: &Value) -> Option<SessionStatusHint> {
    if !key_path_ends_with(json_value, &["response"]) {
        return None;
    }

    let response_items = json_value
        .get("v")
        .or_else(|| json_value.pointer("/data/v"))
        .and_then(Value::as_array)?;
    let mut saw_activity = false;
    let mut has_waiting_carousel = false;
    let mut has_unresolved_ask_tool = false;
    let mut has_resolved_question = false;
    for response_item in response_items {
        let Some(kind) = string_at(response_item, &["/kind"]) else {
            continue;
        };
        if kind == "hook" {
            continue;
        }

        if kind == "questionCarousel" {
            if copilot_question_carousel_is_resolved(response_item) {
                saw_activity = true;
                has_resolved_question = true;
            } else {
                has_waiting_carousel = true;
            }
        } else if kind == "toolInvocationSerialized"
            && string_at(response_item, &["/toolId"]) == Some("vscode_askQuestions")
            && !bool_at(response_item, &["/isComplete"]).unwrap_or(false)
        {
            if is_skipped_json(response_item) {
                saw_activity = true;
                has_resolved_question = true;
            } else {
                has_unresolved_ask_tool = true;
            }
        } else {
            saw_activity = true;
        }
    }

    if has_waiting_carousel || (has_unresolved_ask_tool && !has_resolved_question) {
        Some(SessionStatusHint::Waiting)
    } else if saw_activity || has_resolved_question {
        Some(SessionStatusHint::Running)
    } else {
        None
    }
}

fn copilot_question_carousel_is_resolved(response_item: &Value) -> bool {
    bool_at(response_item, &["/isUsed"]) == Some(true)
        || is_skipped_json(response_item)
        || response_item.get("data").is_some()
}

fn copilot_response_preview_text(json_value: &Value) -> Option<String> {
    if key_path_ends_with(json_value, &["response"]) {
        let response_items = json_value
            .get("v")
            .or_else(|| json_value.pointer("/data/v"))
            .and_then(Value::as_array)?;
        return copilot_visible_response_text(response_items.iter());
    }

    let snapshot_requests = json_value.pointer("/v/requests")?.as_array()?;
    for request in snapshot_requests.iter().rev() {
        if let Some(response_items) = request.pointer("/response").and_then(Value::as_array) {
            if let Some(text) = copilot_visible_response_text(response_items.iter()) {
                return Some(text);
            }
        }
    }

    None
}

fn copilot_visible_response_text<'a>(
    response_items: impl Iterator<Item = &'a Value>,
) -> Option<String> {
    let mut text_parts = Vec::new();

    for response_item in response_items {
        if text_parts
            .iter()
            .map(|text_part: &String| text_part.chars().count())
            .sum::<usize>()
            >= SESSION_PREVIEW_SOURCE_MAX_CHARS
        {
            break;
        }

        if let Some(text) = copilot_visible_response_item_text(response_item) {
            text_parts.push(text);
        }
    }

    clean_preview_text(&text_parts.join("\n"))
}

fn copilot_visible_response_item_text(response_item: &Value) -> Option<String> {
    match string_at(response_item, &["/kind"]) {
        None | Some("") => copilot_visible_markdown_value(response_item),
        Some("text") | Some("markdownContent") | Some("content") | Some("message") => {
            copilot_direct_response_text(response_item)
        }
        Some("toolInvocationSerialized") if is_copilot_question_tool_id(response_item) => {
            question_tool_preview_text(response_item)
        }
        Some("questionCarousel") => question_tool_preview_text(response_item),
        _ => None,
    }
}

fn is_copilot_question_tool_id(response_item: &Value) -> bool {
    matches!(
        string_at(response_item, &["/toolId"]),
        Some("vscode_askQuestions")
    )
}

fn copilot_direct_response_text(response_item: &Value) -> Option<String> {
    for path in ["/value", "/text", "/markdown", "/content", "/message"] {
        if let Some(text) = string_at(response_item, &[path]) {
            return clean_copilot_visible_reply_text(text);
        }
    }
    None
}

fn copilot_visible_markdown_value(response_item: &Value) -> Option<String> {
    let has_markdown_shape = response_item.get("value").is_some()
        && (response_item.get("supportThemeIcons").is_some()
            || response_item.get("supportHtml").is_some()
            || response_item.get("baseUri").is_some()
            || response_item.get("isTrusted").is_some());
    if !has_markdown_shape {
        return None;
    }
    let text = string_at(response_item, &["/value"])?;
    clean_copilot_visible_reply_text(text)
}

fn clean_copilot_visible_reply_text(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_pure_markdown_fence(trimmed) || is_ai_model_noise_text(trimmed) {
        return None;
    }
    clean_preview_text(trimmed)
}

fn question_tool_preview_text(value: &Value) -> Option<String> {
    let mut parts = Vec::new();
    collect_question_tool_preview_parts(value, &mut parts);
    let mut deduped_parts = Vec::new();
    for part in parts {
        if !deduped_parts.iter().any(|existing| existing == &part) {
            deduped_parts.push(part);
        }
    }
    clean_preview_text(&deduped_parts.join("\n"))
}

fn collect_question_tool_preview_parts(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            collect_question_tool_preview_parts_from_str(text, parts);
        }
        Value::Array(items) => {
            for item in items {
                collect_question_tool_preview_parts(item, parts);
            }
        }
        Value::Object(object) => {
            append_question_field(object, "header", parts);
            append_question_field(object, "title", parts);
            append_question_field(object, "question", parts);
            append_question_field(object, "prompt", parts);
            append_question_field(object, "message", parts);
            append_question_options(
                object.get("options").or_else(|| object.get("choices")),
                parts,
            );

            for key in [
                "questions",
                "input",
                "args",
                "arguments",
                "toolInput",
                "tool_input",
                "toolSpecificData",
                "data",
                "parameters",
                "params",
            ] {
                if let Some(child) = object.get(key) {
                    collect_question_tool_preview_parts(child, parts);
                }
            }
        }
        _ => {}
    }
}

fn collect_question_tool_preview_parts_from_str(text: &str, parts: &mut Vec<String>) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        collect_question_tool_preview_parts(&parsed, parts);
    }
}

fn append_question_field(
    object: &serde_json::Map<String, Value>,
    key: &str,
    parts: &mut Vec<String>,
) {
    if let Some(text) = object.get(key).and_then(Value::as_str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }
}

fn append_question_options(options: Option<&Value>, parts: &mut Vec<String>) {
    let Some(options) = options else {
        return;
    };
    let mut option_parts = Vec::new();
    match options {
        Value::Array(items) => {
            for item in items {
                if let Some(option_text) = question_option_text(item) {
                    option_parts.push(option_text);
                }
            }
        }
        Value::Object(_) | Value::String(_) => {
            if let Some(option_text) = question_option_text(options) {
                option_parts.push(option_text);
            }
        }
        _ => {}
    }
    if !option_parts.is_empty() {
        parts.push(format!("Options: {}", option_parts.join("; ")));
    }
}

fn question_option_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(object) => {
            let label = object
                .get("label")
                .or_else(|| object.get("value"))
                .or_else(|| object.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            let description = object
                .get("description")
                .or_else(|| object.get("detail"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            match (label, description) {
                (Some(label), Some(description)) => Some(format!("{} - {}", label, description)),
                (Some(label), None) => Some(label.to_string()),
                (None, Some(description)) => Some(description.to_string()),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_pure_markdown_fence(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    !lines.is_empty() && lines.len() <= 2 && lines.iter().all(|line| line.starts_with("```"))
}

fn update_claude_status_hint(
    status_hint: &mut Option<SessionStatusHint>,
    pending_ask_user_question_ids: &mut HashSet<String>,
    json_value: &Value,
) {
    let tool_use_result_resolved = json_value
        .pointer("/toolUseResult")
        .map(is_skipped_or_empty_answer_json)
        .unwrap_or(false);
    if tool_use_result_resolved {
        pending_ask_user_question_ids.clear();
    }

    let mut saw_regular_activity = tool_use_result_resolved;
    if let Some(content_blocks) = json_array_at(json_value, &["/message/content"]) {
        for content_block in content_blocks {
            match string_at(content_block, &["/type"]) {
                Some("tool_use")
                    if string_at(content_block, &["/name"]) == Some("AskUserQuestion") =>
                {
                    if let Some(tool_use_id) = string_at(content_block, &["/id"]) {
                        pending_ask_user_question_ids.insert(tool_use_id.to_string());
                    }
                }
                Some("tool_result") => {
                    if let Some(tool_use_id) = string_at(content_block, &["/tool_use_id"]) {
                        pending_ask_user_question_ids.remove(tool_use_id);
                    }
                    saw_regular_activity = true;
                }
                Some("tool_use") | Some("text") | Some("thinking") => {
                    saw_regular_activity = true;
                }
                _ => {}
            }
        }
    } else if is_claude_message_event(json_value) {
        saw_regular_activity = true;
    }

    if pending_ask_user_question_ids.is_empty() {
        if saw_regular_activity {
            *status_hint = Some(SessionStatusHint::Running);
        }
    } else {
        *status_hint = Some(SessionStatusHint::Waiting);
    }
}

fn is_copilot_message_event(json_value: &Value) -> bool {
    input_text_from_copilot_event(json_value).is_some() || json_kind(json_value) == Some(1)
}

fn is_claude_message_event(json_value: &Value) -> bool {
    matches!(
        string_at(json_value, &["/type"]),
        Some("user") | Some("assistant")
    )
}

const CLAUDE_CONTEXT_PREFIXES: &[&str] = &[
    "<ide_",
    "<environment_context>",
    "<system-reminder>",
    "<command-message>",
    "Base directory for this skill:",
];

fn is_claude_context_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    CLAUDE_CONTEXT_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn claude_interactive_user_text(json_value: &Value) -> Option<String> {
    if string_at(json_value, &["/type"]) != Some("user") {
        return None;
    }
    let content_value = json_value
        .pointer("/message/content")
        .or_else(|| json_value.pointer("/content"))?;
    let content_blocks = content_value.as_array()?;
    let mut parts: Vec<String> = Vec::new();
    for block in content_blocks {
        if string_at(block, &["/type"]) != Some("tool_result") {
            continue;
        }
        if bool_at(
            json_value,
            &["/toolUseResult/skipped", "/toolUseResult/isSkipped"],
        ) == Some(true)
        {
            continue;
        }
        if let Some(answers) = json_value.pointer("/toolUseResult/answers") {
            collect_interactive_answer_strings(answers, &mut parts);
        }
    }
    if parts.is_empty() {
        return None;
    }
    clean_preview_text(&parts.join("\n"))
}

fn is_skip_sentinel(s: &str) -> bool {
    let normalized = s
        .trim()
        .trim_matches(|ch: char| ch == '_' || ch == '-' || ch == ':' || ch == '.')
        .to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "skip"
            | "skipped"
            | "skip question"
            | "skipped question"
            | "skip_question"
            | "skip-question"
            | "no answer"
            | "no_answer"
            | "跳过"
            | "已跳过"
            | "略过"
            | "不回答"
            | "无回答"
    )
}

fn is_skipped_json(value: &Value) -> bool {
    bool_at(
        value,
        &[
            "/skipped",
            "/isSkipped",
            "/data/skipped",
            "/data/isSkipped",
            "/toolUseResult/skipped",
            "/toolUseResult/isSkipped",
            "/toolSpecificData/skipped",
            "/toolSpecificData/isSkipped",
            "/resultDetails/skipped",
            "/resultDetails/isSkipped",
        ],
    ) == Some(true)
}

fn is_skipped_or_empty_answer_json(value: &Value) -> bool {
    if is_skipped_json(value) {
        return true;
    }

    let Some(answers) = value
        .pointer("/answers")
        .or_else(|| value.pointer("/toolUseResult/answers"))
    else {
        return false;
    };

    let mut answer_parts = Vec::new();
    collect_interactive_answer_strings(answers, &mut answer_parts);
    answer_parts.is_empty()
}

fn collect_interactive_answer_strings(value: &Value, parts: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !is_skip_sentinel(trimmed) {
                parts.push(trimmed.to_string());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_interactive_answer_strings(item, parts);
            }
        }
        Value::Object(obj) => {
            if is_skipped_json(value) {
                return;
            }
            for (_key, val) in obj {
                collect_interactive_answer_strings(val, parts);
            }
        }
        _ => {}
    }
}

fn claude_clean_user_text(json_value: &Value) -> Option<String> {
    if bool_at(json_value, &["/isMeta"]) == Some(true) {
        return None;
    }
    let content_value = json_value
        .pointer("/message/content")
        .or_else(|| json_value.pointer("/content"))?;
    if let Some(content_str) = content_value.as_str() {
        if is_claude_context_text(content_str) {
            return None;
        }
        return clean_preview_text(content_str);
    }
    let content_blocks = content_value.as_array()?;
    let has_tool_result = content_blocks
        .iter()
        .any(|block| string_at(block, &["/type"]) == Some("tool_result"));
    if has_tool_result {
        return None;
    }
    let mut texts: Vec<&str> = Vec::new();
    for block in content_blocks {
        if string_at(block, &["/type"]) != Some("text") {
            continue;
        }
        if let Some(text) = string_at(block, &["/text"]) {
            if !text.trim().is_empty() && !is_claude_context_text(text) {
                texts.push(text);
            }
        }
    }
    if texts.is_empty() {
        return None;
    }
    clean_preview_text(&texts.join("\n"))
}

fn claude_assistant_text(json_value: &Value) -> Option<String> {
    let content_value = json_value
        .pointer("/message/content")
        .or_else(|| json_value.pointer("/content"))?;
    if let Some(content_str) = content_value.as_str() {
        return clean_preview_text(content_str);
    }
    let content_blocks = content_value.as_array()?;
    let mut texts: Vec<String> = Vec::new();
    for block in content_blocks {
        match string_at(block, &["/type"]) {
            Some("text") => {
                if let Some(text) = string_at(block, &["/text"]) {
                    if let Some(clean) = clean_preview_text(text) {
                        texts.push(clean);
                    }
                }
            }
            Some("tool_use") if is_claude_question_tool_name(block) => {
                if let Some(question_text) = question_tool_preview_text(block) {
                    texts.push(question_text);
                }
            }
            _ => {}
        }
    }
    if texts.is_empty() {
        return None;
    }
    clean_preview_text(&texts.join("\n"))
}

fn is_claude_question_tool_name(content_block: &Value) -> bool {
    let Some(tool_name) = string_at(content_block, &["/name"]) else {
        return false;
    };
    let normalized: String = tool_name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        normalized.as_str(),
        "askuserquestion" | "askquestion" | "question"
    )
}

fn text_from_content_blocks(content_value: Option<&Value>) -> Option<&str> {
    content_value
        .and_then(Value::as_array)
        .and_then(|content_blocks| {
            content_blocks.iter().find_map(|content_block| {
                string_at(content_block, &["/text"])
                    .filter(|text_value| !text_value.trim().is_empty())
            })
        })
}

fn read_claude_index(
    index_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Vec<AgentSession> {
    let Some(index_json) = read_json_file(index_path) else {
        return Vec::new();
    };

    let Some(entries) = index_json
        .get("entries")
        .and_then(Value::as_array)
        .or_else(|| index_json.as_array())
    else {
        return Vec::new();
    };

    entries
        .iter()
        .filter_map(|entry_json| read_claude_entry(entry_json, index_path, scan_time_ms, options))
        .collect()
}

fn read_claude_entry(
    entry_json: &Value,
    index_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {
    if options.hide_archived && is_archived_json(entry_json) {
        return None;
    }

    let raw_session_id =
        string_at(entry_json, &["/sessionId", "/id"]).map(|session_id| clean_label(session_id, 96));
    let session_path = string_at(entry_json, &["/fullPath", "/path"]).map(str::to_string);
    let workspace_path = string_at(entry_json, &["/projectPath", "/cwd"]).map(str::to_string);
    let session_id = raw_session_id.unwrap_or_else(|| {
        session_path
            .as_deref()
            .and_then(|path_text| file_stem(Path::new(path_text)))
            .unwrap_or_else(|| "unknown".to_string())
    });

    let updated_ms = entry_json
        .get("fileMtime")
        .and_then(millis_from_value)
        .or_else(|| {
            session_path
                .as_deref()
                .and_then(|path_text| modified_time_ms(Path::new(path_text)))
        })
        .unwrap_or_else(|| modified_time_ms(index_path).unwrap_or(scan_time_ms));
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }

    let status = status_from_activity(updated_ms, scan_time_ms, ActivitySource::FileModified, None);
    let workspace_path = workspace_path.filter(|path_text| !path_text.trim().is_empty());
    let session_path = session_path.filter(|path_text| !path_text.trim().is_empty());
    let workspace = workspace_path
        .as_deref()
        .map(Path::new)
        .and_then(display_name_from_path)
        .or_else(|| index_path.parent().and_then(display_name_from_path))
        .unwrap_or_else(|| "Claude".to_string());
    let first_prompt = string_at(entry_json, &["/firstPrompt"]).and_then(clean_preview_text);
    let title = string_at(
        entry_json,
        &[
            "/aiTitle",
            "/customTitle",
            "/sessionTitle",
            "/title",
            "/slug",
        ],
    )
    .and_then(title_candidate_from_text)
    .or_else(|| first_prompt.as_deref().and_then(title_candidate_from_text))
    .unwrap_or_else(|| format!("Claude {}", short_id(&session_id)));
    let message_count = entry_json
        .get("messageCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(u64::from(u32::MAX)) as u32;
    let branch = string_at(entry_json, &["/gitBranch", "/branch"])
        .filter(|branch_text| !branch_text.trim().is_empty())
        .map(|branch_text| clean_label(branch_text, 48));
    let mut todo_ids = Vec::new();
    if let Some(first_prompt_text) = first_prompt.as_deref() {
        collect_todo_ids_from_text(first_prompt_text, &mut todo_ids);
    }
    let first_prompt_preview = apply_user_preview_budget(first_prompt);
    let session_resource = provider_session_resource("claude-code", &session_id);
    let workspace_identity = build_workspace_identity(
        "claude",
        &session_id,
        &workspace,
        workspace_path.as_deref(),
        session_path.as_deref(),
        Some(&session_resource),
    );
    let plugin_workflow =
        detect_plugin_workflow_session_marker("claude", &[first_prompt_preview.0.as_deref()]);

    Some(AgentSession {
        id: format!("claude:{}", session_id),
        provider: "claude".to_string(),
        provider_label: "C".to_string(),
        title,
        workspace,
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path,
        session_resource: Some(session_resource),
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message: first_prompt_preview.0,
        last_user_message_truncated: first_prompt_preview.1,
        last_ai_message: None,
        last_ai_message_truncated: false,
        last_ai_message_excerpt_kind: None,
        branch,
        todo_ids,
        plugin_workflow,
        usage: None,
    })
}
#[derive(Debug, Clone)]
struct WorkspaceIdentity {
    key: String,
    name: String,
    label: String,
    group: String,
    discriminator: String,
}

#[derive(Debug, Clone)]
struct WorkspaceInfo {
    display_name: String,
    path_text: Option<String>,
}

fn build_workspace_identity(
    provider: &str,
    session_id: &str,
    workspace_name_hint: &str,
    workspace_path: Option<&str>,
    session_path: Option<&str>,
    session_resource: Option<&str>,
) -> WorkspaceIdentity {
    let segments = workspace_path
        .map(workspace_path_segments)
        .unwrap_or_default();
    let name = workspace_path
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .filter(|path_name| !path_name.trim().is_empty())
        .unwrap_or_else(|| clean_workspace_name(workspace_name_hint));
    let (label, group, discriminator) = workspace_label_parts(&name, &segments);
    let key = workspace_path
        .and_then(normalized_workspace_path_key)
        .unwrap_or_else(|| {
            fallback_workspace_key(provider, session_id, session_path, session_resource, &label)
        });

    WorkspaceIdentity {
        key,
        name,
        label,
        group,
        discriminator,
    }
}

fn workspace_label_parts(name: &str, segments: &[String]) -> (String, String, String) {
    if let Some((branch, plugin_name)) = uga_workspace_parts(segments) {
        let display_name = plugin_name.unwrap_or_else(|| name.to_string());
        return (
            label_with_discriminator(&display_name, &branch),
            "UGA".to_string(),
            branch,
        );
    }

    if let Some(plugin_name) = neon_plugin_name(segments) {
        let discriminator = "neon/Plugins".to_string();
        return (
            label_with_discriminator(&plugin_name, &discriminator),
            "neon".to_string(),
            discriminator,
        );
    }

    let parent = nearest_meaningful_parent(segments);
    let discriminator = parent.unwrap_or_else(|| "Unknown".to_string());
    let label = if discriminator == "Unknown" {
        name.to_string()
    } else {
        label_with_discriminator(name, &discriminator)
    };
    let group = semantic_workspace_group(segments).unwrap_or_else(|| discriminator.clone());

    (label, group, discriminator)
}

fn uga_workspace_parts(segments: &[String]) -> Option<(String, Option<String>)> {
    for (index, segment) in segments.iter().enumerate() {
        if !segment.eq_ignore_ascii_case("UGA") {
            continue;
        }

        let branch = segments.get(index + 1)?;
        let plugins_segment = segments.get(index + 2)?;
        if !plugins_segment.eq_ignore_ascii_case("Plugins") || !looks_like_uga_branch(branch) {
            continue;
        }

        let plugin_name = segments
            .get(index + 3)
            .filter(|plugin_segment| !plugin_segment.trim().is_empty())
            .cloned();
        return Some((branch.clone(), plugin_name));
    }

    None
}

fn neon_plugin_name(segments: &[String]) -> Option<String> {
    for (index, segment) in segments.iter().enumerate() {
        if !segment.eq_ignore_ascii_case("neon") {
            continue;
        }

        let plugins_segment = segments.get(index + 1)?;
        if !plugins_segment.eq_ignore_ascii_case("Plugins") {
            continue;
        }

        return segments
            .get(index + 2)
            .filter(|plugin_segment| !plugin_segment.trim().is_empty())
            .cloned();
    }

    None
}

fn looks_like_uga_branch(branch: &str) -> bool {
    let upper_branch = branch.to_ascii_uppercase();
    upper_branch == "DEV"
        || upper_branch
            .strip_prefix("DEV_")
            .map(|suffix| {
                suffix
                    .chars()
                    .all(|branch_char| branch_char.is_ascii_digit() || branch_char == '_')
            })
            .unwrap_or(false)
}

fn workspace_path_segments(path_text: &str) -> Vec<String> {
    path_text
        .trim()
        .replace('\\', "/")
        .split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !is_windows_drive_segment(segment))
        .map(str::to_string)
        .collect()
}

fn path_segments_basename(segments: &[String]) -> Option<String> {
    segments
        .last()
        .filter(|segment| !segment.trim().is_empty())
        .cloned()
}

fn nearest_meaningful_parent(segments: &[String]) -> Option<String> {
    if segments.len() < 2 {
        return None;
    }

    segments[..segments.len() - 1]
        .iter()
        .rev()
        .find(|segment| !is_generic_workspace_name(segment))
        .cloned()
}

fn semantic_workspace_group(segments: &[String]) -> Option<String> {
    for segment in segments.iter().rev() {
        if segment.eq_ignore_ascii_case("UGA") {
            return Some("UGA".to_string());
        }
        if segment.eq_ignore_ascii_case("neon") {
            return Some("neon".to_string());
        }
        if segment.eq_ignore_ascii_case("AiProject") {
            return Some("AiProject".to_string());
        }
        if segment.eq_ignore_ascii_case("Research") {
            return Some("Research".to_string());
        }
    }

    None
}

fn is_generic_workspace_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "plugins" | "source" | "private" | "public" | "content"
    )
}

fn is_windows_drive_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

fn clean_workspace_name(name: &str) -> String {
    let cleaned_name = clean_label(name, 80);
    if cleaned_name.is_empty() {
        "Unknown".to_string()
    } else {
        cleaned_name
    }
}

fn label_with_discriminator(name: &str, discriminator: &str) -> String {
    if discriminator.trim().is_empty() {
        name.to_string()
    } else {
        format!("{} \u{00b7} {}", name, discriminator)
    }
}

fn normalized_workspace_path_key(path_text: &str) -> Option<String> {
    let mut normalized_path = path_text.trim().replace('\\', "/");
    if normalized_path.is_empty() {
        return None;
    }

    if normalized_path.len() > 2
        && normalized_path.starts_with('/')
        && normalized_path.as_bytes().get(2).copied() == Some(b':')
    {
        normalized_path.remove(0);
    }

    let mut segments = Vec::new();
    for segment in normalized_path.split('/') {
        match segment.trim() {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            clean_segment => segments.push(clean_segment.to_string()),
        }
    }

    if segments.is_empty() {
        return None;
    }

    Some(format!("path:{}", segments.join("/").to_ascii_lowercase()))
}

fn fallback_workspace_key(
    provider: &str,
    session_id: &str,
    session_path: Option<&str>,
    session_resource: Option<&str>,
    workspace_label: &str,
) -> String {
    let source = session_path
        .or(session_resource)
        .unwrap_or(workspace_label)
        .trim()
        .replace('\\', "/")
        .to_ascii_lowercase();
    format!("fallback:{}:{}:{}", provider, session_id, source)
}

fn read_workspace_info(workspace_json_path: &Path) -> WorkspaceInfo {
    let workspace_path = read_json_file(workspace_json_path)
        .and_then(|workspace_json| string_at(&workspace_json, &["/folder"]).map(str::to_string))
        .and_then(|folder_uri| decode_file_uri(&folder_uri));
    let display_name = workspace_path
        .as_deref()
        .and_then(display_name_from_path)
        .unwrap_or_else(|| "Unknown".to_string());
    let path_text = workspace_path.as_deref().map(path_to_string);

    WorkspaceInfo {
        display_name,
        path_text,
    }
}

fn resolve_scan_options(options: Option<ScanOptions>) -> ResolvedScanOptions {
    let options = options.unwrap_or(ScanOptions {
        max_sessions: None,
        active_window_days: None,
        hide_archived: None,
        include_copilot: None,
        include_copilot_cli: None,
        include_claude: None,
        include_codex: None,
        include_open_code: None,
        include_zcode: None,
        include_workbuddy: None,
        include_antigravity: None,
        include_chatgpt: None,
        include_playground: None,
        workspace_path_blacklist: None,
    });
    // 0 是显式的全历史开关（不限时间）；非 0 值维持 1–30 天夹取。GUI 调用方不会传 0，
    // 默认路径的解析结果与历史行为逐字段一致。
    let requested_active_days = options
        .active_window_days
        .unwrap_or(DEFAULT_ACTIVE_SESSION_DAYS);
    let full_history = requested_active_days == 0;
    let active_days = if full_history {
        u64::MAX
    } else {
        requested_active_days.clamp(1, ACTIVE_SESSION_DAYS_LIMIT)
    };

    ResolvedScanOptions {
        max_sessions: options
            .max_sessions
            .unwrap_or(DEFAULT_MAX_ACTIVE_SESSIONS)
            .clamp(
                1,
                if full_history {
                    FULL_HISTORY_SESSIONS_LIMIT
                } else {
                    MAX_ACTIVE_SESSIONS_LIMIT
                },
            ),
        active_window_ms: active_days.saturating_mul(24 * 60 * 60 * 1000),
        hide_archived: options.hide_archived.unwrap_or(true),
        include_copilot: options.include_copilot.unwrap_or(true),
        include_copilot_cli: options.include_copilot_cli.unwrap_or(true),
        include_claude: options.include_claude.unwrap_or(true),
        include_codex: options.include_codex.unwrap_or(true),
        include_open_code: options.include_open_code.unwrap_or(true),
        include_zcode: options.include_zcode.unwrap_or(true),
        include_workbuddy: options.include_workbuddy.unwrap_or(true),
        include_playground: options.include_playground.unwrap_or(true),
        include_antigravity: options.include_antigravity.unwrap_or(true),
        include_chatgpt: options.include_chatgpt.unwrap_or(true),
        workspace_path_blacklist: options
            .workspace_path_blacklist
            .unwrap_or_else(default_workspace_path_blacklist)
            .into_iter()
            .filter_map(|entry| resolve_workspace_blacklist_entry(&entry))
            .collect(),
    }
}

fn default_workspace_path_blacklist() -> Vec<String> {
    vec![path_to_string(&env::temp_dir())]
}

fn resolve_workspace_blacklist_entry(entry: &str) -> Option<String> {
    let trimmed = entry.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("%TEMP%") || trimmed.eq_ignore_ascii_case("%TMP%") {
        return Some(path_to_string(&env::temp_dir()));
    }
    Some(trimmed.to_string())
}

fn read_directory(directory_path: &Path) -> Vec<fs::DirEntry> {
    fs::read_dir(directory_path)
        .map(|entries| entries.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn read_json_file(json_path: &Path) -> Option<Value> {
    let json_text = fs::read_to_string(json_path).ok()?;
    serde_json::from_str(&json_text).ok()
}

fn string_at<'json>(json_value: &'json Value, pointers: &[&str]) -> Option<&'json str> {
    pointers
        .iter()
        .find_map(|pointer| json_value.pointer(pointer).and_then(Value::as_str))
}

fn json_array_at<'json>(json_value: &'json Value, pointers: &[&str]) -> Option<&'json Vec<Value>> {
    pointers
        .iter()
        .find_map(|pointer| json_value.pointer(pointer).and_then(Value::as_array))
}

fn newest_timestamp_ms(
    current_timestamp_ms: Option<u64>,
    candidate_timestamp_ms: Option<u64>,
) -> Option<u64> {
    match (current_timestamp_ms, candidate_timestamp_ms) {
        (Some(current_timestamp_ms), Some(candidate_timestamp_ms)) => {
            Some(current_timestamp_ms.max(candidate_timestamp_ms))
        }
        (Some(current_timestamp_ms), None) => Some(current_timestamp_ms),
        (None, Some(candidate_timestamp_ms)) => Some(candidate_timestamp_ms),
        (None, None) => None,
    }
}

fn timestamp_ms_from_json(json_value: &Value) -> Option<u64> {
    [
        "/timestamp",
        "/createdAt",
        "/updatedAt",
        "/lastActivityAt",
        "/time",
        "/message/timestamp",
        "/message/createdAt",
        "/message/updatedAt",
        "/data/timestamp",
        "/data/createdAt",
        "/data/updatedAt",
        "/data/lastActivityAt",
        "/data/time",
        "/v/timestamp",
        "/v/createdAt",
        "/v/updatedAt",
        "/v/lastActivityAt",
        "/v/time",
    ]
    .iter()
    .find_map(|pointer| {
        json_value
            .pointer(pointer)
            .and_then(timestamp_ms_from_value)
    })
}

fn copilot_alias_title_text(json_value: &Value) -> Option<&str> {
    if let Some(title_text) = string_at(
        json_value,
        &[
            "/v/customTitle",
            "/v/title",
            "/v/sessionTitle",
            "/v/generatedTitle",
            "/customTitle",
            "/title",
            "/sessionTitle",
            "/generatedTitle",
            "/data/v/customTitle",
            "/data/v/title",
            "/data/v/sessionTitle",
            "/data/v/generatedTitle",
        ],
    ) {
        return Some(title_text);
    }

    let key_path = json_value
        .get("k")
        .or_else(|| json_value.pointer("/data/k"))
        .and_then(Value::as_array)?;
    if !json_path_is_direct_title_key(key_path) {
        return None;
    }

    json_value
        .get("v")
        .or_else(|| json_value.pointer("/data/v"))
        .and_then(Value::as_str)
}

fn claude_alias_title_text(json_value: &Value) -> Option<&str> {
    string_at(
        json_value,
        &["/aiTitle", "/customTitle", "/sessionTitle", "/title"],
    )
}

fn copilot_title_text(json_value: &Value) -> Option<&str> {
    if let Some(input_text) = input_text_from_copilot_event(json_value) {
        return Some(input_text);
    }

    if let Some(message_text) = string_at(
        json_value,
        &[
            "/message/text",
            "/message/content",
            "/request/message/text",
            "/request/message/content",
            "/data/message/text",
            "/data/message/content",
            "/data/request/message/text",
            "/data/request/message/content",
            "/v/message/text",
            "/v/message/content",
            "/v/request/message/text",
            "/v/request/message/content",
        ],
    ) {
        return Some(message_text);
    }

    text_from_content_blocks(json_value.pointer("/message/content"))
        .or_else(|| text_from_content_blocks(json_value.pointer("/request/message/content")))
        .or_else(|| text_from_content_blocks(json_value.pointer("/data/message/content")))
        .or_else(|| text_from_content_blocks(json_value.pointer("/data/request/message/content")))
        .or_else(|| text_from_content_blocks(json_value.pointer("/v/message/content")))
        .or_else(|| text_from_content_blocks(json_value.pointer("/v/request/message/content")))
}

fn copilot_event_requests(json_value: &Value) -> Option<&Vec<Value>> {
    let key_path = json_value
        .get("k")
        .or_else(|| json_value.pointer("/data/k"))
        .and_then(Value::as_array);
    if let Some(key_path) = key_path {
        if json_path_ends_with(key_path, &["requests"]) {
            if let Some(arr) = json_value
                .get("v")
                .or_else(|| json_value.pointer("/data/v"))
                .and_then(Value::as_array)
            {
                return Some(arr);
            }
        }
    }
    json_array_at(json_value, &["/v/requests", "/requests"])
}

fn is_copilot_system_request(request: &Value) -> bool {
    bool_at(request, &["/isSystemInitiated"]) == Some(true)
        || string_at(request, &["/systemInitiatedLabel"])
            .map(|s| !s.is_empty())
            .unwrap_or(false)
        || string_at(request, &["/terminalExecutionId"])
            .map(|s| !s.is_empty())
            .unwrap_or(false)
}

fn copilot_request_message_text(request: &Value) -> Option<&str> {
    if let Some(text) = string_at(request, &["/message/text"]) {
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    if let Some(parts) = json_array_at(request, &["/message/parts"]) {
        for part in parts {
            if let Some(text) = string_at(part, &["/text"]) {
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn copilot_interactive_user_text(json_value: &Value) -> Option<String> {
    if !key_path_ends_with(json_value, &["response"]) {
        return None;
    }
    let response_items = json_value
        .get("v")
        .or_else(|| json_value.pointer("/data/v"))
        .and_then(Value::as_array)?;
    let mut answer_parts: Vec<String> = Vec::new();
    for response_item in response_items {
        if string_at(response_item, &["/kind"]) != Some("questionCarousel") {
            continue;
        }
        if bool_at(response_item, &["/isUsed"]) != Some(true) {
            continue;
        }
        if is_skipped_json(response_item) {
            continue;
        }
        let Some(data) = response_item.get("data") else {
            continue;
        };
        if let Some(data_object) = data.as_object() {
            for answer_value in data_object.values() {
                collect_copilot_carousel_answer(response_item, answer_value, &mut answer_parts);
            }
        } else {
            collect_copilot_carousel_answer(response_item, data, &mut answer_parts);
        }
    }
    if answer_parts.is_empty() {
        return None;
    }
    clean_preview_text(&answer_parts.join(", "))
}

fn collect_copilot_carousel_answer(
    carousel_item: &Value,
    answer_value: &Value,
    answer_parts: &mut Vec<String>,
) {
    if is_skipped_json(answer_value) {
        return;
    }
    if let Some(freeform) = string_at(answer_value, &["/freeformValue"]) {
        let trimmed = freeform.trim();
        if !trimmed.is_empty() && !is_skip_sentinel(trimmed) {
            answer_parts.push(trimmed.to_string());
        }
    }

    if let Some(selected_id) = answer_value.get("selectedValue").and_then(Value::as_str) {
        if let Some(label) = resolve_carousel_option_label(carousel_item, selected_id) {
            if !is_skip_sentinel(&label) {
                answer_parts.push(label);
            }
        }
    }

    if let Some(selected_vals) = answer_value.get("selectedValues").and_then(Value::as_array) {
        for selected_val in selected_vals {
            if let Some(selected_id) = selected_val.as_str() {
                if let Some(label) = resolve_carousel_option_label(carousel_item, selected_id) {
                    if !is_skip_sentinel(&label) {
                        answer_parts.push(label);
                    }
                }
            }
        }
    }
}

fn resolve_carousel_option_label(carousel_item: &Value, selected_id: &str) -> Option<String> {
    let trimmed = selected_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(questions) = carousel_item.get("questions").and_then(Value::as_array) {
        for question in questions {
            if let Some(options) = question.get("options").and_then(Value::as_array) {
                for option in options {
                    let option_id = string_at(option, &["/id"]).unwrap_or("");
                    let option_value = string_at(option, &["/value"]).unwrap_or("");
                    if option_id == trimmed || option_value == trimmed {
                        return Some(
                            string_at(option, &["/label"])
                                .or_else(|| string_at(option, &["/value"]))
                                .unwrap_or(trimmed)
                                .to_string(),
                        );
                    }
                }
            }
        }
    }
    Some(trimmed.to_string())
}

fn copilot_request_user_text(json_value: &Value) -> Option<String> {
    let requests = copilot_event_requests(json_value)?;
    let mut last_text: Option<&str> = None;
    for request in requests {
        if is_copilot_system_request(request) {
            continue;
        }
        if let Some(text) = copilot_request_message_text(request) {
            last_text = Some(text);
        }
    }
    last_text.and_then(clean_preview_text)
}

fn input_text_from_copilot_event(json_value: &Value) -> Option<&str> {
    if let Some(input_text) = string_at(
        json_value,
        &[
            "/inputState/inputText",
            "/data/inputState/inputText",
            "/v/inputState/inputText",
        ],
    ) {
        return Some(input_text);
    }

    let key_path = json_value
        .get("k")
        .or_else(|| json_value.pointer("/data/k"))
        .and_then(Value::as_array)?;
    let is_user_text_patch = json_path_ends_with(key_path, &["inputState", "inputText"])
        || json_path_ends_with(key_path, &["message", "text"]);

    if is_user_text_patch {
        json_value
            .get("v")
            .or_else(|| json_value.pointer("/data/v"))
            .and_then(Value::as_str)
    } else {
        None
    }
}

fn key_path_ends_with(json_value: &Value, suffix: &[&str]) -> bool {
    json_value
        .get("k")
        .or_else(|| json_value.pointer("/data/k"))
        .and_then(Value::as_array)
        .map(|key_path| json_path_ends_with(key_path, suffix))
        .unwrap_or(false)
}

fn json_path_ends_with(key_path: &[Value], suffix: &[&str]) -> bool {
    key_path.len() >= suffix.len()
        && key_path[key_path.len() - suffix.len()..]
            .iter()
            .zip(suffix.iter())
            .all(|(path_part, expected)| path_part.as_str() == Some(*expected))
}

fn json_path_is_direct_title_key(key_path: &[Value]) -> bool {
    if key_path.len() != 1 {
        return false;
    }

    matches!(
        key_path[0].as_str(),
        Some("customTitle" | "title" | "sessionTitle" | "generatedTitle")
    )
}

fn json_kind(json_value: &Value) -> Option<i64> {
    json_value
        .get("kind")
        .or_else(|| json_value.pointer("/data/kind"))
        .and_then(Value::as_i64)
}

fn title_candidate_from_text(title_text: &str) -> Option<String> {
    let clean_title = clean_label(title_text, 80);
    if is_meaningful_title(&clean_title) {
        Some(trim_title_at_punctuation(&clean_title))
    } else {
        None
    }
}

/// 长 prompt 兜底成标题时要么整段挂上卡片、要么被 clean_label 硬截成半句话。
/// 统一规则：超过 40 字符的标题在第一个句读处收口（跳过早于 12 字的句读，避免
/// 标题截得过短失义）；无句读的长串（URL 等）保持原样。
fn trim_title_at_punctuation(title: &str) -> String {
    let body = title.strip_suffix("...").unwrap_or(title);
    if body.chars().count() <= 40 {
        return title.to_string();
    }
    let mut cut = None;
    for (index, title_char) in body.char_indices() {
        let end = index + title_char.len_utf8();
        if is_title_break_char(title_char) && body[..end].chars().count() >= 12 {
            cut = Some(end);
            break;
        }
    }
    match cut {
        Some(cut) => body[..cut]
            .trim_end()
            .trim_end_matches(is_title_break_char)
            .to_string(),
        None => title.to_string(),
    }
}

fn is_title_break_char(title_char: char) -> bool {
    // 空格刻意不算句读：英文长标题会在词间碎截；只在真实标点处收口。
    matches!(
        title_char,
        '。' | '！' | '？' | '；' | '，' | '、' | '：' | '.' | '!' | '?' | ';' | ',' | ':'
    )
}

fn is_meaningful_title(title_text: &str) -> bool {
    let trimmed_title = title_text.trim();
    if trimmed_title.chars().count() < 4 {
        return false;
    }

    let meaningful_chars = trimmed_title
        .chars()
        .filter(|title_char| title_char.is_alphanumeric())
        .count();
    if meaningful_chars < 3 {
        return false;
    }

    !looks_like_identifier(trimmed_title)
}

fn looks_like_identifier(title_text: &str) -> bool {
    let mut compact_text = String::new();
    let mut separator_count = 0usize;
    let total_chars = title_text.chars().count();
    for title_char in title_text.chars() {
        if title_char.is_ascii_hexdigit() {
            compact_text.push(title_char);
        } else if matches!(title_char, '-' | '_' | ':' | '/') {
            separator_count = separator_count.saturating_add(1);
        } else {
            return false;
        }
    }

    compact_text.len() >= 8 && (separator_count > 0 || compact_text.len() == total_chars)
}

fn fallback_session_title(provider_name: &str, workspace_name: &str, session_id: &str) -> String {
    let workspace_title = clean_label(workspace_name, 60);
    if !workspace_title.is_empty()
        && workspace_title != "Unknown"
        && workspace_title != provider_name
    {
        format!("{} {}", provider_name, workspace_title)
    } else {
        format!("{} {}", provider_name, short_id(session_id))
    }
}

fn is_active_session(updated_ms: u64, scan_time_ms: u64, options: &ResolvedScanOptions) -> bool {
    scan_time_ms.saturating_sub(updated_ms) <= options.active_window_ms
}

fn is_archived_json(json_value: &Value) -> bool {
    if bool_at(
        json_value,
        &[
            "/archived",
            "/isArchived",
            "/isArchivedSession",
            "/isDeleted",
            "/isHidden",
            "/deleted",
            "/hidden",
            "/v/archived",
            "/v/isArchived",
            "/v/isArchivedSession",
            "/v/isDeleted",
            "/v/isHidden",
            "/v/deleted",
            "/v/hidden",
        ],
    ) == Some(true)
    {
        return true;
    }

    if string_at(json_value, &["/status", "/state", "/v/status", "/v/state"])
        .map(|status_text| status_text.eq_ignore_ascii_case("archived"))
        .unwrap_or(false)
    {
        return true;
    }

    let Some(key_path) = json_value
        .get("k")
        .or_else(|| json_value.pointer("/data/k"))
        .and_then(Value::as_array)
    else {
        return false;
    };

    let is_archive_patch = [
        "archived",
        "isArchived",
        "isArchivedSession",
        "isDeleted",
        "isHidden",
        "deleted",
        "hidden",
    ]
    .iter()
    .any(|field_name| json_path_ends_with(key_path, &[*field_name]));

    is_archive_patch
        && json_value
            .get("v")
            .or_else(|| json_value.pointer("/data/v"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

fn bool_at(json_value: &Value, pointers: &[&str]) -> Option<bool> {
    pointers
        .iter()
        .find_map(|pointer| json_value.pointer(pointer).and_then(Value::as_bool))
}

fn decode_file_uri(uri_text: &str) -> Option<PathBuf> {
    let encoded_path = uri_text.strip_prefix("file://")?;
    let mut decoded_path = percent_decode(encoded_path).replace('\\', "/");

    if let Some(rest) = decoded_path.strip_prefix("?/") {
        let lower_rest = rest.to_ascii_lowercase();
        if lower_rest.starts_with("unc/") {
            decoded_path = format!("//{}", &rest[4..]);
        } else {
            decoded_path = rest.to_string();
        }
    } else if let Some(rest) = decoded_path.strip_prefix("//?/") {
        let lower_rest = rest.to_ascii_lowercase();
        if lower_rest.starts_with("unc/") {
            decoded_path = format!("//{}", &rest[4..]);
        } else {
            decoded_path = rest.to_string();
        }
    }

    // Unix 上 file URI 解出来就是绝对路径（/Users/...），直接用；
    // 下面的反斜杠归一与 UNC 前缀兜底是 Windows 盘符路径专属逻辑。
    if !cfg!(windows) {
        return Some(PathBuf::from(decoded_path));
    }
    let is_drive_path = decoded_path.len() > 2
        && decoded_path.as_bytes().get(1).copied() == Some(b':')
        && decoded_path.as_bytes()[0].is_ascii_alphabetic();
    let mut path_text = decoded_path.replace('/', "\\");

    if path_text.starts_with('\\')
        && path_text.len() > 2
        && path_text.as_bytes().get(2).copied() == Some(b':')
    {
        path_text.remove(0);
    } else if !is_drive_path && !decoded_path.starts_with('/') && decoded_path.contains('/') {
        path_text = format!("\\\\{}", path_text);
    }

    Some(PathBuf::from(path_text))
}

fn percent_decode(encoded_text: &str) -> String {
    let encoded_bytes = encoded_text.as_bytes();
    let mut decoded_bytes = Vec::with_capacity(encoded_bytes.len());
    let mut index = 0usize;

    while index < encoded_bytes.len() {
        if encoded_bytes[index] == b'%' && index + 2 < encoded_bytes.len() {
            if let (Some(high_hex), Some(low_hex)) = (
                hex_value(encoded_bytes[index + 1]),
                hex_value(encoded_bytes[index + 2]),
            ) {
                decoded_bytes.push((high_hex << 4) | low_hex);
                index += 3;
                continue;
            }
        }

        decoded_bytes.push(encoded_bytes[index]);
        index += 1;
    }

    String::from_utf8_lossy(&decoded_bytes).into_owned()
}

fn hex_value(byte_value: u8) -> Option<u8> {
    match byte_value {
        b'0'..=b'9' => Some(byte_value - b'0'),
        b'a'..=b'f' => Some(byte_value - b'a' + 10),
        b'A'..=b'F' => Some(byte_value - b'A' + 10),
        _ => None,
    }
}

fn clean_label(label_text: &str, max_chars: usize) -> String {
    let mut output = String::new();
    let mut previous_was_space = false;
    let mut char_count = 0usize;
    let mut was_truncated = false;

    for label_char in label_text.trim().chars() {
        if char_count >= max_chars {
            was_truncated = true;
            break;
        }

        if label_char.is_whitespace() {
            if !previous_was_space && !output.is_empty() {
                output.push(' ');
                previous_was_space = true;
                char_count += 1;
            }
        } else {
            output.push(label_char);
            previous_was_space = false;
            char_count += 1;
        }
    }

    if was_truncated {
        output.push_str("...");
    }

    output
}

fn clean_preview_text(raw_text: &str) -> Option<String> {
    let raw_text = raw_text.trim();
    let raw_char_count = raw_text.chars().count();
    let source_was_truncated = raw_char_count > SESSION_PREVIEW_SOURCE_MAX_CHARS;
    let source_text = if source_was_truncated {
        let start_char = raw_char_count - SESSION_PREVIEW_SOURCE_MAX_CHARS;
        let start_byte = raw_text
            .char_indices()
            .nth(start_char)
            .map(|(index, _)| index)
            .unwrap_or(0);
        &raw_text[start_byte..]
    } else {
        raw_text
    };

    let mut output = String::new();
    for text_char in source_text.chars() {
        if text_char == '\r' {
            continue;
        }
        if text_char.is_control() && text_char != '\n' && text_char != '\t' {
            continue;
        }

        output.push(if text_char == '\t' { ' ' } else { text_char });
    }

    let mut output = output.trim().to_string();
    if output.is_empty() {
        return None;
    }
    if source_was_truncated {
        output.insert_str(0, "...\n");
    }

    Some(output)
}

const USER_SYSTEM_ERROR_SUBSTRINGS: &[&str] = &["Prompt is too long", "Context is too long"];

// Patterns that identify model-level/system-level noise, not real AI prose responses.
const AI_MODEL_NOISE_SUBSTRINGS: &[&str] = &[
    "there's an issue with the selected model",
    "selected model",
    "may not exist or you may not have access",
    "does not exist or you do not have access",
    "run --model",
    "prompt is too long",
    "context is too long",
    "api error",
    "rate limit",
    "overloaded",
];

fn is_user_system_error_text(text: &str) -> bool {
    USER_SYSTEM_ERROR_SUBSTRINGS
        .iter()
        .any(|s| text.contains(s))
}

fn is_ai_model_noise_text(text: &str) -> bool {
    let lower_text = text.to_ascii_lowercase();
    AI_MODEL_NOISE_SUBSTRINGS
        .iter()
        .any(|s| lower_text.contains(s))
}

fn apply_tail_budget(cleaned: &str, max_chars: usize) -> (String, bool) {
    let text = cleaned.trim();
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return (text.to_string(), false);
    }
    let start_char = char_count - max_chars;
    let start_byte = text
        .char_indices()
        .nth(start_char)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let raw_tail = &text[start_byte..];
    let tail = if let Some(newline_index) = raw_tail.find('\n') {
        if newline_index <= 80 {
            &raw_tail[newline_index + 1..]
        } else {
            raw_tail
        }
    } else {
        raw_tail
    };
    let tail = tail.trim_start();
    (
        format!("...{}{}", if tail.contains('\n') { "\n" } else { "" }, tail),
        true,
    )
}

fn apply_user_preview_budget(msg: Option<String>) -> (Option<String>, bool) {
    let Some(text) = msg else {
        return (None, false);
    };
    let (result, trunc) = apply_tail_budget(&text, USER_PREVIEW_MAX_CHARS);
    if result.is_empty() {
        (None, false)
    } else {
        (Some(result), trunc)
    }
}

fn apply_ai_preview_budget(msg: Option<String>) -> (Option<String>, bool, Option<String>) {
    let Some(text) = msg else {
        return (None, false, None);
    };
    let clean = text.trim();
    // Tail-first: show the most recent content of the AI response.
    // No error-keyword prioritization — model/system errors are filtered upstream.
    let (result, trunc) = apply_tail_budget(clean, AI_PREVIEW_MAX_CHARS);
    let excerpt_kind = if trunc {
        Some("tail".to_string())
    } else {
        None
    };
    if result.is_empty() {
        (None, false, None)
    } else {
        (Some(result), trunc, excerpt_kind)
    }
}

fn short_id(session_id: &str) -> String {
    let short_text: String = session_id.chars().take(8).collect();
    if short_text.is_empty() {
        "unknown".to_string()
    } else {
        short_text
    }
}

fn current_time_ms() -> u64 {
    system_time_ms(SystemTime::now()).unwrap_or(0)
}

fn modified_time_ms(path: &Path) -> Option<u64> {
    let modified_time = fs::metadata(path).ok()?.modified().ok()?;
    system_time_ms(modified_time)
}

fn system_time_ms(time_value: SystemTime) -> Option<u64> {
    let duration = time_value.duration_since(UNIX_EPOCH).ok()?;
    Some(duration.as_millis().min(u128::from(u64::MAX)) as u64)
}

fn millis_from_value(json_value: &Value) -> Option<u64> {
    let raw_value = match json_value {
        Value::Number(number_value) => number_value.as_u64()?,
        Value::String(string_value) => string_value.parse::<u64>().ok()?,
        _ => return None,
    };

    if raw_value > 1_000_000_000_000 {
        Some(raw_value)
    } else if raw_value > 1_000_000_000 {
        Some(raw_value.saturating_mul(1000))
    } else {
        None
    }
}

fn timestamp_ms_from_value(json_value: &Value) -> Option<u64> {
    millis_from_value(json_value).or_else(|| json_value.as_str().and_then(iso_timestamp_ms))
}

fn iso_timestamp_ms(timestamp_text: &str) -> Option<u64> {
    let trimmed_timestamp = timestamp_text.trim();
    let separator_index = trimmed_timestamp
        .find('T')
        .or_else(|| trimmed_timestamp.find(' '))?;
    let date_text = &trimmed_timestamp[..separator_index];
    let time_text = &trimmed_timestamp[separator_index + 1..];

    if date_text.len() != 10 || time_text.len() < 8 {
        return None;
    }

    let year = parse_i32_slice(date_text, 0, 4)?;
    let month = parse_u32_slice(date_text, 5, 7)?;
    let day = parse_u32_slice(date_text, 8, 10)?;
    let hour = parse_u32_slice(time_text, 0, 2)?;
    let minute = parse_u32_slice(time_text, 3, 5)?;
    let second = parse_u32_slice(time_text, 6, 8)?;

    if date_text.as_bytes().get(4) != Some(&b'-')
        || date_text.as_bytes().get(7) != Some(&b'-')
        || time_text.as_bytes().get(2) != Some(&b':')
        || time_text.as_bytes().get(5) != Some(&b':')
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let remainder_text = &time_text[8..];
    let (fractional_ms, timezone_text) = split_fractional_ms(remainder_text)?;
    let offset_seconds = timezone_offset_seconds(timezone_text)?;
    let day_count = days_from_civil(year, month, day)?;
    let local_seconds = day_count
        .saturating_mul(86_400)
        .saturating_add(i64::from(hour) * 3_600)
        .saturating_add(i64::from(minute) * 60)
        .saturating_add(i64::from(second));
    let utc_seconds = local_seconds.saturating_sub(i64::from(offset_seconds));
    if utc_seconds < 0 {
        return None;
    }

    Some(
        (utc_seconds as u64)
            .saturating_mul(1000)
            .saturating_add(fractional_ms),
    )
}

fn split_fractional_ms(remainder_text: &str) -> Option<(u64, &str)> {
    let Some(fraction_text) = remainder_text.strip_prefix('.') else {
        return Some((0, remainder_text));
    };

    let digit_count = fraction_text
        .chars()
        .take_while(|fraction_char| fraction_char.is_ascii_digit())
        .count();
    if digit_count == 0 {
        return None;
    }

    let fraction_digits = &fraction_text[..digit_count];
    let timezone_text = &fraction_text[digit_count..];
    Some((fraction_to_millis(fraction_digits), timezone_text))
}

fn fraction_to_millis(fraction_digits: &str) -> u64 {
    let mut millis_text = String::new();
    for fraction_char in fraction_digits.chars().take(3) {
        millis_text.push(fraction_char);
    }
    while millis_text.len() < 3 {
        millis_text.push('0');
    }

    millis_text.parse::<u64>().unwrap_or(0)
}

fn timezone_offset_seconds(timezone_text: &str) -> Option<i32> {
    if timezone_text.is_empty() || timezone_text.eq_ignore_ascii_case("Z") {
        return Some(0);
    }

    let sign_multiplier = if timezone_text.starts_with('+') {
        1
    } else if timezone_text.starts_with('-') {
        -1
    } else {
        return None;
    };
    if timezone_text.len() != 6 || timezone_text.as_bytes().get(3) != Some(&b':') {
        return None;
    }

    let hour_offset = parse_i32_slice(timezone_text, 1, 3)?;
    let minute_offset = parse_i32_slice(timezone_text, 4, 6)?;
    if hour_offset > 23 || minute_offset > 59 {
        return None;
    }

    Some(sign_multiplier * (hour_offset * 3_600 + minute_offset * 60))
}

fn parse_i32_slice(text_value: &str, start_index: usize, end_index: usize) -> Option<i32> {
    text_value.get(start_index..end_index)?.parse::<i32>().ok()
}

fn parse_u32_slice(text_value: &str, start_index: usize, end_index: usize) -> Option<u32> {
    text_value.get(start_index..end_index)?.parse::<u32>().ok()
}

fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }

    let adjusted_year = year - i32::from(month <= 2);
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month as i32 + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day as i32 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;

    Some(i64::from(era * 146_097 + day_of_era - 719_468))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn status_from_activity(
    updated_ms: u64,
    scan_time_ms: u64,
    activity_source: ActivitySource,
    status_hint: Option<SessionStatusHint>,
) -> String {
    if status_hint == Some(SessionStatusHint::Waiting) {
        return "waiting".to_string();
    }

    let age_ms = scan_time_ms.saturating_sub(updated_ms);
    if (status_hint == Some(SessionStatusHint::Running) && age_ms <= STATUS_RUNNING_HINT_WINDOW_MS)
        || age_ms <= recent_activity_window_ms(activity_source)
    {
        "running".to_string()
    } else {
        "idle".to_string()
    }
}

fn recent_activity_window_ms(activity_source: ActivitySource) -> u64 {
    match activity_source {
        ActivitySource::ContentTimestamp => STATUS_RECENT_CONTENT_WINDOW_MS,
        ActivitySource::FileModified => STATUS_RECENT_FILE_WINDOW_MS,
    }
}

fn status_rank(status: &str) -> u8 {
    match status {
        "waiting" => 0,
        "running" => 1,
        _ => 2,
    }
}

fn time_label(updated_ms: u64, scan_time_ms: u64) -> String {
    let age_seconds = scan_time_ms.saturating_sub(updated_ms) / 1000;

    if age_seconds <= 20 {
        "live".to_string()
    } else if age_seconds < 60 {
        format!("{}s", age_seconds)
    } else if age_seconds < 60 * 60 {
        format!("{}m", age_seconds / 60)
    } else if age_seconds < 24 * 60 * 60 {
        format!("{}h", age_seconds / (60 * 60))
    } else {
        format!("{}d", age_seconds / (24 * 60 * 60))
    }
}

fn display_name_from_path(path: &Path) -> Option<String> {
    path.file_name()
        .map(|file_name| file_name.to_string_lossy().into_owned())
        .filter(|display_name| !display_name.trim().is_empty())
}

fn file_stem(path: &Path) -> Option<String> {
    path.file_stem()
        .map(|file_name| file_name.to_string_lossy().into_owned())
        .filter(|file_name| !file_name.trim().is_empty())
}

fn has_extension(path: &Path, expected_extension: &str) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.eq_ignore_ascii_case(expected_extension))
        .unwrap_or(false)
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn spawn_code_cli(arguments: &[String]) -> Result<(), String> {
    spawn_code_cli_in(None, arguments)
}

fn spawn_code_cli_in(current_dir: Option<&str>, arguments: &[String]) -> Result<(), String> {
    let mut candidates = vec![
        "code".to_string(),
        "code.cmd".to_string(),
        "code.exe".to_string(),
    ];

    if let Some(local_appdata_path) = env::var_os("LOCALAPPDATA") {
        let local_appdata_path = PathBuf::from(local_appdata_path);
        candidates.push(path_to_string(
            &local_appdata_path
                .join("Programs")
                .join("Microsoft VS Code")
                .join("bin")
                .join("code.cmd"),
        ));
        candidates.push(path_to_string(
            &local_appdata_path
                .join("Programs")
                .join("Microsoft VS Code Insiders")
                .join("bin")
                .join("code-insiders.cmd"),
        ));
    }
    // macOS：默认安装位置与 homebrew shim（GUI 深链兜底路径，open 命令由系统处理）。
    candidates.push(
        "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code".to_string(),
    );
    candidates.push(
        "/Applications/Visual Studio Code - Insiders.app/Contents/Resources/app/bin/code-insiders"
            .to_string(),
    );
    candidates.push("/opt/homebrew/bin/code".to_string());
    candidates.push("/usr/local/bin/code".to_string());

    let mut last_error = None;
    for candidate in candidates {
        let mut code_command = Command::new(&candidate);
        code_command.args(arguments);
        if let Some(current_dir) = clean_option(current_dir) {
            code_command.current_dir(current_dir);
        }

        match spawn_hidden(code_command) {
            Ok(_) => return Ok(()),
            Err(error) => last_error = Some(format!("{}: {}", candidate, error)),
        }
    }

    Err(last_error.unwrap_or_else(|| "Unable to launch VS Code CLI".to_string()))
}

fn spawn_hidden(mut command: Command) -> std::io::Result<Child> {
    #[cfg(target_os = "windows")]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command.spawn()
}

/// Windows Job Object 句柄，带 kill-on-close 限制：宿主无论正常退出还是被
/// 强杀，句柄被系统关闭时整棵挂进作业的子进程树（含孙进程）一起终止。
/// codex app-server 与 opencode serve 都是 cmd/node 多层进程树，
/// `Child::kill` 只能终止直接子进程，孙进程必须靠这个作业兜底。
#[cfg(target_os = "windows")]
struct KillOnCloseJob(windows_sys::Win32::Foundation::HANDLE);

/// Unix 等价物：子进程放进独立进程组，Drop 时 `kill(-pgid, SIGKILL)` 收整组
/// （node → codex 等孙进程都在组内）。与 Windows Job Object 的差异：宿主自身被
/// SIGKILL 时没人替我们触发 Drop，进程组会留下；正常退出与显式终止路径等价。
#[cfg(not(target_os = "windows"))]
struct KillOnCloseJob {
    process_group_id: i32,
}

#[cfg(not(target_os = "windows"))]
impl std::fmt::Debug for KillOnCloseJob {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("KillOnCloseJob")
            .field(&self.process_group_id)
            .finish()
    }
}

#[cfg(target_os = "windows")]
impl std::fmt::Debug for KillOnCloseJob {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_tuple("KillOnCloseJob").field(&self.0).finish()
    }
}

#[cfg(target_os = "windows")]
// 句柄只经由服务互斥锁串行使用，CloseHandle 本身线程安全；
// 静态 OnceLock 存储要求跨线程传递。
unsafe impl Send for KillOnCloseJob {}

#[cfg(target_os = "windows")]
unsafe impl Sync for KillOnCloseJob {}

#[cfg(target_os = "windows")]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// 把子进程挂进 kill-on-close 作业后再放行。
/// CREATE_SUSPENDED 起进程、挂作业、恢复主线程，保证直接子进程派生的
/// 所有后代（node、codex.exe 等）都在作业里；进程刚创建时只有主线程一个，
/// 快照里属于该 pid 的线程就是它。
#[cfg(target_os = "windows")]
fn spawn_in_kill_on_close_job(mut command: Command) -> std::io::Result<(Child, KillOnCloseJob)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

    command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    let mut child = command.spawn()?;

    let fail = |child: &mut Child, message: &str| {
        let _ = child.kill();
        let _ = child.wait();
        Err(std::io::Error::other(message.to_string()))
    };

    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return fail(&mut child, "CreateJobObjectW failed");
    }

    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let configured = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if configured == 0 {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(job);
        }
        return fail(&mut child, "SetInformationJobObject failed");
    }

    let assigned = unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) };
    if assigned == 0 {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(job);
        }
        return fail(&mut child, "AssignProcessToJobObject failed");
    }

    resume_process_threads(child.id());
    Ok((child, KillOnCloseJob(job)))
}

#[cfg(not(target_os = "windows"))]
fn spawn_in_kill_on_close_job(mut command: Command) -> std::io::Result<(Child, KillOnCloseJob)> {
    use std::os::unix::process::CommandExt;
    // 独立进程组：组长就是直接子进程，其后代默认继承同组。
    command.process_group(0);
    let child = command.spawn()?;
    let process_group_id = child.id() as i32;
    Ok((child, KillOnCloseJob { process_group_id }))
}

#[cfg(not(target_os = "windows"))]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // 组已空时返回 ESRCH，忽略即可；显式终止路径会先 kill+wait 主进程再走到这。
        unsafe {
            libc::kill(-self.process_group_id, libc::SIGKILL);
        }
    }
}

#[cfg(target_os = "windows")]
fn resume_process_threads(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return;
    }
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    if unsafe { Thread32First(snapshot, &mut entry) } != 0 {
        loop {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    unsafe {
                        ResumeThread(thread);
                        CloseHandle(thread);
                    }
                }
            }
            entry = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            if unsafe { Thread32Next(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snapshot);
    }
}

/// 主动终止整棵服务进程树。正常退出路径调用；强杀宿主的场景由
/// KillOnCloseJob 的 kill-on-close 兜底，两条路都收敛到「无孤儿」。
fn terminate_server_tree(child: &mut Child, job: &mut Option<KillOnCloseJob>) {
    #[cfg(target_os = "windows")]
    if let Some(job) = job.as_ref() {
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(job.0, 0);
        }
    }
    #[cfg(not(target_os = "windows"))]
    if let Some(job) = job.take() {
        // 先杀整组（孙进程一并），Drop 兜底；主进程由下面的 kill+wait 收尸。
        drop(job);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_hidden_with_output(mut command: Command) -> std::io::Result<std::process::Output> {
    #[cfg(target_os = "windows")]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command.output()
}

fn get_local_bridge_version() -> String {
    if let Some(package_json_path) = find_bridge_source_dir().map(|dir| dir.join("package.json")) {
        if let Some(json_value) = read_json_file(&package_json_path) {
            if let Some(version) = string_at(&json_value, &["/version"]) {
                return version.to_string();
            }
        }
    }

    "0.0.1".to_string()
}

fn bridge_version_needs_update(local_version: &str, installed_version: &str) -> bool {
    match (
        parse_version(local_version),
        parse_version(installed_version),
    ) {
        (Some(local), Some(installed)) => local > installed,
        (Some(_), None) => true,
        _ => false,
    }
}

fn get_bridge_extension_inventory(code_path: Option<&str>) -> BridgeExtensionInventory {
    let mut inventory = bridge_extension_inventory_from_extension_folders();

    if let Some(code_path) = code_path {
        if let Ok(cli_inventory) = bridge_extension_inventory_from_cli(code_path) {
            inventory.merge(cli_inventory);
        }
    }

    inventory
}

fn bridge_extension_inventory_from_cli(
    code_path: &str,
) -> Result<BridgeExtensionInventory, String> {
    let mut list_cmd = Command::new(code_path);
    list_cmd.args(["--list-extensions", "--show-versions"]);
    let output = spawn_hidden_with_output(list_cmd)
        .map_err(|error| format!("Failed to list VS Code extensions: {}", error))?;

    if !output.status.success() {
        return Err(format!(
            "VS Code extension list failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    Ok(bridge_extension_inventory_from_cli_output(
        &String::from_utf8_lossy(&output.stdout),
    ))
}

fn bridge_extension_inventory_from_cli_output(output: &str) -> BridgeExtensionInventory {
    let mut inventory = BridgeExtensionInventory::default();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        let (extension_id, version) = line
            .split_once('@')
            .map(|(id, version)| (id.trim(), version.trim()))
            .unwrap_or((line, "unknown"));

        if extension_id.eq_ignore_ascii_case(&bridge_extension_id()) {
            inventory.add_stable_version(version.to_string());
        } else if let Some(legacy_id) = legacy_bridge_extension_id(extension_id) {
            inventory.add_legacy_id(&legacy_id);
        }
    }

    inventory
}

fn bridge_extension_inventory_from_extension_folders() -> BridgeExtensionInventory {
    let Some(user_profile_path) = user_home() else {
        return BridgeExtensionInventory::default();
    };

    let user_profile_path = PathBuf::from(user_profile_path);
    let mut inventory = BridgeExtensionInventory::default();

    for extensions_dir in [
        user_profile_path.join(".vscode").join("extensions"),
        user_profile_path
            .join(".vscode-insiders")
            .join("extensions"),
    ] {
        for entry in read_directory(&extensions_dir) {
            let folder_name = entry.file_name().to_string_lossy().to_string();
            let package_json_path = entry.path().join("package.json");
            let package_json = read_json_file(&package_json_path);
            let package_extension_id = package_json.as_ref().and_then(package_extension_id);

            if package_extension_id
                .as_deref()
                .map(|extension_id| extension_id.eq_ignore_ascii_case(&bridge_extension_id()))
                .unwrap_or(false)
                || extension_folder_version_suffix(&folder_name, &bridge_extension_id()).is_some()
            {
                inventory.add_stable_version(extension_version_from_folder(
                    package_json.as_ref(),
                    &folder_name,
                    &bridge_extension_id(),
                ));
                continue;
            }

            if let Some(legacy_id) = package_extension_id
                .as_deref()
                .and_then(legacy_bridge_extension_id)
                .or_else(|| legacy_bridge_extension_id_from_folder(&folder_name))
            {
                inventory.add_legacy_id(&legacy_id);
            }
        }
    }

    inventory
}

fn package_extension_id(package_json: &Value) -> Option<String> {
    let publisher = string_at(package_json, &["/publisher"])?;
    let name = string_at(package_json, &["/name"])?;
    Some(format!("{}.{}", publisher, name))
}

fn extension_version_from_folder(
    package_json: Option<&Value>,
    folder_name: &str,
    extension_id: &str,
) -> String {
    package_json
        .and_then(|json_value| string_at(json_value, &["/version"]).map(str::to_string))
        .or_else(|| extension_folder_version_suffix(folder_name, extension_id).map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn extension_folder_version_suffix<'a>(
    folder_name: &'a str,
    extension_id: &str,
) -> Option<&'a str> {
    let suffix = if extension_id.eq_ignore_ascii_case(&bridge_extension_id()) {
        let prefix = bridge_extension_folder_prefix();
        folder_name.strip_prefix(&prefix)?
    } else {
        folder_name.strip_prefix(extension_id)?.strip_prefix('-')?
    };
    suffix
        .chars()
        .next()
        .filter(|character| character.is_ascii_digit())?;
    Some(suffix)
}

fn legacy_bridge_extension_id(extension_id: &str) -> Option<String> {
    legacy_bridge_extension_ids()
        .into_iter()
        .find(|legacy_id| extension_id.eq_ignore_ascii_case(legacy_id))
}

fn legacy_bridge_extension_id_from_folder(folder_name: &str) -> Option<String> {
    legacy_bridge_extension_ids()
        .into_iter()
        .find(|legacy_id| extension_folder_version_suffix(folder_name, legacy_id).is_some())
}

fn uninstall_legacy_bridge_extensions(code_path: &str) -> Vec<String> {
    let mut warnings = Vec::new();

    for (index, extension_id) in legacy_bridge_extension_ids().into_iter().enumerate() {
        let legacy_label = format!("legacy extension {}", index + 1);
        let mut uninstall_cmd = Command::new(code_path);
        uninstall_cmd.args(["--uninstall-extension", extension_id.as_str()]);

        match spawn_hidden_with_output(uninstall_cmd) {
            Ok(output)
                if output.status.success() || bridge_uninstall_output_is_not_installed(&output) => {
            }
            Ok(output) => warnings.push(format!(
                "{}: {} {}",
                legacy_label,
                String::from_utf8_lossy(&output.stderr).trim(),
                String::from_utf8_lossy(&output.stdout).trim()
            )),
            Err(error) => warnings.push(format!("{}: {}", legacy_label, error)),
        }
    }

    warnings
}

fn bridge_uninstall_output_is_not_installed(output: &std::process::Output) -> bool {
    let combined_output = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .to_ascii_lowercase();

    combined_output.contains("not installed") || combined_output.contains("not found")
}

fn find_bridge_source_dir() -> Option<PathBuf> {
    bridge_base_dirs()
        .into_iter()
        .map(|base_dir| base_dir.join(bridge_source_dir_name()))
        .find(|bridge_dir| bridge_dir.join("package.json").exists())
}

fn find_bridge_vsix(bridge_dir: &Path, local_version: &str) -> Option<PathBuf> {
    let mut fallback_vsix: Option<PathBuf> = None;
    let version_token = safe_file_name_token(local_version);

    for entry in read_directory(bridge_dir) {
        let path = entry.path();
        if !has_extension(&path, "vsix") {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy().to_string();
        if !version_token.is_empty() && file_name.contains(&version_token) {
            return Some(path);
        }

        fallback_vsix = Some(match fallback_vsix {
            Some(existing_path)
                if modified_time_ms(&existing_path).unwrap_or(0)
                    >= modified_time_ms(&path).unwrap_or(0) =>
            {
                existing_path
            }
            _ => path,
        });
    }

    fallback_vsix
}

fn package_bridge_vsix(bridge_dir: &Path, local_version: &str) -> Result<PathBuf, String> {
    let npx_path = find_npx_cli_path().ok_or_else(|| "npx CLI not found".to_string())?;
    let package_dir = env::temp_dir().join("AgentWatcher");
    fs::create_dir_all(&package_dir)
        .map_err(|error| format!("Failed to prepare bridge package directory: {}", error))?;

    let vsix_path = package_dir.join(bridge_vsix_file_name(&safe_file_name_token(local_version)));

    let mut package_cmd = Command::new(npx_path);
    package_cmd
        .args([
            "--yes",
            "@vscode/vsce",
            "package",
            "--skip-license",
            "--out",
        ])
        .arg(&vsix_path)
        .current_dir(bridge_dir);

    let package_output = spawn_hidden_with_output(package_cmd)
        .map_err(|error| format!("Failed to package bridge extension: {}", error))?;

    if !package_output.status.success() {
        return Err(format!(
            "Bridge packaging failed: {}",
            String::from_utf8_lossy(&package_output.stderr)
        ));
    }

    Ok(vsix_path)
}

fn safe_file_name_token(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn bridge_base_dirs() -> Vec<PathBuf> {
    let mut base_dirs = Vec::new();

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            push_unique_path(&mut base_dirs, exe_dir.to_path_buf());
            for ancestor in exe_dir.ancestors().take(5).skip(1) {
                push_unique_path(&mut base_dirs, ancestor.to_path_buf());
            }
        }
    }

    if let Ok(current_dir) = std::env::current_dir() {
        push_unique_path(&mut base_dirs, current_dir);
    }

    base_dirs
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.iter().any(|existing_path| existing_path == &path) {
        paths.push(path);
    }
}

fn find_code_cli_path() -> Option<String> {
    // Try PATH first
    for candidate in ["code", "code.cmd", "code.exe"] {
        let mut test_cmd = Command::new(candidate);
        test_cmd.arg("--version");
        if spawn_hidden_with_output(test_cmd).is_ok() {
            return Some(candidate.to_string());
        }
    }

    // Try common Windows locations
    let common_paths = vec![
        env::var_os("LOCALAPPDATA").map(|p| {
            PathBuf::from(p)
                .join("Programs")
                .join("Microsoft VS Code")
                .join("bin")
                .join("code.cmd")
        }),
        env::var_os("LOCALAPPDATA").map(|p| {
            PathBuf::from(p)
                .join("Programs")
                .join("Microsoft VS Code")
                .join("Code.exe")
        }),
        Some(PathBuf::from(
            "C:\\Program Files\\Microsoft VS Code\\bin\\code.cmd",
        )),
        Some(PathBuf::from(
            "C:\\Program Files\\Microsoft VS Code\\Code.exe",
        )),
        Some(PathBuf::from(
            "C:\\Program Files (x86)\\Microsoft VS Code\\bin\\code.cmd",
        )),
        Some(PathBuf::from(
            "C:\\Program Files (x86)\\Microsoft VS Code\\Code.exe",
        )),
        // macOS：默认安装位置（GUI 壳里的 CLI 入口）。
        Some(PathBuf::from(
            "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
        )),
        Some(PathBuf::from(
            "/Applications/Visual Studio Code - Insiders.app/Contents/Resources/app/bin/code",
        )),
        Some(PathBuf::from("/opt/homebrew/bin/code")),
        Some(PathBuf::from("/usr/local/bin/code")),
    ];

    for path in common_paths.into_iter().flatten() {
        if path.exists() {
            return Some(path_to_string(&path));
        }
    }

    None
}

fn find_npx_cli_path() -> Option<String> {
    for candidate in ["npx", "npx.cmd", "npx.exe"] {
        let mut test_cmd = Command::new(candidate);
        test_cmd.arg("--version");
        if spawn_hidden_with_output(test_cmd)
            .map(|output| output.status.success())
            .unwrap_or(false)
        {
            return Some(candidate.to_string());
        }
    }

    None
}

fn parse_version(version_str: &str) -> Option<Vec<u32>> {
    version_str
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect()
}

#[cfg(feature = "gui")]
fn auto_install_bridge_on_startup() {
    std::thread::spawn(|| {
        let status = get_bridge_status();
        if !status.installed || status.needs_update {
            let _ = install_bridge();
        }
    });
}

#[cfg(feature = "gui")]
fn runtime_window_icon() -> Option<tauri::image::Image<'static>> {
    let expected_bytes = (RUNTIME_ICON_SIZE * RUNTIME_ICON_SIZE * 4) as usize;
    if RUNTIME_ICON_RGBA.len() != expected_bytes {
        return None;
    }

    Some(tauri::image::Image::new(
        RUNTIME_ICON_RGBA,
        RUNTIME_ICON_SIZE,
        RUNTIME_ICON_SIZE,
    ))
}

#[cfg(all(target_os = "windows", feature = "gui"))]
fn apply_native_window_icons<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetWindowThreadProcessId, PrivateExtractIconsW, SendMessageW,
        SetClassLongPtrW, GA_ROOT, GCLP_HICON, GCLP_HICONSM, HICON, ICON_BIG, ICON_SMALL,
        ICON_SMALL2, WM_SETICON,
    };

    let Ok(raw_hwnd) = window.hwnd() else {
        return;
    };

    let Some(exe_path) = std::env::current_exe().ok() else {
        return;
    };

    let exe_path_wide: Vec<u16> = exe_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    fn extract_icon(exe_path_wide: &[u16], icon_size: i32) -> Option<HICON> {
        let mut icon: HICON = std::ptr::null_mut();
        let mut icon_id = 0u32;
        let count = unsafe {
            PrivateExtractIconsW(
                exe_path_wide.as_ptr(),
                0,
                icon_size,
                icon_size,
                &mut icon,
                &mut icon_id,
                1,
                0,
            )
        };

        if count == 0 || icon.is_null() {
            None
        } else {
            Some(icon)
        }
    }

    fn add_hwnd(hwnds: &mut Vec<HWND>, hwnd: HWND) {
        if hwnd.is_null() || hwnds.contains(&hwnd) {
            return;
        }

        hwnds.push(hwnd);
    }

    unsafe extern "system" fn enum_process_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let hwnds = &mut *(lparam as *mut Vec<HWND>);
        let mut process_id = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, &mut process_id);

        if process_id == std::process::id() {
            add_hwnd(hwnds, hwnd);
        }

        1
    }

    unsafe {
        let apply_icons_to = |target_hwnd: HWND| {
            if let Some(big_icon) = extract_icon(&exe_path_wide, 256) {
                let _ = SendMessageW(
                    target_hwnd,
                    WM_SETICON,
                    ICON_BIG as usize,
                    big_icon as isize,
                );
                let _ = SetClassLongPtrW(target_hwnd, GCLP_HICON, big_icon as isize);
            }

            if let Some(small_icon) = extract_icon(&exe_path_wide, 32) {
                let _ = SendMessageW(
                    target_hwnd,
                    WM_SETICON,
                    ICON_SMALL as usize,
                    small_icon as isize,
                );
                let _ = SendMessageW(
                    target_hwnd,
                    WM_SETICON,
                    ICON_SMALL2 as usize,
                    small_icon as isize,
                );
                let _ = SetClassLongPtrW(target_hwnd, GCLP_HICONSM, small_icon as isize);
            }
        };

        let hwnd = raw_hwnd.0 as HWND;
        let root_hwnd = GetAncestor(hwnd, GA_ROOT);
        let mut hwnds = Vec::new();
        add_hwnd(&mut hwnds, hwnd);
        add_hwnd(&mut hwnds, root_hwnd);

        let _ = EnumWindows(
            Some(enum_process_windows),
            &mut hwnds as *mut Vec<HWND> as LPARAM,
        );

        for target_hwnd in hwnds {
            apply_icons_to(target_hwnd);
        }
    }
}

#[cfg(all(target_os = "windows", feature = "gui"))]
fn apply_native_always_on_top<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    always_on_top: bool,
) {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetAncestor, GetWindowThreadProcessId, SetWindowPos, GA_ROOT, HWND_NOTOPMOST,
        HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    let Ok(raw_hwnd) = window.hwnd() else {
        return;
    };

    fn add_hwnd(hwnds: &mut Vec<HWND>, hwnd: HWND) {
        if hwnd.is_null() || hwnds.contains(&hwnd) {
            return;
        }

        hwnds.push(hwnd);
    }

    unsafe extern "system" fn enum_process_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let hwnds = &mut *(lparam as *mut Vec<HWND>);
        let mut process_id = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, &mut process_id);

        if process_id == std::process::id() {
            add_hwnd(hwnds, hwnd);
        }

        1
    }

    unsafe {
        let hwnd = raw_hwnd.0 as HWND;
        let root_hwnd = GetAncestor(hwnd, GA_ROOT);
        let mut hwnds = Vec::new();
        add_hwnd(&mut hwnds, hwnd);
        add_hwnd(&mut hwnds, root_hwnd);

        let _ = EnumWindows(
            Some(enum_process_windows),
            &mut hwnds as *mut Vec<HWND> as LPARAM,
        );

        let insert_after = if always_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        for target_hwnd in hwnds {
            let _ = SetWindowPos(target_hwnd, insert_after, 0, 0, 0, 0, flags);
        }
    }
}

// ---------- WorkBuddy 桌面端 provider ----------
// 元数据：`%USERPROFILE%\.workbuddy\workbuddy.db`（SQLite，只读；sessions/session_usage 表）。
// 正文：`%USERPROFILE%\.workbuddy\projects\<工作区>\<会话 id>.jsonl`（事件流，文件名即会话 ID）。
// 跳转：`workbuddy://chat/<会话id>` 深链（WorkBuddy 注册的 URL 协议，正式包内
// navigateToSession 即此格式），经 rundll32 FileProtocolHandler 拉起。
// 数据结构证据见任务「AgentWatcher-支持-WorkBuddy-Provider」的调查记录。

const WORKBUDDY_SQLITE_BUSY_TIMEOUT_MS: u64 = 500;
/// 单轮候选行上限（与 ZCODE_SESSION_SCAN_LIMIT_MAX 同档；全历史模式放宽）。
const WORKBUDDY_SESSION_SCAN_LIMIT_MAX: usize = 240;

#[derive(Debug, Clone)]
struct WorkbuddySessionRow {
    id: String,
    cwd: String,
    title: Option<String>,
    custom_title: Option<String>,
    created_at: u64,
    updated_at: u64,
    last_activity_at: Option<u64>,
    model: Option<String>,
    context_window: Option<u64>,
}

impl WorkbuddySessionRow {
    fn activity_ms(&self) -> u64 {
        self.last_activity_at
            .unwrap_or(0)
            .max(self.updated_at)
            .max(self.created_at)
    }
}

#[derive(Debug, Clone, Default)]
struct WorkbuddyTailSummary {
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    latest_event_ms: u64,
    status_hint: Option<SessionStatusHint>,
}

#[derive(Debug, Clone, Default)]
struct WorkbuddyUsageRow {
    used: Option<u64>,
    size: Option<u64>,
    credits: Option<f64>,
}

fn workbuddy_home_dir() -> Option<PathBuf> {
    user_home().map(|home| home.join(".workbuddy"))
}

fn workbuddy_db_path() -> Option<PathBuf> {
    workbuddy_home_dir().map(|home| home.join("workbuddy.db"))
}

fn scan_workbuddy_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(db_path) = workbuddy_db_path().filter(|path| path.exists()) else {
        return Vec::new();
    };
    let Some(connection) = open_readonly_sqlite(&db_path, WORKBUDDY_SQLITE_BUSY_TIMEOUT_MS)
    else {
        return Vec::new();
    };
    let candidate_rows = workbuddy_candidate_rows(&connection, options, scan_time_ms);
    if candidate_rows.is_empty() {
        return Vec::new();
    }
    let usage_rows = workbuddy_usage_rows(
        &connection,
        &candidate_rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
    );
    let transcript_paths = workbuddy_transcript_paths();

    let mut sessions = Vec::new();
    for row in &candidate_rows {
        let transcript_path = transcript_paths.get(&row.id);
        let tail_summary = transcript_path
            .map(|path| summarize_workbuddy_transcript_tail(path))
            .unwrap_or_default();
        let full_usage_entry = transcript_path
            .and_then(|path| cached_jsonl_usage_for_path(path, parse_workbuddy_usage));
        if let Some(entry) = &full_usage_entry {
            store_jsonl_usage_detail(&format!("workbuddy:{}", row.id), entry);
        }
        let usage = workbuddy_merged_usage(
            row,
            full_usage_entry.map(|entry| entry.usage),
            usage_rows.get(&row.id),
        );
        if let Some(session) = read_workbuddy_session_row(
            row,
            tail_summary,
            transcript_path.cloned(),
            scan_time_ms,
            options,
            usage,
        ) {
            sessions.push(session);
            if sessions.len() >= options.max_sessions {
                break;
            }
        }
    }
    sessions
}

fn workbuddy_session_row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkbuddySessionRow> {
    let positive_u64 = |value: Option<i64>| value.map(|ms| ms.max(0) as u64);
    Ok(WorkbuddySessionRow {
        id: row.get(0)?,
        cwd: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        title: row.get(2)?,
        custom_title: row.get(3)?,
        created_at: positive_u64(row.get(4)?).unwrap_or(0),
        updated_at: positive_u64(row.get(5)?).unwrap_or(0),
        last_activity_at: positive_u64(row.get(6)?),
        model: row.get(7)?,
        context_window: positive_u64(row.get(8)?),
    })
}

/// 候选行 = 有工作区、未被隐藏归档的会话，按活跃时间倒序取窗口内前 N 条。
/// playground 会话默认纳入，关掉开关时按旧口径排除；空 cwd 的行始终不进卡片。
fn workbuddy_candidate_rows(
    connection: &Connection,
    options: &ResolvedScanOptions,
    scan_time_ms: u64,
) -> Vec<WorkbuddySessionRow> {
    let Ok(mut statement) = connection.prepare(
        "select id, cwd, title, custom_title, created_at, updated_at, last_activity_at, \
                model, context_window \
         from sessions \
         where (?3 = 0 or deleted_at is null) \
           and (?4 = 1 or coalesce(is_playground, 0) = 0) \
           and cwd is not null and cwd <> '' \
           and (?2 = 0 or coalesce(last_activity_at, updated_at, created_at) >= ?2) \
         order by coalesce(last_activity_at, updated_at, created_at) desc \
         limit ?1",
    ) else {
        return Vec::new();
    };
    let active_cutoff_ms = if is_full_history(options) {
        0_i64
    } else {
        scan_time_ms.saturating_sub(options.active_window_ms) as i64
    };
    // WorkBuddy 没有归档目录，deleted_at 软删就是它的「归档」口径：跟其他 provider
    // 一样挂在 hide_archived 上（GUI 默认隐藏，CLI --include-archived / 全历史放开）。
    let hide_deleted = if options.hide_archived { 1_i64 } else { 0_i64 };
    let Ok(rows) = statement.query_map(
        rusqlite::params![
            sqlite_session_scan_limit(options, WORKBUDDY_SESSION_SCAN_LIMIT_MAX) as i64,
            active_cutoff_ms,
            hide_deleted,
            if options.include_playground { 1_i64 } else { 0_i64 }
        ],
        workbuddy_session_row_from_sql,
    ) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .filter(|row| is_active_session(row.activity_ms(), scan_time_ms, options))
        .collect()
}

/// session_usage：当前上下文占用（used/size）与累计 credits（credit_json 数值求和，
/// 键是哈希看不出含义）。没有行或字段缺省时保持 None。
fn workbuddy_usage_rows(
    connection: &Connection,
    session_ids: &[&str],
) -> HashMap<String, WorkbuddyUsageRow> {
    let mut usage_rows = HashMap::new();
    if session_ids.is_empty() {
        return usage_rows;
    }
    let Ok(ids_json) = serde_json::to_string(session_ids) else {
        return usage_rows;
    };
    let Ok(mut statement) = connection.prepare(
        "select session_id, used, size, credit_json from session_usage \
         where session_id in (select value from json_each(?1))",
    ) else {
        return usage_rows;
    };
    let Ok(rows) = statement.query_map(rusqlite::params![ids_json], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<i64>>(1)?.map(|value| value.max(0) as u64),
            row.get::<_, Option<i64>>(2)?.map(|value| value.max(0) as u64),
            row.get::<_, Option<String>>(3)?,
        ))
    }) else {
        return usage_rows;
    };
    for (session_id, used, size, credit_json) in rows.filter_map(Result::ok) {
        let credits = credit_json
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| value.as_object().cloned())
            .map(|object| object.values().filter_map(Value::as_f64).sum::<f64>())
            .filter(|total| *total > 0.0);
        usage_rows.insert(
            session_id,
            WorkbuddyUsageRow { used, size, credits },
        );
    }
    usage_rows
}

/// 会话 ID 是全局唯一的 UUID，直接按文件名在 projects 下的工作区目录里找正文，
/// 不推导目录的 slug 规则。
fn workbuddy_transcript_paths() -> HashMap<String, PathBuf> {
    let Some(projects_dir) = workbuddy_home_dir().map(|home| home.join("projects")) else {
        return HashMap::new();
    };
    let mut paths = HashMap::new();
    for workspace_entry in read_directory(&projects_dir) {
        if !workspace_entry
            .file_type()
            .map(|file_type| file_type.is_dir())
            .unwrap_or(false)
        {
            continue;
        }
        for file_entry in read_directory(&workspace_entry.path()) {
            let path = file_entry.path();
            if !has_extension(&path, "jsonl") {
                continue;
            }
            let Some(session_id) = file_stem(&path) else {
                continue;
            };
            paths.entry(session_id).or_insert(path);
        }
    }
    paths
}

fn summarize_workbuddy_transcript_tail(transcript_path: &Path) -> WorkbuddyTailSummary {
    let Ok(metadata) = fs::metadata(transcript_path) else {
        return WorkbuddyTailSummary::default();
    };
    let Some(tail_text) =
        read_file_suffix_text(transcript_path, metadata.len(), JSONL_TAIL_SAMPLE_BYTES)
    else {
        return WorkbuddyTailSummary::default();
    };
    summarize_workbuddy_transcript_tail_text(&tail_text)
}

fn workbuddy_event_timestamp_ms(event: &Value) -> Option<u64> {
    event.get("timestamp").and_then(|value| {
        value_as_u64(value).or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<u64>().ok())
        })
    })
}

/// WorkBuddy 的问题类工具名单（名字归一化后比对）；证据来自正式包 app.asar 的
/// 交互工具集合。普通工具（Bash/Read/…）不算 waiting。
fn is_workbuddy_question_tool(name: &str) -> bool {
    let normalized = name
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_");
    matches!(
        normalized.as_str(),
        "askuserquestion"
            | "ask_user_question"
            | "askfollowupquestion"
            | "ask_followup_question"
            | "pick_location"
    )
}

/// 正文部件数组 → 纯文本（input_text / output_text 各取各的）。
fn workbuddy_message_text(event: &Value, part_type: &str) -> String {
    let Some(parts) = event.get("content").and_then(Value::as_array) else {
        return String::new();
    };
    parts
        .iter()
        .filter_map(|part| {
            let kind = part.get("type").and_then(Value::as_str)?;
            (kind == part_type).then(|| {
                part
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 首条用户消息会拼进 `<system-reminder …>…</system-reminder>` 身份注入块，
/// 提取预览时整段剔除；没有闭合标签时按「后半段都是注入」处理。
fn strip_workbuddy_system_reminder_spans(text: &str) -> String {
    const OPEN_TAG: &str = "<system-reminder";
    const CLOSE_TAG: &str = "</system-reminder>";
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN_TAG) {
        output.push_str(&rest[..start]);
        let after_open = &rest[start..];
        match after_open.find(CLOSE_TAG) {
            Some(end) => rest = &after_open[end + CLOSE_TAG.len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    output.push_str(rest);
    output
}

/// 尾部采样的状态机输入：最后用户输入 / 最后 AI 正文 / 最新内容时间戳 / 状态提示。
/// 状态提示：问题类 function_call 未闭合 → Waiting；最后一条 assistant message 没有
/// 终态 status 或普通工具调用未闭合 → Running；否则交给时间窗口分 running/idle。
fn summarize_workbuddy_transcript_tail_text(tail_text: &str) -> WorkbuddyTailSummary {
    let mut summary = WorkbuddyTailSummary::default();
    // callId → 是否问题类工具；result 按 callId 精确闭合，不误清并行调用
    let mut open_calls: HashMap<String, bool> = HashMap::new();
    let mut last_assistant_message_open = false;

    for line in jsonl_lines(tail_text) {
        let Some(event) = json_value_from_jsonl_line(line) else {
            continue;
        };
        if let Some(timestamp_ms) = workbuddy_event_timestamp_ms(&event) {
            summary.latest_event_ms = summary.latest_event_ms.max(timestamp_ms);
        }
        match event.get("type").and_then(Value::as_str) {
            Some("message") => {
                let role = event.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "user" {
                    let text = strip_workbuddy_system_reminder_spans(
                        &workbuddy_message_text(&event, "input_text"),
                    );
                    if let Some(cleaned) = clean_preview_text(&text)
                        .filter(|text| !is_skip_sentinel(text))
                    {
                        summary.last_user_message = Some(cleaned);
                    }
                } else if role == "assistant" {
                    let text = workbuddy_message_text(&event, "output_text");
                    let status = event.get("status").and_then(Value::as_str);
                    // 终态词表：本机样本只见 completed/incomplete；error/failed/
                    // cancelled 是防御位（上游扩词表时同步，否则失败回复会被当
                    // 「无终态」误判 running 最长 2 小时）。
                    last_assistant_message_open = !matches!(
                        status,
                        Some("completed")
                            | Some("incomplete")
                            | Some("error")
                            | Some("failed")
                            | Some("cancelled")
                            | Some("canceled")
                    );
                    if let Some(cleaned) = clean_preview_text(&text).filter(|text| {
                        !is_ai_model_noise_text(text) && !is_user_system_error_text(text)
                    }) {
                        summary.last_ai_message = Some(cleaned);
                    }
                }
            }
            Some("function_call") => {
                let call_id = event
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let name = event.get("name").and_then(Value::as_str).unwrap_or("");
                if !call_id.trim().is_empty() {
                    open_calls.insert(call_id.to_string(), is_workbuddy_question_tool(name));
                }
            }
            Some("function_call_result") => {
                let call_id = event
                    .get("callId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if !call_id.trim().is_empty() {
                    open_calls.remove(call_id);
                }
            }
            _ => {}
        }
    }

    if open_calls.values().any(|is_question| *is_question) {
        summary.status_hint = Some(SessionStatusHint::Waiting);
    } else if last_assistant_message_open || !open_calls.is_empty() {
        summary.status_hint = Some(SessionStatusHint::Running);
    }
    summary
}

/// 全量正文的用量聚合（经 cached_jsonl_usage_for_path 预算与缓存）：
/// token 口径来自 assistant message 的 message.usage（一次模型调用一笔），
/// 工具计数来自 function_call，活跃时长按事件时间戳聚类（5 分钟空闲不计）。
fn parse_workbuddy_usage(text: &str) -> Option<(SessionUsage, Vec<(String, u32)>)> {
    let mut usage = SessionUsage::default();
    let mut event_timestamps: Vec<u64> = Vec::new();
    let mut top_tools: HashMap<String, u32> = HashMap::new();
    let mut total_input_tokens: u64 = 0;
    let mut cached_input_tokens: u64 = 0;
    let mut total_output_tokens: u64 = 0;
    let mut has_usage_signal = false;

    for line in jsonl_lines(text) {
        let Some(event) = json_value_from_jsonl_line(line) else {
            continue;
        };
        if let Some(timestamp_ms) = workbuddy_event_timestamp_ms(&event) {
            event_timestamps.push(timestamp_ms);
        }
        match event.get("type").and_then(Value::as_str) {
            Some("message") => {
                let role = event.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "user" {
                    usage.user_turns = Some(usage.user_turns.unwrap_or(0) + 1);
                    has_usage_signal = true;
                } else if role == "assistant" {
                    if let Some(model_usage) = event.pointer("/message/usage") {
                        usage.model_calls = Some(usage.model_calls.unwrap_or(0) + 1);
                        total_input_tokens += count_value_u64(model_usage, "input_tokens");
                        cached_input_tokens +=
                            count_value_u64(model_usage, "cache_read_input_tokens");
                        total_output_tokens += count_value_u64(model_usage, "output_tokens");
                        has_usage_signal = true;
                    }
                }
            }
            Some("function_call") => {
                if let Some(tool_name) = event
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                {
                    *top_tools.entry(tool_name.to_string()).or_insert(0) += 1;
                    usage.tool_calls = Some(usage.tool_calls.unwrap_or(0) + 1);
                    has_usage_signal = true;
                }
            }
            _ => {}
        }
    }
    if !has_usage_signal {
        return None;
    }

    // token 三项只在实际记过 usage 的会话上给值：正文里没有 message.usage 的会话
    // （部分模式的模型调用不落 usage）保持 None，与「数据源没有的项为 null」的
    // 口径一致，不写 0 冒充实测值。
    if usage.model_calls.unwrap_or(0) > 0 {
        usage.total_input_tokens = Some(total_input_tokens);
        usage.cached_input_tokens = Some(cached_input_tokens);
        usage.total_output_tokens = Some(total_output_tokens);
    }
    usage.active_duration_ms = active_duration_ms_from_timestamps(&event_timestamps);
    Some((usage, top_tools.into_iter().collect()))
}

fn workbuddy_merged_usage(
    row: &WorkbuddySessionRow,
    full: Option<SessionUsage>,
    db_usage: Option<&WorkbuddyUsageRow>,
) -> Option<SessionUsage> {
    let mut usage = full.unwrap_or_default();
    let db_row = db_usage.cloned().unwrap_or_default();
    usage.context_tokens = db_row.used;
    usage.context_window_tokens = db_row.size.or(row.context_window);
    usage.copilot_credits = db_row.credits;
    if usage.models.is_empty() {
        if let Some(model) = row
            .model
            .as_deref()
            .filter(|model| !model.trim().is_empty())
        {
            usage.models = vec![model.to_string()];
        }
    }
    if usage.duration_ms.is_none() {
        usage.duration_ms = row
            .updated_at
            .checked_sub(row.created_at)
            .filter(|duration| *duration > 0);
    }
    (!usage.is_empty()).then_some(usage)
}

fn read_workbuddy_session_row(
    row: &WorkbuddySessionRow,
    tail_summary: WorkbuddyTailSummary,
    transcript_path: Option<PathBuf>,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
    usage: Option<SessionUsage>,
) -> Option<AgentSession> {
    // db 的 cwd 是正斜杠（F:/x/y），卡片与深链统一用 Windows 反斜杠形态
    let workspace_path = clean_option(Some(row.cwd.as_str())).map(workspace_path_display);
    let workspace_hint = workspace_path
        .as_deref()
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .unwrap_or_else(|| "WorkBuddy".to_string());
    let title = clean_option(row.custom_title.as_deref().or(row.title.as_deref()))
        .and_then(title_candidate_from_text)
        .or_else(|| {
            tail_summary
                .last_user_message
                .as_deref()
                .and_then(title_candidate_from_text)
        })
        .unwrap_or_else(|| fallback_session_title("WorkBuddy", &workspace_hint, &row.id));
    // 状态新鲜度用正文内容时间戳；库行时间只做没有正文时的兜底（与 ZCode 的
    // session.time_updated 心跳教训同源：库行时间戳不代表内容活动）。
    let latest_content_ms = tail_summary.latest_event_ms;
    let updated_ms = latest_content_ms.max(row.activity_ms());
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }
    let status = status_from_activity(
        latest_content_ms.max(row.created_at),
        scan_time_ms,
        ActivitySource::ContentTimestamp,
        tail_summary.status_hint,
    );
    let workspace_identity = build_workspace_identity(
        "workbuddy",
        &row.id,
        &workspace_hint,
        workspace_path.as_deref(),
        None,
        None,
    );
    let mut todo_ids = Vec::new();
    collect_todo_ids_from_text(&title, &mut todo_ids);
    collect_todo_ids_from_text(
        tail_summary.last_user_message.as_deref().unwrap_or(""),
        &mut todo_ids,
    );
    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(tail_summary.last_user_message);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(tail_summary.last_ai_message);
    let plugin_workflow = detect_plugin_workflow_session_marker(
        "workbuddy",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let merged_usage = usage;
    // 卡片消息数没有库表可数：用「用户轮次 + 模型调用数」近似（均为全量正文口径）
    let message_count = merged_usage
        .as_ref()
        .map(|usage| usage.user_turns.unwrap_or(0) + usage.model_calls.unwrap_or(0))
        .unwrap_or(0);

    Some(AgentSession {
        id: format!("workbuddy:{}", row.id),
        provider: "workbuddy".to_string(),
        provider_label: "WB".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: transcript_path
            .as_ref()
            .map(|path| path_to_string(path)),
        session_resource: None,
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage: merged_usage,
    })
}

/// CLI 的定向兜底：按会话 ID 直查库行（含窗口外/已删除行），全历史口径映射。
fn lookup_workbuddy_session_by_key(scan_time_ms: u64, key: &str) -> Option<AgentSession> {
    let session_id = key.trim();
    if session_id.is_empty() {
        return None;
    }
    let db_path = workbuddy_db_path().filter(|path| path.exists())?;
    let connection = open_readonly_sqlite(&db_path, WORKBUDDY_SQLITE_BUSY_TIMEOUT_MS)?;
    let mut statement = connection
        .prepare(
            "select id, cwd, title, custom_title, created_at, updated_at, last_activity_at, \
                    model, context_window from sessions where id = ?1",
        )
        .ok()?;
    let row = statement
        .query_row(rusqlite::params![session_id], workbuddy_session_row_from_sql)
        .ok()?;
    let usage_row = workbuddy_usage_rows(&connection, &[row.id.as_str()]).remove(&row.id);
    let transcript_path = workbuddy_transcript_paths().get(&row.id).cloned();
    let tail_summary = transcript_path
        .as_ref()
        .map(|path| summarize_workbuddy_transcript_tail(path))
        .unwrap_or_default();
    // 定向查询是用户显式动作：绕开共享 JSONL 预算直读（与 codex 的 unbudgeted 直读
    // 同口径）。lookup 路径要么在从未跑过扫描的进程里（预算 deadline 为 0），要么在
    // CLI 先扫后兜底的链路里（预算可能已被前面的 provider 耗尽）——两种情况下走
    // cached_jsonl_usage_for_path 都拿不到用量。
    let full_usage_entry = transcript_path
        .as_ref()
        .and_then(|path| cached_jsonl_usage_for_path_unbudgeted(path, parse_workbuddy_usage));
    if let Some(entry) = &full_usage_entry {
        store_jsonl_usage_detail(&format!("workbuddy:{}", row.id), entry);
    }
    let usage = workbuddy_merged_usage(
        &row,
        full_usage_entry.map(|entry| entry.usage),
        usage_row.as_ref(),
    );
    read_workbuddy_session_row(
        &row,
        tail_summary,
        transcript_path,
        scan_time_ms,
        &full_history_resolved_options(),
        usage,
    )
}

fn open_workbuddy_session(session: &OpenSessionRequest) -> Result<(), String> {
    let session_id = raw_request_session_id(session.id.as_deref()).ok_or_else(|| {
        "Missing WorkBuddy session id: 卡片请求里没有会话 ID，无法跳转".to_string()
    })?;
    // WorkBuddy 注册的会话级深链：workbuddy://chat/<会话id>（正式包 navigateToSession
    // 原文即 encodeURIComponent，这里按 path segment 口径百分号编码）
    let deep_link = format!(
        "workbuddy://chat/{}",
        percent_encode_path_segment(session_id)
    );
    open_system_url(&deep_link).map_err(|error| {
        format!(
            "WorkBuddy session launch failed ({error}): 无法通过 workbuddy:// 协议拉起 \
             WorkBuddy，请确认桌面端已安装并关联了该协议"
        )
    })
}

// ---------- Antigravity 桌面端 provider ----------
// 数据根：`~/.gemini/antigravity`（Gemini 系数据目录；%APPDATA%\Antigravity 只是
// Electron 壳的浏览器缓存，%LOCALAPPDATA%\antigravity 是安装目录，都没有会话数据）。
// 清单：`conversation_summaries.db` 的 conversation_summaries 表（标题/工作区/状态列）。
// 正文：`conversations\<conversation_id>.db` 的 steps 表，step_payload 是无 schema 的
// protobuf——用裸 wire-format 遍历器按字段号取值，不引 schema 依赖；字段映射的证据
// 见任务「AgentWatcher-支持-Antigravity-Provider」的设计记录（2026-11-23 本机实测）。
// 跳转：官方无会话级深链（antigravity:// 只用于 OAuth 回调），返回明确提示。

const ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS: u64 = 500;
/// 单轮候选行上限（与 WORKBUDDY/ZCODE_SESSION_SCAN_LIMIT_MAX 同档；全历史模式放宽）。
const ANTIGRAVITY_SESSION_SCAN_LIMIT_MAX: usize = 240;
/// conversations 库尾部采样行数（与 OpenCode 24 行口径一致），只服务预览文本。
const ANTIGRAVITY_TAIL_STEP_ROWS: usize = 24;

// ---- protobuf wire-format 裸遍历器（纯函数，无 schema 依赖） ----
// 只做「按字段号取值」这一件事：varint、长度前缀两种线型；跳过 32/64 位固定线型。
// 长度越界或线型未知时截断剩余字段——上游改字段号时取不到值返回 None，不 panic。

#[derive(Debug, Clone, PartialEq)]
enum AntigravityWireValue {
    Varint(u64),
    Bytes(Vec<u8>),
}

fn antigravity_wire_read_varint(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*cursor)?;
        *cursor += 1;
        value |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

/// 顺序扫一遍 wire 格式返回 (field, value) 序列；解析异常处截断。
fn antigravity_wire_fields(bytes: &[u8]) -> Vec<(u32, AntigravityWireValue)> {
    let mut fields = Vec::new();
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let Some(tag) = antigravity_wire_read_varint(bytes, &mut cursor) else {
            break;
        };
        let field = u32::try_from(tag >> 3).unwrap_or(0);
        if field == 0 {
            break;
        }
        match tag & 7 {
            0 => match antigravity_wire_read_varint(bytes, &mut cursor) {
                Some(value) => fields.push((field, AntigravityWireValue::Varint(value))),
                None => break,
            },
            2 => {
                let Some(length) = antigravity_wire_read_varint(bytes, &mut cursor) else {
                    break;
                };
                let Ok(length) = usize::try_from(length) else {
                    break;
                };
                let Some(end) = cursor.checked_add(length) else {
                    break;
                };
                let Some(chunk) = bytes.get(cursor..end) else {
                    break;
                };
                cursor += length;
                fields.push((field, AntigravityWireValue::Bytes(chunk.to_vec())));
            }
            5 => {
                cursor += 4;
            }
            1 => {
                cursor += 8;
            }
            _ => break,
        }
    }
    fields
}

fn antigravity_wire_first_bytes(bytes: &[u8], field: u32) -> Option<Vec<u8>> {
    antigravity_wire_fields(bytes)
        .into_iter()
        .find(|(seen_field, _)| *seen_field == field)
        .and_then(|(_, value)| match value {
            AntigravityWireValue::Bytes(chunk) => Some(chunk),
            _ => None,
        })
}

fn antigravity_wire_all_bytes(bytes: &[u8], field: u32) -> Vec<Vec<u8>> {
    antigravity_wire_fields(bytes)
        .into_iter()
        .filter(|(seen_field, _)| *seen_field == field)
        .filter_map(|(_, value)| match value {
            AntigravityWireValue::Bytes(chunk) => Some(chunk),
            _ => None,
        })
        .collect()
}

fn antigravity_wire_first_u64(bytes: &[u8], field: u32) -> Option<u64> {
    antigravity_wire_fields(bytes)
        .into_iter()
        .find(|(seen_field, _)| *seen_field == field)
        .and_then(|(_, value)| match value {
            AntigravityWireValue::Varint(value) => Some(value),
            _ => None,
        })
}

fn antigravity_wire_first_string(bytes: &[u8], field: u32) -> Option<String> {
    antigravity_wire_first_bytes(bytes, field).and_then(|chunk| String::from_utf8(chunk).ok())
}

/// steps 元数据（字段 5）里的时间戳：f1 秒 + f2 纳秒 → 毫秒。
fn antigravity_step_timestamp_ms(meta: &[u8]) -> u64 {
    let seconds = antigravity_wire_first_u64(meta, 1).unwrap_or(0);
    let nanos = antigravity_wire_first_u64(meta, 2).unwrap_or(0);
    seconds.saturating_mul(1000).saturating_add(nanos / 1_000_000)
}

// ---- steps 解析：字段号映射见任务设计记录 ----
// 14 用户轮（正文 f19.f2）、15 模型轮（正文 f20.f3*、工具调用 f20.f7*、用量 f9）、
// 132 工具调用加结果（调用名 f5.f4.f2）、17 模型报错、101 通知。

#[derive(Debug, Clone, Default)]
struct AntigravityStepTail {
    step_type: Option<u64>,
    user_text: Option<String>,
    model_text: Option<String>,
    tool_names: Vec<String>,
    ask_question_called: bool,
    content_ms: u64,
    token_input: Option<u64>,
    token_output: Option<u64>,
    token_cached: Option<u64>,
    token_thoughts: Option<u64>,
    model_enum: Option<u64>,
}

fn antigravity_parse_step_payload(payload: &[u8]) -> AntigravityStepTail {
    let mut tail = AntigravityStepTail {
        step_type: antigravity_wire_first_u64(payload, 1),
        ..AntigravityStepTail::default()
    };
    if let Some(meta) = antigravity_wire_first_bytes(payload, 5) {
        tail.content_ms = antigravity_step_timestamp_ms(&meta);
    }
    match tail.step_type {
        Some(14) => {
            if let Some(user_message) = antigravity_wire_first_bytes(payload, 19) {
                tail.user_text = antigravity_wire_first_string(&user_message, 2)
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty());
            }
        }
        Some(15) => {
            if let Some(content) = antigravity_wire_first_bytes(payload, 20) {
                let mut parts: Vec<String> = Vec::new();
                for chunk in antigravity_wire_all_bytes(&content, 3) {
                    if let Ok(text) = String::from_utf8(chunk) {
                        let text = text.trim();
                        if !text.is_empty() {
                            parts.push(text.to_string());
                        }
                    }
                }
                if !parts.is_empty() {
                    tail.model_text = Some(parts.join("\n\n"));
                }
                for call in antigravity_wire_all_bytes(&content, 7) {
                    if let Some(name) = antigravity_wire_first_string(&call, 2) {
                        let name = name.trim().to_string();
                        if name.is_empty() {
                            continue;
                        }
                        if name == "ask_question" {
                            tail.ask_question_called = true;
                        }
                        tail.tool_names.push(name);
                    }
                }
            }
            if let Some(usage) = antigravity_wire_first_bytes(payload, 9) {
                tail.model_enum = antigravity_wire_first_u64(&usage, 1);
                tail.token_input = antigravity_wire_first_u64(&usage, 2);
                tail.token_output = antigravity_wire_first_u64(&usage, 3);
                tail.token_cached = antigravity_wire_first_u64(&usage, 5);
                tail.token_thoughts = antigravity_wire_first_u64(&usage, 6);
            }
        }
        Some(132) => {
            if let Some(meta) = antigravity_wire_first_bytes(payload, 5) {
                if let Some(call) = antigravity_wire_first_bytes(&meta, 4) {
                    if let Some(name) = antigravity_wire_first_string(&call, 2) {
                        let name = name.trim().to_string();
                        if !name.is_empty() {
                            tail.tool_names.push(name);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    tail
}

// ---- 清单层 ----

/// 清单表共享列清单：候选查询与按 ID 定向查询都用它过同一个行映射器，
/// 列序错位会让定向查找静默落空（评审黑盒实证过一次）。
const ANTIGRAVITY_SUMMARY_COLUMNS: &str =
    "conversation_id, title, workspace_uris, status, last_modified_time";

#[derive(Debug, Clone)]
struct AntigravitySummaryRow {
    conversation_id: String,
    title: String,
    /// workspace_uris[0] 解码后的盘符路径（f:/x/y 形态，展示时统一转反斜杠）。
    workspace_path: Option<String>,
    /// 清单状态列原文（CASCADE_RUN_STATUS_*）。
    run_status: String,
    /// 清单 last_modified_time（UTC 文本）解析出的毫秒，正文库缺失时的兜底。
    last_modified_ms: u64,
}

fn antigravity_home_dir() -> Option<PathBuf> {
    user_home().map(|home| home.join(".gemini").join("antigravity"))
}

fn antigravity_summaries_db_path() -> Option<PathBuf> {
    antigravity_home_dir().map(|home| home.join("conversation_summaries.db"))
}

fn antigravity_conversation_db_path(conversation_id: &str) -> Option<PathBuf> {
    let id = conversation_id.trim();
    if id.is_empty() || id.contains(['/', '\\', ':']) {
        return None;
    }
    antigravity_home_dir().map(|home| home.join("conversations").join(format!("{id}.db")))
}

/// `file:///f%3A/AiProject/x` → `f:/AiProject/x`（percent 解码 + 去掉 file:/// 前缀）。
fn antigravity_decode_workspace_uri(uri: &str) -> Option<String> {
    let decoded = antigravity_percent_decode(uri);
    let rest = decoded
        .strip_prefix("file:///")
        .or_else(|| decoded.strip_prefix("file://"))?;
    let rest = rest.trim_start_matches('/');
    let rest = rest.strip_prefix("localhost/").unwrap_or(rest);
    if rest.is_empty() {
        return None;
    }
    // 盘符形态 f:/x/y 保留正斜杠，展示层统一走 workspace_path_display。
    Some(rest.to_string())
}

fn antigravity_percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = |byte: u8| {
                match byte {
                    b'0'..=b'9' => byte - b'0',
                    b'a'..=b'f' => byte - b'a' + 10,
                    b'A'..=b'F' => byte - b'A' + 10,
                    _ => 0xff,
                }
            };
            let high = hex(bytes[index + 1]);
            let low = hex(bytes[index + 2]);
            if high != 0xff && low != 0xff {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn antigravity_summary_row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<AntigravitySummaryRow> {
    let workspace_uris: Option<String> = row.get(2)?;
    let workspace_path = workspace_uris.as_deref().and_then(|uris_text| {
        serde_json::from_str::<Vec<String>>(uris_text)
            .ok()
            .and_then(|uris| uris.first().cloned())
            .and_then(|uri| antigravity_decode_workspace_uri(&uri))
    });
    let last_modified_text = row.get::<_, Option<String>>(4)?;
    Ok(AntigravitySummaryRow {
        conversation_id: row.get(0)?,
        title: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        workspace_path,
        run_status: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        last_modified_ms: last_modified_text
            .as_deref()
            .and_then(iso_timestamp_ms)
            .unwrap_or(0),
    })
}

/// 候选行 = 未被杀死、非子会话（battle/智能体分支）的行，按活跃时间倒序取前 N。
fn antigravity_candidate_rows(
    connection: &Connection,
    options: &ResolvedScanOptions,
    scan_time_ms: u64,
) -> Vec<AntigravitySummaryRow> {
    // 子会话过滤用 parent_conversation_id 判空，与 ZCode 过滤 subagent_child 同构。
    // schema 容错：清单表缺 killed / parent_conversation_id 列时（上游版本演进），
    // 按 pragma_table_info 探测实际列集拼 WHERE，缺列就不做该项过滤，不让整个
    // provider 静默为空（opencode_session_scan_select 同范式）。
    let column_exists = |column: &str| {
        connection
            .query_row(
                "select count(*) from pragma_table_info('conversation_summaries') where name = ?1",
                rusqlite::params![column],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false)
    };
    let has_killed = column_exists("killed");
    let has_parent = column_exists("parent_conversation_id");
    let mut where_clauses = Vec::new();
    if has_killed {
        where_clauses.push("coalesce(killed, 0) = 0".to_string());
    }
    if has_parent {
        where_clauses.push("coalesce(parent_conversation_id, '') = ''".to_string());
    }
    let where_sql = if where_clauses.is_empty() {
        String::new()
    } else {
        format!("where {} ", where_clauses.join(" and "))
    };
    let sql = format!(
        "select {} from conversation_summaries {}order by last_modified_time desc limit ?1",
        ANTIGRAVITY_SUMMARY_COLUMNS, where_sql
    );
    let mut statement = match connection.prepare(&sql) {
        Ok(statement) => statement,
        Err(_) => return Vec::new(),
    };
    let rows = statement
        .query_map(
            rusqlite::params![sqlite_session_scan_limit(
                options,
                ANTIGRAVITY_SESSION_SCAN_LIMIT_MAX
            ) as i64],
            antigravity_summary_row_from_sql,
        )
        .map(|mapped| mapped.filter_map(Result::ok).collect::<Vec<_>>())
        .unwrap_or_default();
    let window_ms = options.active_window_ms;
    rows.into_iter()
        .filter(|row| {
            // 活跃窗口兜底用清单时间；正文库存在时 read_..._row 会用内容时间戳覆盖。
            row.last_modified_ms == 0
                || scan_time_ms.saturating_sub(row.last_modified_ms) <= window_ms
        })
        .collect()
}

// ---- 正文层：尾部采样出预览与状态信号，全量轻扫出用量 ----

#[derive(Debug, Clone, Default)]
struct AntigravityTailSummary {
    last_user_message: Option<String>,
    last_ai_message: Option<String>,
    latest_event_ms: u64,
    ask_question_pending: bool,
}

#[derive(Debug, Clone, Default)]
struct AntigravityUsageSummary {
    user_turns: u32,
    model_calls: u32,
    tool_calls: u32,
    token_input: u64,
    token_output: u64,
    token_cached: u64,
    token_thoughts: u64,
    has_tokens: bool,
    models: Vec<String>,
    turn_timestamps_ms: Vec<u64>,
    first_event_ms: u64,
    last_event_ms: u64,
    top_tools: Vec<(String, u32)>,
}

/// 打开某个会话的 conversations 库（不存在时 None，调用方降级）。
fn antigravity_open_conversation_db(conversation_id: &str) -> Option<Connection> {
    let db_path = antigravity_conversation_db_path(conversation_id).filter(|path| path.exists())?;
    open_readonly_sqlite(&db_path, ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS)
}

/// 扫描热路径的会话摘要缓存：键是库路径，值是（db 与 -wal 的较新 mtime，摘要）。
/// 250ms 防抖的重复重扫只在文件真变过时才重读全表（WorkBuddy 的 mtime 失效预算
/// 同思路；WAL 写入只动 -wal 的 mtime，键取两者较新值）。
static ANTIGRAVITY_SUMMARY_CACHE: OnceLock<
    Mutex<HashMap<String, (u64, AntigravityTailSummary, AntigravityUsageSummary)>>,
> = OnceLock::new();

fn antigravity_db_freshness_ms(db_path: &Path) -> u64 {
    let wal_path = db_path.with_extension("db-wal");
    [db_path, &wal_path]
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .filter_map(|meta| meta.modified().ok())
        .filter_map(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .max()
        .unwrap_or(0)
}

/// 带缓存的会话摘要：文件没变（db 与 -wal 的 mtime 都没动）直接回克隆。
fn antigravity_cached_summary(
    db_path: &Path,
) -> Option<(AntigravityTailSummary, AntigravityUsageSummary)> {
    let cache = ANTIGRAVITY_SUMMARY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = path_to_string(db_path);
    let freshness = antigravity_db_freshness_ms(db_path);
    if let Ok(guard) = cache.lock() {
        if let Some((seen_freshness, tail, usage)) = guard.get(&key) {
            if *seen_freshness == freshness {
                return Some((tail.clone(), usage.clone()));
            }
        }
    }
    let connection = open_readonly_sqlite(db_path, ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS)?;
    let summary = antigravity_summarize_conversation(&connection)?;
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, (freshness, summary.0.clone(), summary.1.clone()));
    }
    Some(summary)
}

fn antigravity_cached_summary_for_id(
    conversation_id: &str,
) -> Option<(AntigravityTailSummary, AntigravityUsageSummary)> {
    let db_path = antigravity_conversation_db_path(conversation_id).filter(|path| path.exists())?;
    antigravity_cached_summary(&db_path)
}

/// 尾部采样 + 全量计数：一次顺序读 steps 表。
/// 预览文本只看最后 ANTIGRAVITY_TAIL_STEP_ROWS 行；计数与 token 走全表
/// （step_payload 是行内小 blob，全表顺序读与 WorkBuddy 全量读 JSONL 同口径）。
fn antigravity_summarize_conversation(
    connection: &Connection,
) -> Option<(AntigravityTailSummary, AntigravityUsageSummary)> {
    let mut statement = connection
        .prepare("select step_type, step_payload from steps order by idx")
        .ok()?;
    let mut rows = statement.query([]).ok()?;
    let mut tail_rows: std::collections::VecDeque<(i64, Vec<u8>)> =
        std::collections::VecDeque::with_capacity(ANTIGRAVITY_TAIL_STEP_ROWS);
    let mut usage = AntigravityUsageSummary::default();
    let mut tool_counts: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    while let Some(row) = rows.next().ok().flatten() {
        // 行级读错（NULL/类型不符）跳过该行：按行降级，不把整个会话的摘要清掉。
        let Ok(step_type) = row.get::<_, i64>(0) else {
            continue;
        };
        let Ok(payload) = row.get::<_, Vec<u8>>(1) else {
            continue;
        };
        let parsed = antigravity_parse_step_payload(&payload);
        match step_type {
            14 => {
                usage.user_turns += 1;
                if parsed.content_ms > 0 {
                    usage.turn_timestamps_ms.push(parsed.content_ms);
                }
            }
            15 => {
                usage.model_calls += 1;
                if let (Some(input), Some(output)) = (parsed.token_input, parsed.token_output) {
                    usage.token_input = usage.token_input.saturating_add(input);
                    usage.token_output = usage.token_output.saturating_add(output);
                    usage.has_tokens = true;
                }
                if let Some(cached) = parsed.token_cached {
                    usage.token_cached = usage.token_cached.saturating_add(cached);
                }
                if let Some(thoughts) = parsed.token_thoughts {
                    usage.token_thoughts = usage.token_thoughts.saturating_add(thoughts);
                }
                if let Some(model_enum) = parsed.model_enum {
                    let label = model_enum.to_string();
                    if !usage.models.contains(&label) {
                        usage.models.push(label);
                    }
                }
                if parsed.content_ms > 0 {
                    usage.turn_timestamps_ms.push(parsed.content_ms);
                }
            }
            _ => {}
        }
        for name in &parsed.tool_names {
            *tool_counts.entry(name.clone()).or_insert(0) += 1;
            usage.tool_calls += 1;
        }
        if parsed.content_ms > 0 {
            if usage.first_event_ms == 0 || parsed.content_ms < usage.first_event_ms {
                usage.first_event_ms = parsed.content_ms;
            }
            if parsed.content_ms > usage.last_event_ms {
                usage.last_event_ms = parsed.content_ms;
            }
        }
        tail_rows.push_back((step_type, payload));
        if tail_rows.len() > ANTIGRAVITY_TAIL_STEP_ROWS {
            tail_rows.pop_front();
        }
    }
    let mut top_tools: Vec<(String, u32)> = tool_counts.into_iter().collect();
    top_tools.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    top_tools.truncate(8);
    usage.top_tools = top_tools;

    // 尾部状态信号：按顺序找最后一个 ask_question 模型轮与最后一个用户轮的先后。
    let mut summary = AntigravityTailSummary::default();
    let mut last_ask_question_index: Option<usize> = None;
    let mut last_user_index: Option<usize> = None;
    for (position, (step_type, payload)) in tail_rows.iter().enumerate() {
        let parsed = antigravity_parse_step_payload(payload);
        if parsed.content_ms > summary.latest_event_ms {
            summary.latest_event_ms = parsed.content_ms;
        }
        match *step_type {
            14 => {
                last_user_index = Some(position);
                if let Some(text) = parsed.user_text {
                    summary.last_user_message = Some(text);
                }
            }
            15 => {
                if let Some(text) = parsed.model_text {
                    summary.last_ai_message = Some(text);
                }
                if parsed.ask_question_called {
                    last_ask_question_index = Some(position);
                }
            }
            _ => {}
        }
    }
    summary.ask_question_pending = match (last_ask_question_index, last_user_index) {
        (Some(ask_index), Some(user_index)) => ask_index > user_index,
        (Some(_), None) => true,
        _ => false,
    };
    Some((summary, usage))
}

fn antigravity_usage_to_session_usage(usage: &AntigravityUsageSummary) -> Option<SessionUsage> {
    if usage.user_turns == 0 && usage.model_calls == 0 && !usage.has_tokens {
        return None;
    }
    let mut turn_timestamps = usage.turn_timestamps_ms.clone();
    turn_timestamps.sort_unstable();
    Some(SessionUsage {
        total_input_tokens: Some(usage.token_input),
        cached_input_tokens: (usage.token_cached > 0).then_some(usage.token_cached),
        total_output_tokens: Some(usage.token_output),
        context_tokens: None,
        context_window_tokens: None,
        user_turns: Some(usage.user_turns),
        tool_calls: Some(usage.tool_calls),
        model_calls: Some(usage.model_calls),
        // 模型编号是 Antigravity 的内部枚举值（如 1402），官方没有公开名字表，
        // 先按原值透出，等有名字表再映射。
        models: usage.models.clone(),
        duration_ms: (usage.first_event_ms > 0)
            .then(|| usage.last_event_ms.saturating_sub(usage.first_event_ms)),
        active_duration_ms: active_duration_ms_from_timestamps(&turn_timestamps),
        cost_usd: None,
        copilot_credits: None,
    })
}

fn scan_antigravity_sessions(scan_time_ms: u64, options: &ResolvedScanOptions) -> Vec<AgentSession> {
    let Some(db_path) = antigravity_summaries_db_path().filter(|path| path.exists()) else {
        return Vec::new();
    };
    let Some(connection) =
        open_readonly_sqlite(&db_path, ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS)
    else {
        return Vec::new();
    };
    let candidate_rows = antigravity_candidate_rows(&connection, options, scan_time_ms);
    let mut sessions = Vec::new();
    for row in &candidate_rows {
        let (tail_summary, usage_summary) = antigravity_cached_summary_for_id(&row.conversation_id)
            .unwrap_or_default();
        let usage = antigravity_usage_to_session_usage(&usage_summary);
        if let Some(session) =
            read_antigravity_session_row(row, tail_summary, usage, scan_time_ms, options)
        {
            sessions.push(session);
            if sessions.len() >= options.max_sessions {
                break;
            }
        }
    }
    sessions
}

fn read_antigravity_session_row(
    row: &AntigravitySummaryRow,
    tail_summary: AntigravityTailSummary,
    usage: Option<SessionUsage>,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Option<AgentSession> {

    let workspace_path = clean_option(row.workspace_path.as_deref()).map(workspace_path_display);
    let workspace_hint = workspace_path
        .as_deref()
        .and_then(|path_text| path_segments_basename(&workspace_path_segments(path_text)))
        .unwrap_or_else(|| "Antigravity".to_string());
    let title = clean_option(Some(row.title.as_str()))
        .and_then(title_candidate_from_text)
        .or_else(|| {
            tail_summary
                .last_user_message
                .as_deref()
                .and_then(title_candidate_from_text)
        })
        .unwrap_or_else(|| fallback_session_title("Antigravity", &workspace_hint, &row.conversation_id));

    // 新鲜度与状态都用内容时间戳；清单 last_modified_time 只做正文库缺失时的兜底——
    // 状态列会滞留（本机实测 429 停掉的会话仍标 RUNNING），库行时间不可信。
    let latest_content_ms = tail_summary.latest_event_ms;
    let updated_ms = if latest_content_ms > 0 {
        latest_content_ms
    } else {
        row.last_modified_ms
    };
    if !is_active_session(updated_ms, scan_time_ms, options) {
        return None;
    }
    let running_by_status = matches!(
        row.run_status.as_str(),
        "CASCADE_RUN_STATUS_RUNNING" | "CASCADE_RUN_STATUS_BUSY" | "CASCADE_RUN_STATUS_CANCELING"
    );
    let status = if tail_summary.ask_question_pending {
        // 显式问用户才算等回复：尾部最后一个模型轮调用了 ask_question 且之后没有新用户轮。
        "waiting".to_string()
    } else if running_by_status
        && scan_time_ms.saturating_sub(updated_ms) <= STATUS_RECENT_CONTENT_WINDOW_MS
    {
        "running".to_string()
    } else {
        "idle".to_string()
    };

    let workspace_identity = build_workspace_identity(
        "antigravity",
        &row.conversation_id,
        &workspace_hint,
        workspace_path.as_deref(),
        None,
        None,
    );
    let mut todo_ids = Vec::new();
    collect_todo_ids_from_text(&title, &mut todo_ids);
    collect_todo_ids_from_text(
        tail_summary.last_user_message.as_deref().unwrap_or(""),
        &mut todo_ids,
    );
    let (last_user_message, last_user_message_truncated) =
        apply_user_preview_budget(tail_summary.last_user_message);
    let (last_ai_message, last_ai_message_truncated, last_ai_message_excerpt_kind) =
        apply_ai_preview_budget(tail_summary.last_ai_message);
    let plugin_workflow = detect_plugin_workflow_session_marker(
        "antigravity",
        &[last_user_message.as_deref(), last_ai_message.as_deref()],
    );
    let message_count = usage
        .as_ref()
        .map(|usage| usage.user_turns.unwrap_or(0) + usage.model_calls.unwrap_or(0))
        .unwrap_or(0);

    Some(AgentSession {
        id: format!("antigravity:{}", row.conversation_id),
        provider: "antigravity".to_string(),
        provider_label: "AG".to_string(),
        title,
        workspace: workspace_identity.name.clone(),
        workspace_path,
        workspace_key: workspace_identity.key,
        workspace_name: workspace_identity.name,
        workspace_label: workspace_identity.label,
        workspace_group: workspace_identity.group,
        workspace_discriminator: workspace_identity.discriminator,
        session_path: antigravity_conversation_db_path(&row.conversation_id)
            .map(|path| path_to_string(&path)),
        session_resource: None,
        status,
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        message_count,
        last_user_message,
        last_user_message_truncated,
        last_ai_message,
        last_ai_message_truncated,
        last_ai_message_excerpt_kind,
        branch: None,
        todo_ids,
        plugin_workflow,
        usage,
    })
}

/// CLI 的定向兜底：按会话 ID 直查清单行（含窗口外行），全历史口径映射。
fn lookup_antigravity_session_by_key(scan_time_ms: u64, key: &str) -> Option<AgentSession> {
    let conversation_id = key.trim();
    if conversation_id.is_empty() {
        return None;
    }
    let db_path = antigravity_summaries_db_path().filter(|path| path.exists())?;
    let connection = open_readonly_sqlite(&db_path, ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS)?;
    let mut statement = connection
        .prepare(&format!(
            "select {} from conversation_summaries where conversation_id = ?1",
            ANTIGRAVITY_SUMMARY_COLUMNS
        ))
        .ok()?;
    let row = statement
        .query_row(
            rusqlite::params![conversation_id],
            antigravity_summary_row_from_sql,
        )
        .ok()?;
    let (tail_summary, usage_summary) =
        antigravity_cached_summary_for_id(&row.conversation_id).unwrap_or_default();
    read_antigravity_session_row(
        &row,
        tail_summary,
        antigravity_usage_to_session_usage(&usage_summary),
        scan_time_ms,
        &full_history_resolved_options(),
    )
}

/// 悬停懒加载：从 conversations 库直接出用量与工具计数（不落 JSONL 缓存体系）。
fn antigravity_usage_detail(conversation_id: &str) -> SessionUsageDetail {
    let detail = antigravity_cached_summary_for_id(conversation_id)
        .map(|(_, usage)| SessionUsageDetail {
            usage: antigravity_usage_to_session_usage(&usage),
            top_tools: usage
                .top_tools
                .into_iter()
                .map(|(name, count)| UsageToolCount { name, count })
                .collect(),
        });
    detail.unwrap_or(SessionUsageDetail {
        usage: None,
        top_tools: Vec::new(),
    })
}

fn open_antigravity_session(session: &OpenSessionRequest) -> Result<(), String> {
    let _ = raw_request_session_id(session.id.as_deref());
    let _ = clean_option(session.workspace_path.as_deref());
    // 跳转暂不实现：antigravity:// 协议只用于 OAuth 登录回调，官方无会话级深链
    // （社区实测按会话 ID 拼深链打不开）。扫描/悬浮预览/接续导出不受影响。
    Err("Antigravity session jump is not supported yet: 官方暂无会话级深链；悬浮预览与接续上下文导出可用".to_string())
}

/// 接续来源：整个会话解码成 Markdown 落 handoff-sources\antigravity\（ZCode 同款强口径——
/// 正文库是 protobuf 二进制，不能像 WorkBuddy 那样直接给原始文件路径）。
fn prepare_antigravity_handoff_source_context(
    request: &HandoffSourceContextRequest,
) -> Result<HandoffSourceContext, String> {
    let session_id = raw_request_session_id(request.id.as_deref())
        .map(str::to_string)
        .ok_or_else(|| "Missing Antigravity source session id".to_string())?;
    let connection = antigravity_open_conversation_db(&session_id)
        .ok_or_else(|| format!("Antigravity conversation database not found for {session_id}"))?;
    let (messages, latest_ms) = antigravity_collect_handoff_messages(&connection)?;
    let markdown = render_antigravity_handoff_markdown(
        &session_id,
        clean_option(request.title.as_deref()),
        clean_option(request.workspace_path.as_deref()),
        &messages,
    );
    let timestamp_ms = if latest_ms > 0 {
        latest_ms
    } else {
        current_time_ms()
    };
    let path = write_handoff_source_markdown("antigravity", &session_id, timestamp_ms, &markdown)?;
    let inline_summary = handoff_inline_summary("Antigravity", &session_id, &messages);
    Ok(HandoffSourceContext {
        provider: "antigravity".to_string(),
        session_id: Some(session_id),
        primary_source_file: Some(path_to_cli_string(&path)),
        inline_summary,
        message_count: messages.len() as u32,
        warning: None,
    })
}

/// 全量读 steps 解码成接续转写（用户/AI 轮正文 + 工具调用名），
/// 返回消息列表与最后内容时间戳。Connection 由调用方注入（测试用内存库）。
fn antigravity_collect_handoff_messages(
    connection: &Connection,
) -> Result<(Vec<HandoffTranscriptMessage>, u64), String> {
    let mut statement = connection
        .prepare("select step_type, step_payload from steps order by idx")
        .map_err(|error| format!("Failed to prepare Antigravity steps query: {}", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| format!("Failed to read Antigravity steps: {}", error))?;

    let mut messages: Vec<HandoffTranscriptMessage> = Vec::new();
    let mut latest_ms = 0u64;
    while let Some(row) = rows.next().map_err(|error| {
        format!("Failed to advance Antigravity steps cursor: {}", error)
    })? {
        let step_type: i64 = row.get(0).map_err(|error| {
            format!("Failed to read Antigravity step type: {}", error)
        })?;
        let payload: Vec<u8> = row.get(1).map_err(|error| {
            format!("Failed to read Antigravity step payload: {}", error)
        })?;
        let parsed = antigravity_parse_step_payload(&payload);
        latest_ms = latest_ms.max(parsed.content_ms);
        match step_type {
            14 => {
                if let Some(text) = parsed.user_text {
                    messages.push(HandoffTranscriptMessage {
                        id: format!("step-{}", messages.len()),
                        role: "user".to_string(),
                        time_ms: parsed.content_ms,
                        parts: vec![HandoffTranscriptPart {
                            label: "text".to_string(),
                            text,
                        }],
                    });
                }
            }
            15 => {
                let mut parts = Vec::new();
                if let Some(text) = parsed.model_text {
                    parts.push(HandoffTranscriptPart {
                        label: "text".to_string(),
                        text,
                    });
                }
                for name in parsed.tool_names {
                    parts.push(HandoffTranscriptPart {
                        label: "tool".to_string(),
                        text: name,
                    });
                }
                if !parts.is_empty() {
                    messages.push(HandoffTranscriptMessage {
                        id: format!("step-{}", messages.len()),
                        role: "assistant".to_string(),
                        time_ms: parsed.content_ms,
                        parts,
                    });
                }
            }
            _ => {}
        }
    }

    Ok((messages, latest_ms))
}

fn render_antigravity_handoff_markdown(
    session_id: &str,
    title: Option<&str>,
    workspace: Option<&str>,
    messages: &[HandoffTranscriptMessage],
) -> String {
    let mut markdown = String::from("# Antigravity source session export\n\n");
    markdown.push_str(&format!("- Session ID: {}\n", session_id));
    if let Some(title) = title {
        markdown.push_str(&format!("- Title: {}\n", title));
    }
    if let Some(workspace) = workspace {
        markdown.push_str(&format!("- Workspace: {}\n", workspace));
    }
    markdown.push_str(&format!("- Exported messages: {}\n\n", messages.len()));
    markdown.push_str("## Transcript\n\n");
    for message in messages {
        let heading = if message.role == "user" {
            "User"
        } else {
            "Assistant"
        };
        markdown.push_str(&format!("### {} ({})\n\n", heading, message.id));
        for part in &message.parts {
            if part.label == "text" {
                markdown.push_str(&part.text);
                markdown.push_str("\n\n");
            } else {
                markdown.push_str(&format!("- tool call: {}\n", part.text));
            }
        }
    }
    markdown
}

/// Antigravity 打包：conversations\<id>.db 原件 + 清单行 NDJSON 落 raw/antigravity/。
fn antigravity_package_entries(
    request: &HandoffSourceContextRequest,
) -> Result<Vec<SessionPackageEntry>, String> {
    let key = package_session_key(request, "antigravity")?;
    let conversation_db = antigravity_conversation_db_path(&key)
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "Antigravity conversation database not found for {key} under ~/.gemini/antigravity/conversations"
            )
        })?;
    let mut entries = vec![SessionPackageEntry {
        zip_path: format!("raw/antigravity/{key}.db"),
        source_path: Some(path_to_string(&conversation_db)),
        source_kind: "file",
        payload: SessionPackagePayload::File(conversation_db),
    }];
    if let Some(summaries_db) = antigravity_summaries_db_path().filter(|path| path.exists()) {
        if let Some(connection) =
            open_readonly_sqlite(&summaries_db, ANTIGRAVITY_SQLITE_BUSY_TIMEOUT_MS)
        {
            if let Some(entry) = antigravity_package_summary_entry(&connection, &summaries_db, &key)
            {
                entries.push(entry);
            }
        }
    }
    Ok(entries)
}

/// 打包里的清单行快照：conversation_summaries 表的行导出成 JSON。
fn antigravity_package_summary_entry(
    connection: &Connection,
    summaries_db: &Path,
    key: &str,
) -> Option<SessionPackageEntry> {
    let mut statement = connection
        .prepare(
            "select conversation_id, title, workspace_uris, status, killed, \
                    last_modified_time, step_count, project_id, not_fully_idle \
             from conversation_summaries where conversation_id = ?1",
        )
        .ok()?;
    let row = statement
        .query_row(rusqlite::params![key], |row| {
            Ok(serde_json::json!({
                "conversationId": row.get::<_, String>(0)?,
                "title": row.get::<_, Option<String>>(1)?,
                "workspaceUris": row.get::<_, Option<String>>(2)?,
                "status": row.get::<_, Option<String>>(3)?,
                "killed": row.get::<_, Option<i64>>(4)?,
                "lastModifiedTime": row.get::<_, Option<String>>(5)?,
                "stepCount": row.get::<_, Option<i64>>(6)?,
                "projectId": row.get::<_, Option<String>>(7)?,
                "notFullyIdle": row.get::<_, Option<i64>>(8)?,
            })
            .to_string())
        })
        .ok()?;
    Some(SessionPackageEntry {
        zip_path: format!("raw/antigravity/{key}-summary.json"),
        source_path: Some(path_to_string(summaries_db)),
        source_kind: "generated",
        payload: SessionPackagePayload::Bytes(row.into_bytes()),
    })
}

// ===================== ZCode 会话 AI 建议 =====================

/// 全自动作答的护栏常量（零配置，设计 v2 拍板不进设置面板）。
const AUTO_ANSWER_HOURLY_LIMIT: u32 = 6;
const AUTO_ANSWER_WAIT_SECS: u64 = 20;
/// 无头生成一轮的超时。实测 ZCode 一轮约 20-60 秒，给足三分钟。
const ZCODE_GENERATE_TIMEOUT_SECS: u64 = 180;

// ===================== 自动回复（会话停止工作后自动回一句） =====================

/// 自动回复的护栏常量。与自动作答相互独立：自动作答只在 ZCode 的
/// 结构化选项里挑一个，自动回复是把生成出来的建议原文发回会话。
/// 每小时上限取 6，与自动作答同量级——这是「代替用户说话」，必须可预期。
const AUTO_REPLY_HOURLY_LIMIT: u32 = 6;
/// 自动回复的会话级冷却。生成一轮通常 10-60 秒，冷却给到 2 分钟，
/// 避免会话在 idle 边缘抖动时反复生成、反复发消息。
const AUTO_REPLY_COOLDOWN_MS: u64 = 2 * 60 * 1000;
/// 自动回复要求会话真的「停过工」：running 或 waiting 转 idle 才算。
/// 冷启动首见的 idle 不算——那不是「刚干完活」，是程序刚开机。
fn auto_reply_trigger_for(prev_status: Option<&str>, cur_status: &str) -> bool {
    if cur_status != "idle" {
        return false;
    }
    matches!(prev_status, Some("running") | Some("waiting"))
}

/// 自动回复的发送判定（纯函数，便于单测）。
/// 护栏与自动作答同构：每小时上限 + 会话冷却 + 熔断后需要用户手动发过一次。
struct AutoReplyDecision {
    allowed: bool,
    /// 不允许时的原因，写进审计便于排查。
    reason: String,
    /// 冷却未满时还需等多久（毫秒）。None 表示无需等待。
    wait_remaining_ms: Option<u64>,
}

fn auto_reply_decision(
    now_ms: u64,
    cooldown_ms: u64,
    last_sent_ms: Option<u64>,
    sent_times_last_hour: &[u64],
    manual_sent_since_fuse: bool,
    repeated_same_reply: bool,
) -> AutoReplyDecision {
    let denied = |reason: &str, wait: Option<u64>| AutoReplyDecision {
        allowed: false,
        reason: reason.to_string(),
        wait_remaining_ms: wait,
    };
    let in_hour = sent_times_last_hour
        .iter()
        .filter(|&&at| now_ms.saturating_sub(at) < 3_600_000)
        .count();
    if in_hour as u32 >= AUTO_REPLY_HOURLY_LIMIT {
        return denied("超过每小时预算", None);
    }
    if let Some(last) = last_sent_ms {
        let elapsed = now_ms.saturating_sub(last);
        if elapsed < cooldown_ms {
            return denied("冷却未满", Some(cooldown_ms - elapsed));
        }
    }
    // 连续两次发同样的内容视为程序在原地打转（模型没听进去），
    // 熔断后需要用户手动发一条才恢复。
    if repeated_same_reply && !manual_sent_since_fuse {
        return denied("连续两次同回复，已熔断", None);
    }
    AutoReplyDecision {
        allowed: true,
        reason: "通过".to_string(),
        wait_remaining_ms: None,
    }
}

/// 一条挂在会话卡片上的建议。text 为给用户看的下一句；options 存在时
/// 表示该会话有结构化待选问题，text 必须是其中一个选项的原文。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSuggestion {
    pub session_id: String,
    pub provider: String,
    pub text: String,
    /// 结构化待选问题的问题文本（有选项时才有）。
    pub question: Option<String>,
    pub options: Option<Vec<String>>,
    /// 生成建议时会话最后一条消息的 id，用于防陈旧校验。
    pub fingerprint: String,
    /// 实际「想出这句话」的引擎，跨引擎生成时与 provider 不同。
    /// 界面用它标注建议来源，避免用户以为是自己 agent 的模型产出的。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_label: Option<String>,
    pub created_at_ms: u64,
}

/// 送进提示词的会话上下文。
#[derive(Debug, Clone, Default)]
pub struct SuggestionContext {
    pub workspace_path: String,
    /// (角色, 文本)，角色为 "user" 或 "assistant"，按时间序。
    pub turns: Vec<(String, String)>,
    pub question: Option<PendingQuestion>,
    /// 会话最后一条消息的 id，即建议的指纹。
    pub fingerprint: String,
}

#[derive(Debug, Clone, Default)]
pub struct PendingQuestion {
    pub question: String,
    pub options: Vec<String>,
}

/// 触发原因。对齐官方 Composer Predictions 的 live / catch_up 两类，
/// 另保留 AgentWatcher 原有的 waiting（等审批 / AskUserQuestion 选项）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuggestionTrigger {
    /// turn 跑完、会话转 idle：官方 live，采样率 1.0。
    Live,
    /// 会话从扫描结果消失后重新出现（切回旧会话）：官方 catch_up，采样率 0.5。
    CatchUp,
    /// 等待用户审批或选项：AgentWatcher 原有语义，不采样。
    Waiting,
}

impl SuggestionTrigger {
    fn sample_rate(self) -> f64 {
        match self {
            SuggestionTrigger::Live | SuggestionTrigger::Waiting => SUGGESTION_LIVE_SAMPLE_RATE,
            SuggestionTrigger::CatchUp => SUGGESTION_CATCH_UP_SAMPLE_RATE,
        }
    }
}

/// 纯状态转换判定（不含时间新鲜度）。
/// 关键语义（2026-11-09 对齐官方后修正）：官方在「turn 完成、会话转 idle」时预测下一句，
/// 而不是只在等审批时预测；旧实现只认 waiting，导致绝大多数正常结束的会话永不出建议。
fn suggestion_status_transition(
    prev_status: Option<&str>,
    cur_status: &str,
    was_known: bool,
) -> Option<SuggestionTrigger> {
    match cur_status {
        "waiting" => (prev_status != Some("waiting")).then_some(SuggestionTrigger::Waiting),
        "idle" => match prev_status {
            Some("running") | Some("waiting") => Some(SuggestionTrigger::Live),
            // 曾见过、本轮重新出现：按 catch_up 采样。首见的 idle 不触发。
            None if was_known => Some(SuggestionTrigger::CatchUp),
            _ => None,
        },
        _ => None,
    }
}

/// 管线用的完整判定：状态转换 + 时间新鲜度。
/// 只有最近 SUGGESTION_LIVE_RECENCY_MS 内有内容更新的会话才可能是「刚跑完一轮」；
/// 冷启动首见的 idle 会话一律不触发，避免对全部历史会话刷模型调用。
fn suggestion_trigger_for(
    prev_status: Option<&str>,
    cur_status: &str,
    was_known: bool,
    updated_ms: u64,
    now_ms: u64,
) -> Option<SuggestionTrigger> {
    if (cur_status == "idle" || cur_status == "waiting")
        && now_ms.saturating_sub(updated_ms) > SUGGESTION_LIVE_RECENCY_MS
    {
        return None;
    }
    suggestion_status_transition(prev_status, cur_status, was_known)
}

/// 确定性采样：基于 session_id 与分钟级时间片做 FNV-1a 风格哈希，
/// 不引入随机数依赖，且同一会话在同一分钟内结果稳定（便于测试与排查）。
fn suggestion_sample_allowed(session_id: &str, rate: f64, now_ms: u64) -> bool {
    if rate >= 1.0 {
        return true;
    }
    if rate <= 0.0 {
        return false;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let salt = (now_ms / 60_000).to_string();
    for byte in session_id.as_bytes().iter().chain(salt.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % 10_000) as f64 / 10_000.0 < rate
}

/// 官方资格校验的本地子集：非 openai provider、plan 模式、黑名单模型一律放弃。
fn suggestion_eligibility(
    model_provider: Option<&str>,
    model: Option<&str>,
    plan_mode: bool,
) -> Result<(), &'static str> {
    if plan_mode {
        return Err("plan 模式不生成建议");
    }
    if let Some(provider) = model_provider {
        if !provider.is_empty() && !provider.eq_ignore_ascii_case("openai") {
            return Err("非 openai provider 不生成建议");
        }
    }
    if let Some(model) = model {
        if SUGGESTION_UNSUPPORTED_MODELS
            .iter()
            .any(|blocked| model.eq_ignore_ascii_case(blocked))
        {
            return Err("模型在 unsupported_models 黑名单内");
        }
    }
    Ok(())
}

const SUGGESTION_MAX_CHARS: usize = 120;

/// 组装提示词。avoid 用于「换一个」：带着上一条建议要求避开。
fn build_suggestion_prompt(context: &SuggestionContext, avoid: Option<&str>) -> String {
    let mut prompt = String::new();
    prompt.push_str("这是一条由 AgentWatcher 应用发起的请求，用于生成给用户看的下一句建议。这不是用户本人写的消息。\n");
    prompt.push_str("建议会显示在会话卡片上，用户可以采用、修改或忽略；不会自动发送。\n");
    prompt.push_str("根据下面的对话上下文，预测这位用户接下来最可能发送的一条消息。用整个上下文理解用户当前的意图和最近一轮交流；选择最能延续这个意图的具体动作和具体对象，不要给泛泛的通用跟进；用用户自己的口吻自然表达，保留必要的约束要求；即使多个续法都说得通，也选依据最扎实的那一个；对措辞或细节不确定不是返回 null 的理由，只有上下文完全没有可依据的下一步时才返回 null。\n");
    if context.question.is_some() {
        prompt.push_str("本次上下文带「待选问题与选项」，suggestion 必须原样使用其中一个选项的文本。\n");
    }
    if let Some(avoid) = avoid {
        prompt.push_str(&format!("避开这条已经给过的建议：{avoid}，给出不同的下一步。\n"));
    }
    prompt.push_str("suggestion 恰好是一条自然的用户消息，一行，不超过 120 个字，或为 null。不要给备选，不要解释。\n");
    prompt.push_str("只输出符合这个格式的 JSON：{\"suggestion\": string|null}\n\n");
    if !context.workspace_path.is_empty() {
        prompt.push_str(&format!("工作区：{}\n", context.workspace_path));
    }
    if let Some(question) = &context.question {
        prompt.push_str("\n待选问题与选项：\n");
        prompt.push_str(&format!("问题：{}\n", question.question));
        for option in &question.options {
            prompt.push_str(&format!("- {option}\n"));
        }
    }
    prompt.push_str("\n对话上下文（最近若干轮）：\n");
    for (role, text) in &context.turns {
        prompt.push_str(&format!("{role}: {text}\n"));
    }
    prompt
}

/// 解析模型输出的最终文本，抽取 {"suggestion": string|null}。
/// null、解析失败、空串、超过 max_chars 一律返回 None（不出建议）。
fn parse_suggestion_response(body: &str, max_chars: usize) -> Option<String> {
    let mut trimmed = body.trim();
    // 宽容一层 markdown 代码围栏，真实模型输出常带。
    if let Some(stripped) = trimmed.strip_prefix("```") {
        trimmed = stripped.trim_start_matches("json").trim_start();
        if let Some(without_suffix) = trimmed.strip_suffix("```") {
            trimmed = without_suffix.trim();
        }
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let text = value.get("suggestion")?.as_str()?.trim();
    if text.is_empty() || text.chars().count() > max_chars {
        return None;
    }
    Some(text.to_string())
}

/// 建议是否仍然新鲜：指纹与会话当前最后一条消息 id 一致才算数。
fn suggestion_fingerprint_valid(suggestion: &SessionSuggestion, current_fingerprint: &str) -> bool {
    !suggestion.fingerprint.is_empty() && suggestion.fingerprint == current_fingerprint
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoAnswerDecision {
    pub allowed: bool,
    pub reason: String,
}

/// 全自动作答的纯判定：设置、待选项、等待时长、每小时预算、连续同答案熔断、
/// 建议必须命中选项集，全部满足才放行。
///
/// last_two_answers 是该会话最近两次自动答案（旧在前），连续两次相同即熔断，
/// manual_sent_since_fuse 为真表示熔断后用户手动发过一条，解除熔断；
/// auto_answers_last_hour 是该会话最近一小时的自动作答时间戳（毫秒）。
#[allow(clippy::too_many_arguments)]
fn auto_answer_decision(
    waiting_ms: u64,
    suggestion_text: &str,
    options: &[String],
    last_two_answers: &[String],
    manual_sent_since_fuse: bool,
    auto_answers_last_hour: &[u64],
    now_ms: u64,
) -> AutoAnswerDecision {
    let denied = |reason: &str| AutoAnswerDecision {
        allowed: false,
        reason: reason.to_string(),
    };
    if options.is_empty() {
        return denied("没有结构化待选项");
    }
    if waiting_ms < AUTO_ANSWER_WAIT_SECS * 1_000 {
        return denied("等待时长未到");
    }
    let in_hour = auto_answers_last_hour
        .iter()
        .filter(|&&at| now_ms.saturating_sub(at) < 3_600_000)
        .count();
    if in_hour as u32 >= AUTO_ANSWER_HOURLY_LIMIT {
        return denied("超过每小时预算");
    }
    let fused = last_two_answers.len() >= 2
        && last_two_answers[last_two_answers.len() - 1] == last_two_answers[last_two_answers.len() - 2];
    if fused && !manual_sent_since_fuse {
        return denied("连续两次同答案，已熔断");
    }
    if !options.iter().any(|option| option == suggestion_text) {
        return denied("建议不在选项集里");
    }
    AutoAnswerDecision {
        allowed: true,
        reason: "通过".to_string(),
    }
}

/// 审计日志一行：JSON，字段齐全，追加写入 auto-answers/audit.jsonl。
fn auto_answer_audit_line(
    now_ms: u64,
    session_id: &str,
    question: &str,
    options: &[String],
    chosen: &str,
    outcome: &str,
) -> String {
    serde_json::json!({
        "atMs": now_ms,
        "sessionId": session_id,
        "question": question,
        "options": options,
        "chosen": chosen,
        "outcome": outcome,
    })
    .to_string()
}

// ---- 扫描挂接与运行时状态 ----

const SUGGESTIONS_EVENT: &str = "agentwatcher-suggestions-updated";
/// 生成失败也要通知界面：regenerate_suggestion 是 fire-and-forget，
/// 没有这个事件，跨引擎读不到转写时用户只会觉得「点了没反应」。
const SUGGESTION_FAILED_EVENT: &str = "agentwatcher-suggestion-failed";
const SUGGESTION_MAX_TURNS: usize = 4;
const SUGGESTION_TURN_CHAR_BUDGET: usize = 300;
/// 提示词版本号：对齐官方「服务端下发 + 版本化」的做法，本地固定版本串，
/// 写进遥测后可按版本比较接受率（报告 §5、§7）。
const SUGGESTION_PROMPT_VERSION: &str = "v5-agentwatcher-1";
/// 官方 thread/sample 的 SAMPLE_TIMEOUT = 30s；本地 CLI 冷启动略慢，
/// 留 15s 余量（实测端到端 16-17s）。
const CODEX_SUGGESTION_TIMEOUT_SECS: u64 = 45;
/// 官方 live_sample_rate / catch_up_sample_rate（服务端下发，本地取默认值）。
const SUGGESTION_LIVE_SAMPLE_RATE: f64 = 1.0;
const SUGGESTION_CATCH_UP_SAMPLE_RATE: f64 = 0.5;
/// 护栏：只对最近 5 分钟内有内容更新的会话做「turn 完成」触发，
/// 冷启动首见的 idle 会话一律不触发，避免对全部历史会话刷模型。
const SUGGESTION_LIVE_RECENCY_MS: u64 = 5 * 60 * 1000;
/// 同一会话自动生成冷却，避免快速连续扫描反复调用。
const SUGGESTION_AUTO_COOLDOWN_MS: u64 = 2 * 60 * 1000;
/// 单轮扫描最多起几个生成任务（官方也允许 composer 主动跳过预测）。
const SUGGESTION_MAX_SPAWNS_PER_SCAN: usize = 2;
/// 官方 unsupported_models 的本地子集：命中即放弃生成（可按需扩充）。
const SUGGESTION_UNSUPPORTED_MODELS: &[&str] = &[
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
    "gpt-5.5",
];

#[derive(Default)]
struct SuggestionRuntime {
    /// 打开了「自动作答此会话的选项」的会话。
    auto_enabled_sessions: HashSet<String>,
    /// 上一次扫描时各会话的状态。
    last_statuses: HashMap<String, String>,
    /// 至少见过一次的会话；首见的 idle 会话不触发生成（防冷启动全量刷）。
    known_sessions: HashSet<String>,
    /// 每个会话上次自动生成的时间戳，用于冷却。
    last_generation_ms: HashMap<String, u64>,
    /// 正在生成建议的会话，防止重复触发。
    in_flight: HashSet<String>,
    /// 每个会话当前有效的建议（发送前做防陈旧校验用）。
    current: HashMap<String, SessionSuggestion>,
    /// 每个会话已经「换一个」的次数与要避开的上一条建议。
    regen_counts: HashMap<String, u32>,
    last_avoid: HashMap<String, String>,
    /// 会话首见 waiting 的时间戳（毫秒），全自动作答的等待时长从这里算。
    waiting_since: HashMap<String, u64>,
    /// 每个会话的自动作答时间戳与最近两次自动答案（熔断判定用）。
    auto_answer_times: HashMap<String, Vec<u64>>,
    auto_last_two: HashMap<String, Vec<String>>,
    /// 熔断后用户是否手动发过一条。
    manual_sent_since_fuse: HashMap<String, bool>,
    /// 打开了「自动回复此会话」的会话（会话停止工作后自动生成并发送）。
    auto_reply_sessions: HashSet<String>,
    /// 自动回复的发送时间戳（每会话），用于冷却与每小时上限判定。
    auto_reply_times: HashMap<String, Vec<u64>>,
    /// 自动回复后是否需要用户手动发过一条才恢复（熔断复位）。
    auto_reply_manual_since_fuse: HashMap<String, bool>,
    /// 自动回复已派发的会话，避免同一次转 idle 重复派发。
    auto_reply_dispatched: HashSet<String>,
}

static SUGGESTION_RUNTIME: OnceLock<Mutex<SuggestionRuntime>> = OnceLock::new();

fn suggestion_runtime() -> &'static Mutex<SuggestionRuntime> {
    SUGGESTION_RUNTIME.get_or_init(|| Mutex::new(SuggestionRuntime::default()))
}

/// 扫描完成后跑一次：更新状态快照，对新结束一轮的会话生成建议。
/// 生成在独立线程里做，不阻塞扫描返回。
///
/// 2026-11-09 对齐官方 Composer Predictions：主触发是「turn 完成 → idle」（live），
/// 会话重新出现按 catch_up 采样，waiting 仍保留给审批 / AskUserQuestion 选项场景。
/// 护栏：时间新鲜度、每会话冷却、单轮生成上限、确定性采样，防止冷启动刷模型。
#[cfg(feature = "gui")]
fn maybe_run_suggestion_pipeline(app: &tauri::AppHandle, sessions: &[AgentSession]) {
    let managed_sessions = workflow::active_session_ids();
    let now_ms = current_time_ms();
    let mut spawns: Vec<(String, Option<String>)> = Vec::new();
    let mut auto_reply_spawns: Vec<String> = Vec::new();
    // 冷却未满的会话：记下剩余等待，到点后再派发。
    let mut auto_reply_delayed: Vec<(String, u64)> = Vec::new();
    {
        let Ok(mut runtime) = suggestion_runtime().lock() else {
            return;
        };
        let mut seen: HashSet<&str> = HashSet::new();
        for session in sessions {
            if managed_sessions.contains(&session.id) {
                runtime.auto_reply_sessions.remove(&session.id);
                continue;
            }
            // 状态跟踪覆盖所有支持发送的 provider：自动回复要在 opencode 等
            // 会话上识别「running/waiting → idle」这个转 idle 的瞬间。
            // 但建议的自动生成（无脑刷模型）仍然只对 zcode/codex 生效。
            if !auto_reply_supported_provider(&session.provider) {
                continue;
            }
            seen.insert(session.id.as_str());
            let prev = runtime.last_statuses.get(&session.id).cloned();
            let was_known = runtime.known_sessions.contains(&session.id);
            runtime.last_statuses.insert(session.id.clone(), session.status.clone());
            runtime.known_sessions.insert(session.id.clone());
            if session.status == "waiting" {
                if prev.as_deref() != Some("waiting") {
                    runtime.waiting_since.entry(session.id.clone()).or_insert(now_ms);
                }
            } else {
                runtime.waiting_since.remove(&session.id);
            }

            // ---- 自动回复：会话停下工作就替用户回一句 ----
            // 与建议生成完全独立：只有用户显式开启该开关的会话才走这条路，
            // 且触发条件是「确实干过活才停下」，不看建议管线的采样与冷却。
            let auto_reply_on = runtime.auto_reply_sessions.contains(&session.id);
            if auto_reply_on && auto_reply_trigger_for(prev.as_deref(), session.status.as_str()) {
                if runtime.auto_reply_dispatched.contains(&session.id) {
                    continue;
                }
                let times = runtime
                    .auto_reply_times
                    .get(&session.id)
                    .cloned()
                    .unwrap_or_default();
                let last_sent = times.last().copied();
                let decision = auto_reply_decision(
                    now_ms,
                    AUTO_REPLY_COOLDOWN_MS,
                    last_sent,
                    &times,
                    runtime
                        .auto_reply_manual_since_fuse
                        .get(&session.id)
                        .copied()
                        .unwrap_or(false),
                    false,
                );
                if !decision.allowed {
                    // 冷却未满不算拒绝：记下剩余时间，等冷却到了再发。
                    // 这样用户开了自动回复就不用盯着「刚好错过冷却窗口」。
                    if let Some(remaining) = decision.wait_remaining_ms {
                        auto_reply_delayed.push((session.id.clone(), remaining));
                        runtime.auto_reply_dispatched.insert(session.id.clone());
                    } else {
                        eprintln!("auto reply: 跳过 {}（{}）", session.id, decision.reason);
                    }
                    continue;
                }
                runtime.auto_reply_dispatched.insert(session.id.clone());
                auto_reply_spawns.push(session.id.clone());
                continue;
            }
            if !auto_reply_on {
                runtime.auto_reply_dispatched.remove(&session.id);
            }

            // ---- 建议生成：只在 zcode/codex 上自动触发 ----
            if session.provider != "zcode" && session.provider != "codex" {
                continue;
            }
            let Some(trigger) = suggestion_trigger_for(
                prev.as_deref(),
                session.status.as_str(),
                was_known,
                session.updated_ms,
                now_ms,
            ) else {
                continue;
            };
            if runtime.in_flight.contains(&session.id) {
                continue;
            }
            if let Some(last) = runtime.last_generation_ms.get(&session.id) {
                if now_ms.saturating_sub(*last) < SUGGESTION_AUTO_COOLDOWN_MS {
                    continue;
                }
            }
            if !suggestion_sample_allowed(&session.id, trigger.sample_rate(), now_ms) {
                eprintln!("suggestion pipeline: 采样跳过 {}", session.id);
                continue;
            }
            if spawns.len() >= SUGGESTION_MAX_SPAWNS_PER_SCAN {
                eprintln!("suggestion pipeline: 达到单轮上限，跳过 {}", session.id);
                continue;
            }
            runtime.in_flight.insert(session.id.clone());
            runtime.last_generation_ms.insert(session.id.clone(), now_ms);
            let avoid = runtime.last_avoid.get(&session.id).cloned();
            spawns.push((session.id.clone(), avoid));
        }
        // 本轮没出现的会话从状态快照里清掉；known_sessions 保留，
        // 这样会话重新出现时能识别为 catch_up 而不是冷启动首见。
        runtime
            .last_statuses
            .retain(|session_id, _| seen.contains(session_id.as_str()));
        runtime.waiting_since.retain(|session_id, _| seen.contains(session_id.as_str()));
    }
    if !spawns.is_empty() {
        eprintln!("suggestion pipeline: {} spawn", spawns.len());
    }
    for (session_id, avoid) in spawns {
        spawn_suggestion_generation(app.clone(), session_id, avoid);
    }
    for session_id in auto_reply_spawns {
        spawn_auto_reply(app.clone(), session_id);
    }
    for (session_id, remaining_ms) in auto_reply_delayed {
        spawn_auto_reply_delayed(app.clone(), session_id, remaining_ms);
    }
}

/// 按 session 所属 agent 路由生成器：新增 provider 只需在这里加一支，
/// 未接线的 provider 明确放弃，不误用别的 agent 的引擎。
/// pub 供 agentwatcher-cli 的 suggest 子命令复用，命令行与 GUI 走同一条链路。
pub fn generate_suggestion_for_session(
    session_id: &str,
    avoid: Option<&str>,
) -> Option<SessionSuggestion> {
    generate_suggestion_for_session_with(session_id, avoid, &SuggestionEngineOptions::default())
}

/// 同上，但允许显式指定引擎的模型与推理档（命令行验收、后续服务端下发参数都走这里）。
pub fn generate_suggestion_for_session_with(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
) -> Option<SessionSuggestion> {
    let own_provider = session_provider_key(session_id);
    // 显式指定「用 Codex 生成」且源会话不是 Codex：走跨引擎路径。
    // Codex 会话指定 Codex 就是默认行为，直接落回原路由，避免多绕一层。
    if options.via == SuggestionVia::Codex && own_provider != "codex" {
        return generate_cross_agent_codex_suggestion(session_id, avoid, options);
    }
    if codex_session_key(session_id).is_some()
        && (session_id.starts_with("codex:") || session_id.starts_with("codex://"))
    {
        generate_codex_suggestion(session_id, avoid, options)
    } else if session_id.starts_with("zcode:") {
        // ZCode 走自己的无头会话，模型与档位沿用用户 ZCode 配置。
        generate_zcode_suggestion(session_id, avoid)
    } else if session_id.starts_with("workbuddy:") {
        generate_workbuddy_suggestion(session_id, avoid, options)
    } else if session_id.starts_with("opencode:") {
        generate_opencode_suggestion(session_id, avoid, options)
    } else {
        eprintln!("suggestion generator: 未接线的 agent，跳过 {session_id}");
        None
    }
}

/// 命令行 dry-run 用的预览：只看上下文与提示词，不调用模型、不产生副作用。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionPreview {
    pub session_id: String,
    pub provider: String,
    pub prompt_version: String,
    pub prompt_chars: usize,
    pub prompt_bytes: usize,
    pub workspace_path: String,
    pub fingerprint: String,
    pub turns: Vec<String>,
    pub prompt: String,
}

pub fn suggestion_prompt_preview(session_id: &str) -> Result<SuggestionPreview, String> {
    let (context, provider) = if session_id.starts_with("codex:") || session_id.starts_with("codex://") {
        let Some((context, _)) = codex_suggestion_context(session_id) else {
            return Err("找不到该 Codex 会话的 JSONL，或没有可用的对话正文".to_string());
        };
        (context, "codex")
    } else if session_id.starts_with("zcode:") {
        let Some(context) = zcode_suggestion_context(session_id) else {
            return Err("找不到该 ZCode 会话，或没有可用的对话正文".to_string());
        };
        (context, "zcode")
    } else if session_id.starts_with("workbuddy:") {
        let Some(context) = workbuddy_suggestion_context(session_id) else {
            return Err("找不到该 WorkBuddy 会话的转录，或没有可用的对话正文".to_string());
        };
        (context, "workbuddy")
    } else if session_id.starts_with("opencode:") {
        let Some(context) = opencode_suggestion_context(session_id) else {
            return Err("找不到该 OpenCode 会话的 message/part 记录，或没有可用的对话正文".to_string());
        };
        (context, "opencode")
    } else {
        let Some(context) = cross_agent_suggestion_context(session_id, None) else {
            return Err("无法读取该会话的转写；支持 codex / zcode / workbuddy / opencode / claude / copilot".to_string());
        };
        (context, session_provider_key(session_id))
    };
    let prompt = build_suggestion_prompt(&context, None);
    Ok(SuggestionPreview {
        session_id: session_id.to_string(),
        provider: provider.to_string(),
        prompt_version: SUGGESTION_PROMPT_VERSION.to_string(),
        prompt_chars: prompt.chars().count(),
        prompt_bytes: prompt.len(),
        workspace_path: context.workspace_path,
        fingerprint: context.fingerprint,
        turns: context
            .turns
            .iter()
            .map(|(role, _)| role.clone())
            .collect(),
        prompt,
    })
}

/// 生成一个会话的建议并广播。扫描触发与「换一个」共用这一条路。
#[cfg(feature = "gui")]
fn spawn_suggestion_generation(
    app: tauri::AppHandle,
    session_id: String,
    avoid: Option<String>,
) {
    // 扫描自动触发：失败是常态（未接线 provider、会话正忙），静默跳过。
    spawn_suggestion_generation_impl(
        app,
        session_id,
        avoid,
        SuggestionEngineOptions::default(),
        false,
    );
}

/// 同上，但允许界面指定「用 Codex 生成」以及源会话转写路径。
#[cfg(feature = "gui")]
fn spawn_suggestion_generation_with(
    app: tauri::AppHandle,
    session_id: String,
    avoid: Option<String>,
    options: SuggestionEngineOptions,
) {
    // 用户右键手动触发：失败必须给反馈，否则「点了没反应」。
    spawn_suggestion_generation_impl(app, session_id, avoid, options, true);
}

#[cfg(feature = "gui")]
fn spawn_suggestion_generation_impl(
    app: tauri::AppHandle,
    session_id: String,
    avoid: Option<String>,
    options: SuggestionEngineOptions,
    notify_failure: bool,
) {
    std::thread::spawn(move || {
        let suggestion = generate_suggestion_for_session_with(&session_id, avoid.as_deref(), &options);
        let mut runtime = suggestion_runtime().lock().ok();
        if let Some(runtime) = runtime.as_deref_mut() {
            runtime.in_flight.remove(&session_id);
        }
        let Some(suggestion) = suggestion else {
            if notify_failure {
                let _ = app.emit(
                    SUGGESTION_FAILED_EVENT,
                    serde_json::json!({
                        "sessionId": session_id,
                        "reason": "建议生成失败：会话转写不可读，或该 agent 的引擎未接线",
                    }),
                );
            }
            return;
        };
        if let Some(runtime) = runtime.as_deref_mut() {
            runtime.current.insert(session_id.clone(), suggestion.clone());
        }
        // 先放锁再进全自动判定：maybe_auto_answer 内部还要拿同一把锁，
        // std Mutex 不可重入，持有守卫调它会把生成线程和后续扫描一起锁死。
        drop(runtime);
        let _ = app.emit(SUGGESTIONS_EVENT, &suggestion);
        maybe_auto_answer(&app, &session_id, &suggestion);
    });
}

/// 从 ZCode 会话库提取建议上下文：最近几轮对话、待选问题与选项、指纹。
fn zcode_suggestion_context(session_id: &str) -> Option<SuggestionContext> {
    let db_path = zcode_db_path()?;
    if !db_path.exists() {
        return None;
    }
    let connection = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)?;
    let session_key = session_id.strip_prefix("zcode:")?;
    let workspace_path: Option<String> = connection
        .query_row(
            "select directory from session where id = ?1 limit 1",
            rusqlite::params![session_key],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .filter(|directory| !directory.trim().is_empty());

    // 指纹 = 最后一条消息的 id。
    let fingerprint: String = connection
        .query_row(
            "select id from message where session_id = ?1 order by time_updated desc limit 1",
            rusqlite::params![session_key],
            |row| row.get(0),
        )
        .ok()?;

    // 最近 N 条消息（倒序取再翻正），每条消息的正文从其 text 部件拼接。
    let mut turns: Vec<(String, String)> = Vec::new();
    if let Ok(mut statement) = connection.prepare(
        "select id, data from message where session_id = ?1 order by time_updated desc limit ?2",
    ) {
        if let Ok(rows) = statement.query_map(
            rusqlite::params![session_key, SUGGESTION_MAX_TURNS as i64],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        ) {
            let mut collected: Vec<(String, String)> = Vec::new();
            for (message_id, message_data) in rows.filter_map(Result::ok) {
                let Ok(message_json) = serde_json::from_str::<Value>(&message_data) else {
                    continue;
                };
                let role = string_at(&message_json, &["/role"]).unwrap_or("user").to_string();
                let mut text = String::new();
                if let Ok(mut part_statement) = connection.prepare(
                    "select data from part where message_id = ?1 and json_extract(data, '$.type') = 'text' order by time_updated asc",
                ) {
                    if let Ok(part_rows) = part_statement.query_map(
                        rusqlite::params![message_id],
                        |row| row.get::<_, String>(0),
                    ) {
                        for part_data in part_rows.filter_map(Result::ok) {
                            if let Ok(part_json) = serde_json::from_str::<Value>(&part_data) {
                                if let Some(chunk) = string_at(&part_json, &["/text"]) {
                                    text.push_str(chunk);
                                }
                            }
                        }
                    }
                }
                let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
                if !text.trim().is_empty() {
                    collected.push((role, text.trim().to_string()));
                }
            }
            collected.reverse();
            turns = collected;
        }
    }

    // 最近一个 AskUserQuestion 工具部件：pending 才算等待中的问题。
    let mut question = None;
    if let Ok(mut statement) = connection.prepare(
        "select data from part \
         where session_id = ?1 and json_extract(data, '$.tool') = 'AskUserQuestion' \
         order by time_updated desc limit 1",
    ) {
        if let Ok(rows) = statement.query_map(rusqlite::params![session_key], |row| {
            row.get::<_, String>(0)
        }) {
            for part_data in rows.filter_map(Result::ok) {
                let Ok(part_json) = serde_json::from_str::<Value>(&part_data) else {
                    continue;
                };
                let pending = part_json
                    .pointer("/state/status")
                    .and_then(Value::as_str)
                    == Some("pending");
                if !pending {
                    continue;
                }
                let payload = part_json
                    .pointer("/state/input")
                    .or_else(|| part_json.pointer("/input"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let question_text = payload
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let options = suggestion_option_texts(payload.get("options"));
                question = Some(PendingQuestion {
                    question: question_text,
                    options,
                });
            }
        }
    }

    Some(SuggestionContext {
        workspace_path: workspace_path.unwrap_or_default(),
        turns,
        question,
        fingerprint,
    })
}

/// 选项列表兼容两种形态：字符串数组，或带 label/text/name 字段的对象数组。
fn suggestion_option_texts(options: Option<&Value>) -> Vec<String> {
    let Some(options) = options.and_then(Value::as_array) else {
        return Vec::new();
    };
    options
        .iter()
        .filter_map(|option| match option {
            Value::String(text) => Some(text.clone()),
            Value::Object(_) => string_at(option, &["/label"])
                .or_else(|| string_at(option, &["/text"]))
                .or_else(|| string_at(option, &["/name"]))
                .map(str::to_string),
            _ => None,
        })
        .collect()
}

/// 建议生成的临时工作区：落在 %TEMP% 下，AgentWatcher 默认工作区黑名单
/// 本来就挡 %TEMP%，scratch 会话不会出现在卡片墙上。
fn suggestion_scratch_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("AgentWatcher").join("suggestion-scratch");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// 无头生成的参数：-p 走纯提示词模式，--json 拿结构化信封。
fn zcode_generate_args(cjs: &str, scratch: &str, prompt: &str) -> Vec<String> {
    vec![
        cjs.to_string(),
        "-p".to_string(),
        prompt.to_string(),
        "--cwd".to_string(),
        scratch.to_string(),
        "--json".to_string(),
    ]
}

/// 从 zcode.cjs --json 的信封里取模型回复文本。
fn parse_headless_response(stdout: &str) -> Option<String> {
    let value: Value = serde_json::from_str(stdout.trim()).ok()?;
    value.get("response").and_then(Value::as_str).map(str::to_string)
}

/// 生成改走 ZCode 自己：模型、账号、供应商全部沿用用户的 ZCode 配置，
/// AgentWatcher 不碰任何凭据（设计 v2，零配置）。失败静默并留日志。
fn generate_suggestion_via_zcode(prompt: &str) -> Option<String> {
    let exe = match resolve_zcode_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("suggestion generator: {error}");
            return None;
        }
    };
    let cjs = zcode_cjs_path(&exe);
    if !cjs.is_file() {
        eprintln!("suggestion generator: zcode.cjs 不存在");
        return None;
    }
    let scratch = suggestion_scratch_dir()?;
    let args = zcode_generate_args(&path_to_string(&cjs), &path_to_string(&scratch), prompt);
    let mut command = std::process::Command::new(&exe);
    command.args(&args).env("ELECTRON_RUN_AS_NODE", "1");
    match run_child_with_timeout(
        &mut command,
        ZCODE_GENERATE_TIMEOUT_SECS,
        "ZCode 建议生成超时（180 秒），已中止",
    ) {
        Ok(stdout) => {
            let parsed = parse_headless_response(&stdout);
            if parsed.is_none() {
                eprintln!(
                    "suggestion generator: 信封解析失败，stdout 头 200 字：{}",
                    stdout.trim().chars().take(200).collect::<String>()
                );
            }
            parsed
        }
        Err(error) => {
            eprintln!("suggestion generator: {error}");
            None
        }
    }
}

/// 单个会话的完整生成流程：取上下文、组装提示词、调模型、解析、防陈旧自检。
fn generate_zcode_suggestion(session_id: &str, avoid: Option<&str>) -> Option<SessionSuggestion> {
    let context = zcode_suggestion_context(session_id)?;
    let prompt = build_suggestion_prompt(&context, avoid);
    let raw = generate_suggestion_via_zcode(&prompt)?;
    let text = parse_suggestion_response(&raw, SUGGESTION_MAX_CHARS)?;
    // 待选项场景必须命中选项集，命中不了就放弃。
    if let Some(question) = &context.question {
        if !question.options.is_empty() && !question.options.iter().any(|option| option == &text) {
            return None;
        }
    }
    Some(SessionSuggestion {
        session_id: session_id.to_string(),
        provider: "zcode".to_string(),
        text,
        question: context
            .question
            .as_ref()
            .map(|question| question.question.clone())
            .filter(|text| !text.trim().is_empty()),
        options: context
            .question
            .filter(|question| !question.options.is_empty())
            .map(|question| question.options),
        fingerprint: context.fingerprint,
        engine_label: Some("zcode".to_string()),
        created_at_ms: current_time_ms(),
    })
}

/// 全自动作答的挂接点：护栏全过才替用户把选项发出去。
/// 只对带结构化待选项的建议生效，自由文本永远不自动发。
#[cfg(feature = "gui")]
fn maybe_auto_answer(app: &tauri::AppHandle, session_id: &str, suggestion: &SessionSuggestion) {
    let Some(options) = suggestion.options.clone() else {
        return;
    };
    let now_ms = current_time_ms();
    let (auto_on, waiting_ms, last_two, manual_sent, auto_times) = {
        let Ok(runtime) = suggestion_runtime().lock() else {
            return;
        };
        let waiting_ms = runtime
            .waiting_since
            .get(session_id)
            .map(|since| now_ms.saturating_sub(*since))
            .unwrap_or(0);
        (
            runtime.auto_enabled_sessions.contains(session_id),
            waiting_ms,
            runtime.auto_last_two.get(session_id).cloned().unwrap_or_default(),
            runtime.manual_sent_since_fuse.get(session_id).copied().unwrap_or(false),
            runtime.auto_answer_times.get(session_id).cloned().unwrap_or_default(),
        )
    };
    if !auto_on {
        return;
    }
    // 生成完成时可能还没等满护栏要求的秒数：睡到点再判，判定时直接按已满时长传入。
    if waiting_ms < AUTO_ANSWER_WAIT_SECS * 1_000 {
        let remaining = AUTO_ANSWER_WAIT_SECS * 1_000 - waiting_ms;
        std::thread::sleep(std::time::Duration::from_millis(remaining));
    }
    let decision = auto_answer_decision(
        AUTO_ANSWER_WAIT_SECS * 1_000,
        &suggestion.text,
        &options,
        &last_two,
        manual_sent,
        &auto_times,
        now_ms,
    );
    if !decision.allowed {
        return;
    }

    let session_key = session_id.strip_prefix("zcode:").unwrap_or(session_id);
    let workspace = zcode_suggestion_context(session_id)
        .map(|context| context.workspace_path)
        .filter(|directory| !directory.trim().is_empty())
        .unwrap_or_default();
    let outcome = match send_zcode_message_blocking(session_key, &workspace, &suggestion.text) {
        Ok(()) => "sent",
        Err(error) => {
            eprintln!("auto answer send failed: {error}");
            "failed"
        }
    };

    let question_text = suggestion.question.clone().unwrap_or_default();
    let audit = auto_answer_audit_line(
        now_ms,
        session_id,
        &question_text,
        &options,
        &suggestion.text,
        outcome,
    );
    append_auto_answer_audit_line(&audit);

    if let Ok(mut runtime) = suggestion_runtime().lock() {
        let times = runtime.auto_answer_times.entry(session_id.to_string()).or_default();
        times.push(now_ms);
        times.retain(|at| now_ms.saturating_sub(*at) < 3_600_000);
        let answers = runtime.auto_last_two.entry(session_id.to_string()).or_default();
        answers.push(suggestion.text.clone());
        let surplus = answers.len().saturating_sub(2);
        for _ in 0..surplus {
            answers.remove(0);
        }
        // 自动作答本身不算用户手动动作，熔断解除标记复位。
        runtime.manual_sent_since_fuse.insert(session_id.to_string(), false);
        if outcome == "sent" {
            runtime.current.remove(session_id);
            runtime.waiting_since.remove(session_id);
        }
    }
    if outcome == "sent" {
        let _ = app.emit(SESSIONS_CHANGED_EVENT, current_time_ms());
    }
}

/// 审计行追加进 %TEMP% 的 AgentWatcheruto-answersudit.jsonl。
fn append_auto_answer_audit_line(line: &str) {
    let dir = std::env::temp_dir().join("AgentWatcher").join("auto-answers");
    append_audit_line_in_dir(&dir, line);
}

// ===================== 自动回复 =====================

/// 哪些 provider 支持自动回复（既要能生成建议，也要有发送通道）。
fn auto_reply_supported_provider(provider: &str) -> bool {
    matches!(provider, "codex" | "zcode" | "opencode")
}

/// 自动回复的审计日志一行：JSON，追加写入 auto-replies/audit.jsonl。
fn auto_reply_audit_line(
    now_ms: u64,
    session_id: &str,
    provider: &str,
    engine: &str,
    text: &str,
    outcome: &str,
    reason: &str,
) -> String {
    serde_json::json!({
        "atMs": now_ms,
        "sessionId": session_id,
        "provider": provider,
        "engine": engine,
        "text": text,
        "outcome": outcome,
        "reason": reason,
    })
    .to_string()
}

fn append_auto_reply_audit_line(line: &str) {
    let dir = std::env::temp_dir().join("AgentWatcher").join("auto-replies");
    append_audit_line_in_dir(&dir, line);
}

/// 按 provider 把一段文本发回会话。自动回复与界面手动发送走同一批通道，
/// 保证「程序发的」和「用户发的」在对方 agent 眼里没有区别。
fn auto_reply_send(session_id: &str, text: &str) -> Result<(), String> {
    let provider = session_provider_key(session_id);
    match provider {
        "codex" => {
            let key = codex_session_key(session_id)
                .ok_or_else(|| "会话 ID 不是合法的 Codex UUID".to_string())?;
            send_codex_message_blocking(key, text)
        }
        "zcode" => {
            let key = session_id
                .strip_prefix("zcode:")
                .ok_or_else(|| "只支持 ZCode 会话的发送".to_string())?;
            let workspace = zcode_suggestion_context(session_id)
                .map(|context| context.workspace_path)
                .filter(|directory| !directory.trim().is_empty())
                .unwrap_or_default();
            send_zcode_message_blocking(key, &workspace, text)
        }
        "opencode" => {
            // 注意：send_opencode_message_blocking 收的是带前缀的完整 id，
            // 它自己会剥前缀取 key。
            if !session_id.starts_with("opencode:") {
                return Err("只支持 OpenCode 会话的发送".to_string());
            }
            send_opencode_message_blocking(session_id, text)
        }
        other => Err(format!("{other} 暂不支持自动回复（没有发送通道）")),
    }
}

/// 冷却未满时延后派发：睡到冷却结束再生成发送。
/// 等待期间用户可能已经关掉开关或手动发了消息，醒来后要重新核对。
#[cfg(feature = "gui")]
fn spawn_auto_reply_delayed(app: tauri::AppHandle, session_id: String, remaining_ms: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(remaining_ms));
        let still_on = suggestion_runtime()
            .lock()
            .map(|runtime| runtime.auto_reply_sessions.contains(&session_id))
            .unwrap_or(false);
        if !still_on {
            if let Ok(mut runtime) = suggestion_runtime().lock() {
                runtime.auto_reply_dispatched.remove(&session_id);
            }
            return;
        }
        spawn_auto_reply(app, session_id);
    });
}

/// 生成一条回复并发回会话。整个过程在后台线程跑，不阻塞扫描。
///
/// 触发时机由扫描管线决定（会话从 running/waiting 转 idle），
/// 这里负责：生成建议 → 校验仍然新鲜 → 发送 → 记账与审计。
#[cfg(feature = "gui")]
fn spawn_auto_reply(app: tauri::AppHandle, session_id: String) {
    std::thread::spawn(move || {
        let now_ms = current_time_ms();
        let provider = session_provider_key(&session_id).to_string();
        // 自动回复跟随会话自己的 agent 生成（不跨引擎）：用户要的是
        // 「用这个会话的脑子替我回一句」，跨引擎会让回复风格跑偏。
        let options = SuggestionEngineOptions::default();
        let suggestion = generate_suggestion_for_session_with(&session_id, None, &options);
        let Some(suggestion) = suggestion else {
            let audit = auto_reply_audit_line(
                now_ms,
                &session_id,
                &provider,
                "",
                "",
                "generation_failed",
                "建议生成失败",
            );
            append_auto_reply_audit_line(&audit);
            if let Ok(mut runtime) = suggestion_runtime().lock() {
                runtime.auto_reply_dispatched.remove(&session_id);
            }
            return;
        };
        let engine = suggestion.engine_label.clone().unwrap_or_default();

        // 发送前复核会话是否还是同一条建议对应的状态：生成期间会话可能
        // 又前进了，这时发出去就是答非所问。
        let stale = {
            match provider.as_str() {
                "codex" => match codex_suggestion_context(&session_id) {
                    Some((context, _)) => {
                        !suggestion_fingerprint_valid(&suggestion, &context.fingerprint)
                    }
                    None => true,
                },
                "zcode" => match zcode_suggestion_context(&session_id) {
                    Some(context) => !suggestion_fingerprint_valid(&suggestion, &context.fingerprint),
                    None => true,
                },
                "opencode" => match opencode_suggestion_context(&session_id) {
                    Some(context) => !suggestion_fingerprint_valid(&suggestion, &context.fingerprint),
                    None => true,
                },
                _ => false,
            }
        };
        if stale {
            let audit = auto_reply_audit_line(
                now_ms,
                &session_id,
                &provider,
                &engine,
                &suggestion.text,
                "stale",
                "会话已前进，建议失效",
            );
            append_auto_reply_audit_line(&audit);
            if let Ok(mut runtime) = suggestion_runtime().lock() {
                runtime.auto_reply_dispatched.remove(&session_id);
            }
            return;
        }

        let outcome = match auto_reply_send(&session_id, &suggestion.text) {
            Ok(()) => "sent",
            Err(error) => {
                eprintln!("auto reply send failed: {error}");
                "failed"
            }
        };
        let audit = auto_reply_audit_line(
            now_ms,
            &session_id,
            &provider,
            &engine,
            &suggestion.text,
            outcome,
            outcome,
        );
        append_auto_reply_audit_line(&audit);

        if let Ok(mut runtime) = suggestion_runtime().lock() {
            // 派发标记只在下一次扫描确认状态变化时才清——发完这一轮，
            // 会话会重新变成 running（对方 agent 开始处理我们的回复）。
            let times = runtime
                .auto_reply_times
                .entry(session_id.clone())
                .or_default();
            times.push(now_ms);
            times.retain(|at| now_ms.saturating_sub(*at) < 3_600_000);
            runtime.auto_reply_manual_since_fuse.insert(session_id.clone(), false);
            // 发送成功后清掉当前建议，避免界面把已发出的建议又显示成待发。
            runtime.current.remove(&session_id);
        }
        let _ = app.emit(SESSIONS_CHANGED_EVENT, current_time_ms());
    });
}

fn append_audit_line_in_dir(dir: &std::path::Path, line: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let path = dir.join("audit.jsonl");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(file, "{line}");
    }
}

// ---- Codex 发送与建议 ----

/// Codex 会话的资格信息，对齐官方的 plan 模式 / provider / unsupported_models 校验。
#[derive(Debug, Clone, Default)]
struct CodexSuggestionMeta {
    model_provider: Option<String>,
    model: Option<String>,
    plan_mode: bool,
}

/// 从各种 ID 形态里抽出 Codex 会话 UUID：
/// `codex:<uuid>`（CLI 内部 ID）、`codex://threads/<uuid>`（跳转深链）、裸 UUID 均可。
/// pub 供 CLI 的按 ID 查询命令做同一口径的归一化。
pub fn codex_session_key(session_id: &str) -> Option<&str> {
    let raw = session_id
        .strip_prefix("codex://threads/")
        .or_else(|| session_id.strip_prefix("codex:"))
        .unwrap_or(session_id);
    let candidate = raw.rsplit('/').next().unwrap_or(raw).trim();
    // UUID 形状：8-4-4-4-12，只做形状校验，不做版本校验。
    let parts: Vec<&str> = candidate.split('-').collect();
    let lengths = [8usize, 4, 4, 4, 12];
    let valid = parts.len() == 5
        && parts
            .iter()
            .zip(lengths.iter())
            .all(|(part, len)| part.len() == *len && part.bytes().all(|b| b.is_ascii_hexdigit()));
    valid.then_some(candidate)
}

/// 从 codex exec --json 的 JSONL 事件流里取最后一条 agent_message 文本。
/// 官方输出不是单个 JSON 信封，不能复用 ZCode 的 parse_headless_response。
fn parse_codex_agent_message(stdout: &str) -> Option<String> {
    let mut last: Option<String> = None;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("item.completed") {
            continue;
        }
        let item = value.get("item")?;
        if item.get("type").and_then(Value::as_str) != Some("agent_message") {
            continue;
        }
        if let Some(text) = item.get("text").and_then(Value::as_str) {
            last = Some(text.to_string());
        }
    }
    last
}

/// 遥测：只记元数据，不记建议正文与会话内容（对齐官方接受/编辑率闭环的最小版）。
/// `engine = Some((model, effort))` 时把实际下发给引擎的模型与推理档一并记下，
/// 便于事后确认「这条建议到底是不是用指定档位生成的」。
fn suggestion_audit(
    session_id: &str,
    provider: &str,
    outcome: &str,
    elapsed_ms: u64,
    trigger: &str,
    engine: Option<(&str, &str)>,
) {
    let Some(dir) = suggestion_audit_dir() else {
        return;
    };
    let mut line = serde_json::json!({
        "atMs": current_time_ms(),
        "sessionId": session_id,
        "provider": provider,
        "promptVersion": SUGGESTION_PROMPT_VERSION,
        "outcome": outcome,
        "trigger": trigger,
        "elapsedMs": elapsed_ms,
    });
    if let (Some((model, effort)), Some(object)) = (engine, line.as_object_mut()) {
        object.insert("model".to_string(), serde_json::json!(model));
        object.insert("effort".to_string(), serde_json::json!(effort));
    }
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("suggestions-audit.jsonl"))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn suggestion_audit_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("AgentWatcher").join("suggestions");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// 建议生成引擎。`Sample` 走 app-server 隐藏的 `thread/sample`（继承真实会话、
/// 命中前缀缓存），`Exec` 走 `codex exec` 单轮；`Auto` 按来源自动挑并互相兜底。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SuggestionEngine {
    #[default]
    Auto,
    Sample,
    Exec,
}

impl SuggestionEngine {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "sample" => Some(Self::Sample),
            "exec" => Some(Self::Exec),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sample => "sample",
            Self::Exec => "exec",
        }
    }
}

/// 生成引擎的归属。`Session`（默认）= 用会话自己 agent 的模型与通道；
/// `Codex` = 显式指定由 Codex 引擎生成（走 `codex exec`，上下文从该会话的转写里抽）。
///
/// 目前只有 Codex 引擎能脱离自己的会话存储工作：ZCode 依赖它的 sqlite 库、
/// WorkBuddy 本身就是「读转写 + codex exec」。所以「可指定引擎」实际是
/// 「跟随会话 / 用 Codex 生成」两档，而不是任意 agent 两两互换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SuggestionVia {
    #[default]
    Session,
    Codex,
}

impl SuggestionVia {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "session" | "auto" | "" => Some(Self::Session),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Codex => "codex",
        }
    }
}

/// 生成引擎的显式覆盖项。空值 = 沿用本机 Codex 配置。
/// 对应官方 `prediction_reasoning_effort` 与父线程模型的「下发/回退」语义。
#[derive(Debug, Clone, Default)]
pub struct SuggestionEngineOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 引擎超时（秒）。官方 30 秒是 priority 档的成绩，本地 codex exec 跑 high 档会明显更久，
    /// 所以留一个显式覆盖口，默认仍走 45 秒。
    pub timeout_secs: Option<u64>,
    /// 引擎选择。默认 Auto：codex 会话先试 sample，失败回落 exec。
    pub engine: SuggestionEngine,
    /// 引擎归属。默认 Session；Codex 表示跨引擎生成。
    pub via: SuggestionVia,
    /// 源会话转写文件路径。仅跨引擎、且后端无法按 id 自行定位时由界面传入
    /// （扫描结果里的 sessionPath），避免重复实现各 provider 的目录发现逻辑。
    pub transcript_path: Option<String>,
}

/// 会话 id 的 provider 前缀（`codex://threads/<uuid>` 也归到 codex）。
fn session_provider_key(session_id: &str) -> &str {
    session_id
        .split([':', '/'])
        .next()
        .filter(|value| !value.is_empty())
        .unwrap_or("")
}

/// 跨引擎生成时定位源会话的转写文件。界面会带扫描到的 sessionPath；
/// CLI 没这个信息，就按 id 里的 uuid 自行找（claude 是 JSONL，copilot 是 events.jsonl）。
fn cross_agent_transcript_path(
    session_id: &str,
    hint: Option<&str>,
    provider: &str,
) -> Option<PathBuf> {
    if let Some(path) = hint.map(PathBuf::from).filter(|path| path.is_file()) {
        return Some(path);
    }
    let key = session_id.rsplit([':', '/']).next()?;
    if key.is_empty() {
        return None;
    }
    let home = user_home()?;
    match provider {
        "claude" => {
            let projects = home.join(".claude").join("projects");
            std::fs::read_dir(projects)
                .ok()?
                .flatten()
                .map(|entry| entry.path().join(format!("{key}.jsonl")))
                .find(|path| path.is_file())
        }
        "copilot" | "copilot-cli" => {
            let path = home
                .join(".copilot")
                .join("session-state")
                .join(key)
                .join("events.jsonl");
            path.is_file().then_some(path)
        }
        // opencode 用 sqlite；下面有专门的 message+part 抽取器，不走 JSONL。
        "opencode" => None,
        _ => None,
    }
}

/// OpenCode 的会话存在 sqlite（`~/.local/share/opencode/opencode.db`），不是 JSONL。
/// 但 `message` + `part` 两张表本来就能还原完整对话——handoff 导出的
/// `read_opencode_transcript_messages` 用的就是同一份数据，所以「读不了」只是
/// 通用 JSONL reader 不适用，不是这个 agent 没有上下文。
fn opencode_suggestion_context(session_id: &str) -> Option<SuggestionContext> {
    let db_path = opencode_db_path()?;
    if !db_path.exists() {
        return None;
    }
    let connection = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)?;
    opencode_suggestion_context_from_db(&connection, session_id)
}

fn opencode_suggestion_context_from_db(
    connection: &Connection,
    session_id: &str,
) -> Option<SuggestionContext> {
    // 窗口开大些：OpenCode 的 agent 会连发几十条 assistant 消息，
    // 窗口太窄会整窗都是工具轮，看不到用户在问什么。
    const MESSAGE_LOOKBACK: i64 = 200;
    let key = session_id.strip_prefix("opencode:")?;
    let workspace_path = connection
        .query_row(
            "select directory from session where id = ?1 limit 1",
            rusqlite::params![key],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .unwrap_or_default();

    let mut statement = connection
        .prepare(
            "select id, data from message where session_id = ?1 \
             order by time_created desc, time_updated desc, id desc limit ?2",
        )
        .ok()?;
    let rows = statement
        .query_map(rusqlite::params![key, MESSAGE_LOOKBACK], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .ok()?;
    let mut messages: Vec<(String, String)> = rows.filter_map(Result::ok).collect();
    messages.reverse(); // 组装提示词要时间升序
    if messages.is_empty() {
        return None;
    }

    let mut parts_by_message: HashMap<String, Vec<String>> = HashMap::new();
    let mut part_statement = connection
        .prepare(
            "select message_id, data from part where session_id = ?1 \
             and message_id in ( \
                 select id from message where session_id = ?1 \
                 order by time_created desc, time_updated desc, id desc limit ?2 \
             ) order by time_created asc, time_updated asc, id asc",
        )
        .ok()?;
    let part_rows = part_statement
        .query_map(rusqlite::params![key, MESSAGE_LOOKBACK], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .ok()?;
    for (message_id, data) in part_rows.filter_map(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        // 只取 text 部件：tool / reasoning / step-* 混进来会把用户意图带偏。
        if string_at(&value, &["/type"]) != Some("text") {
            continue;
        }
        if let Some(text) = string_at(&value, &["/text"]) {
            parts_by_message
                .entry(message_id)
                .or_default()
                .push(text.to_string());
        }
    }

    let mut all: Vec<(String, String)> = Vec::new();
    for (id, data) in &messages {
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let role = string_at(&value, &["/role"]).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = parts_by_message
            .get(id)
            .map(|parts| parts.join("\n"))
            .unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
        all.push((role.to_string(), text.trim().to_string()));
    }
    if all.is_empty() {
        return None;
    }
    // 会话前进会新增 message，指纹随之改变，旧建议自动作废。
    let last_id = messages.last()?.0.clone();
    let fingerprint = format!("opencode:{last_id}:{}", messages.len());
    let mut tail: Vec<(String, String)> = all
        .iter()
        .rev()
        .take(SUGGESTION_MAX_TURNS)
        .cloned()
        .collect();
    if !tail.iter().any(|(role, _)| role == "user") {
        // 尾部窗口可能整窗都是 assistant（OpenCode 的 agent 会连续发几十条工具轮），
        // 用户的原始意图早被挤出窗口。这时单独去捞最近一条 user 轮补进来——
        // 没有用户意图就无从预测「下一句」。
        let last_user = all
            .iter()
            .rev()
            .find(|(role, _)| role == "user")
            .cloned()
            .or_else(|| opencode_latest_user_turn(connection, key));
        if let Some(last_user) = last_user {
            if tail.len() >= SUGGESTION_MAX_TURNS {
                tail.pop();
            }
            tail.push(last_user);
        }
    }
    tail.reverse();
    Some(SuggestionContext {
        workspace_path,
        turns: tail,
        question: None,
        fingerprint,
    })
}

/// 单独捞一条最近的 user 轮正文。OpenCode 的 agent 会连发几十条 assistant 消息，
/// 用户的原始意图被挤出尾部窗口；没有这条就无从预测用户的下一句。
fn opencode_latest_user_turn(connection: &Connection, session_key: &str) -> Option<(String, String)> {
    // role 存在 message.data 的 JSON 里，用 json_extract 直接筛，避免把整窗读回内存。
    let message_id: String = connection
        .query_row(
            "select id from message where session_id = ?1 \
             and json_extract(data, '$.role') = 'user' \
             order by time_created desc, time_updated desc, id desc limit 1",
            rusqlite::params![session_key],
            |row| row.get(0),
        )
        .ok()?;
    let mut statement = connection
        .prepare(
            "select data from part where message_id = ?1 order by time_created asc, time_updated asc, id asc",
        )
        .ok()?;
    let rows = statement
        .query_map(rusqlite::params![message_id], |row| {
            Ok(row.get::<_, String>(0)?)
        })
        .ok()?;
    let mut text = String::new();
    for data in rows.filter_map(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if string_at(&value, &["/type"]) != Some("text") {
            continue;
        }
        if let Some(part) = string_at(&value, &["/text"]) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(part);
        }
    }
    if text.trim().is_empty() {
        return None;
    }
    let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
    Some(("user".to_string(), text.trim().to_string()))
}

/// 任意 provider 的尾部轮次抽取，供「用 Codex 生成」这条跨引擎路径使用。
/// 只做 best-effort：读尾巴 2MB JSONL，挑出最近几轮 user/assistant 正文。
fn cross_agent_suggestion_context(
    session_id: &str,
    hint: Option<&str>,
) -> Option<SuggestionContext> {
    const TAIL_BYTES: usize = 2 * 1024 * 1024;
    let provider = session_provider_key(session_id);
    let path = cross_agent_transcript_path(session_id, hint, provider)?;
    let file_len = fs::metadata(&path).ok()?.len();
    let tail_text = read_file_suffix_text(&path, file_len, TAIL_BYTES)?;
    let mut all: Vec<(String, String)> = Vec::new();
    let mut last_event_id = String::new();
    let mut workspace_path = String::new();
    for line in jsonl_lines(&tail_text) {
        let Some(value) = json_value_from_jsonl_line(line) else {
            continue;
        };
        if workspace_path.is_empty() {
            if let Some(cwd) = string_at(&value, &["/cwd"]).filter(|cwd| !cwd.trim().is_empty()) {
                workspace_path = normalize_windows_drive(&workspace_path_display(&cwd));
            }
        }
        let event_type = string_at(&value, &["/type"]).unwrap_or("");
        let id = string_at(&value, &["/id"])
            .or_else(|| string_at(&value, &["/uuid"]))
            .or_else(|| string_at(&value, &["/data/messageId"]))
            .unwrap_or("");
        let entry: Option<(&str, String)> = match provider {
            "claude" => match event_type {
                // 这两个 helper 顺带滤掉 isMeta、tool_result、<system-reminder> 等注入轮。
                "user" => claude_clean_user_text(&value).map(|text| ("user", text)),
                "assistant" => claude_assistant_text(&value).map(|text| ("assistant", text)),
                _ => None,
            },
            "copilot" | "copilot-cli" => match event_type {
                // assistant.message 里 content 为空的是工具调用轮，直接跳过。
                "user.message" | "assistant.message" => string_at(&value, &["/data/content"])
                    .filter(|text| !text.trim().is_empty())
                    .and_then(clean_preview_text)
                    .map(|text| {
                        let role = if event_type == "user.message" {
                            "user"
                        } else {
                            "assistant"
                        };
                        (role, text)
                    }),
                _ => None,
            },
            _ => None,
        };
        let Some((role, text)) = entry else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
        if !id.is_empty() {
            last_event_id = id.to_string();
        }
        all.push((role.to_string(), text.trim().to_string()));
    }
    if all.is_empty() {
        return None;
    }
    // 指纹要能被「生成后重算」复现，所以用文件长度 + 最后一条事件 id，
    // 而不是消息正文（正文可能被 clean_preview_text 归一化）。
    let fingerprint = format!("{provider}:{file_len}:{last_event_id}");
    let mut tail: Vec<(String, String)> = all
        .iter()
        .rev()
        .take(SUGGESTION_MAX_TURNS)
        .cloned()
        .collect();
    if !tail.iter().any(|(role, _)| role == "user") {
        if let Some(last_user) = all.iter().rev().find(|(role, _)| role == "user").cloned() {
            if tail.len() >= SUGGESTION_MAX_TURNS {
                tail.pop();
            }
            tail.push(last_user);
        }
    }
    tail.reverse();
    Some(SuggestionContext {
        workspace_path,
        turns: tail,
        question: None,
        fingerprint,
    })
}

/// 跨引擎生成：用 Codex 的 `codex exec` 给任意 agent 的会话想一句话。
/// 会话本身仍是建议的归属方（provider 记源 agent），只是「谁在想」换成了 Codex。
fn generate_cross_agent_codex_suggestion(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
) -> Option<SessionSuggestion> {
    let started = Instant::now();
    let provider = session_provider_key(session_id).to_string();
    let hint = options.transcript_path.as_deref();
    let context_for = |id: &str| match provider.as_str() {
        // 这几个已有各自更完整的抽取器，优先复用（sqlite / 专用 JSONL）。
        "zcode" => zcode_suggestion_context(id),
        "workbuddy" => workbuddy_suggestion_context(id),
        "opencode" => opencode_suggestion_context(id),
        _ => cross_agent_suggestion_context(id, hint),
    };
    let context = context_for(session_id).or_else(|| {
        eprintln!("suggestion generator: 无法读取 {session_id} 的转写，跨引擎生成跳过");
        None
    })?;
    let prompt = build_suggestion_prompt(&context, avoid);
    let engine_label = (
        options.model.as_deref().unwrap_or("default"),
        options.effort.as_deref().unwrap_or("default"),
    );
    codex_exec_suggestion(
        session_id,
        &prompt,
        options,
        &provider,
        "cross_codex",
        &context,
        engine_label,
        started,
        || context_for(session_id).map(|fresh| fresh.fingerprint),
    )
}

/// `opencode run --format json` 吐的是事件流；这里把 text 部件收集起来，
/// 再走和 sample 一样的宽松解析（去围栏 / 前缀 / 引号，取首个非空行）。
fn parse_opencode_run_output(body: &str, max_chars: usize) -> Option<String> {
    if let Some(text) = parse_suggestion_response(body, max_chars) {
        return Some(text);
    }
    let mut collected = String::new();
    for line in body.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .or_else(|| value.pointer("/part/text").and_then(Value::as_str));
        if let Some(text) = text {
            collected.push_str(text);
        }
    }
    if !collected.trim().is_empty() {
        // 收集到的正文本身可能就是那行 JSON 信封（提示词要求模型输出
        // `{"suggestion": ...}`），所以要先按信封解，再退到宽松取行。
        if let Some(text) = parse_suggestion_response(&collected, max_chars) {
            return Some(text);
        }
        if let Some(text) = parse_sample_suggestion(&collected, max_chars) {
            return Some(text);
        }
    }
    parse_sample_suggestion(body, max_chars)
}

/// 跟随会话生成：用 OpenCode 自己的 CLI 与模型跑一轮。
/// 上下文从 sqlite 抽出来拼进 prompt，`--dir` 指到空的 scratch 目录，
/// 避免模型在原工作区里动文件；`--session/--fork` 会往真实会话里写消息，不能用。
fn generate_opencode_suggestion(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
) -> Option<SessionSuggestion> {
    let started = Instant::now();
    let context = opencode_suggestion_context(session_id)?;
    let prompt = build_suggestion_prompt(&context, avoid);
    if prompt.len() > 4_000 {
        suggestion_audit(session_id, "opencode", "prompt_too_long", 0, "live", None);
        return None;
    }
    let cli = find_opencode_cli_path().or_else(|| {
        eprintln!(
            "suggestion generator: 未找到可用的 opencode CLI，跟随会话生成跳过；\
             常见原因是 npm 安装时跳过了 postinstall（bin/opencode.exe 成了占位脚本）——\
             修法：cd %APPDATA%/npm/node_modules/opencode-ai && node postinstall.mjs"
        );
        None
    })?;
    let scratch = suggestion_scratch_dir()?;
    let timeout_secs = options.timeout_secs.unwrap_or(CODEX_SUGGESTION_TIMEOUT_SECS);
    let mut command = std::process::Command::new(&cli);
    command.args([
        "run",
        "--dir",
        &path_to_string(&scratch),
        "--title",
        "AgentWatcher Suggestion",
        "--format",
        "json",
        "--",
        &prompt,
    ]);
    let stdout = match run_child_with_timeout_stdin(
        &mut command,
        timeout_secs,
        "OpenCode 建议生成超时，已中止",
        "",
    ) {
        Ok(stdout) => stdout,
        Err(error) => {
            eprintln!("suggestion generator: {error}");
            suggestion_audit(
                session_id,
                "opencode",
                "engine_failed",
                started.elapsed().as_millis() as u64,
                "live",
                None,
            );
            return None;
        }
    };
    let text = parse_opencode_run_output(&stdout, SUGGESTION_MAX_CHARS).or_else(|| {
        eprintln!("suggestion generator: opencode 输出解析失败：{}", stdout.chars().take(200).collect::<String>());
        suggestion_audit(session_id, "opencode", "parse_failed", started.elapsed().as_millis() as u64, "live", None);
        None
    })?;
    match opencode_suggestion_context(session_id).map(|fresh| fresh.fingerprint) {
        Some(fresh) if fresh == context.fingerprint => {}
        _ => {
            suggestion_audit(session_id, "opencode", "stale", started.elapsed().as_millis() as u64, "live", None);
            return None;
        }
    }
    suggestion_audit(session_id, "opencode", "generated", started.elapsed().as_millis() as u64, "live", None);
    Some(SessionSuggestion {
        session_id: session_id.to_string(),
        provider: "opencode".to_string(),
        text,
        question: None,
        options: None,
        fingerprint: context.fingerprint,
        engine_label: Some("opencode/run".to_string()),
        created_at_ms: current_time_ms(),
    })
}

/// `codex exec` 单轮生成的公共执行段。codex / workbuddy / 跨引擎三条路径共用，
/// 各自的差别只在上下文从哪来、以及防陈旧时怎么重算指纹。
#[allow(clippy::too_many_arguments)]
fn codex_exec_suggestion(
    session_id: &str,
    prompt: &str,
    options: &SuggestionEngineOptions,
    provider_label: &str,
    trigger: &str,
    context: &SuggestionContext,
    engine_label: (&str, &str),
    started: Instant,
    fresh_fingerprint: impl FnOnce() -> Option<String>,
) -> Option<SessionSuggestion> {
    if prompt.len() > 4_000 {
        // 官方 MAX_PROMPT_BYTES = 4000，超了直接放弃而不是截断。
        eprintln!("suggestion generator: prompt 超过 4000 字节，跳过");
        suggestion_audit(session_id, provider_label, "prompt_too_long", 0, trigger, Some(engine_label));
        return None;
    }
    let cli = codex_cli_path()?;
    let node = which_node()?;
    let scratch = suggestion_scratch_dir()?;
    // 每个会话一个输出文件，避免并发生成互相覆盖。
    let key = codex_session_key(session_id)
        .or_else(|| session_id.split([':', '/']).next_back())
        .unwrap_or("unknown");
    let output_file = scratch.join(format!("codex-suggestion-{key}.txt"));
    let _ = std::fs::remove_file(&output_file);
    let args = codex_exec_args(
        &cli.to_string_lossy(),
        &path_to_string(&scratch),
        &path_to_string(&output_file),
        options,
    );
    let mut command = std::process::Command::new(&node);
    command.args(&args).current_dir(&scratch);
    let timeout_secs = options.timeout_secs.unwrap_or(CODEX_SUGGESTION_TIMEOUT_SECS);
    let stdout = match run_child_with_timeout_stdin(
        &mut command,
        timeout_secs,
        &format!("Codex 建议生成超时（{timeout_secs} 秒），已中止"),
        prompt,
    ) {
        Ok(stdout) => stdout,
        Err(error) => {
            eprintln!("suggestion generator: {error}");
            suggestion_audit(session_id, provider_label, "engine_failed", started.elapsed().as_millis() as u64, trigger, Some(engine_label));
            let _ = std::fs::remove_file(&output_file);
            return None;
        }
    };
    // 优先读 -o 落盘的最终文本，兜底从事件流取 agent_message。
    let raw = std::fs::read_to_string(&output_file)
        .ok()
        .filter(|text| !text.trim().is_empty())
        .or_else(|| parse_codex_agent_message(&stdout));
    let _ = std::fs::remove_file(&output_file);
    let text = raw.and_then(|body| parse_suggestion_response(&body, SUGGESTION_MAX_CHARS));
    let Some(text) = text else {
        eprintln!(
            "suggestion generator: 输出解析失败，stdout 尾部 200 字：{}",
            stdout.chars().rev().take(200).collect::<String>()
        );
        suggestion_audit(session_id, provider_label, "parse_failed", started.elapsed().as_millis() as u64, trigger, Some(engine_label));
        return None;
    };
    // 防陈旧：对齐官方 thread_sample 的「sample source changed」复核。
    // 生成期间源会话又前进了，这条建议就作废，避免把旧建议展示成新建议。
    match fresh_fingerprint() {
        Some(fresh) if fresh != context.fingerprint => {
            eprintln!("suggestion generator: 源会话已前进，丢弃陈旧建议 {session_id}");
            suggestion_audit(session_id, provider_label, "stale", started.elapsed().as_millis() as u64, trigger, Some(engine_label));
            return None;
        }
        None => {
            suggestion_audit(session_id, provider_label, "stale", started.elapsed().as_millis() as u64, trigger, Some(engine_label));
            return None;
        }
        _ => {}
    }
    suggestion_audit(session_id, provider_label, "generated", started.elapsed().as_millis() as u64, trigger, Some(engine_label));
    // provider 记源会话所属 agent，而不是实际执行生成的引擎：
    // WorkBuddy / 跨引擎会话复用 codex exec 生成，卡片仍要挂回原来的 agent 上。
    Some(SessionSuggestion {
        session_id: session_id.to_string(),
        provider: provider_label.to_string(),
        text,
        question: None,
        options: None,
        fingerprint: context.fingerprint.clone(),
        engine_label: Some(if trigger == "cross_codex" {
            "codex/cross".to_string()
        } else {
            "codex/exec".to_string()
        }),
        created_at_ms: current_time_ms(),
    })
}

/// 组装 codex exec 的参数。抽成纯函数便于单测锁住必需 flag。
/// --ephemeral 不落盘、--skip-git-repo-check 允许 scratch 目录（实测缺了会直接退出码 1）、
/// -s read-only 禁副作用、-o 拿最终文本、末尾 "-" 表示 prompt 从 stdin 读。
fn codex_exec_args(
    cli: &str,
    scratch: &str,
    output_file: &str,
    options: &SuggestionEngineOptions,
) -> Vec<String> {
    let mut args = vec![
        cli.to_string(),
        "exec".to_string(),
        "--json".to_string(),
        "--ephemeral".to_string(),
        "--skip-git-repo-check".to_string(),
        "-s".to_string(),
        "read-only".to_string(),
        "-C".to_string(),
        scratch.to_string(),
        "-o".to_string(),
        output_file.to_string(),
    ];
    // 模型与推理档显式指定时就覆盖用户 config.toml 的默认值；
    // 不指定则沿用本机配置（与官方「服务端下发 + 父线程回退」的语义一致）。
    if let Some(model) = options.model.as_deref().filter(|value| !value.trim().is_empty()) {
        args.push("-m".to_string());
        args.push(model.trim().to_string());
    }
    if let Some(effort) = options.effort.as_deref().filter(|value| !value.trim().is_empty()) {
        args.push("-c".to_string());
        args.push(format!("model_reasoning_effort={}", effort.trim()));
    }
    args.push("-".to_string());
    args
}

// ============ 生图（imagegen）：codex exec 原生通道 ============
// 编排模型读 skill、组提示词、调内置 image_gen 工具；生图在 Codex 云端执行，
// 生图模型由云端自动选择——本模块不出现也不配置任何生图模型名（版本不绑定，2026-11-10 拍板）。
// 实测（codex-cli 0.167.0，2026-11-10）：
//   - read-only 沙箱下内置工具可用（工具在云端执行，本地无副作用）；
//   - 事件流首条是 {"type":"thread.started","thread_id":"…"}；
//   - 产物落 <CODEX_HOME>\generated_images\<thread_id>\exec-<uuid>.png；
//   - 未登录态事件流出现 401 Unauthorized；
//   - 编排模型自己会读 <CODEX_HOME>\skills\.system\imagegen\SKILL.md（在场时无需注入）。

/// 内嵌固化副本：本机 2026-11-10 版 imagegen skill 的逐字节冻结。
/// 系统侧 skill 在场时由 Codex 自读最新版；不在场时才把这份附进提示词。
const EMBEDDED_IMAGEGEN_SKILL: &str = include_str!("imagegen_skill/SKILL.md");
const IMAGEGEN_DEFAULT_TIMEOUT_SECS: u64 = 240;

/// 提示词模板来源：系统 skill（Codex 自读）或内嵌固化副本（CLI 注入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagegenPromptSource {
    SystemSkill,
    Embedded,
}

impl ImagegenPromptSource {
    pub fn label(&self) -> &'static str {
        match self {
            ImagegenPromptSource::SystemSkill => "system-skill",
            ImagegenPromptSource::Embedded => "embedded",
        }
    }
}

/// 生图结果：output_path 是复制后的最终产物（generated_images 原件保留）。
#[derive(Debug)]
pub struct CodexImagegenOutcome {
    pub output_path: PathBuf,
    pub source_path: PathBuf,
    pub prompt_source: &'static str,
    pub thread_id: String,
    pub elapsed_ms: u64,
    /// 本次 exec 的编排模型 token 用量（turn.completed 事件；事件流缺失时为 None）。
    /// 生图本身按张计费（ChatGPT 账号的生图额度），不走 token。
    pub token_usage: Option<CodexExecTokenUsage>,
}

/// codex exec 的 turn.completed usage 字段（2026-11-10 实测形态）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CodexExecTokenUsage {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug)]
pub enum CodexImagegenError {
    CodexUnavailable,
    Timeout { secs: u64 },
    AuthFailed,
    GenerationFailed { detail: String },
}

/// CODEX_HOME 优先，否则 %USERPROFILE%\.codex。产物目录定位与 codex 子进程的家的解析保持一致。
fn codex_home_dir() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| user_home().map(|home| home.join(".codex")))
        .unwrap_or_else(|| PathBuf::from(".codex"))
}

// ---- Codex 会话名称（state_5.sqlite 的 threads.name）----
// Codex 桌面端把会话名称（自动生成或用户命名）持久化在 ~/.codex/state_5.sqlite 的
// threads 表：`name` 列是生成的会话名称（app-server thread/list 的 /name 同源），
// `title` 列只是首条 user 消息的截断。文件扫描分支（无 app-server 的平台 / CLI）
// 直接读这张表补齐名称，让两分支的卡片标题与搜索口径一致。

const CODEX_THREAD_NAME_CACHE_TTL_MS: u64 = 10_000;

struct CachedCodexThreadNames {
    loaded_ms: u64,
    names: HashMap<String, String>,
}

static CODEX_THREAD_NAME_CACHE: OnceLock<Mutex<Option<CachedCodexThreadNames>>> = OnceLock::new();

/// 查某个 Codex thread 的会话名称；state 库缺库/缺表/读失败时返回 None（退回
/// 既有 prompt 标题兜底，扫描不受影响）。带 10s 进程内缓存，避免逐文件重开库。
fn codex_state_thread_name(thread_id: &str) -> Option<String> {
    let now_ms = current_time_ms();
    let cache = CODEX_THREAD_NAME_CACHE.get_or_init(|| Mutex::new(None));
    let Ok(mut guard) = cache.lock() else {
        return None;
    };
    let need_refresh = match guard.as_ref() {
        Some(cached) => now_ms.saturating_sub(cached.loaded_ms) > CODEX_THREAD_NAME_CACHE_TTL_MS,
        None => true,
    };
    if need_refresh {
        let db_path = codex_home_dir().join("state_5.sqlite");
        let names = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)
            .map(|connection| codex_thread_names_from_connection(&connection))
            .unwrap_or_default();
        *guard = Some(CachedCodexThreadNames {
            loaded_ms: now_ms,
            names,
        });
    }
    guard
        .as_ref()?
        .names
        .get(thread_id)
        .map(|name| name.to_string())
}

/// 纯读取函数，便于用内存库做单测。
fn codex_thread_names_from_connection(connection: &Connection) -> HashMap<String, String> {
    let Ok(mut statement) = connection.prepare(
        "select id, name from threads where name is not null and trim(name) <> ''",
    ) else {
        return HashMap::new();
    };
    let Ok(rows) = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
        ))
    }) else {
        return HashMap::new();
    };
    rows.filter_map(Result::ok).collect()
}

/// 系统侧 imagegen skill 的 SKILL.md；存在才返回 Some。
fn system_imagegen_skill_path() -> Option<PathBuf> {
    let path = codex_home_dir()
        .join("skills")
        .join(".system")
        .join("imagegen")
        .join("SKILL.md");
    path.is_file().then_some(path)
}

/// 组装生图提示词。Embedded 来源时前置固化副本全文（系统 skill 缺失，Codex 无从自读）。
pub fn build_imagegen_prompt(user_prompt: &str, source: ImagegenPromptSource) -> String {
    let instruction = format!(
        "Generate one image for the request below. Use the built-in `image_gen` tool (default built-in tool mode). \
Keep the generated file at its default location; do not move, rename, convert or re-encode it. \
When done, reply with exactly one line: the absolute path of the generated image file.\n\nRequest:\n{user_prompt}"
    );
    match source {
        ImagegenPromptSource::SystemSkill => instruction,
        ImagegenPromptSource::Embedded => {
            format!("{EMBEDDED_IMAGEGEN_SKILL}\n\n---\n\n{instruction}")
        }
    }
}

/// 生图 exec 参数：对齐建议管线的 flag 集；沙箱 read-only（实测内置工具在 read-only 下可用）。
/// 不传 -m、不传 effort：生图模型由云端选择，本函数不得出现模型覆盖项。
fn imagegen_exec_args(cli: &str, scratch: &str) -> Vec<String> {
    vec![
        cli.to_string(),
        "exec".to_string(),
        "--json".to_string(),
        "--ephemeral".to_string(),
        "--skip-git-repo-check".to_string(),
        "-s".to_string(),
        "read-only".to_string(),
        "-C".to_string(),
        scratch.to_string(),
        "-".to_string(),
    ]
}

/// 从事件流提取 thread_id（{"type":"thread.started","thread_id":"…"}）。逐行宽容解析，坏行跳过。
fn parse_codex_thread_id(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) == Some("thread.started") {
            if let Some(id) = value.get("thread_id").and_then(Value::as_str) {
                if !id.is_empty() {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

/// 从事件流提取最后一次 turn.completed 的 usage（token 用量）。取最后一次是因为
/// 重试/续轮时会有多条，末值代表累计口径的最终快照。
fn parse_codex_token_usage(stdout: &str) -> Option<CodexExecTokenUsage> {
    let mut usage = None;
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("turn.completed") {
            continue;
        }
        let Some(node) = value.get("usage") else { continue };
        usage = Some(CodexExecTokenUsage {
            input_tokens: node.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
            cached_input_tokens: node.get("cached_input_tokens").and_then(Value::as_u64).unwrap_or(0),
            output_tokens: node.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    usage
}

/// 产物目录里 mtime 最新的 png（产物名形态 exec-<uuid>.png，放宽为 *.png 兜底）。
fn pick_latest_image(dir: &Path) -> Option<PathBuf> {
    let mut latest: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let is_png = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
        if !is_png {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if latest
            .as_ref()
            .map_or(true, |(time, _)| modified > *time)
        {
            latest = Some((modified, path));
        }
    }
    latest.map(|(_, path)| path)
}

/// 生图临时工作区：落在 %TEMP% 下（工作区黑名单本来就挡 %TEMP%，不产生卡片噪音）。
fn imagegen_scratch_dir() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("AgentWatcher").join("imagegen-scratch");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// codex exec 的生图专用 runner：复用超时/CREATENO_WINDOW 语义，但**不等进程退出就监视 stdout**。
/// 原因（2026-11-10 实测）：未登录态 codex 收到 401 后会持续重连不退出，等退出才扫 stdout
/// 会把登录失败误报成超时。这里用读线程增量攒 stdout，主循环一旦看到 401/Unauthorized
/// 就 kill 子进程并返回登录失败。
fn run_codex_exec_with_auth_watch(
    command: &mut std::process::Command,
    timeout_secs: u64,
    timeout_message: &str,
    prompt: &str,
) -> Result<String, String> {
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动子进程：{error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(prompt.as_bytes())
            .map_err(|error| format!("写入子进程 stdin 失败：{error}"))?;
    }
    let collected = Arc::new(Mutex::new(String::new()));
    let writer = Arc::clone(&collected);
    let stdout_handle = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let Some(mut stream) = stdout_handle else { return };
        // 分块增量追加：read_to_string 要等 EOF 才返回，中途监视看不到任何内容。
        // 多字节字符跨块截断产生的替换符不影响 ASCII 特征串（401/Unauthorized）的判定。
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
                    if let Ok(mut target) = writer.lock() {
                        target.push_str(&text);
                    }
                }
            }
        }
    });
    // stderr 也纳入监视：实测（2026-11-10，codex-cli 0.167.0）未登录态的
    // {"type":"error","message":"Reconnecting... 401 Unauthorized..."} 走 stderr，不在 stdout。
    let stderr_writer = Arc::clone(&collected);
    let stderr_handle = child.stderr.take();
    let stderr_reader = std::thread::spawn(move || {
        let Some(mut stream) = stderr_handle else { return };
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&chunk[..read]).into_owned();
                    if let Ok(mut target) = stderr_writer.lock() {
                        target.push_str(&text);
                    }
                }
            }
        }
    });
    let saw_unauthorized = || {
        collected
            .lock()
            // 特征串取 "401 Unauthorized"：裸 "401" 会误杀画「HTTP 401 错误页」这类
            // 提示词的正常生图（模型回复里就会出现 401 字样）。评审 R1。
            .map(|buffer| {
                buffer.contains("401 Unauthorized") || buffer.to_lowercase().contains("401 unauthorized")
            })
            .unwrap_or(false)
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if saw_unauthorized() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err("__CODEX_AUTH_FAILED__".to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = reader.join();
                let _ = stderr_reader.join();
                let output = Arc::try_unwrap(collected)
                    .map(|mutex| mutex.into_inner().unwrap_or_default())
                    .unwrap_or_default();
                if status.success() {
                    return Ok(output);
                }
                // stderr 已被监视线程接管，错误头改用合并输出的尾部（stdout+stderr 混排，
                // 逐行 JSON 解析会跳过非事件行，不影响 thread_id 提取）。
                let head: String = output.trim().chars().rev().take(200).collect::<String>().chars().rev().collect();
                return Err(format!("子进程失败（退出码 {}）：{head}", status.code().unwrap_or(-1)));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    let _ = stderr_reader.join();
                    return Err(timeout_message.to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Err(error) => return Err(format!("等待子进程失败：{error}")),
        }
    }
}

/// 经 codex exec 原生通道生图：组提示词 → 跑 exec → 事件流取 thread_id →
/// 从 generated_images 取产物 → 复制到 out_path（默认 %TEMP%\AgentWatcher\imagegen\image-<thread前8>.png）。
pub fn generate_image_via_codex(
    user_prompt: &str,
    out_path: Option<&Path>,
    timeout_secs: Option<u64>,
) -> Result<CodexImagegenOutcome, CodexImagegenError> {
    let started = Instant::now();
    let timeout = timeout_secs.unwrap_or(IMAGEGEN_DEFAULT_TIMEOUT_SECS);
    let classify_spawn_error = |error: String| {
        if error == "__CODEX_AUTH_FAILED__"
            || error.contains("401 Unauthorized")
            || error.to_lowercase().contains("401 unauthorized")
        {
            CodexImagegenError::AuthFailed
        } else if error.contains("生图超时") {
            CodexImagegenError::Timeout { secs: timeout }
        } else {
            CodexImagegenError::GenerationFailed { detail: error }
        }
    };
    let cli = codex_cli_path().ok_or(CodexImagegenError::CodexUnavailable)?;
    let node = which_node().ok_or(CodexImagegenError::CodexUnavailable)?;
    let scratch = imagegen_scratch_dir().ok_or(CodexImagegenError::CodexUnavailable)?;
    let source = if system_imagegen_skill_path().is_some() {
        ImagegenPromptSource::SystemSkill
    } else {
        ImagegenPromptSource::Embedded
    };
    let prompt = build_imagegen_prompt(user_prompt, source);
    let args = imagegen_exec_args(&cli.to_string_lossy(), &path_to_string(&scratch));
    let mut command = std::process::Command::new(&node);
    command.args(&args).current_dir(&scratch);
    let stdout = run_codex_exec_with_auth_watch(
        &mut command,
        timeout,
        &format!("Codex 生图超时（{timeout} 秒），已中止"),
        &prompt,
    )
    .map_err(classify_spawn_error)?;
    if stdout.contains("401 Unauthorized") || stdout.to_lowercase().contains("401 unauthorized") {
        return Err(CodexImagegenError::AuthFailed);
    }
    let thread_id = parse_codex_thread_id(&stdout).ok_or_else(|| CodexImagegenError::GenerationFailed {
        detail: "事件流缺少 thread.started".to_string(),
    })?;
    let token_usage = parse_codex_token_usage(&stdout);
    let images_dir = codex_home_dir().join("generated_images").join(&thread_id);
    let source_path = pick_latest_image(&images_dir).ok_or_else(|| CodexImagegenError::GenerationFailed {
        detail: format!("产物目录没有图片：{}", images_dir.display()),
    })?;
    let output_path = match out_path {
        Some(path) => path.to_path_buf(),
        None => {
            let stem: String = thread_id.chars().take(8).collect();
            std::env::temp_dir()
                .join("AgentWatcher")
                .join("imagegen")
                .join(format!("image-{stem}.png"))
        }
    };
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| CodexImagegenError::GenerationFailed { detail: format!("创建输出目录失败：{error}") })?;
    }
    std::fs::copy(&source_path, &output_path)
        .map_err(|error| CodexImagegenError::GenerationFailed { detail: format!("复制产物失败：{error}") })?;
    Ok(CodexImagegenOutcome {
        output_path,
        source_path,
        prompt_source: source.label(),
        thread_id,
        elapsed_ms: started.elapsed().as_millis() as u64,
        token_usage,
    })
}

/// Codex 建议：从 JSONL 提取上下文 → v5 提示词 → codex exec 单轮生成 → 解析 → 防陈旧复核。
/// 命令参数与解析口径 2026-11-09 修正（见逆向报告 §8）：
/// prompt 走 stdin、-o 拿最终文本，JSONL agent_message 兜底；
/// 不再复用 ZCode 的 {"response":…} 信封解析。
/// 建议的上下文来源。引擎统一是 codex exec，差别只在「从哪个 agent 的会话里读上下文」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuggestionSource {
    Codex,
    Workbuddy,
}

fn generate_codex_suggestion(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
) -> Option<SessionSuggestion> {
    generate_with_codex_engine(session_id, avoid, options, SuggestionSource::Codex)
}

/// WorkBuddy 会话复用同一套 codex exec 引擎：上下文来自 WorkBuddy 转录，
/// 生成质量仍按官方 v5 契约校验。资格校验不套用源模型（WorkBuddy 可能是别家模型）。
fn generate_workbuddy_suggestion(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
) -> Option<SessionSuggestion> {
    generate_with_codex_engine(session_id, avoid, options, SuggestionSource::Workbuddy)
}

// ---- Codex app-server 热路径（thread/sample） ----

/// app-server 的 JSON-RPC 客户端，只服务建议生成。
/// codex 0.167 把 `thread/sample` 编译进了二进制但没导出到公开 schema，
/// 客户端必须声明 `experimentalApi` 才能调用。这里按最小面实现，不引入通用 RPC 层。
struct CodexAppServer {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    next_id: u64,
}

impl CodexAppServer {
    fn spawn(node: &Path, cli: &Path, cwd: &Path) -> Result<Self, String> {
        let mut command = std::process::Command::new(node);
        command
            .arg(cli)
            .arg("app-server")
            // 建议只读文本，不需要 MCP 工具；关掉可省 5-7 秒的 MCP 冷启动。
            .arg("-c")
            .arg("mcp_servers={}")
            // 与官方预测同款服务档；常驻 server 走的是另一条启动参数，这里保持一致。
            .arg("-c")
            .arg(format!("service_tier={}", codex_service_tier()))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动 codex app-server：{error}"))?;
        let stdin = child.stdin.take().ok_or_else(|| "app-server 的 stdin 不可用".to_string())?;
        let stdout = child.stdout.take().ok_or_else(|| "app-server 的 stdout 不可用".to_string())?;
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let reader = std::io::BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            next_id: 0,
        })
    }

    fn notify(&mut self, method: &str, params: serde_json::Value) -> Result<(), String> {
        self.write(&serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> Result<u64, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        Ok(id)
    }

    fn write(&mut self, value: &serde_json::Value) -> Result<(), String> {
        use std::io::Write;
        let mut line = serde_json::to_string(value).map_err(|error| format!("序列化请求失败：{error}"))?;
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|error| format!("写入 app-server 失败：{error}"))?;
        self.stdin
            .flush()
            .map_err(|error| format!("刷新 app-server stdin 失败：{error}"))
    }

    /// 等指定 id 的响应。期间的 notification（thread/started、turn/* 等）直接跳过。
    fn wait(&mut self, id: u64, deadline: Instant) -> Result<serde_json::Value, String> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err("app-server 响应超时".to_string());
            }
            let line = self
                .lines
                .recv_timeout(left)
                .map_err(|_| "app-server 响应超时".to_string())?;
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if value.get("id").and_then(|value| value.as_u64()) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                let message = error
                    .get("message")
                    .and_then(|value| value.as_str())
                    .unwrap_or("未知错误");
                return Err(message.to_string());
            }
            return Ok(value.get("result").cloned().unwrap_or(serde_json::Value::Null));
        }
    }

    fn initialize(&mut self, deadline: Instant) -> Result<(), String> {
        let id = self.request(
            "initialize",
            serde_json::json!({
                "clientInfo": {
                    "name": "agentwatcher",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "capabilities": { "experimentalApi": true },
            }),
        )?;
        self.wait(id, deadline)?;
        self.notify("initialized", serde_json::json!({}))
    }
}

impl Drop for CodexAppServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// sample 的「采样指令」：fork 已带上完整历史，所以这里只说清要什么，不复述对话。
fn build_sample_instruction(avoid: Option<&str>) -> String {
    let mut instruction = String::new();
    instruction.push_str("这是 AgentWatcher 发起的预测请求，不是用户本人写的消息。\n");
    instruction.push_str("根据这段会话的完整上下文，预测用户接下来最可能敲进输入框的一句话。\n");
    instruction.push_str("要求：\n");
    instruction.push_str("- 只输出这一句话本身：不要解释、不要加引号、不要 markdown、不要 JSON 包装。\n");
    instruction.push_str("- 一句话，不超过 120 个字。\n");
    instruction.push_str("- 指向具体的下一步动作与对象（文件、函数、测试、命令），不要泛泛的跟进。\n");
    instruction.push_str("- 用用户自己的口吻，保留他认为必要的约束；不要复述助手刚给出的结论。\n");
    if let Some(avoid) = avoid {
        instruction.push_str(&format!("- 避开这条已经给过的建议：{avoid}；给出明显不同的方向。\n"));
    }
    instruction
}

/// 解析 sample 返回的裸文本：模型偶尔仍会包一层引号、代码围栏或「用户：」前缀。
fn parse_sample_suggestion(body: &str, max_chars: usize) -> Option<String> {
    let mut text = body.trim();
    if let Some(stripped) = text.strip_prefix("```") {
        text = stripped.trim_start_matches(|c: char| c.is_ascii_alphabetic()).trim_start();
        if let Some(without_suffix) = text.strip_suffix("```") {
            text = without_suffix.trim();
        }
    }
    let line = text
        .lines()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())?;
    let mut line = line.trim_start_matches(['-', '*', '·']).trim_start();
    for prefix in ["suggestion:", "建议：", "建议:", "用户：", "用户:"] {
        if let Some(stripped) = line.strip_prefix(prefix) {
            line = stripped.trim();
        }
    }
    let trimmed = line
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '「' | '」' | '『' | '』'));
    let trimmed = trimmed.trim();
    if trimmed.is_empty() || trimmed.chars().count() > max_chars {
        return None;
    }
    Some(trimmed.to_string())
}

/// sample 会把整段历史喂给模型（fork 不走增量，历史部分几乎不命中缓存），
/// 耗时随会话线性增长。实测：622KB（约 8 万 token）12.5 秒，4.3MB（约 32 万）27 秒；
/// 而 exec 固定只带尾部 4 轮（约 3.4 万 token），约 11-12 秒。
/// 1MB（约 5 万 token）是两者的交叉点，超过就交给 exec。
const CODEX_SAMPLE_MAX_ROLLOUT_BYTES: u64 = 1024 * 1024;

/// 纯函数便于单测：rollout 体积是否在 sample 的预算内。
fn rollout_within_sample_budget(bytes: u64) -> bool {
    bytes <= CODEX_SAMPLE_MAX_ROLLOUT_BYTES
}

/// Auto 引擎的选路：只有小会话才值得走 sample。
fn codex_sample_affordable(session_id: &str) -> bool {
    codex_session_file(session_id)
        .and_then(|path| std::fs::metadata(path).ok())
        .is_some_and(|meta| rollout_within_sample_budget(meta.len()))
}

/// 同一个时刻只跑一个 sample 进程（见 `codex_sample_attempt` 的说明）。
static CODEX_SAMPLE_SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// sample 四步（read → fork → sample → archive）与传输无关：
/// 常驻 WS server 与一次性 stdio 进程各实现一份，流程只写一遍。
trait SampleRpc {
    fn rpc(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout_secs: u64,
    ) -> Result<serde_json::Value, String>;
}

impl SampleRpc for CodexWsClient {
    fn rpc(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout_secs: u64,
    ) -> Result<serde_json::Value, String> {
        self.request_with_timeout(method, params, timeout_secs.saturating_mul(1_000))
    }
}

impl SampleRpc for CodexAppServer {
    fn rpc(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout_secs: u64,
    ) -> Result<serde_json::Value, String> {
        let id = self.request(method, params)?;
        self.wait(
            id,
            Instant::now() + std::time::Duration::from_secs(timeout_secs.max(1)),
        )
    }
}

/// 采样主流程。桌面端会独占 `thread-writer-locks/<id>.lock`，`thread/resume` 必然
/// Access Denied，所以走 `thread/read`（只读）→ `thread/fork`（持久副本）→ `thread/sample`。
fn codex_sample_flow<R: SampleRpc>(
    rpc: &mut R,
    thread_key: &str,
    cwd: &str,
    avoid: Option<&str>,
    timeout_secs: u64,
) -> Result<String, String> {
    let read = rpc.rpc(
        "thread/read",
        serde_json::json!({ "threadId": thread_key, "includeTurns": true }),
        timeout_secs,
    )?;
    let turns = read
        .pointer("/thread/turns")
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    let expected_turn = turns
        .last()
        .and_then(|turn| turn.get("id"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| "源会话没有可用的 turn".to_string())?
        .to_string();

    // ephemeral 副本过不了 thread/sample 的 persistent root 校验，只能用持久副本。
    let fork = rpc.rpc(
        "thread/fork",
        serde_json::json!({ "threadId": thread_key, "cwd": cwd }),
        timeout_secs,
    )?;
    let fork_id = fork
        .pointer("/thread/id")
        .and_then(|value| value.as_str())
        .ok_or_else(|| "fork 未返回线程 id".to_string())?
        .to_string();

    let instruction = build_sample_instruction(avoid);
    let sampled = rpc.rpc(
        "thread/sample",
        serde_json::json!({
            "threadId": fork_id,
            "expectedTurnId": expected_turn,
            "prompt": instruction,
            "disableMcp": true,
        }),
        timeout_secs,
    );

    // 副本用完即归档，避免每次预测都往用户的会话列表里多塞一条。
    let _ = rpc.rpc(
        "thread/archive",
        serde_json::json!({ "threadId": fork_id }),
        3,
    );

    let sampled = sampled?;
    let text = sampled
        .get("text")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    parse_sample_suggestion(text, SUGGESTION_MAX_CHARS).ok_or_else(|| {
        format!(
            "sample 输出无法解析：{}",
            text.chars().take(120).collect::<String>()
        )
    })
}

/// sample 引擎跑一次预测，返回建议正文。
/// 首选复用常驻 app-server（扫描时已经拉起，省掉 3–5 秒冷启动）；
/// 它不可用时退回一次性 stdio 进程，仍然不走 `thread/resume`。
fn codex_sample_text(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
    context: &SuggestionContext,
) -> Result<String, String> {
    let thread_key = codex_session_key(session_id)
        .ok_or_else(|| "会话 ID 不是 Codex thread".to_string())?;
    let scratch = suggestion_scratch_dir().ok_or_else(|| "无法创建建议临时目录".to_string())?;
    let timeout_secs = options.timeout_secs.unwrap_or(CODEX_SUGGESTION_TIMEOUT_SECS);
    let cwd = if !context.workspace_path.is_empty() && Path::new(&context.workspace_path).exists() {
        context.workspace_path.clone()
    } else {
        path_to_string(&scratch)
    };

    match ensure_codex_suggestion_server() {
        Ok(port) => match CodexWsClient::connect(port) {
            Ok(mut client) => match client.initialize() {
                Ok(()) => {
                    return codex_sample_flow(&mut client, &thread_key, &cwd, avoid, timeout_secs)
                }
                Err(reason) => eprintln!("suggestion generator: 常驻 app-server 握手失败（{reason}）"),
            },
            Err(reason) => eprintln!("suggestion generator: 连不上常驻 app-server（{reason}）"),
        },
        Err(reason) => eprintln!("suggestion generator: 常驻 app-server 不可用（{reason}）"),
    }

    let cli = codex_cli_path().ok_or_else(|| "未找到 Codex CLI（npm 全局 @openai/codex）".to_string())?;
    let node = which_node().ok_or_else(|| "未找到 node，无法拉起 app-server".to_string())?;
    let mut server = CodexAppServer::spawn(&node, &cli, &scratch)?;
    server.initialize(Instant::now() + std::time::Duration::from_secs(timeout_secs))?;
    codex_sample_flow(&mut server, &thread_key, &cwd, avoid, timeout_secs)
}


/// sample 分支的完整流程：资格校验 → 采样 → 防陈旧复核 → 审计。
fn codex_sample_attempt(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
    started: Instant,
) -> Result<SessionSuggestion, String> {
    // 每个 app-server 进程要吃几百 MB；扫描时多个会话同时触发会把内存打满。
    // 抢不到槽位就直接回落 exec，不排队（排队只会让建议更晚到）。
    let _slot = CODEX_SAMPLE_SLOT
        .try_lock()
        .map_err(|_| "已有采样在进行，避免并发拉起多个 app-server".to_string())?;
    let (context, meta) = codex_suggestion_context(session_id)
        .ok_or_else(|| "找不到该 Codex 会话的 JSONL，或没有可用的对话正文".to_string())?;
    if let Err(reason) = suggestion_eligibility(
        meta.model_provider.as_deref(),
        meta.model.as_deref(),
        meta.plan_mode,
    ) {
        return Err(format!("资格校验未通过（{reason}）"));
    }
    // sample 的模型与档位由 fork 出的父线程决定，`--model` / `--effort` 对它无效。
    // 审计里如实写「继承父线程」，不把 CLI 传进来的档位记成实际档位。
    let engine_label = ("session", "inherited");
    let text = match codex_sample_text(session_id, avoid, options, &context) {
        Ok(text) => text,
        Err(reason) => {
            suggestion_audit(
                session_id,
                "codex",
                "sample_failed",
                started.elapsed().as_millis() as u64,
                &reason,
                Some(engine_label),
            );
            return Err(reason);
        }
    };
    // 防陈旧：与 exec 引擎同一口径。
    match codex_suggestion_context(session_id).map(|(fresh, _)| fresh.fingerprint) {
        Some(fresh) if fresh == context.fingerprint => {}
        Some(_) => {
            suggestion_audit(
                session_id,
                "codex",
                "stale",
                started.elapsed().as_millis() as u64,
                "live",
                Some(engine_label),
            );
            return Err("生成期间源会话已前进".to_string());
        }
        None => {
            suggestion_audit(
                session_id,
                "codex",
                "stale",
                started.elapsed().as_millis() as u64,
                "live",
                Some(engine_label),
            );
            return Err("复核时读不到会话".to_string());
        }
    }
    suggestion_audit(
        session_id,
        "codex",
        "generated",
        started.elapsed().as_millis() as u64,
        "live",
        Some(engine_label),
    );
    Ok(SessionSuggestion {
        session_id: session_id.to_string(),
        provider: "codex".to_string(),
        text,
        question: None,
        options: None,
        fingerprint: context.fingerprint,
        engine_label: Some("codex/sample".to_string()),
        created_at_ms: current_time_ms(),
    })
}

fn generate_with_codex_engine(
    session_id: &str,
    avoid: Option<&str>,
    options: &SuggestionEngineOptions,
    source: SuggestionSource,
) -> Option<SessionSuggestion> {
    let started = Instant::now();
    // codex 会话优先走 app-server 的 thread/sample：继承真实历史、命中前缀缓存。
    // 只有 Codex 源才有 thread id，WorkBuddy 会话仍走 exec。
    // Auto 时按 rollout 体积选路：长会话 sample 要全量 prefill，不如 exec 只带尾部几轮。
    if source == SuggestionSource::Codex && options.engine != SuggestionEngine::Exec {
        let affordable = options.engine == SuggestionEngine::Sample
            || codex_sample_affordable(session_id);
        if !affordable {
            eprintln!("suggestion generator: 会话体积超出 sample 预算，走 codex exec");
        } else {
            match codex_sample_attempt(session_id, avoid, options, started) {
                Ok(suggestion) => return Some(suggestion),
                Err(reason) => {
                    if options.engine == SuggestionEngine::Sample {
                        eprintln!("suggestion generator: sample 引擎失败（{reason}）");
                        return None;
                    }
                    eprintln!("suggestion generator: sample 不可用（{reason}），回落 codex exec");
                }
            }
        }
    }
    let provider_label = match source {
        SuggestionSource::Codex => "codex",
        SuggestionSource::Workbuddy => "workbuddy",
    };
    let engine_label = (
        options.model.as_deref().unwrap_or("default"),
        options.effort.as_deref().unwrap_or("default"),
    );
    let context = match source {
        SuggestionSource::Codex => {
            let (context, meta) = codex_suggestion_context(session_id)?;
            if let Err(reason) = suggestion_eligibility(
                meta.model_provider.as_deref(),
                meta.model.as_deref(),
                meta.plan_mode,
            ) {
                eprintln!("suggestion generator: 资格校验未通过（{reason}），跳过 {session_id}");
                suggestion_audit(session_id, provider_label, "ineligible", 0, reason, None);
                return None;
            }
            context
        }
        SuggestionSource::Workbuddy => workbuddy_suggestion_context(session_id)?,
    };
    let prompt = build_suggestion_prompt(&context, avoid);
    codex_exec_suggestion(
        session_id,
        &prompt,
        options,
        provider_label,
        "live",
        &context,
        engine_label,
        started,
        || match source {
            SuggestionSource::Codex => {
                codex_suggestion_context(session_id).map(|(fresh, _)| fresh.fingerprint)
            }
            SuggestionSource::Workbuddy => {
                workbuddy_suggestion_context(session_id).map(|fresh| fresh.fingerprint)
            }
        },
    )
}

/// Codex CLI 路径（npm 全局安装的 @openai/codex）。
fn codex_cli_path() -> Option<PathBuf> {
    // npm 的全局前缀不唯一：装 npm 本体的那个 prefix、WorkBuddy 自带的 node
    // prefix、以及用户自定义 prefix 都可能是 codex 的落点。只认第一个命中的。
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        candidates.push(
            PathBuf::from(appdata)
                .join("npm")
                .join("node_modules")
                .join("@openai")
                .join("codex")
                .join("bin")
                .join("codex.js"),
        );
    }
    // WorkBuddy 自带的 node 运行时，其 npm 全局根就在这里。
    if let Some(home) = user_home() {
        let binaries = PathBuf::from(home).join(".workbuddy").join("binaries").join("node").join("versions");
        if let Ok(entries) = std::fs::read_dir(&binaries) {
            for entry in entries.flatten() {
                candidates.push(
                    entry
                        .path()
                        .join("node_modules")
                        .join("@openai")
                        .join("codex")
                        .join("bin")
                        .join("codex.js"),
                );
            }
        }
    }
    // macOS / Linux：npm 全局包落在 <prefix>/lib/node_modules（homebrew node 是
    // /opt/homebrew，系统 node 是 /usr/local，用户自设 prefix 常见 ~/.npm-global）。
    if let Some(home) = user_home() {
        candidates.push(
            home.join(".npm-global")
                .join("lib")
                .join("node_modules")
                .join("@openai")
                .join("codex")
                .join("bin")
                .join("codex.js"),
        );
    }
    for prefix in ["/opt/homebrew", "/usr/local"] {
        candidates.push(
            PathBuf::from(prefix)
                .join("lib")
                .join("node_modules")
                .join("@openai")
                .join("codex")
                .join("bin")
                .join("codex.js"),
        );
    }
    candidates.into_iter().find(|path| path.exists())
}

/// Codex 会话的 JSONL 文件路径。按 `sessions/YYYY/MM/DD` 日期分区倒序找，命中即返回。
/// 同一 thread 可能有多个 rollout 片段（resume/fork 会追加 `_<新uuid>` 后缀文件），
/// 同名日期内按文件名倒序，保证拿到最新片段（上下文尾部才有意义）。
fn codex_session_file(session_id: &str) -> Option<PathBuf> {
    let key = codex_session_key(session_id)?;
    let sessions_dir = user_home().map(|home| home.join(".codex").join("sessions"))?;
    fn sorted_dirs(dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect()
            })
            .unwrap_or_default();
        dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        dirs
    }
    fn find_in_day(dir: &Path, key: &str) -> Option<PathBuf> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.extension().is_some_and(|ext| ext == "jsonl")
                            && path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| name.contains(key))
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        files.into_iter().next()
    }
    for year in sorted_dirs(&sessions_dir) {
        for month in sorted_dirs(&year) {
            for day in sorted_dirs(&month) {
                if let Some(found) = find_in_day(&day, key) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Codex 会话上下文：最近若干轮 + 工作区 + 指纹 + 资格信息。
/// 修正点（2026-11-09）：workspace 从 session_meta.cwd 取；fingerprint 从 payload.id
/// 取（旧代码取顶层 id，Codex JSONL 顶层没有该字段，导致指纹恒空）；
/// 尾部 4 轮若全是 assistant，补入最近一条 user 轮，避免提示词只看到模型自述。
fn codex_suggestion_context(session_id: &str) -> Option<(SuggestionContext, CodexSuggestionMeta)> {
    let jsonl_path = codex_session_file(session_id)?;
    let content = std::fs::read_to_string(&jsonl_path).ok()?;
    let mut all: Vec<(String, String, String)> = Vec::new();
    let mut workspace_path = String::new();
    let mut meta = CodexSuggestionMeta::default();
    for line in content.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let item_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = value.get("payload").unwrap_or(&value);
        if item_type == "session_meta" && workspace_path.is_empty() {
            workspace_path = string_at(&value, &["/payload/cwd"]).unwrap_or("").to_string();
            meta.model_provider = string_at(&value, &["/payload/model_provider"]).map(str::to_string);
            meta.plan_mode = string_at(&value, &["/payload/collaboration_mode"])
                .is_some_and(|mode| mode.eq_ignore_ascii_case("plan"));
        }
        if item_type == "turn_context" {
            meta.model = string_at(&value, &["/payload/model"]).map(str::to_string);
        }
        if item_type != "response_item" {
            continue;
        }
        let role = string_at(&value, &["/payload/role"]).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = payload
            .get("content")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("")
            })
            .unwrap_or_default();
        if text.trim().is_empty() {
            continue;
        }
        let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
        let id = string_at(&value, &["/payload/id"]).unwrap_or("").to_string();
        all.push((role.to_string(), text.trim().to_string(), id));
    }
    if all.is_empty() {
        return None;
    }
    let fingerprint = all.last()?.2.clone();
    let mut tail: Vec<(String, String, String)> = all
        .iter()
        .rev()
        .take(SUGGESTION_MAX_TURNS)
        .cloned()
        .collect();
    if !tail.iter().any(|(role, _, _)| role == "user") {
        if let Some(last_user) = all.iter().rev().find(|(role, _, _)| role == "user").cloned() {
            if tail.len() >= SUGGESTION_MAX_TURNS {
                tail.pop();
            }
            tail.push(last_user);
        }
    }
    tail.reverse();
    let turns = tail
        .into_iter()
        .map(|(role, text, _)| (role, text))
        .collect();
    Some((
        SuggestionContext {
            workspace_path,
            turns,
            question: None, // Codex 的 AskUserQuestion 在 JSONL 中格式不同，暂不产出选项芯片
            fingerprint,
        },
        meta,
    ))
}

/// WorkBuddy 后台任务完成通知等自动注入的 user 消息，不是用户本人说的话。
fn is_workbuddy_system_notification(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<task-notification>")
        || trimmed.starts_with("[SYSTEM NOTIFICATION")
        || trimmed.starts_with("<system-reminder")
}

/// WorkBuddy 库里 cwd 存的是小写盘符（`f:/x/y`），卡片统一用 `F:\x\y`。
fn normalize_windows_drive(path: &str) -> String {
    let mut chars: Vec<char> = path.chars().collect();
    if chars.len() > 2 && chars[1] == ':' {
        chars[0] = chars[0].to_ascii_uppercase();
    }
    chars.into_iter().collect()
}

/// WorkBuddy 建议上下文：从 projects/<workspace>/<sessionId>.jsonl 尾部取最近几轮。/// 行结构：`type=message` + `role` + `content[]`（user 用 input_text，assistant 用 output_text），
/// 且消息行自带 `cwd`，可直接当工作区写进提示词。
/// 首条用户消息常混入 `<system-reminder>` 身份注入块，必须先剔除再截断，
/// 否则 300 字预算会被注入文本吃光。
fn workbuddy_suggestion_context(session_id: &str) -> Option<SuggestionContext> {
    const TAIL_BYTES: usize = 2 * 1024 * 1024;
    let key = session_id.strip_prefix("workbuddy:")?;
    let transcript_path = workbuddy_transcript_paths().remove(key)?;
    let file_len = fs::metadata(&transcript_path).ok()?.len();
    let tail_text = read_file_suffix_text(&transcript_path, file_len, TAIL_BYTES)?;
    let mut all: Vec<(String, String, String)> = Vec::new();
    let mut workspace_path = String::new();
    for line in jsonl_lines(&tail_text) {
        let Some(value) = json_value_from_jsonl_line(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let role = value.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        if workspace_path.is_empty() {
            if let Some(cwd) = string_at(&value, &["/cwd"]).filter(|cwd| !cwd.trim().is_empty()) {
                workspace_path = normalize_windows_drive(&workspace_path_display(&cwd));
            }
        }
        let part_type = if role == "user" { "input_text" } else { "output_text" };
        let mut text = workbuddy_message_text(&value, part_type);
        if text.is_empty() {
            // 兜底：不同版本用 "text" 作部件类型。
            text = workbuddy_message_text(&value, "text");
        }
        if role == "user" {
            text = strip_workbuddy_system_reminder_spans(&text);
            // 后台任务完成通知也是 role=user 的自动消息，不是用户本人说的话。
            // 留着会把「用户意图」带偏，直接丢弃。
            if is_workbuddy_system_notification(&text) {
                continue;
            }
        }
        if text.trim().is_empty() {
            continue;
        }
        let text: String = text.chars().take(SUGGESTION_TURN_CHAR_BUDGET).collect();
        let id = string_at(&value, &["/id"]).unwrap_or("").to_string();
        all.push((role.to_string(), text.trim().to_string(), id));
    }
    if all.is_empty() {
        return None;
    }
    let fingerprint = all.last()?.2.clone();
    let mut tail: Vec<(String, String, String)> = all
        .iter()
        .rev()
        .take(SUGGESTION_MAX_TURNS)
        .cloned()
        .collect();
    // 与 Codex 侧同一条口径：上下文必须含至少一条 user 轮，否则模型无从判断用户意图。
    if !tail.iter().any(|(role, _, _)| role == "user") {
        if let Some(last_user) = all.iter().rev().find(|(role, _, _)| role == "user").cloned() {
            if tail.len() >= SUGGESTION_MAX_TURNS {
                tail.pop();
            }
            tail.push(last_user);
        }
    }
    tail.reverse();
    Some(SuggestionContext {
        workspace_path,
        turns: tail.into_iter().map(|(role, text, _)| (role, text)).collect(),
        question: None,
        fingerprint,
    })
}

/// 经 codex exec resume 发送一条消息。
fn send_codex_message_blocking(session_key: &str, text: &str) -> Result<(), String> {
    let cli = codex_cli_path().ok_or("未找到 Codex CLI（npm 全局安装的 @openai/codex）")?;
    let node = which_node().ok_or("未找到 node")?;
    let args = vec![
        cli.to_string_lossy().to_string(),
        "exec".to_string(),
        "resume".to_string(),
        session_key.to_string(),
        text.to_string(),
        "--json".to_string(),
    ];
    let mut command = std::process::Command::new(&node);
    command.args(&args).env("CODEX_QUIET", "1");
    run_child_with_timeout(&mut command, 300, "Codex 发送超时（5 分钟），已中止")
        .map(|_| ())
}

fn which_node() -> Option<PathBuf> {
    let path = std::env::var("PATH").ok()?;
    let node_binary = if cfg!(windows) { "node.exe" } else { "node" };
    for dir in path.split(path_list_separator()) {
        let node = PathBuf::from(dir).join(node_binary);
        if node.is_file() {
            return Some(node);
        }
    }
    None
}

fn opencode_session_directory(session_key: &str) -> Option<String> {
    let db_path = opencode_db_path()?;
    let connection = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)?;
    connection
        .query_row(
            "select directory from session where id = ?1 limit 1",
            rusqlite::params![session_key],
            |row| row.get::<_, String>(0),
        )
        .ok()
}

/// 运行中的 opencode TUI / 桌面端自带本地 HTTP server；找不到再退回 CLI。
fn opencode_running_server_port() -> Option<u16> {
    let mut candidates = discover_opencode_web_server_ports();
    candidates.extend(4096..=4100); // `opencode serve` 的默认端口段
    candidates
        .into_iter()
        .find(|port| probe_opencode_web_server(*port))
}

/// 最小 HTTP POST：只连 127.0.0.1 的明文 server，不引第三方 HTTP 客户端。
fn opencode_http_post_json(port: u16, path: &str, body: &Value) -> Result<(), String> {
    let payload = body.to_string();
    let addr: std::net::SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .map_err(|error| format!("opencode server 地址无效：{error}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
        .map_err(|error| format!("无法连接 opencode server：{error}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.as_bytes().len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("写入 opencode server 失败：{error}"))?;
    let mut buffer = [0u8; 2048];
    let read_len = stream
        .read(&mut buffer)
        .map_err(|error| format!("读取 opencode server 响应失败：{error}"))?;
    let head = String::from_utf8_lossy(&buffer[..read_len]);
    let code = head.split_whitespace().nth(1).unwrap_or("");
    if code.starts_with('2') {
        Ok(())
    } else {
        Err(format!("opencode server 返回 {code}"))
    }
}

/// 发送一条用户消息进已有的 OpenCode 会话。
/// 优先走运行中的 server 的 `prompt_async`（204 立即返回，不等模型跑完），
/// 没 server 时用官方 CLI 的 `run --session <id>` 兜底。
fn send_opencode_message_blocking(id: &str, text: &str) -> Result<(), String> {
    let key = id
        .strip_prefix("opencode:")
        .ok_or_else(|| "只支持 OpenCode 会话的发送".to_string())?;
    if text.trim().is_empty() {
        return Err("发送内容为空".to_string());
    }
    let body = serde_json::json!({ "parts": [{ "type": "text", "text": text }] });
    let mut server_error = "未发现运行中的 opencode server".to_string();
    if let Some(port) = opencode_running_server_port() {
        match opencode_http_post_json(port, &format!("/session/{key}/prompt_async"), &body) {
            Ok(()) => return Ok(()),
            Err(error) => server_error = error,
        }
    }
    let Some(cli) = find_opencode_cli_path() else {
        return Err(format!(
            "无法发送：{server_error}，且本机没有可用的 opencode CLI（npm 包 postinstall 未完成时 bin 是占位脚本）"
        ));
    };
    let cwd = opencode_session_directory(key)
        .unwrap_or_else(|| path_to_string(&std::env::temp_dir()));
    let mut command = std::process::Command::new(&cli);
    command.args(["run", "--session", key, "--dir", &cwd, "--", text]);
    run_child_with_timeout_stdin(&mut command, 300, "OpenCode 发送超时（300 秒），已中止", "")
        .map(|_| ())
        .map_err(|error| format!("{server_error}；CLI 兜底也失败：{error}"))
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn send_opencode_message(
    app: tauri::AppHandle,
    id: String,
    text: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let stale = {
            let Ok(runtime) = suggestion_runtime().lock() else {
                return Err("建议状态不可用".to_string());
            };
            match runtime.current.get(&id) {
                Some(suggestion) => match opencode_suggestion_context(&id) {
                    Some(context) => {
                        !suggestion_fingerprint_valid(suggestion, &context.fingerprint)
                    }
                    None => true,
                },
                None => false,
            }
        };
        if stale {
            return Err("会话已前进，这条建议失效了，请等新建议".to_string());
        }
        send_opencode_message_blocking(&id, &text)?;
        if let Ok(mut runtime) = suggestion_runtime().lock() {
            // 用户手动发过一条：解除自动作答与自动回复的熔断。
            runtime.manual_sent_since_fuse.insert(id.clone(), true);
            runtime.auto_reply_manual_since_fuse.insert(id.clone(), true);
            runtime.current.remove(&id);
            runtime.regen_counts.remove(&id);
            runtime.last_avoid.remove(&id);
        }
        suggestion_audit(&id, "opencode", "accepted", 0, "live", None);
        let _ = app.emit(SESSIONS_CHANGED_EVENT, current_time_ms());
        Ok(())
    })
    .await
    .map_err(|error| format!("send worker failed: {error}"))?
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn send_codex_message(
    app: tauri::AppHandle,
    id: String,
    text: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !(id.starts_with("codex:") || id.starts_with("codex://")) {
            return Err("只支持 Codex 会话的发送".to_string());
        }
        let Some(session_key) = codex_session_key(&id) else {
            return Err("会话 ID 不是合法的 Codex UUID".to_string());
        };
        if text.trim().is_empty() {
            return Err("发送内容为空".to_string());
        }
        // 与官方 expectedTurnId 同义：手头有该会话的建议时先对一遍当前指纹。
        let stale = {
            let Ok(runtime) = suggestion_runtime().lock() else {
                return Err("建议状态不可用".to_string());
            };
            match runtime.current.get(&id) {
                Some(suggestion) => match codex_suggestion_context(&id) {
                    Some((context, _)) => {
                        !suggestion_fingerprint_valid(suggestion, &context.fingerprint)
                    }
                    None => true,
                },
                None => false,
            }
        };
        if stale {
            return Err("会话已前进，这条建议失效了，请等新建议".to_string());
        }
        send_codex_message_blocking(session_key, &text)?;
        if let Ok(mut runtime) = suggestion_runtime().lock() {
            // 用户手动发过一条：解除自动作答与自动回复的熔断。
            runtime.manual_sent_since_fuse.insert(id.clone(), true);
            runtime.auto_reply_manual_since_fuse.insert(id.clone(), true);
            runtime.current.remove(&id);
            runtime.regen_counts.remove(&id);
            runtime.last_avoid.remove(&id);
        }
        suggestion_audit(&id, "codex", "accepted", 0, "live", None);
        let _ = app.emit(SESSIONS_CHANGED_EVENT, current_time_ms());
        Ok(())
    })
    .await
    .map_err(|e| format!("send worker failed: {e}"))?
}

// ---- 按会话的自动作答开关与「换一个」 ----


#[cfg(feature = "gui")]
#[tauri::command]
fn set_zcode_auto_answer(id: String, enabled: bool) -> Result<(), String> {
    if !id.starts_with("zcode:") {
        return Err("只支持 ZCode 会话的自动作答开关".to_string());
    }
    let Ok(mut runtime) = suggestion_runtime().lock() else {
        return Err("建议状态不可用".to_string());
    };
    if enabled {
        runtime.auto_enabled_sessions.insert(id);
    } else {
        runtime.auto_enabled_sessions.remove(&id);
    }
    Ok(())
}

/// 开启/关闭某会话的自动回复：会话停止工作后自动生成一条回复并发回会话。
/// 与 ZCode 的「自动作答」是两件事——自动作答只在结构化选项里挑一个，
/// 自动回复是把生成的建议原文发回会话，适用所有有发送通道的 agent。
#[cfg(feature = "gui")]
#[tauri::command]
fn set_auto_reply(id: String, enabled: bool) -> Result<(), String> {
    if enabled && workflow::active_session_ids().contains(&id) {
        return Err("该会话由工作流任务服务管理；请在工作流中控制跟进".into());
    }
    let provider = session_provider_key(&id).to_string();
    if !auto_reply_supported_provider(&provider) {
        return Err(format!("{provider} 暂不支持自动回复（没有发送通道）"));
    }
    let Ok(mut runtime) = suggestion_runtime().lock() else {
        return Err("建议状态不可用".to_string());
    };
    if enabled {
        runtime.auto_reply_sessions.insert(id.clone());
        runtime.auto_reply_dispatched.remove(&id);
        runtime.auto_reply_times.remove(&id);
        runtime.auto_reply_manual_since_fuse.remove(&id);
    } else {
        runtime.auto_reply_sessions.remove(&id);
        runtime.auto_reply_dispatched.remove(&id);
    }
    Ok(())
}

/// 查询某会话是否开着自动回复（界面回显开关状态用）。
#[cfg(feature = "gui")]
#[tauri::command]
fn get_auto_reply(id: String) -> bool {
    suggestion_runtime()
        .lock()
        .map(|runtime| runtime.auto_reply_sessions.contains(&id))
        .unwrap_or(false)
}

/// 界面上点「丢弃建议」：只清本地状态，不动会话本身。
#[cfg(feature = "gui")]
#[tauri::command]
fn dismiss_suggestion(id: String) {
    if let Ok(mut runtime) = suggestion_runtime().lock() {
        runtime.current.remove(&id);
        runtime.regen_counts.remove(&id);
        runtime.last_avoid.remove(&id);
    }
}

#[cfg(feature = "gui")]
#[tauri::command]
fn regenerate_suggestion(
    app: tauri::AppHandle,
    id: String,
    via: Option<String>,
    session_path: Option<String>,
) -> Result<(), String> {
    let via = match via.as_deref() {
        None => SuggestionVia::Session,
        Some(raw) => SuggestionVia::parse(raw)
            .ok_or_else(|| format!("未知引擎归属 {raw}，可选 session / codex"))?,
    };
    let avoid = {
        let Ok(mut runtime) = suggestion_runtime().lock() else {
            return Err("建议状态不可用".to_string());
        };
        if runtime.in_flight.contains(&id) {
            return Err("正在生成建议，请稍候".to_string());
        }
        let avoid = runtime.current.get(&id).map(|suggestion| suggestion.text.clone());
        runtime.in_flight.insert(id.clone());
        avoid
    };
    let options = SuggestionEngineOptions {
        via,
        transcript_path: session_path,
        ..SuggestionEngineOptions::default()
    };
    spawn_suggestion_generation_with(app, id, avoid, options);
    Ok(())
}

// ---- 发送通道：zcode.cjs headless 续话 ----

/// 大上下文会话一轮回复可能跑两三分钟（实测 76k 上下文超了 120 秒被杀），
/// 发送等足五分钟，按钮停留在「正在发送」期间由用户自行放弃或等待。
const ZCODE_SEND_TIMEOUT_SECS: u64 = 300;

/// 读注册表 zcode:// 协议的 open 命令串。
fn resolve_zcode_command_string() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use winreg::enums::HKEY_CLASSES_ROOT;
        use winreg::RegKey;
        let key = RegKey::predef(HKEY_CLASSES_ROOT)
            .open_subkey(r"zcode\shell\open\command")
            .ok()?;
        let value: String = key.get_value("").ok()?;
        let trimmed = value.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// 从 `"C:\...\ZCode.exe" -- "%1"` 这样的命令串里剥出可执行文件路径。
fn parse_exe_from_command(command: &str) -> Option<String> {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        let exe = rest[..end].trim();
        if exe.is_empty() {
            None
        } else {
            Some(exe.to_string())
        }
    } else {
        let exe = trimmed.split_whitespace().next()?;
        Some(exe.to_string())
    }
}

fn resolve_zcode_exe() -> Result<PathBuf, String> {
    let command = resolve_zcode_command_string()
        .ok_or("未找到 ZCode 桌面版（注册表里没有 zcode:// 协议）")?;
    let exe = parse_exe_from_command(&command)
        .ok_or("zcode:// 协议命令里解析不出 ZCode.exe 路径")?;
    let path = PathBuf::from(&exe);
    if !path.is_file() {
        return Err(format!("ZCode.exe 不存在：{exe}"));
    }
    Ok(path)
}

fn zcode_cjs_path(exe: &Path) -> PathBuf {
    exe.parent()
        .map(|dir| dir.join("resources").join("glm").join("zcode.cjs"))
        .unwrap_or_default()
}

/// 组装 zcode.cjs 参数。workspace 为空时不带 --cwd（用进程当前目录兜底）。
fn zcode_send_args(cjs: &str, session_key: &str, workspace_path: &str, text: &str) -> Vec<String> {
    let mut args = vec![cjs.to_string(), "--resume".to_string(), session_key.to_string()];
    if !workspace_path.trim().is_empty() {
        args.push("--cwd".to_string());
        args.push(workspace_path.to_string());
    }
    args.push("-p".to_string());
    args.push(text.to_string());
    args.push("--json".to_string());
    args
}

/// 与 run_child_with_timeout 相同，但把 input 写进子进程 stdin 后关闭。
/// Codex 的预测 prompt 含中文与换行，走 stdin 比当 argv 传更稳（也对齐官方
/// thread/sample 的 prompt 字段语义）；输入很短，不会撑满管道缓冲。
fn run_child_with_timeout_stdin(
    command: &mut std::process::Command,
    timeout_secs: u64,
    timeout_message: &str,
    input: &str,
) -> Result<String, String> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动子进程：{error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        stdin
            .write_all(input.as_bytes())
            .map_err(|error| format!("写入子进程 stdin 失败：{error}"))?;
    }
    let deadline = Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = child
                    .stdout
                    .take()
                    .map(|mut stream| {
                        use std::io::Read;
                        let mut buffer = String::new();
                        let _ = stream.read_to_string(&mut buffer);
                        buffer
                    })
                    .unwrap_or_default();
                if status.success() {
                    return Ok(stdout);
                }
                let stderr = child
                    .stderr
                    .take()
                    .map(|mut stream| {
                        use std::io::Read;
                        let mut buffer = String::new();
                        let _ = stream.read_to_string(&mut buffer);
                        buffer
                    })
                    .unwrap_or_default();
                let head: String = stderr.trim().chars().take(200).collect();
                return Err(format!(
                    "子进程失败（退出码 {}）：{head}",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(timeout_message.to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Err(error) => return Err(format!("等待子进程失败：{error}")),
        }
    }
}

/// 拉起子进程并等它结束，带超时。成功返回 Ok，失败分类报错：
/// 启动失败、非零退出（stderr 前 200 字）、超时。
fn run_child_with_timeout(
    command: &mut std::process::Command,
    timeout_secs: u64,
    timeout_message: &str,
) -> Result<String, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动子进程：{error}"))?;
    let deadline = Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    let stdout = child
                        .stdout
                        .take()
                        .map(|mut stream| {
                            use std::io::Read;
                            let mut buffer = String::new();
                            let _ = stream.read_to_string(&mut buffer);
                            buffer
                        })
                        .unwrap_or_default();
                    return Ok(stdout);
                }
                let stderr = child
                    .stderr
                    .take()
                    .map(|mut stream| {
                        use std::io::Read;
                        let mut buffer = String::new();
                        let _ = stream.read_to_string(&mut buffer);
                        buffer
                    })
                    .unwrap_or_default();
                let head: String = stderr.trim().chars().take(200).collect();
                return Err(format!(
                    "ZCode 发送失败（退出码 {}）：{head}",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(timeout_message.to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Err(error) => return Err(format!("等待子进程失败：{error}")),
        }
    }
}

/// 阻塞发送：以纯 node 方式运行 zcode.cjs，把 text 写成该会话的下一条用户消息。
fn send_zcode_message_blocking(session_key: &str, workspace_path: &str, text: &str) -> Result<(), String> {
    let exe = resolve_zcode_exe()?;
    let cjs = zcode_cjs_path(&exe);
    if !cjs.is_file() {
        return Err("ZCode 安装目录里没有 resources\\glm\\zcode.cjs，请升级 ZCode 桌面版".to_string());
    }
    let args = zcode_send_args(&path_to_string(&cjs), session_key, workspace_path, text);
    let mut command = std::process::Command::new(&exe);
    command.args(&args).env("ELECTRON_RUN_AS_NODE", "1");
    run_child_with_timeout(
        &mut command,
        ZCODE_SEND_TIMEOUT_SECS,
        "ZCode 发送超时（5 分钟），已中止",
    )
    .map(|_| ())
}

#[cfg(feature = "gui")]
#[tauri::command]
async fn send_zcode_message(
    app: tauri::AppHandle,
    id: String,
    text: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        send_zcode_message_impl(app, id, text)
    })
    .await
    .map_err(|error| format!("send worker failed: {error}"))?
}

#[cfg(feature = "gui")]
fn send_zcode_message_impl(
    app: tauri::AppHandle,
    id: String,
    text: String,
) -> Result<(), String> {
    send_zcode_message_fast(app, id, text)
}

/// 快速发送：消息落库即返回（约 3-8 秒），模型回复后台继续。
#[cfg(feature = "gui")]
fn send_zcode_message_fast(
    app: tauri::AppHandle,
    id: String,
    text: String,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("发送内容为空".to_string());
    }
    let Some(session_key) = id.strip_prefix("zcode:") else {
        return Err("只支持 ZCode 会话的建议发送".to_string());
    };

    // 防陈旧：手头有该会话的建议时，先对一遍当前指纹。
    let stale = {
        let Ok(runtime) = suggestion_runtime().lock() else {
            return Err("建议状态不可用".to_string());
        };
        match runtime.current.get(&id) {
            Some(suggestion) => match zcode_suggestion_context(&id) {
                // 会话已经查不到（刚归档）时按陈旧处理，宁可不发。
                Some(context) => !suggestion_fingerprint_valid(suggestion, &context.fingerprint),
                None => true,
            },
            // 没有存过建议（例如热键直接发送的手输文本）不拦。
            None => false,
        }
    };
    if stale {
        return Err("会话已前进，这条建议失效了，请等新建议".to_string());
    }

    let workspace = suggestion_workspace_path(&id).unwrap_or_default();

    send_zcode_message_blocking(session_key, &workspace, &text)?;

    // 发送成功：用户手动动作解除熔断，并立刻让前端重扫让卡片状态流转。
    if let Ok(mut runtime) = suggestion_runtime().lock() {
        runtime.manual_sent_since_fuse.insert(id.clone(), true);
        runtime.auto_reply_manual_since_fuse.insert(id.clone(), true);
        runtime.current.remove(&id);
        runtime.regen_counts.remove(&id);
        runtime.last_avoid.remove(&id);
    }
    let _ = app.emit(SESSIONS_CHANGED_EVENT, current_time_ms());
    Ok(())
}

/// 查某个 ZCode 会话当前的工作区路径（发送要带 --cwd，保持会话目录一致）。
fn suggestion_workspace_path(session_id: &str) -> Option<String> {
    let workspace = if session_id.starts_with("codex:") || session_id.starts_with("codex://") {
        codex_suggestion_context(session_id).map(|(context, _)| context.workspace_path)
    } else {
        zcode_suggestion_context(session_id).map(|context| context.workspace_path)
    };
    workspace.filter(|directory| !directory.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------- ChatGPT 云端对话导出 ----------

    #[test]
    fn chatgpt_export_saves_markdown_under_handoff_sources() {
        let id = format!("chatgpt:{}", uuid::Uuid::new_v4());
        let markdown = "# 标题\n\n正文。\n";
        let path = save_chatgpt_markdown(&id, markdown).expect("markdown is saved");
        let path_text = path.to_string_lossy().replace('\\', "/");
        assert!(path_text.contains("/handoff-sources/chatgpt/"), "path: {path_text}");
        assert!(path.extension().is_some_and(|extension| extension == "md"));
        assert_eq!(std::fs::read_to_string(&path).expect("read back"), markdown);
        let _ = std::fs::remove_file(path);

        // 编号不带 chatgpt: 前缀，或者没有正文，都不落盘。
        assert!(save_chatgpt_markdown("codex:abc", markdown).is_err());
        assert!(save_chatgpt_markdown(&id, "   ").is_err());
    }

    #[test]
    fn chatgpt_export_error_text_names_the_cause() {
        use crate::chatgpt_browser::{chatgpt_access_error_text, ChatgptAccessError};
        let texts: Vec<String> = [
            ChatgptAccessError::ChromeMissing,
            ChatgptAccessError::ProfileBusy,
            ChatgptAccessError::NotLoggedIn,
            ChatgptAccessError::Expired,
            ChatgptAccessError::OtherAccount,
            ChatgptAccessError::ApiChanged,
            ChatgptAccessError::Network,
        ]
        .into_iter()
        .map(chatgpt_access_error_text)
        .collect();
        for text in &texts {
            assert!(!text.trim().is_empty());
        }
        // 「认不出返回」和「网络不通」给用户的是同一句，其余各不相同。
        let distinct: std::collections::HashSet<&String> = texts.iter().collect();
        assert_eq!(distinct.len(), 6);
        assert!(texts[1].contains("Chrome 窗口"));
        assert!(texts[2].contains("要先登录"));
    }

    #[test]
    fn chatgpt_export_thread_id_from_session_id() {
        assert_eq!(chatgpt_thread_id_from_session_id("chatgpt:abc"), Some("abc"));
        assert_eq!(chatgpt_thread_id_from_session_id(" chatgpt:abc "), Some("abc"));
        assert_eq!(chatgpt_thread_id_from_session_id("chatgpt:"), None);
        assert_eq!(chatgpt_thread_id_from_session_id("codex:abc"), None);
        assert_eq!(chatgpt_thread_id_from_session_id("abc"), None);
        assert_eq!(chatgpt_thread_id_from_session_id(""), None);
    }
    use serde_json::json;

    #[test]
    fn plugin_workflow_session_marker_requires_explicit_marker() {
        assert!(detect_plugin_workflow_session_marker(
            "copilot",
            &[Some("please fix this Unreal plugin")]
        )
        .is_none());

        let marker = detect_plugin_workflow_session_marker(
            "copilot",
            &[Some(
                "[AgentWatcher Plugin Workflow]\nplugin=SamplePlugin workflow=SampleFlow provider=copilot taskId=aw-001 runId=run-abc contractVersion=plugin-workflow.v1",
            )],
        )
        .unwrap();

        assert_eq!(marker.plugin_name, "SamplePlugin");
        assert_eq!(marker.workflow, "SampleFlow");
        assert_eq!(marker.provider, "copilot");
        assert_eq!(marker.task_id.as_deref(), Some("aw-001"));
        assert_eq!(marker.run_id.as_deref(), Some("run-abc"));
        assert_eq!(
            marker.contract_version.as_deref(),
            Some("plugin-workflow.v1")
        );
    }

    #[test]
    fn bridge_cli_inventory_separates_stable_and_legacy_ids() {
        let stable_id = bridge_extension_id();
        let legacy_id = format!("{}-{}{}", stable_id, "safe", 4);
        let inventory = bridge_extension_inventory_from_cli_output(&format!(
            "{stable_id}@0.1.10\n{legacy_id}@0.1.9\n"
        ));

        assert_eq!(inventory.stable_version.as_deref(), Some("0.1.10"));
        assert_eq!(inventory.legacy_ids, vec![legacy_id]);
    }

    #[test]
    fn bridge_folder_suffix_does_not_treat_legacy_safe_as_stable() {
        let legacy_id = format!("{}-{}{}", bridge_extension_id(), "safe", 4);
        let legacy_folder = format!("{legacy_id}-0.1.9");

        assert_eq!(
            extension_folder_version_suffix(&legacy_folder, &bridge_extension_id()),
            None
        );
        assert_eq!(
            legacy_bridge_extension_id_from_folder(&legacy_folder),
            Some(legacy_id)
        );
    }

    #[test]
    fn todo_state_path_lives_under_agentwatcher_appdata() {
        let appdata = Path::new(r"C:\Users\me\AppData\Roaming");
        let path = todo_state_path_from_appdata(appdata);

        // 期望值用同一套 join 构造：Windows 渲染反斜杠，Unix 渲染正斜杠，
        // 断言关注「挂在 appdata/AgentWatcher 下」这个语义而不是分隔符。
        assert_eq!(
            path,
            appdata.join("AgentWatcher").join("todos.v1.json")
        );
    }

    #[test]
    fn missing_todo_state_returns_empty_state() {
        let path = env::temp_dir().join(format!(
            "agentwatcher-missing-todo-state-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let state = read_todo_state_from_path(&path).unwrap();

        assert_eq!(state["version"], 1);
        assert!(state["workspaces"].as_object().unwrap().is_empty());
    }

    #[test]
    fn todo_state_round_trips_json() {
        let dir = env::temp_dir().join(format!(
            "agentwatcher-todo-state-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("todos.v1.json");
        let state = json!({
            "version": 1,
            "workspaces": {
                "path:f:/aiproject/agentwatcher": {
                    "label": "AgentWatcher",
                    "path": r"X:\Workspace\AgentWatcher",
                    "tasks": [
                        { "id": "todo-1", "title": "Build task input" }
                    ]
                }
            }
        });

        write_todo_state_to_path(&path, &state).unwrap();
        let saved = read_todo_state_from_path(&path).unwrap();

        assert_eq!(saved, state);
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn todo_state_write_bounds_plugin_workflow_task_payloads() {
        let dir = env::temp_dir().join(format!(
            "agentwatcher-todo-state-compact-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("todos.v1.json");
        let dispatches: Vec<Value> = (0..9)
            .map(|index| {
                json!({
                    "id": format!("dispatch-{index}"),
                    "lastPrompt": "P".repeat(6_000),
                    "sessionPath": "S".repeat(6_000)
                })
            })
            .collect();
        let events: Vec<Value> = (0..20)
            .map(
                |index| json!({ "id": format!("event-{index}"), "type": "phase", "message": "ok" }),
            )
            .collect();
        let state = json!({
            "version": 1,
            "workspaces": {
                "path:f:/aiproject/agentwatcher": {
                    "label": "AgentWatcher",
                    "path": r"X:\Workspace\AgentWatcher",
                    "tasks": [{
                        "id": "todo-1",
                        "title": "Build task input",
                        "dispatches": dispatches,
                        "pluginWorkflowLifecycle": { "events": events }
                    }]
                }
            }
        });

        write_todo_state_to_path(&path, &state).unwrap();
        let saved = read_todo_state_from_path(&path).unwrap();
        let task = &saved["workspaces"]["path:f:/aiproject/agentwatcher"]["tasks"][0];

        assert_eq!(
            task["dispatches"].as_array().unwrap().len(),
            TODO_DISPATCH_HISTORY_LIMIT
        );
        assert_eq!(
            task["pluginWorkflowLifecycle"]["events"]
                .as_array()
                .unwrap()
                .len(),
            TODO_PLUGIN_WORKFLOW_EVENT_LIMIT
        );
        assert!(
            task["dispatches"][0]["lastPrompt"].as_str().unwrap().len() <= TODO_LONG_TEXT_LIMIT
        );

        let _ = fs::remove_file(path);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn todo_id_extraction_survives_long_prompt_preview_truncation() {
        let mut todo_ids = Vec::new();
        let long_prompt = format!(
            "AgentWatcher 待办 ID: todo-mpz70wv9-afo8hl\n{}",
            "补充说明。".repeat(200)
        );

        collect_todo_ids_from_text(&long_prompt, &mut todo_ids);

        assert_eq!(todo_ids, vec!["todo-mpz70wv9-afo8hl".to_string()]);
        assert!(!apply_user_preview_budget(Some(long_prompt))
            .0
            .unwrap()
            .contains("todo-mpz70wv9-afo8hl"));
    }

    #[test]
    fn copilot_transcript_overlay_collects_todo_ids_from_raw_user_messages() {
        let text = r#"{"type":"user.message","data":{"content":"AgentWatcher 待办 ID: todo-mpz70wv9-afo8hl\n任务正文很长也不影响匹配"}}"#;

        let overlay = copilot_transcript_overlay_from_text(text).unwrap();

        assert_eq!(overlay.todo_ids, vec!["todo-mpz70wv9-afo8hl".to_string()]);
    }

    #[test]
    fn copilot_unanswered_question_carousel_is_waiting() {
        let event = json!({
            "k": ["requests", 0, "response"],
            "v": [{ "kind": "questionCarousel" }]
        });

        assert_eq!(
            copilot_response_status_hint(&event),
            Some(SessionStatusHint::Waiting)
        );
    }

    #[test]
    fn copilot_used_question_carousel_resolves_unfinished_ask_tool() {
        let event = json!({
            "k": ["requests", 0, "response"],
            "v": [
                {
                    "kind": "toolInvocationSerialized",
                    "toolId": "vscode_askQuestions",
                    "isComplete": false
                },
                {
                    "kind": "questionCarousel",
                    "isUsed": true,
                    "data": { "answer": { "isSkipped": true } }
                }
            ]
        });

        assert_eq!(
            copilot_response_status_hint(&event),
            Some(SessionStatusHint::Running)
        );
    }

    #[test]
    fn copilot_completed_request_clears_prior_question_waiting() {
        let mut status_hint = None;
        let ask_event = json!({
            "k": ["requests", 0, "response"],
            "v": [{ "kind": "questionCarousel" }]
        });
        let done_event = json!({
            "k": ["requests", 0, "modelState"],
            "v": { "value": 2, "completedAt": 1779513991274_u64 }
        });

        update_copilot_status_hint(&mut status_hint, &ask_event);
        assert_eq!(status_hint, Some(SessionStatusHint::Waiting));

        update_copilot_status_hint(&mut status_hint, &done_event);
        assert_eq!(status_hint, Some(SessionStatusHint::Running));
    }

    #[test]
    fn copilot_ask_questions_tool_is_part_of_ai_preview() {
        let event = json!({
            "k": ["requests", 0, "response"],
            "v": [
                { "kind": "text", "value": "I need one more choice." },
                {
                    "kind": "toolInvocationSerialized",
                    "toolId": "vscode_askQuestions",
                    "input": {
                        "questions": [
                            {
                                "header": "Deploy target",
                                "question": "Which environment should I use?",
                                "message": "Pick the target for this run.",
                                "options": [
                                    { "label": "Staging", "description": "safer dry run" },
                                    { "label": "Production" }
                                ]
                            }
                        ]
                    }
                }
            ]
        });

        let preview = copilot_response_preview_text(&event).unwrap();

        assert!(preview.contains("I need one more choice."));
        assert!(preview.contains("Deploy target"));
        assert!(preview.contains("Which environment should I use?"));
        assert!(preview.contains("Options: Staging - safer dry run; Production"));
    }

    #[test]
    fn copilot_transcript_ask_questions_marks_waiting_preview() {
        let transcript = r#"
{"type":"user.message","data":{"content":"Please continue."},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"tool.execution_start","data":{"toolCallId":"ask-1","toolName":"vscode_askQuestions","arguments":{"questions":[{"header":"Reminder test","question":"Did the card appear quickly?","options":[{"label":"Yes"},{"label":"No"}]}]}},"timestamp":"2026-05-30T03:51:01.000Z"}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Waiting));
        assert!(overlay
            .last_user_message
            .unwrap()
            .contains("Please continue."));
        let ai_message = overlay.last_ai_message.unwrap();
        assert!(ai_message.contains("Reminder test"));
        assert!(ai_message.contains("Did the card appear quickly?"));
        assert!(ai_message.contains("Options: Yes; No"));
    }

    #[test]
    fn copilot_transcript_completed_ask_questions_is_not_waiting() {
        let transcript = r#"
{"type":"assistant.message","data":{"content":"Please choose.","toolRequests":[{"toolCallId":"ask-1","name":"vscode_askQuestions","arguments":{"questions":[{"header":"Reminder test","question":"Did the card appear quickly?","options":[{"label":"Yes"},{"label":"No"}]}]}}]},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"tool.execution_start","data":{"toolCallId":"ask-1","toolName":"vscode_askQuestions","arguments":{"questions":[{"header":"Reminder test","question":"Did the card appear quickly?"}]}},"timestamp":"2026-05-30T03:51:01.000Z"}
{"type":"tool.execution_complete","data":{"toolCallId":"ask-1","success":true},"timestamp":"2026-05-30T03:51:02.000Z"}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Running));
        assert!(overlay.last_ai_message.unwrap().contains("Reminder test"));
    }

    #[test]
    fn copilot_transcript_assistant_tool_request_without_execution_start_is_not_waiting() {
        let transcript = r#"
{"type":"assistant.message","data":{"content":"Please choose.","toolRequests":[{"toolCallId":"ask-1","name":"vscode_askQuestions","arguments":{"questions":[{"header":"New question","question":"This should appear before execution_start."}]}}]},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"assistant.turn_end","data":{"turnId":"175"},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"assistant.turn_start","data":{"turnId":"176"},"timestamp":"2026-05-30T03:51:00.000Z"}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Running));
        assert_eq!(overlay.unstarted_ask_timestamp_ms, Some(1780113060000));
        assert!(copilot_unstarted_ask_is_recent(
            &overlay,
            1780113060000 + COPILOT_UNSTARTED_ASK_WAITING_WINDOW_MS - 1
        ));
        assert!(!copilot_unstarted_ask_is_recent(
            &overlay,
            1780113060000 + COPILOT_UNSTARTED_ASK_WAITING_WINDOW_MS + 1
        ));
        assert!(overlay.last_ai_message.unwrap().contains("New question"));
    }

    #[test]
    fn copilot_transcript_assistant_tool_request_waits_after_execution_start() {
        let transcript = r#"
{"type":"assistant.message","data":{"content":"Please choose.","toolRequests":[{"toolCallId":"ask-1","name":"vscode_askQuestions","arguments":{"questions":[{"header":"New question","question":"This should wait after execution_start."}]}}]},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"tool.execution_start","data":{"toolCallId":"ask-1","toolName":"vscode_askQuestions","arguments":{"questions":[{"header":"New question","question":"This should wait after execution_start."}]}}}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Waiting));
        assert_eq!(overlay.unstarted_ask_timestamp_ms, None);
        assert!(overlay.last_ai_message.unwrap().contains("New question"));
    }

    #[test]
    fn copilot_transcript_later_user_message_clears_stale_question() {
        let transcript = r#"
{"type":"assistant.message","data":{"content":"Please choose.","toolRequests":[{"toolCallId":"ask-1","name":"vscode_askQuestions","arguments":{"questions":[{"header":"Old question","question":"This was skipped earlier."}]}}]},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"user.message","data":{"content":"Continue after skipping."},"timestamp":"2026-05-30T03:52:00.000Z"}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Running));
        assert_eq!(
            overlay.last_user_message.as_deref(),
            Some("Continue after skipping.")
        );
    }

    #[test]
    fn copilot_transcript_later_assistant_message_clears_stale_question() {
        let transcript = r#"
{"type":"assistant.message","data":{"content":"Please choose.","toolRequests":[{"toolCallId":"ask-1","name":"vscode_askQuestions","arguments":{"questions":[{"header":"Old question","question":"This was skipped earlier."}]}}]},"timestamp":"2026-05-30T03:51:00.000Z"}
{"type":"assistant.message","data":{"content":"Continuing after that choice."},"timestamp":"2026-05-30T03:52:00.000Z"}
"#;

        let overlay = copilot_transcript_overlay_from_text(transcript).unwrap();

        assert_eq!(overlay.status_hint, Some(SessionStatusHint::Running));
        assert_eq!(
            overlay.last_ai_message.as_deref(),
            Some("Continuing after that choice.")
        );
    }

    #[test]
    fn claude_ask_user_question_tool_is_part_of_ai_preview() {
        let event = json!({
            "type": "assistant",
            "message": {
                "content": [
                    { "type": "text", "text": "I need confirmation before continuing." },
                    {
                        "type": "tool_use",
                        "id": "toolu_ask_1",
                        "name": "AskUserQuestion",
                        "input": {
                            "question": "Should I restart AgentWatcher now?",
                            "options": ["Restart", "Wait"]
                        }
                    }
                ]
            }
        });

        let preview = claude_assistant_text(&event).unwrap();

        assert!(preview.contains("I need confirmation before continuing."));
        assert!(preview.contains("Should I restart AgentWatcher now?"));
        assert!(preview.contains("Options: Restart; Wait"));
    }

    #[test]
    fn latest_activity_uses_file_modified_when_content_timestamp_lags() {
        assert_eq!(
            latest_activity_ms(Some(100), 200),
            (200, ActivitySource::FileModified)
        );
        assert_eq!(
            latest_activity_ms(Some(300), 200),
            (300, ActivitySource::ContentTimestamp)
        );
        assert_eq!(
            latest_activity_ms(None, 200),
            (200, ActivitySource::FileModified)
        );
    }

    #[test]
    fn workspace_identity_disambiguates_uga_plugin_branch() {
        let identity = build_workspace_identity(
            "copilot",
            "session-1",
            "AesWorld",
            Some(r"F:\ShanghaiP4\neon\UGA\DEV_2\Plugins\AesWorld"),
            None,
            None,
        );

        assert_eq!(
            identity.key,
            "path:f:/shanghaip4/neon/uga/dev_2/plugins/aesworld"
        );
        assert_eq!(identity.name, "AesWorld");
        assert_eq!(identity.label, "AesWorld · DEV_2");
        assert_eq!(identity.group, "UGA");
        assert_eq!(identity.discriminator, "DEV_2");
    }

    #[test]
    fn workspace_identity_disambiguates_generic_plugin_root() {
        let identity = build_workspace_identity(
            "copilot",
            "session-2",
            "Plugins",
            Some(r"F:\ShanghaiP4\neon\UGA\DEV_2\Plugins"),
            None,
            None,
        );

        assert_eq!(identity.key, "path:f:/shanghaip4/neon/uga/dev_2/plugins");
        assert_eq!(identity.name, "Plugins");
        assert_eq!(identity.label, "Plugins · DEV_2");
        assert_eq!(identity.group, "UGA");
        assert_eq!(identity.discriminator, "DEV_2");
    }

    #[test]
    fn workspace_path_key_normalizes_trailing_and_duplicate_separators() {
        assert_eq!(
            normalized_workspace_path_key(r"F:\ShanghaiP4\neon\UGA\DEV_2\Plugins\AesWorld\\"),
            Some("path:f:/shanghaip4/neon/uga/dev_2/plugins/aesworld".to_string())
        );
        assert_eq!(
            normalized_workspace_path_key("/F:/ShanghaiP4//neon/UGA/./DEV_2/Plugins/AesWorld"),
            Some("path:f:/shanghaip4/neon/uga/dev_2/plugins/aesworld".to_string())
        );
    }

    #[test]
    #[cfg(windows)]
    fn decode_file_uri_normalizes_vscode_drive_paths() {
        assert_eq!(
            decode_file_uri("file:///f%3A/AiProject/AgentWatcher")
                .map(|path| path_to_string(&path)),
            Some(r"f:\AiProject\AgentWatcher".to_string())
        );
        assert_eq!(
            decode_file_uri("file://%3F/f%3A/AiProject/AgentWatcher")
                .map(|path| path_to_string(&path)),
            Some(r"f:\AiProject\AgentWatcher".to_string())
        );
    }

    #[test]
    #[cfg(windows)]
    fn decode_file_uri_normalizes_vscode_unc_paths() {
        assert_eq!(
            decode_file_uri("file://%3F/UNC/server/share/AgentWatcher")
                .map(|path| path_to_string(&path)),
            Some(r"\\server\share\AgentWatcher".to_string())
        );
    }

    #[test]
    fn scan_options_include_codex_by_default_and_can_disable_it() {
        assert!(resolve_scan_options(None).include_codex);

        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: None,
            include_copilot_cli: None,
            include_claude: None,
            include_codex: Some(false),
            include_open_code: None,
            include_zcode: None,
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert!(!options.include_codex);
    }

    #[test]
    fn scan_options_control_copilot_chat_and_cli_independently() {
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: Some(false),
            include_copilot_cli: Some(true),
            include_claude: None,
            include_codex: None,
            include_open_code: None,
            include_zcode: None,
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert!(!options.include_copilot);
        assert!(options.include_copilot_cli);
    }

    #[test]
    fn session_limit_is_applied_per_provider_without_starving_others() {
        fn session(id: &str, provider: &str, updated_ms: u64) -> AgentSession {
            AgentSession {
                id: id.to_string(),
                provider: provider.to_string(),
                provider_label: provider.to_string(),
                title: id.to_string(),
                workspace: "workspace".to_string(),
                workspace_path: None,
                workspace_key: "workspace".to_string(),
                workspace_name: "workspace".to_string(),
                workspace_label: "workspace".to_string(),
                workspace_group: String::new(),
                workspace_discriminator: String::new(),
                session_path: None,
                session_resource: None,
                status: "idle".to_string(),
                time_label: String::new(),
                updated_ms,
                message_count: 0,
                last_user_message: None,
                last_user_message_truncated: false,
                last_ai_message: None,
                last_ai_message_truncated: false,
                last_ai_message_excerpt_kind: None,
                branch: None,
                todo_ids: Vec::new(),
                plugin_workflow: None,
                usage: None,
            }
        }

        let mut sessions = vec![
            session("claude-3", "claude", 300),
            session("claude-2", "claude", 200),
            session("opencode-2", "opencode", 190),
            session("claude-1", "claude", 100),
            session("opencode-1", "opencode", 90),
            session("codex-1", "codex", 80),
        ];

        apply_session_limit_per_provider(&mut sessions, 2);

        assert_eq!(
            sessions
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "claude-3",
                "claude-2",
                "opencode-2",
                "opencode-1",
                "codex-1"
            ]
        );
    }

    #[test]
    fn workspace_path_blacklist_filters_directory_and_descendants_only() {
        fn session(id: &str, workspace_path: Option<&str>) -> AgentSession {
            AgentSession {
                id: id.to_string(),
                provider: "claude".to_string(),
                provider_label: "C".to_string(),
                title: id.to_string(),
                workspace: "workspace".to_string(),
                workspace_path: workspace_path.map(str::to_string),
                workspace_key: "workspace".to_string(),
                workspace_name: "workspace".to_string(),
                workspace_label: "workspace".to_string(),
                workspace_group: String::new(),
                workspace_discriminator: String::new(),
                session_path: None,
                session_resource: None,
                status: "idle".to_string(),
                time_label: String::new(),
                updated_ms: 0,
                message_count: 0,
                last_user_message: None,
                last_user_message_truncated: false,
                last_ai_message: None,
                last_ai_message_truncated: false,
                last_ai_message_excerpt_kind: None,
                branch: None,
                todo_ids: Vec::new(),
                plugin_workflow: None,
                usage: None,
            }
        }

        let mut sessions = vec![
            session("temp-root", Some(r"C:\Users\YUMEI\AppData\Local\Temp")),
            session(
                "temp-child",
                Some(r"c:/users/yumei/appdata/local/temp/run/task"),
            ),
            session(
                "similar-prefix",
                Some(r"C:\Users\YUMEI\AppData\Local\TemporaryProject"),
            ),
            session("normal", Some(r"F:\AiProject\AgentWatcher")),
            session("unknown", None),
        ];

        apply_workspace_path_blacklist(
            &mut sessions,
            &[r"C:\Users\YUMEI\AppData\Local\Temp\.".to_string()],
        );

        assert_eq!(
            sessions
                .iter()
                .map(|session| session.id.as_str())
                .collect::<Vec<_>>(),
            vec!["similar-prefix", "normal", "unknown"]
        );
    }

    #[test]
    fn workspace_path_blacklist_defaults_to_system_temp_and_respects_explicit_empty_list() {
        let defaults = resolve_scan_options(None);
        assert_eq!(
            defaults.workspace_path_blacklist,
            default_workspace_path_blacklist()
        );

        let explicit_empty = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: None,
            include_copilot_cli: None,
            include_claude: None,
            include_codex: None,
            include_open_code: None,
            include_zcode: None,
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: Some(Vec::new()),
        }));
        assert!(explicit_empty.workspace_path_blacklist.is_empty());
    }

    #[test]
    fn scan_options_include_opencode_by_default_and_can_disable_it() {
        assert!(resolve_scan_options(None).include_open_code);

        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: None,
            include_copilot_cli: None,
            include_claude: None,
            include_codex: None,
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert!(!options.include_open_code);
    }

    #[test]
    fn scan_options_include_zcode_by_default_and_can_disable_it() {
        assert!(resolve_scan_options(None).include_zcode);

        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: None,
            include_copilot_cli: None,
            include_claude: None,
            include_codex: None,
            include_open_code: None,
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert!(!options.include_zcode);
    }

    #[test]
    fn zcode_session_row_maps_to_agent_session() {
        let scan_time_ms = 1_780_651_255_000;
        let row = ZcodeSessionRow {
            id: "sess_test".to_string(),
            title: "实现 ZCode provider".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            task_type: Some("interactive".to_string()),
            time_created: scan_time_ms - 600_000,
            time_updated: scan_time_ms - 120_000,
            time_archived: None,
        };
        let summary = ZcodeSessionSummary {
            last_user_message: Some("Please wire ZCode todo-awzc-abc123".to_string()),
            last_ai_message: Some("ZCode scanner is ready.".to_string()),
            message_count: 2,
            latest_part_ms: scan_time_ms - 60_000,
            status_hint: Some(SessionStatusHint::Waiting),
            todo_ids: vec!["todo-awzc-abc123".to_string()],
        };
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(false),
            include_zcode: Some(true),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        let session = read_zcode_session_row(&row, summary, scan_time_ms, &options, None).unwrap();

        assert_eq!(session.id, "zcode:sess_test");
        assert_eq!(session.provider, "zcode");
        assert_eq!(session.provider_label, "ZC");
        assert_eq!(session.title, "实现 ZCode provider");
        assert_eq!(session.workspace_name, "AgentWatcher");
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(r"X:\Workspace\AgentWatcher")
        );
        assert_eq!(session.status, "waiting");
        assert_eq!(session.session_path, None);
        assert_eq!(session.session_resource, None);
        assert_eq!(session.todo_ids, vec!["todo-awzc-abc123".to_string()]);
    }

    #[test]
    fn zcode_status_ignores_session_heartbeat_and_uses_content_timestamp() {
        let scan_time_ms = 1_780_651_255_000;
        let options = resolve_scan_options(None);
        let row = ZcodeSessionRow {
            id: "sess_heartbeat".to_string(),
            title: "idle session".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            task_type: Some("interactive".to_string()),
            time_created: scan_time_ms - 3_600_000,
            // session.time_updated 是亚秒级心跳：就算刚刚刷过，也不能当成内容活动
            time_updated: scan_time_ms - 1_000,
            time_archived: None,
        };
        let stale_summary = ZcodeSessionSummary {
            latest_part_ms: scan_time_ms - STATUS_RECENT_CONTENT_WINDOW_MS - 1,
            ..ZcodeSessionSummary::default()
        };

        let session =
            read_zcode_session_row(&row, stale_summary, scan_time_ms, &options, None).unwrap();
        assert_eq!(session.status, "idle");
        assert_eq!(session.updated_ms, scan_time_ms - 1_000);

        let fresh_summary = ZcodeSessionSummary {
            latest_part_ms: scan_time_ms - 60_000,
            ..ZcodeSessionSummary::default()
        };
        let session =
            read_zcode_session_row(&row, fresh_summary, scan_time_ms, &options, None).unwrap();
        assert_eq!(session.status, "running");
    }

    fn zcode_memory_connection() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table message (
                    id text primary key,
                    session_id text not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null,
                    sequence integer
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "create table part (
                    id text primary key,
                    message_id text not null,
                    session_id text not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null,
                    sequence integer
                )",
                [],
            )
            .unwrap();
        connection
    }

    fn insert_zcode_message(
        connection: &Connection,
        id: &str,
        sequence: i64,
        data: Value,
    ) {
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data, sequence) values (?1, 'sess_z', 1000, 1000, ?2, ?3)",
                rusqlite::params![id, data.to_string(), sequence],
            )
            .unwrap();
    }

    fn insert_zcode_part(connection: &Connection, id: &str, message_id: &str, data: Value) {
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, 'sess_z', 1000, 1000, ?3)",
                rusqlite::params![id, message_id, data.to_string()],
            )
            .unwrap();
    }

    #[test]
    fn zcode_summary_reads_user_ai_text_and_status_hints() {
        let connection = zcode_memory_connection();
        insert_zcode_message(
            &connection,
            "msg_user",
            1,
            json!({ "role": "user", "time": { "created": 1_000 } }),
        );
        insert_zcode_message(
            &connection,
            "msg_assistant",
            2,
            json!({ "role": "assistant", "time": { "created": 2_000 } }),
        );
        insert_zcode_part(
            &connection,
            "part_user",
            "msg_user",
            json!({ "type": "text", "text": "继续 ZCode 任务 todo-awzc-abc123" }),
        );
        insert_zcode_part(
            &connection,
            "part_assistant",
            "msg_assistant",
            json!({ "type": "text", "text": "ZCode 回复可见。" }),
        );
        insert_zcode_part(
            &connection,
            "part_bash",
            "msg_assistant",
            json!({ "type": "tool", "callID": "call_1", "tool": "Bash", "state": { "status": "completed", "input": { "command": "dir" } } }),
        );
        insert_zcode_part(
            &connection,
            "part_ask",
            "msg_assistant",
            json!({ "type": "tool", "callID": "call_2", "tool": "AskUserQuestion", "state": { "status": "pending" } }),
        );

        let summary = zcode_session_summary(&connection, "sess_z");

        assert_eq!(summary.message_count, 2);
        assert_eq!(summary.latest_part_ms, 1_000);
        assert_eq!(
            summary.last_user_message.as_deref(),
            Some("继续 ZCode 任务 todo-awzc-abc123")
        );
        assert_eq!(summary.last_ai_message.as_deref(), Some("ZCode 回复可见。"));
        assert_eq!(summary.todo_ids, vec!["todo-awzc-abc123".to_string()]);
        assert_eq!(summary.status_hint, Some(SessionStatusHint::Waiting));
    }

    #[test]
    fn zcode_summary_maps_running_tool_status() {
        let connection = zcode_memory_connection();
        insert_zcode_message(
            &connection,
            "msg_assistant",
            1,
            json!({ "role": "assistant", "time": { "created": 1_000 } }),
        );
        insert_zcode_part(
            &connection,
            "part_bash",
            "msg_assistant",
            json!({ "type": "tool", "callID": "call_1", "tool": "Bash", "state": { "status": "running", "input": { "command": "cargo test" } } }),
        );

        let summary = zcode_session_summary(&connection, "sess_z");
        assert_eq!(summary.status_hint, Some(SessionStatusHint::Running));
    }

    #[test]
    fn zcode_handoff_transcript_orders_by_sequence_and_renders_markdown() {
        let connection = zcode_memory_connection();
        // sequence 与 time_created 故意相反：导出必须按 sequence 排序
        insert_zcode_message(
            &connection,
            "msg_second",
            2,
            json!({ "role": "assistant", "time": { "created": 1_000 } }),
        );
        insert_zcode_message(
            &connection,
            "msg_first",
            1,
            json!({ "role": "user", "time": { "created": 2_000 } }),
        );
        insert_zcode_part(
            &connection,
            "part_second",
            "msg_second",
            json!({ "type": "text", "text": "assistant reply" }),
        );
        insert_zcode_part(
            &connection,
            "part_first",
            "msg_first",
            json!({ "type": "text", "text": "user prompt" }),
        );
        insert_zcode_part(
            &connection,
            "part_reasoning",
            "msg_second",
            json!({ "type": "reasoning", "text": "secret chain of thought" }),
        );

        let messages = read_zcode_transcript_messages(&connection, "sess_z").unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].id, "msg_first");
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].id, "msg_second");

        let row = ZcodeSessionRow {
            id: "sess_z".to_string(),
            title: "ZCode 源会话".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            task_type: Some("interactive".to_string()),
            time_created: 1_000,
            time_updated: 2_000,
            time_archived: None,
        };
        let markdown = render_zcode_handoff_source_markdown(&row, &messages);

        assert!(markdown.contains("# AgentWatcher ZCode Source Session"));
        assert!(markdown.contains("- Provider: ZCode"));
        assert!(markdown.contains("- Session ID: sess_z"));
        assert!(markdown.contains("user prompt"));
        assert!(markdown.contains("assistant reply"));
        assert!(markdown
            .contains("[reasoning omitted from portable handoff context]"));
        assert!(!markdown.contains("secret chain of thought"));
        assert!(markdown.find("user prompt").unwrap() < markdown.find("assistant reply").unwrap());
        assert!(handoff_inline_summary("ZCode", "sess_z", &messages)
            .unwrap()
            .contains("Exported message count: 2."));
    }

    #[test]
    fn codex_status_maps_app_server_thread_states() {
        let scan_time_ms = 1_780_653_500_000;
        let recent_updated_ms = scan_time_ms - 60_000;
        let old_updated_ms = scan_time_ms - STATUS_RECENT_CONTENT_WINDOW_MS - 1;

        assert_eq!(
            codex_status_from_thread(
                &json!({
                    "status": { "type": "active", "activeFlags": ["waitingOnUserInput"] }
                }),
                old_updated_ms,
                scan_time_ms
            ),
            "waiting"
        );
        assert_eq!(
            codex_status_from_thread(
                &json!({
                    "status": { "type": "active", "activeFlags": [] }
                }),
                old_updated_ms,
                scan_time_ms
            ),
            "running"
        );
        assert_eq!(
            codex_status_from_thread(
                &json!({ "status": "notLoaded" }),
                recent_updated_ms,
                scan_time_ms
            ),
            "running"
        );
        assert_eq!(
            codex_status_from_thread(
                &json!({
                    "status": "notLoaded",
                    "turns": [
                        { "status": "completed", "startedAt": recent_updated_ms, "completedAt": recent_updated_ms + 1 }
                    ]
                }),
                recent_updated_ms,
                scan_time_ms
            ),
            "idle"
        );
        assert_eq!(
            codex_status_from_thread(
                &json!({ "status": "notLoaded" }),
                old_updated_ms,
                scan_time_ms
            ),
            "idle"
        );
    }

    #[test]
    fn codex_thread_resource_percent_encodes_thread_id() {
        assert_eq!(
            codex_thread_resource("thread/with space"),
            "codex://threads/thread%2Fwith%20space"
        );
    }

    #[test]
    fn codex_jsonl_session_id_reads_rollout_uuid_tail() {
        let path = Path::new(
            r"C:\Users\me\.codex\sessions\2026\06\23\rollout-2026-06-23T16-41-04-019ef3a3-cb3d-7632-beb5-f023ed79ab1e.jsonl",
        );

        assert_eq!(
            codex_session_id_from_path(path).as_deref(),
            Some("019ef3a3-cb3d-7632-beb5-f023ed79ab1e")
        );
    }

    #[test]
    fn codex_dedup_thread_items_keeps_newest_duplicate() {
        let scan_time_ms = 1_800_000_000_000u64;
        let thread_items = vec![
            json!({
                "id": "thread-dup",
                "updatedAt": 1_799_000_200,
                "path": r"C:\codex\rollout-original.jsonl"
            }),
            json!({
                "id": "thread-other",
                "updatedAt": 1_799_000_150
            }),
            json!({
                "id": "thread-dup",
                "updatedAt": 1_799_000_100,
                "path": r"C:\codex\rollout-resume-copy.jsonl"
            }),
        ];

        let deduped = dedup_codex_thread_items(thread_items, scan_time_ms);

        assert_eq!(deduped.len(), 2);
        assert_eq!(
            deduped[0].pointer("/id").and_then(Value::as_str),
            Some("thread-dup")
        );
        assert_eq!(
            deduped[0].pointer("/updatedAt").and_then(Value::as_u64),
            Some(1_799_000_200)
        );
        assert_eq!(
            deduped[1].pointer("/id").and_then(Value::as_str),
            Some("thread-other")
        );
    }

    #[test]
    fn codex_dedup_thread_items_keeps_first_on_timestamp_tie() {
        let scan_time_ms = 1_800_000_000_000u64;
        let thread_items = vec![
            json!({ "id": "thread-dup", "updatedAt": 1_799_000_100, "name": "first" }),
            json!({ "id": "thread-dup", "updatedAt": 1_799_000_100, "name": "second" }),
        ];

        let deduped = dedup_codex_thread_items(thread_items, scan_time_ms);

        assert_eq!(deduped.len(), 1);
        assert_eq!(
            deduped[0].pointer("/name").and_then(Value::as_str),
            Some("first")
        );
    }

    #[test]
    fn codex_rollout_index_prefers_resumed_rollout_for_origin_thread() {
        let origin_id = "019ef3a3-cb3d-7632-beb5-f023ed79ab1e";
        let resume_id = "019ef4b4-1111-7222-8333-444455556666";
        let temp_dir =
            env::temp_dir().join(format!("agentwatcher-codex-index-{}", current_time_ms()));
        let day_dir = temp_dir.join("2026").join("06").join("23");
        fs::create_dir_all(&day_dir).unwrap();
        let original_path =
            day_dir.join(format!("rollout-2026-06-23T16-41-04-{}.jsonl", origin_id));
        let resumed_path = day_dir.join(format!(
            "rollout-2026-06-24T09-00-00-{}_{}.jsonl",
            origin_id, resume_id
        ));
        fs::write(&original_path, "{}\n").unwrap();
        fs::write(&resumed_path, "{}\n").unwrap();
        let older = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let newer = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_600);
        fs::File::options()
            .write(true)
            .open(&original_path)
            .unwrap()
            .set_modified(older)
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&resumed_path)
            .unwrap()
            .set_modified(newer)
            .unwrap();

        let index = build_codex_rollout_index(&temp_dir);

        assert_eq!(index.len(), 2);
        let original_text = path_to_string(&original_path);
        let resumed_text = path_to_string(&resumed_path);
        assert_eq!(
            index
                .get(origin_id)
                .map(|paths| paths.iter().map(|path| path_to_string(path)).collect::<Vec<_>>()),
            Some(vec![original_text.clone(), resumed_text.clone()])
        );
        assert_eq!(
            index
                .get(resume_id)
                .map(|paths| paths.iter().map(|path| path_to_string(path)).collect::<Vec<_>>()),
            Some(vec![resumed_text.clone()])
        );

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn codex_rollout_session_id_candidates_span_resume_chain() {
        let origin_id = "019ef3a3-cb3d-7632-beb5-f023ed79ab1e";
        let first_resume_id = "019ef4b4-1111-7222-8333-444455556666";
        let second_resume_id = "019ef5c5-2222-8333-9444-555566667777";
        let single_file_name = format!("C:\\codex\\rollout-2026-06-23T16-41-04-{}.jsonl", origin_id);
        let single_path = Path::new(&single_file_name);
        let chained_file_name = format!(
            "C:\\codex\\rollout-2026-06-25T09-00-00-{}_{}_{}.jsonl",
            origin_id, first_resume_id, second_resume_id
        );
        let chained_path = Path::new(&chained_file_name);

        assert_eq!(
            codex_rollout_session_id_candidates(single_path),
            vec![origin_id.to_string()]
        );
        assert_eq!(
            codex_rollout_session_id_candidates(chained_path),
            vec![
                origin_id.to_string(),
                first_resume_id.to_string(),
                second_resume_id.to_string()
            ]
        );
    }

    #[test]
    fn codex_usage_merge_sums_segment_counts_and_keeps_newest_totals() {
        let older = CachedJsonlUsage {
            size: 100,
            modified_ms: 1_000,
            usage: SessionUsage {
                total_input_tokens: Some(74_600_000),
                cached_input_tokens: Some(50_000_000),
                total_output_tokens: Some(300_000),
                context_tokens: Some(120_000),
                context_window_tokens: Some(400_000),
                user_turns: Some(15),
                tool_calls: Some(357),
                model_calls: Some(360),
                models: vec!["gpt-5.6-sol".to_string()],
                duration_ms: Some(4_000_000),
                active_duration_ms: Some(3_200_000),
                cost_usd: None,
                copilot_credits: None,
            },
            top_tools: vec![("shell".to_string(), 200), ("read".to_string(), 157)],
        };
        let newer = CachedJsonlUsage {
            size: 120,
            modified_ms: 2_000,
            usage: SessionUsage {
                total_input_tokens: Some(76_900_000),
                cached_input_tokens: Some(52_000_000),
                total_output_tokens: Some(333_184),
                context_tokens: Some(130_000),
                context_window_tokens: Some(400_000),
                user_turns: Some(1),
                tool_calls: Some(16),
                model_calls: Some(16),
                models: vec!["gpt-5.6-luna".to_string()],
                duration_ms: Some(600_000),
                active_duration_ms: Some(500_000),
                cost_usd: None,
                copilot_credits: None,
            },
            top_tools: vec![("shell".to_string(), 10), ("blender".to_string(), 6)],
        };

        let merged = merge_codex_usage_segments(older, newer);

        assert_eq!(merged.usage.total_input_tokens, Some(76_900_000));
        assert_eq!(merged.usage.total_output_tokens, Some(333_184));
        assert_eq!(merged.usage.cached_input_tokens, Some(52_000_000));
        assert_eq!(merged.usage.context_tokens, Some(130_000));
        assert_eq!(merged.usage.user_turns, Some(16));
        assert_eq!(merged.usage.tool_calls, Some(373));
        assert_eq!(merged.usage.model_calls, Some(376));
        assert_eq!(merged.usage.duration_ms, Some(4_600_000));
        assert_eq!(merged.usage.active_duration_ms, Some(3_700_000));
        assert_eq!(
            merged.usage.models,
            vec!["gpt-5.6-luna".to_string(), "gpt-5.6-sol".to_string()]
        );
        assert_eq!(
            merged
                .top_tools
                .iter()
                .map(|(name, count)| (name.as_str(), *count))
                .collect::<Vec<_>>(),
            vec![("shell", 210), ("read", 157), ("blender", 6)]
        );
        assert_eq!(merged.modified_ms, 2_000);
    }

    #[test]
    fn codex_jsonl_session_fallback_reads_local_file_summary() {
        let session_id = "019ef3a3-cb3d-7632-beb5-f023ed79ab1e";
        let temp_dir =
            env::temp_dir().join(format!("agentwatcher-codex-jsonl-{}", current_time_ms()));
        fs::create_dir_all(&temp_dir).unwrap();
        let session_path =
            temp_dir.join(format!("rollout-2026-06-23T16-41-04-{}.jsonl", session_id));
        let jsonl = [
            json!({
                "timestamp": "2026-06-29T10:00:00Z",
                "type": "session_meta",
                "payload": {
                    "id": session_id,
                    "cwd": r"F:\ShanghaiP4\neon\Plugins\AesWorld"
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-06-29T10:01:00Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "id": "msg_should_not_be_session_id",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": "# AGENTS.md instructions\nignore bootstrap context" }
                    ]
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-06-29T10:02:00Z",
                "type": "event_msg",
                "payload": {
                    "type": "user_message",
                    "message": "继续调查 AesWorld 渲染问题 todo-aw-codex"
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-06-29T10:03:00Z",
                "type": "event_msg",
                "payload": {
                    "type": "agent_message",
                    "message": "已经定位到本地 JSONL 会话。"
                }
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(&session_path, jsonl).unwrap();

        let scan_time_ms = current_time_ms();
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let session = read_codex_jsonl_session(&session_path, scan_time_ms, &options).unwrap();
        let expected_session_path = path_to_string(&session_path);

        assert_eq!(session.id, format!("codex:{}", session_id));
        assert_eq!(session.provider, "codex");
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(r"F:\ShanghaiP4\neon\Plugins\AesWorld")
        );
        assert_eq!(
            session.session_path.as_deref(),
            Some(expected_session_path.as_str())
        );
        assert_eq!(
            session.session_resource.as_deref(),
            Some("codex://threads/019ef3a3-cb3d-7632-beb5-f023ed79ab1e")
        );
        assert_eq!(
            session.last_user_message.as_deref(),
            Some("继续调查 AesWorld 渲染问题 todo-aw-codex")
        );
        assert_eq!(
            session.last_ai_message.as_deref(),
            Some("已经定位到本地 JSONL 会话。")
        );
        assert_eq!(session.todo_ids, vec!["todo-aw-codex".to_string()]);

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn codex_jsonl_subagent_session_is_not_a_top_level_card() {
        let session_id = "019f1665-712a-7eb1-8c13-3d002c9b8bcc";
        let temp_dir =
            env::temp_dir().join(format!("agentwatcher-codex-subagent-{}", current_time_ms()));
        fs::create_dir_all(&temp_dir).unwrap();
        let session_path =
            temp_dir.join(format!("rollout-2026-06-30T10-39-39-{}.jsonl", session_id));
        let jsonl = [
            json!({
                "timestamp": "2026-06-30T02:39:55.532Z",
                "type": "session_meta",
                "payload": {
                    "id": session_id,
                    "parent_thread_id": "019ef3a3-cb3d-7632-beb5-f023ed79ab1e",
                    "cwd": r"F:\ShanghaiP4\neon\Plugins\AesWorld",
                    "source": {
                        "subagent": {
                            "thread_spawn": {
                                "parent_thread_id": "019ef3a3-cb3d-7632-beb5-f023ed79ab1e",
                                "depth": 1,
                                "agent_role": "ue-reviewer"
                            }
                        }
                    },
                    "thread_source": "subagent",
                    "agent_role": "ue-reviewer"
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-06-30T02:39:56.639Z",
                "type": "event_msg",
                "payload": {
                    "type": "user_message",
                    "message": "只读评审。工作区是 Host：F:\\ShanghaiP4\\neon\\Hosts\\W-neon-dev1\\T-hier-anchor-rebase_Host\\Plugins\\AesWorld。"
                }
            })
            .to_string(),
        ]
        .join("\n");
        fs::write(&session_path, jsonl).unwrap();

        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert!(read_codex_jsonl_session(&session_path, current_time_ms(), &options).is_none());

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn opencode_session_resource_percent_encodes_session_id() {
        assert_eq!(
            opencode_session_resource("session/with space"),
            "opencode://sessions/session%2Fwith%20space"
        );
        assert_eq!(
            opencode_session_id_from_resource("opencode://sessions/session%2Fwith%20space")
                .as_deref(),
            Some("session/with space")
        );
    }

    #[test]
    fn session_bridge_link_scopes_resource_to_workspace() {
        let session = OpenSessionRequest {
            id: None,
            provider: None,
            workspace_path: Some(r"F:\Projects\AesWorld".to_string()),
            session_resource: Some("vscode-chat-session://local/session-abc".to_string()),
        };
        let ack_path =
            Path::new(r"C:\Users\pb763\AppData\Local\Temp\AgentWatcher\handoff-acks\abc.json");
        let link = session_bridge_link(&session, Some(ack_path), Some("token-abc")).unwrap();
        let bridge_id = format!(
            "{}.{}",
            "agentwatcher",
            ["agentwatcher-vscode", "-session", "-bridge"].concat()
        );
        let expected_prefix = format!("vscode://{bridge_id}/open?target=editor&scopedResource=");

        assert!(link.starts_with(&expected_prefix));
        assert!(link.contains("scopedResource=vscode-chat-session%3A%2F%2Flocal%2Fsession-abc"));
        assert!(link.contains("workspacePath=F%3A%5CProjects%5CAesWorld"));
        assert!(link.contains("ackToken=token-abc"));
        assert!(
            !link.contains("&resource="),
            "old resource= parameter lets stale bridge builds open sessions in the wrong workspace"
        );
    }

    #[test]
    fn opencode_desktop_deep_links_match_supported_routes() {
        assert_eq!(
            opencode_open_project_deep_link(r"X:\Workspace\AgentWatcher"),
            "opencode://open-project?directory=X%3A%5CWorkspace%5CAgentWatcher"
        );
        assert_eq!(
            opencode_new_session_deep_link(r"X:\Workspace\AgentWatcher", "hello todo-awoc-abc123"),
            "opencode://new-session?directory=X%3A%5CWorkspace%5CAgentWatcher&prompt=hello%20todo-awoc-abc123"
        );
    }

    #[test]
    fn opencode_web_session_url_matches_renderer_route_slug() {
        assert_eq!(
            opencode_web_directory_slug(r"X:\Workspace\DevFlow"),
            "WDpcV29ya3NwYWNlXERldkZsb3c"
        );
        assert_eq!(
            opencode_web_session_url(49348, r"X:\Workspace\DevFlow", "ses_test"),
            "http://127.0.0.1:49348/WDpcV29ya3NwYWNlXERldkZsb3c/session/ses_test"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn opencode_netstat_parser_keeps_only_listening_opencode_ports() {
        let mut opencode_process_ids = HashSet::new();
        opencode_process_ids.insert(2040);
        opencode_process_ids.insert(72592);
        let output = r#"
  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:49348        0.0.0.0:0              LISTENING       2040
  TCP    127.0.0.1:60670        0.0.0.0:0              LISTENING       28660
  TCP    [::1]:51511            [::]:0                 LISTENING       72592
  TCP    127.0.0.1:49348        127.0.0.1:50000        ESTABLISHED     2040
"#;

        assert_eq!(
            opencode_web_server_ports_from_netstat_output(output, &opencode_process_ids),
            vec![49348, 51511]
        );
    }

    /// Unix 侧对等覆盖：lsof 行解析只认 opencode 属主的 LISTEN 端口。
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn opencode_lsof_parser_keeps_only_listening_opencode_ports() {
        let output = r#"
COMMAND   PID   USER   FD   TYPE   DEVICE SIZE/OFF NODE NAME
opencode 2040 pengbo   20u  IPv4  0x1234      0t0  TCP 127.0.0.1:49348 (LISTEN)
node     28660 pengbo   21u  IPv4  0x5678      0t0  TCP 127.0.0.1:60670 (LISTEN)
node     72592 pengbo   22u  IPv6  0x9abc      0t0  TCP [::1]:51511 (LISTEN)
"#;

        // node 28660 不在 opencode 进程集里（PID 也不是 opencode 命令名）→ 排除；
        // node 72592 模拟桌面端包一层的形态：命令名不带 opencode，但 PID 属主命中。
        // 为此这里通过进程 ID 集合注入（lsof 解析器内部按 pgrep 结果判定）。
        let ports = opencode_web_server_ports_from_lsof_output_with_ids(
            output,
            &{
                let mut ids = HashSet::new();
                ids.insert(72592_u32);
                ids
            },
        );
        assert_eq!(ports, vec![49348, 51511]);
    }

    #[test]
    fn opencode_handoff_source_markdown_contains_portable_transcript() {
        let row = OpenCodeSessionRow {
            id: "ses_test".to_string(),
            title: "Test handoff".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            path: None,
            time_created: 1000,
            time_updated: 2000,
            time_archived: None,
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        };
        let messages = vec![
            HandoffTranscriptMessage {
                id: "msg_user".to_string(),
                role: "user".to_string(),
                time_ms: 1100,
                parts: vec![HandoffTranscriptPart {
                    label: "text".to_string(),
                    text: "Please continue todo-awoc-123456".to_string(),
                }],
            },
            HandoffTranscriptMessage {
                id: "msg_assistant".to_string(),
                role: "assistant".to_string(),
                time_ms: 1200,
                parts: vec![
                    HandoffTranscriptPart {
                        label: "tool".to_string(),
                        text: "[tool: shell status=completed callID=call_1]\nraw output:\npassed"
                            .to_string(),
                    },
                    HandoffTranscriptPart {
                        label: "text".to_string(),
                        text: "Done and verified.".to_string(),
                    },
                ],
            },
        ];

        let markdown = render_opencode_handoff_source_markdown(&row, &messages);

        assert!(markdown.contains("Session ID: ses_test"));
        assert!(markdown.contains("Please continue todo-awoc-123456"));
        assert!(markdown.contains("[tool: shell status=completed callID=call_1]"));
        assert!(markdown.contains("Done and verified."));
        assert!(handoff_inline_summary("OpenCode", &row.id, &messages)
            .unwrap()
            .contains("Exported message count: 2."));
    }

    #[test]
    fn opencode_handoff_part_renderer_omits_reasoning_text() {
        let part = handoff_transcript_part_from_data(
            r#"{"type":"reasoning","text":"private chain of thought"}"#,
        )
        .unwrap();

        assert_eq!(part.label, "reasoning");
        assert!(!part.text.contains("private chain of thought"));
        assert!(part.text.contains("reasoning omitted"));
    }

    #[test]
    fn opencode_session_row_maps_to_agent_session() {
        let scan_time_ms = 1_780_651_255_000;
        let row = OpenCodeSessionRow {
            id: "ses_test".to_string(),
            title: "Implement OpenCode provider".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            path: Some("AiProject/AgentWatcher".to_string()),
            time_created: scan_time_ms - 600_000,
            time_updated: scan_time_ms - 120_000,
            time_archived: None,
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        };
        let summary = OpenCodeSessionSummary {
            last_user_message: Some("Please wire OpenCode todo-awoc-abc123".to_string()),
            last_ai_message: Some("OpenCode scanner is ready.".to_string()),
            message_count: 2,
            latest_part_ms: scan_time_ms - 60_000,
            status_hint: None,
            todo_ids: vec!["todo-awoc-abc123".to_string()],
        };
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(true),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        let session = read_opencode_session_row(&row, summary, scan_time_ms, &options).unwrap();

        assert_eq!(session.provider, "opencode");
        assert_eq!(session.provider_label, "OC");
        assert_eq!(session.title, "Implement OpenCode provider");
        assert_eq!(session.workspace_name, "AgentWatcher");
        assert_eq!(session.status, "running");
        assert_eq!(
            session.session_resource.as_deref(),
            Some("opencode://sessions/ses_test")
        );
        assert_eq!(session.todo_ids, vec!["todo-awoc-abc123".to_string()]);
    }

    #[test]
    fn opencode_summary_reads_user_ai_text_and_todo_id() {
        let connection = opencode_memory_connection();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    "msg_user",
                    "ses_1",
                    1_000_i64,
                    1_000_i64,
                    json!({ "role": "user", "time": { "created": 1_000 } }).to_string()
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    "msg_assistant",
                    "ses_1",
                    2_000_i64,
                    2_000_i64,
                    json!({ "role": "assistant", "time": { "created": 2_000, "completed": 2_500 }, "finish": "stop" }).to_string()
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    "part_user",
                    "msg_user",
                    "ses_1",
                    1_000_i64,
                    1_100_i64,
                    json!({ "type": "text", "text": "Start OpenCode task todo-awoc-abc123" }).to_string()
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    "part_assistant",
                    "msg_assistant",
                    "ses_1",
                    2_000_i64,
                    2_100_i64,
                    json!({ "type": "text", "text": "OpenCode reply is visible." }).to_string()
                ],
            )
            .unwrap();

        let summary = opencode_session_summary(&connection, "ses_1");

        assert_eq!(summary.message_count, 2);
        assert_eq!(summary.latest_part_ms, 2_100);
        assert_eq!(
            summary.last_user_message.as_deref(),
            Some("Start OpenCode task todo-awoc-abc123")
        );
        assert_eq!(
            summary.last_ai_message.as_deref(),
            Some("OpenCode reply is visible.")
        );
        assert_eq!(summary.todo_ids, vec!["todo-awoc-abc123".to_string()]);
    }

    #[test]
    fn codex_context_user_text_filters_desktop_injection_blocks() {
        // Codex 桌面端的命名空间注入块不是用户输入：标题/预览都不该被它们顶掉。
        // 名单按 2026-11 双端 rollout 实测频次收录。
        for injected in [
            "# AGENTS.md instructions\n...",
            "Current task state: xxx",
            "<environment_context>\n...",
            "<external_browser_tabs>...</external_browser_tabs>",
            "<in-app-browser-context source=\"ambient-ui-state\">",
            "<codex_internal_context source=\"user_goal\"> ... </codex_internal_context>",
            "<codex_apps_client_time_context>",
            "<send_user_message_question_reply",
            "<skills_instructions>",
            "<multi_agent_role>",
            "<multi_agent_mode>",
            "<collaboration_mode>",
            "<recommended_plugins>",
            "<app-context>",
            "<agent-context>\n...",
            "<system-reminder>\n...",
            "<permissions>\n...",
            "<tools>\n...",
            "<image_resize_notice>",
        ] {
            assert!(
                is_codex_context_user_text(injected),
                "应当过滤注入块：{injected}"
            );
        }
        // 真实用户输入（哪怕以 < 开头贴代码/HTML）不能误杀；<class 刻意不收进名单。
        for genuine in [
            "帮我修这个 bug",
            "<html>我贴的网页源码</html>",
            "<class Foo>(这是用户贴的代码)",
            "say hi",
        ] {
            assert!(
                !is_codex_context_user_text(genuine),
                "不能误杀真实输入：{genuine}"
            );
        }
    }

    #[test]
    fn title_candidate_truncates_at_punctuation_boundary() {
        // 长 prompt 兜底标题：截断回退到最近句读，不输出半截话。
        let long_chinese = "你到底在干嘛啊，你为什么又开始iso的任务了，你现在的任务就是回答我前面的问题，你不需要做逆向任务，那个是别的session在做！";
        let title = title_candidate_from_text(long_chinese).unwrap();
        assert!(
            title.chars().count() < 40,
            "应当在句读处收口而不是保留到 80 字：{title}"
        );
        assert!(title.contains("干嘛"), "保留开头语义：{title}");

        // 短标题与无句读长词不受影响。
        assert_eq!(
            title_candidate_from_text("say hi"),
            Some("say hi".to_string())
        );
        assert_eq!(
            title_candidate_from_text("排查配置问题"),
            Some("排查配置问题".to_string())
        );
    }

    #[test]
    fn codex_state_thread_names_read_from_threads_table() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table threads (id text primary key, name text)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into threads (id, name) values (?1, ?2), (?3, ?4), (?5, ?6)",
                rusqlite::params![
                    "thread-1",
                    "研究 Sony IE·DT Edit 和 Viewer",
                    "thread-2",
                    "",
                    "thread-3",
                    Option::<String>::None
                ],
            )
            .unwrap();

        let names = codex_thread_names_from_connection(&connection);
        assert_eq!(names.len(), 1, "空串与 NULL 的 name 不进表：{names:?}");
        assert_eq!(
            names.get("thread-1").map(String::as_str),
            Some("研究 Sony IE·DT Edit 和 Viewer")
        );
    }

    #[test]
    fn opencode_summary_budget_uses_lightweight_fallback_then_cache() {
        let connection = opencode_memory_connection();
        let session_id = "ses_budget_test";
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    "msg_budget_user",
                    session_id,
                    1_000_i64,
                    1_000_i64,
                    json!({ "role": "user", "time": { "created": 1_000 } }).to_string()
                ],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    "part_budget_user",
                    "msg_budget_user",
                    session_id,
                    1_000_i64,
                    1_100_i64,
                    json!({ "type": "text", "text": "Budgeted OpenCode detail" }).to_string()
                ],
            )
            .unwrap();
        let row = OpenCodeSessionRow {
            id: session_id.to_string(),
            title: "Budget session".to_string(),
            directory: r"X:\Workspace\AgentWatcher".to_string(),
            path: None,
            time_created: 900,
            time_updated: 1_000,
            time_archived: None,
            cost: 0.0,
            tokens_input: 0,
            tokens_output: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
        };

        let mut no_budget = 0usize;
        let lightweight =
            cached_or_read_opencode_session_summary(&connection, &row, &mut no_budget, None);
        assert_eq!(lightweight.message_count, 0);
        assert_eq!(lightweight.latest_part_ms, 1_000);

        let mut one_fetch = 1usize;
        let full =
            cached_or_read_opencode_session_summary(&connection, &row, &mut one_fetch, Some(7));
        assert_eq!(one_fetch, 0);
        assert_eq!(full.message_count, 1);
        assert_eq!(
            full.last_user_message.as_deref(),
            Some("Budgeted OpenCode detail")
        );

        let mut no_budget_after_cache = 0usize;
        let cached = cached_or_read_opencode_session_summary(
            &connection,
            &row,
            &mut no_budget_after_cache,
            None,
        );
        assert_eq!(cached.message_count, 1);
        assert_eq!(no_budget_after_cache, 0);
    }

    #[test]
    fn opencode_live_scan_perf_when_enabled() {
        if env::var("AGENTWATCHER_OPENCODE_LIVE_PERF").ok().as_deref() != Some("1") {
            return;
        }

        clear_opencode_scan_cache();
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(true),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let start = Instant::now();
        let first_scan = scan_opencode_sessions(current_time_ms(), &options);
        let first_ms = start.elapsed().as_millis();
        let start = Instant::now();
        let cached_scan = scan_opencode_sessions(current_time_ms(), &options);
        let cached_ms = start.elapsed().as_millis();

        println!(
            "OpenCode live scan: first={}ms cached={}ms sessions={} cached_sessions={}",
            first_ms,
            cached_ms,
            first_scan.len(),
            cached_scan.len()
        );
        assert_eq!(first_scan.len(), cached_scan.len());
    }

    #[test]
    fn opencode_status_maps_running_tool_and_permission_waiting() {
        assert_eq!(
            agent_part_status_hint(&json!({
                "type": "tool",
                "tool": "bash",
                "state": { "status": "running" }
            })),
            Some(SessionStatusHint::Running)
        );
        assert_eq!(
            agent_part_status_hint(&json!({
                "type": "tool",
                "tool": "permission",
                "state": { "status": "pending", "title": "Permission request" }
            })),
            Some(SessionStatusHint::Waiting)
        );
    }

    fn opencode_memory_connection() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table message (
                    id text primary key,
                    session_id text not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "create table part (
                    id text primary key,
                    message_id text not null,
                    session_id text not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null
                )",
                [],
            )
            .unwrap();
        connection
    }

    #[test]
    fn codex_thread_summary_reads_app_server_thread_json() {
        let scan_time_ms = 1_780_651_255_000;
        let updated_ms = scan_time_ms - STATUS_RECENT_CONTENT_WINDOW_MS - 1;
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let thread = json!({
            "id": "019e9715-ea58-74f2-af8f-feca74ba9d08",
            "preview": "Wire Codex desktop support",
            "status": "notLoaded",
            "updatedAt": updated_ms,
            "cwd": r"X:\Workspace\AgentWatcher",
            "path": r"C:\Users\me\.codex\sessions\2026\06\05\thread.jsonl",
            "turns": [
                {
                    "id": "turn-new",
                    "status": "completed",
                    "startedAt": updated_ms,
                    "completedAt": updated_ms + 1,
                    "items": [
                        {
                            "type": "userMessage",
                            "content": [
                                { "type": "text", "text": "Latest Codex Todo handoff todo-mpz70wv9-afo8hl" }
                            ]
                        },
                        {
                            "type": "agentMessage",
                            "text": "Latest AI reply."
                        }
                    ]
                },
                {
                    "id": "turn-old",
                    "status": "completed",
                    "startedAt": updated_ms - 60_000,
                    "completedAt": updated_ms - 59_000,
                    "items": [
                        {
                            "type": "userMessage",
                            "content": [
                                { "type": "text", "text": "First prompt should not win" }
                            ]
                        },
                        {
                            "type": "agentMessage",
                            "text": "Old AI reply."
                        }
                    ]
                }
            ]
        });

        let session = read_codex_thread(&thread, scan_time_ms, &options).unwrap();

        assert_eq!(session.id, "codex:019e9715-ea58-74f2-af8f-feca74ba9d08");
        assert_eq!(session.provider, "codex");
        assert_eq!(session.provider_label, "CX");
        assert_eq!(session.status, "idle");
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(r"X:\Workspace\AgentWatcher")
        );
        assert_eq!(
            session.session_resource.as_deref(),
            Some("codex://threads/019e9715-ea58-74f2-af8f-feca74ba9d08")
        );
        assert_eq!(session.message_count, 4);
        assert_eq!(
            session.last_user_message.as_deref(),
            Some("Latest Codex Todo handoff todo-mpz70wv9-afo8hl")
        );
        assert_eq!(session.last_ai_message.as_deref(), Some("Latest AI reply."));
        assert_eq!(session.todo_ids, vec!["todo-mpz70wv9-afo8hl".to_string()]);
    }

    #[test]
    fn codex_app_server_subagent_thread_is_not_a_top_level_card() {
        let scan_time_ms = 1_780_651_255_000;
        let updated_ms = scan_time_ms - 60_000;
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let thread = json!({
            "id": "019f1665-d477-7443-9248-4068f48b2ffb",
            "preview": "只读评审。工作区是 Host：F:\\ShanghaiP4\\neon\\Hosts\\W-neon-dev1",
            "status": "notLoaded",
            "updatedAt": updated_ms,
            "cwd": r"F:\ShanghaiP4\neon\Plugins\AesWorld",
            "parent_thread_id": "019ef3a3-cb3d-7632-beb5-f023ed79ab1e",
            "thread_source": "subagent",
            "source": {
                "subagent": {
                    "thread_spawn": {
                        "parent_thread_id": "019ef3a3-cb3d-7632-beb5-f023ed79ab1e",
                        "depth": 1,
                        "agent_role": "critic"
                    }
                }
            },
            "turns": [
                {
                    "id": "turn-subagent",
                    "status": "completed",
                    "startedAt": updated_ms,
                    "completedAt": updated_ms + 1,
                    "items": [
                        {
                            "type": "userMessage",
                            "content": [
                                { "type": "text", "text": "只读评审。工作区是 Host。" }
                            ]
                        }
                    ]
                }
            ]
        });

        assert!(read_codex_thread(&thread, scan_time_ms, &options).is_none());
    }

    #[test]
    fn codex_thread_without_turn_summary_does_not_use_first_preview_as_last_user() {
        let scan_time_ms = 1_780_651_255_000;
        let updated_ms = scan_time_ms - STATUS_RECENT_CONTENT_WINDOW_MS - 1;
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let thread = json!({
            "id": "thread-preview-only",
            "preview": "This is the first prompt, not the latest user message",
            "status": "notLoaded",
            "updatedAt": updated_ms,
            "cwd": r"X:\Workspace\AgentWatcher"
        });

        let session =
            read_codex_thread_with_summary(&thread, scan_time_ms, &options, None).unwrap();

        assert_eq!(session.title, "This is the first prompt");
        assert_eq!(session.last_user_message, None);
        assert_eq!(session.last_ai_message, None);
        assert_eq!(session.message_count, 0);
    }

    #[test]
    fn codex_thread_uses_cached_turn_summary_for_preview_fields() {
        let scan_time_ms = 1_780_651_255_000;
        let updated_ms = scan_time_ms - STATUS_RECENT_CONTENT_WINDOW_MS - 1;
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let thread = json!({
            "id": "thread-cached-summary",
            "preview": "First prompt should stay title-only",
            "status": "notLoaded",
            "updatedAt": updated_ms,
            "cwd": r"X:\Workspace\AgentWatcher"
        });
        let summary = CodexTurnSummary {
            thread_updated_ms: updated_ms,
            fetched_ms: scan_time_ms,
            last_user_message: Some("Actually latest user input".to_string()),
            last_ai_message: Some("Actually latest AI reply".to_string()),
            message_count: 2,
            latest_turn_status: Some("completed".to_string()),
        };

        let session =
            read_codex_thread_with_summary(&thread, scan_time_ms, &options, Some(&summary))
                .unwrap();

        assert_eq!(session.status, "idle");
        assert_eq!(
            session.last_user_message.as_deref(),
            Some("Actually latest user input")
        );
        assert_eq!(
            session.last_ai_message.as_deref(),
            Some("Actually latest AI reply")
        );
        assert_eq!(session.message_count, 2);
    }

    #[test]
    fn copilot_cli_session_store_rows_are_scanned_without_chat_duplicates() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (
                    id TEXT PRIMARY KEY,
                    cwd TEXT,
                    repository TEXT,
                    host_type TEXT,
                    branch TEXT,
                    summary TEXT,
                    agent_name TEXT,
                    agent_description TEXT,
                    created_at TEXT,
                    updated_at TEXT
                );
                CREATE TABLE turns (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL,
                    turn_index INTEGER NOT NULL,
                    user_message TEXT,
                    assistant_response TEXT,
                    timestamp TEXT
                );",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions VALUES (?1, ?2, NULL, 'vscode', 'dev', ?3, 'copilotcli', NULL, ?4, ?5)",
                rusqlite::params![
                    "cli-session-1",
                    // cwd 用平台原生分隔符：工作区标签从路径段提取，跨平台断言同一个目录名。
                    if cfg!(windows) {
                        r"F:\AiProject\AgentWatcher".to_string()
                    } else {
                        "/tmp/AiProject/AgentWatcher".to_string()
                    },
                    "Latest CLI summary",
                    "2026-08-05T01:00:00.000Z",
                    "2026-08-05T02:00:00.000Z"
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO sessions VALUES ('chat-session-1', NULL, NULL, 'vscode', NULL, NULL, 'GitHub Copilot Chat', NULL, ?1, ?1)",
                ["2026-08-05T02:00:00.000Z"],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO turns (session_id, turn_index, user_message, assistant_response, timestamp) VALUES (?1, 0, ?2, ?3, ?4)",
                rusqlite::params![
                    "cli-session-1",
                    "Please inspect the CLI session store",
                    "I found the missing session source.",
                    "2026-08-05T02:00:00.000Z"
                ],
            )
            .unwrap();

        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(20),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(true),
            include_copilot_cli: Some(true),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));
        let sessions = scan_copilot_cli_sessions_from_connection(
            &connection,
            Path::new("session-store.db"),
            iso_timestamp_ms("2026-08-05T02:05:00.000Z").unwrap(),
            &options,
        );

        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.id, "copilot-cli:cli-session-1");
        assert_eq!(session.provider, "copilot-cli");
        assert_eq!(session.provider_label, "GH›");
        assert_eq!(session.workspace, "AgentWatcher");
        assert_eq!(session.message_count, 1);
        assert_eq!(
            session.last_user_message.as_deref(),
            Some("Please inspect the CLI session store")
        );
        assert_eq!(
            session.last_ai_message.as_deref(),
            Some("I found the missing session source.")
        );
    }

    #[test]
    fn codex_turn_summary_cache_is_keyed_by_thread_updated_ms() {
        let thread_id = format!("cache-test-{}", current_time_ms());
        cache_codex_turn_summary(
            &thread_id,
            CodexTurnSummary {
                thread_updated_ms: 100,
                fetched_ms: 200,
                last_user_message: Some("cached user".to_string()),
                last_ai_message: Some("cached ai".to_string()),
                message_count: 2,
                latest_turn_status: Some("completed".to_string()),
            },
        );

        assert!(cached_codex_turn_summary(&thread_id, 101).is_none());
        assert_eq!(
            cached_codex_turn_summary(&thread_id, 100)
                .and_then(|summary| summary.last_user_message)
                .as_deref(),
            Some("cached user")
        );
    }

    #[test]
    fn codex_scan_turn_fetch_budget_stays_small() {
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        assert_eq!(
            codex_scan_turn_fetch_budget(&options),
            CODEX_SCAN_TURN_FETCH_BUDGET
        );
        assert!(codex_thread_list_limit(&options) <= 120);
    }

    #[test]
    fn codex_live_handoff_and_todo_tracking_when_enabled() {
        if env::var("AGENTWATCHER_CODEX_LIVE_TEST").ok().as_deref() != Some("1") {
            return;
        }

        let mut workspace_dir = env::current_dir().unwrap();
        if workspace_dir
            .file_name()
            .and_then(|file_name| file_name.to_str())
            .map(|file_name| file_name.eq_ignore_ascii_case("src-tauri"))
            .unwrap_or(false)
        {
            if let Some(parent_dir) = workspace_dir.parent() {
                workspace_dir = parent_dir.to_path_buf();
            }
        }
        let workspace_path = path_to_cli_string(&workspace_dir);
        let token = format!("AGENTWATCHER-CODEX-LIVE-{:x}", current_time_ms());
        let todo_id = format!("todo-awlive-{:x}", current_time_ms());
        let prompt = format!(
            "AgentWatcher live Codex verification.\nAgentWatcher Todo ID: {}\nToken: {}\nPlease reply only: received {}.",
            todo_id, token, token
        );

        let thread_id = launch_codex_handoff(&workspace_path, &prompt).unwrap();
        let options = resolve_scan_options(Some(ScanOptions {
            include_playground: None,
            max_sessions: Some(80),
            active_window_days: Some(7),
            hide_archived: Some(true),
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(true),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: None,
            include_antigravity: None,
            include_chatgpt: None,
            workspace_path_blacklist: None,
        }));

        let session = wait_for_live_codex_session(&thread_id, &token, &options)
            .unwrap_or_else(|| panic!("Codex live session was not visible: {}", thread_id));

        assert_eq!(session.provider, "codex");
        assert_eq!(session.provider_label, "CX");
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(workspace_path.as_str())
        );
        let expected_resource = codex_thread_resource(&thread_id);
        assert_eq!(
            session.session_resource.as_deref(),
            Some(expected_resource.as_str())
        );
        assert!(session
            .last_user_message
            .as_deref()
            .unwrap_or("")
            .contains(&token));
        assert!(session.todo_ids.contains(&todo_id));
        assert!(matches!(
            session.status.as_str(),
            "running" | "waiting" | "idle"
        ));
        shutdown_codex_app_server();
    }

    fn wait_for_live_codex_session(
        thread_id: &str,
        token: &str,
        options: &ResolvedScanOptions,
    ) -> Option<AgentSession> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(session) = read_live_codex_session(thread_id, options) {
                if session
                    .last_user_message
                    .as_deref()
                    .map(|message| message.contains(token))
                    .unwrap_or(false)
                {
                    return Some(session);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        None
    }

    fn read_live_codex_session(
        thread_id: &str,
        options: &ResolvedScanOptions,
    ) -> Option<AgentSession> {
        with_codex_app_server_client(|client| {
            let response = client.request(
                "thread/list",
                json!({
                    "limit": 100,
                    "sortKey": "updated_at",
                    "sortDirection": "desc",
                    "archived": false
                }),
            )?;
            let Some(thread_json) =
                response
                    .get("data")
                    .and_then(Value::as_array)
                    .and_then(|threads| {
                        threads
                            .iter()
                            .find(|thread| {
                                string_at(thread, &["/id", "/sessionId"])
                                    .map(|candidate| candidate == thread_id)
                                    .unwrap_or(false)
                            })
                            .cloned()
                    })
            else {
                return Ok(None);
            };

            let enriched_thread = codex_thread_with_turns(client, &thread_json);
            Ok(read_codex_thread(
                &enriched_thread,
                current_time_ms(),
                options,
            ))
        })
        .ok()
        .flatten()
    }

    #[cfg(feature = "gui")]
    #[test]
    fn performance_snapshot_samples_current_process_tree() {
        let first_snapshot = get_performance_snapshot(None);
        std::thread::sleep(Duration::from_millis(30));
        let second_snapshot = get_performance_snapshot(None);

        assert!(second_snapshot.captured_ms >= first_snapshot.captured_ms);
        #[cfg(target_os = "windows")]
        {
            assert!(second_snapshot.process.process_count >= 1);
            assert!(second_snapshot
                .processes
                .iter()
                .any(|process| process.pid > 0 && !process.name.is_empty()));
        }
    }

    #[cfg(feature = "gui")]
    #[test]
    fn performance_snapshot_can_enable_agent_client_scope() {
        let snapshot = get_performance_snapshot(Some(PerformanceSnapshotOptions {
            include_agent_clients: Some(true),
        }));

        assert!(snapshot.gpu_note.contains("Advanced mode"));
        #[cfg(target_os = "windows")]
        assert!(snapshot
            .processes
            .iter()
            .any(|process| process.role == "AgentWatcher" && process.root_pid > 0));
    }

    #[test]
    fn claude_empty_tool_use_result_answers_clear_pending_ask() {
        let mut status_hint = Some(SessionStatusHint::Waiting);
        let mut pending_ask_ids = HashSet::new();
        pending_ask_ids.insert("ask-1".to_string());
        let event = json!({
            "type": "user",
            "toolUseResult": { "answers": [] }
        });

        update_claude_status_hint(&mut status_hint, &mut pending_ask_ids, &event);

        assert!(pending_ask_ids.is_empty());
        assert_eq!(status_hint, Some(SessionStatusHint::Running));
    }

    #[test]
    fn agent_session_usage_fields_serialize() {
        let mut session = AgentSession {
            id: "claude:usage-1".to_string(),
            provider: "claude".to_string(),
            provider_label: "C".to_string(),
            title: "usage serialize".to_string(),
            workspace: "demo".to_string(),
            workspace_path: None,
            workspace_key: "demo".to_string(),
            workspace_name: "demo".to_string(),
            workspace_label: "demo".to_string(),
            workspace_group: String::new(),
            workspace_discriminator: String::new(),
            session_path: None,
            session_resource: None,
            status: "idle".to_string(),
            time_label: "just now".to_string(),
            updated_ms: 100,
            message_count: 1,
            last_user_message: None,
            last_user_message_truncated: false,
            last_ai_message: None,
            last_ai_message_truncated: false,
            last_ai_message_excerpt_kind: None,
            branch: None,
            todo_ids: Vec::new(),
            plugin_workflow: None,
            usage: None,
        };
        session.usage = Some(SessionUsage {
            total_input_tokens: Some(330_699_045),
            cached_input_tokens: Some(323_800_000),
            total_output_tokens: Some(459_409),
            context_tokens: Some(376_000),
            context_window_tokens: Some(1_000_000),
            user_turns: Some(8),
            tool_calls: Some(887),
            model_calls: Some(829),
            models: vec!["GLM-5.3".to_string()],
            duration_ms: Some(96_120_000),
            active_duration_ms: Some(16_740_000),
            cost_usd: None,
            copilot_credits: None,
        });

        let serialized = serde_json::to_value(&session).unwrap();
        let usage = serialized.get("usage").expect("usage must serialize");
        assert_eq!(usage.get("totalInputTokens").and_then(Value::as_u64), Some(330_699_045));
        assert_eq!(usage.get("cachedInputTokens").and_then(Value::as_u64), Some(323_800_000));
        assert_eq!(usage.get("contextTokens").and_then(Value::as_u64), Some(376_000));
        assert_eq!(usage.get("userTurns").and_then(Value::as_u64), Some(8));
        assert_eq!(usage.get("toolCalls").and_then(Value::as_u64), Some(887));
        assert_eq!(usage.get("modelCalls").and_then(Value::as_u64), Some(829));
        assert_eq!(
            usage.get("models").and_then(Value::as_array).map(Vec::len),
            Some(1)
        );
        assert!(usage.get("costUsd").is_none());

        session.usage = None;
        let serialized = serde_json::to_value(&session).unwrap();
        assert!(serialized.get("usage").is_none());
    }

    #[test]
    fn parse_claude_usage_dedups_by_message_id_and_counts_turns_and_tools() {
        let text = concat!(
            r#"{"type":"assistant","timestamp":"2026-09-09T02:56:41.947Z","message":{"id":"msg_1","model":"claude-opus-5","usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":50},"content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Bash","input":{}}]}}"#,
            "\n",
            // 同一次调用的第二个 content block：usage 与 id 相同，必须只计一次
            r#"{"type":"assistant","timestamp":"2026-09-09T02:56:42.000Z","message":{"id":"msg_1","model":"claude-opus-5","usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":50},"content":[{"type":"text","text":"part two"}]}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-09-09T02:57:00.000Z","message":{"id":"msg_2","model":"claude-sonnet-5","usage":{"input_tokens":200,"cache_creation_input_tokens":0,"cache_read_input_tokens":2100,"output_tokens":30},"content":[]}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:30.000Z","message":{"role":"user","content":"请修复这个缺陷"}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:45.000Z","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:50.000Z","isMeta":true,"content":"<system-reminder>noise</system-reminder>"}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:55.000Z","content":"<task-notification>background</task-notification>"}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:57:10.000Z","content":"再来一轮 todo-awzc-abc123"}"#,
            "\n",
        );

        let (usage, top_tools) = parse_claude_usage(text).unwrap();

        // 去重后两次调用：input 100+200、cache_read 1000+2100、output 50+30
        assert_eq!(usage.total_input_tokens, Some(3410));
        assert_eq!(usage.cached_input_tokens, Some(3100));
        assert_eq!(usage.total_output_tokens, Some(80));
        // 当前上下文取最后一次调用
        assert_eq!(usage.context_tokens, Some(2300));
        assert_eq!(usage.user_turns, Some(2));
        assert_eq!(usage.tool_calls, Some(1));
        assert_eq!(usage.model_calls, Some(2));
        assert_eq!(usage.models, vec!["claude-opus-5", "claude-sonnet-5"]);
        assert_eq!(usage.duration_ms, Some(40_000));
        // fixture 内没有超过 5 分钟的空闲，活跃时长等于总跨度
        assert_eq!(usage.active_duration_ms, Some(40_000));
        assert_eq!(top_tools.first().map(|(name, count)| (name.as_str(), *count)), Some(("Bash", 1)));
    }

    #[test]
    fn parse_codex_usage_reads_totals_and_skips_zero_input_context() {
        let text = concat!(
            r#"{"timestamp":"2026-09-14T09:46:26.658Z","type":"session_meta","payload":{"cwd":"X:\\Demo"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:27.000Z","type":"turn_context","payload":{"model":"gpt-5.6-luna"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:28.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<user_instructions>injected</user_instructions>"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:29.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"帮我统计用量"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:30.000Z","type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{}"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:47:00.000Z","type":"response_item","payload":{"type":"custom_tool_call","name":"exec","input":"{}"}}"#,
            "\n",
            // 真实调用
            r#"{"timestamp":"2026-09-14T09:47:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"cache_write_input_tokens":0,"output_tokens":400,"reasoning_output_tokens":100,"total_tokens":42400},"last_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"cache_write_input_tokens":0,"output_tokens":400,"reasoning_output_tokens":100,"total_tokens":42400},"model_context_window":258400}}}"#,
            "\n",
            // 压缩摘要调用：total 继续累计，但 input 全零，不能当上下文
            r#"{"timestamp":"2026-09-14T09:47:30.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"cache_write_input_tokens":0,"output_tokens":600,"reasoning_output_tokens":100,"total_tokens":42600},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":200,"reasoning_output_tokens":0,"total_tokens":200},"model_context_window":258400}}}"#,
            "\n",
        );

        let (usage, top_tools) = parse_codex_usage(text).unwrap();

        // 累计值取最后一条 total_token_usage
        assert_eq!(usage.total_input_tokens, Some(42000));
        assert_eq!(usage.total_output_tokens, Some(700));
        assert_eq!(usage.cached_input_tokens, Some(40000));
        // 上下文跳过全零 input 事件，保留真实调用的 input+output
        assert_eq!(usage.context_tokens, Some(42400));
        assert_eq!(usage.context_window_tokens, Some(258400));
        assert_eq!(usage.user_turns, Some(1));
        assert_eq!(usage.tool_calls, Some(2));
        assert_eq!(usage.model_calls, Some(2));
        assert_eq!(usage.models, vec!["gpt-5.6-luna"]);
        assert_eq!(usage.duration_ms, Some(63_342));
        // fixture 内没有超过 5 分钟的空闲，活跃时长等于总跨度
        assert_eq!(usage.active_duration_ms, Some(63_342));
        assert_eq!(top_tools.first().map(|(name, count)| (name.as_str(), *count)), Some(("exec", 2)));
    }

    #[test]
    fn parse_copilot_chat_usage_aggregates_patch_log() {
        let text = concat!(
            r#"{"kind":0,"v":{"requests":[{"requestId":"r0","timestamp":1783931281722,"modelId":"copilot/gpt-5.6-sol","message":{"text":"第一轮提问"},"promptTokens":45106,"completionTokens":2101,"copilotCredits":48.15}]}}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"message"],"v":{"text":"第二轮提问"}}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"promptTokens"],"v":288461}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"completionTokens"],"v":941}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"modelId"],"v":"copilot/gpt-5.6-sol"}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"result"],"v":{"metadata":{"resolvedModel":"gpt-5.6-sol","toolCallRounds":[{"toolCalls":[{"toolName":"grep_search"},{"toolName":"read_file"}]},{"toolCalls":[{"toolName":"run_in_terminal"}]}]}}}"#,
            "\n",
            // 系统发起的轮次不计用户输入
            r#"{"kind":1,"k":["requests",2,"message"],"v":{"text":"自动跟进"}}"#,
            "\n",
            r#"{"kind":1,"k":["requests",2,"isSystemInitiated"],"v":true}"#,
            "\n",
            r#"{"kind":1,"k":["requests",2,"promptTokens"],"v":359622}"#,
            "\n",
            // 全量重写行覆盖 requests：必须以重写后的最终状态为准
            r#"{"kind":2,"k":["requests"],"v":[{"requestId":"r0","timestamp":1783931281722,"modelId":"copilot/gpt-5.6-sol","message":{"text":"第一轮提问"},"promptTokens":45106,"completionTokens":2101,"copilotCredits":48.15,"modelState":{"completedAt":1783931330666}},{"requestId":"r1","timestamp":1783931400000,"modelId":"copilot/gpt-5.6-sol","message":{"text":"第二轮提问"},"promptTokens":288461,"completionTokens":941,"result":{"metadata":{"resolvedModel":"gpt-5.6-sol","toolCallRounds":[{"toolCalls":[{"toolName":"grep_search"}]}]}}}]}"#,
            "\n",
        );

        let (usage, top_tools) = parse_copilot_chat_usage(text).unwrap();

        // 以 kind:2 重写后的状态为准：45106 + 288461
        assert_eq!(usage.total_input_tokens, Some(333567));
        assert_eq!(usage.total_output_tokens, Some(3042));
        // 最后一轮 promptTokens 即当前上下文
        assert_eq!(usage.context_tokens, Some(288461));
        assert_eq!(usage.user_turns, Some(2));
        assert_eq!(usage.tool_calls, Some(1));
        assert_eq!(usage.model_calls, Some(1));
        assert_eq!(usage.copilot_credits, Some(48.15));
        assert!(usage.duration_ms.is_some());
        // 重写后两轮相隔不到 5 分钟，属同一活动段：活跃 = r1.timestamp - r0.timestamp
        assert_eq!(usage.active_duration_ms, Some(118_278));
        assert_eq!(
            top_tools.first().map(|(name, count)| (name.as_str(), *count)),
            Some(("grep_search", 1))
        );
    }

    #[test]
    fn active_duration_clusters_idle_gaps_with_threshold() {
        let minute = 60_000_u64;
        // 段一 0→1min；空闲 5.5min；段二 6.5→8min；空闲 12min；段三 20min 单点（跨度 0）
        let stamps = vec![0, minute, minute * 13 / 2, minute * 8, minute * 20];
        assert_eq!(
            active_duration_ms_from_timestamps(&stamps),
            Some(minute + minute * 3 / 2)
        );
        // 乱序与重复不影响结果
        let shuffled = vec![minute * 20, 0, minute, 0, minute * 8, minute * 13 / 2];
        assert_eq!(
            active_duration_ms_from_timestamps(&shuffled),
            Some(minute + minute * 3 / 2)
        );
        // 间隔恰好等于阈值不算空闲
        assert_eq!(
            active_duration_ms_from_timestamps(&[0, USAGE_ACTIVE_GAP_THRESHOLD_MS]),
            Some(USAGE_ACTIVE_GAP_THRESHOLD_MS)
        );
        // 单点、空集的边界
        assert_eq!(active_duration_ms_from_timestamps(&[minute]), Some(0));
        assert_eq!(active_duration_ms_from_timestamps(&[]), None);
    }

    #[test]
    fn unioned_interval_merges_overlaps_and_never_double_counts() {
        // 部分重叠：[0,10]+[5,15] = 15，不是 10+10=20
        assert_eq!(unioned_interval_ms(&[(0, 10), (5, 15)]), 15);
        // 包含：[0,20]+[5,10] = 20
        assert_eq!(unioned_interval_ms(&[(0, 20), (5, 10)]), 20);
        // 相邻（端点相接）合并成一段：[0,10]+[10,20] = 20
        assert_eq!(unioned_interval_ms(&[(0, 10), (10, 20)]), 20);
        // 相离区间求和：[0,10]+[100,130] = 40
        assert_eq!(unioned_interval_ms(&[(0, 10), (100, 130)]), 40);
        // 乱序输入结果不变：[0,15] 并 [100,130] = 45
        assert_eq!(unioned_interval_ms(&[(100, 130), (0, 10), (5, 15)]), 45);
        // 非法区间（end<=start）被忽略
        assert_eq!(unioned_interval_ms(&[(10, 0), (5, 5)]), 0);
        assert_eq!(unioned_interval_ms(&[]), 0);
    }

    #[test]
    fn parse_codex_usage_without_token_events_degrades_to_empty() {
        let text = concat!(
            r#"{"timestamp":"2026-09-14T09:46:26.658Z","type":"session_meta","payload":{"cwd":"X:\\Demo"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:27.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}}"#,
            "\n",
        );
        let (usage, top_tools) = parse_codex_usage(text).unwrap();
        assert_eq!(usage, SessionUsage::default());
        assert!(top_tools.is_empty());
    }

    #[test]
    fn jsonl_usage_cache_reuses_entry_for_unchanged_file() {
        let temp_dir = env::temp_dir().join(format!(
            "agentwatcher-usage-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&temp_dir).unwrap();
        let file_path = temp_dir.join("claude-session.jsonl");
        fs::write(&file_path, "{\"type\":\"user\",\"content\":\"hello\"}\n").unwrap();

        reset_usage_scan_budget();
        let compute_calls = std::cell::Cell::new(0_u32);
        let first = cached_jsonl_usage_for_path(&file_path, |text| {
            compute_calls.set(compute_calls.get() + 1);
            let usage = SessionUsage {
                user_turns: Some(if text.contains("hello") { 1 } else { 99 }),
                ..SessionUsage::default()
            };
            Some((usage, Vec::new()))
        })
        .unwrap();
        let second = cached_jsonl_usage_for_path(&file_path, |text| {
            compute_calls.set(compute_calls.get() + 1);
            let usage = SessionUsage {
                user_turns: Some(if text.contains("hello") { 1 } else { 99 }),
                ..SessionUsage::default()
            };
            Some((usage, Vec::new()))
        })
        .unwrap();

        assert_eq!(compute_calls.get(), 1, "unchanged file must hit the cache");
        assert_eq!(first.usage, second.usage);
        assert_eq!(second.usage.user_turns, Some(1));

        reset_usage_scan_budget();
        let _ = fs::remove_dir_all(&temp_dir);
    }

    static USAGE_BUDGET_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn usage_scan_budget_first_scan_generous_then_time_budgeted() {
        let _guard = USAGE_BUDGET_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 首轮：宽裕预算内大量聚合不受阻
        JSONL_USAGE_FIRST_SCAN_PENDING.store(true, Ordering::Relaxed);
        reset_usage_scan_budget();
        for _ in 0..5_000 {
            assert!(usage_scan_budget_try_consume());
        }
        // 后续轮：时间预算生效
        reset_usage_scan_budget();
        assert!(usage_scan_budget_try_consume());
        // 时间预算耗尽后停止聚合（把死线拨到过去模拟到期）
        JSONL_USAGE_SCAN_DEADLINE_MS.store(1, Ordering::Relaxed);
        assert!(!usage_scan_budget_try_consume());
        // 下一轮扫描恢复
        reset_usage_scan_budget();
        assert!(usage_scan_budget_try_consume());
    }

    #[test]
    fn zcode_usage_by_session_aggregates_observation_tables() {
        let connection = zcode_memory_connection();
        connection
            .execute(
                "create table model_usage (
                    id text primary key,
                    session_id text not null,
                    model_id text,
                    input_tokens integer,
                    output_tokens integer,
                    cache_read_input_tokens integer,
                    duration_ms integer,
                    started_at integer,
                    completed_at integer
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "create table tool_usage (
                    id text primary key,
                    session_id text not null,
                    tool_name text
                )",
                [],
            )
            .unwrap();
        let insert_usage = |id: &str,
                            input: i64,
                            output: i64,
                            cache_read: i64,
                            duration: i64,
                            started_at: i64,
                            completed_at: i64| {
            connection
                .execute(
                    "insert into model_usage (id, session_id, model_id, input_tokens, output_tokens, cache_read_input_tokens, duration_ms, started_at, completed_at) values (?1, 'sess_z', 'GLM-5.3', ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![id, input, output, cache_read, duration, started_at, completed_at],
                )
                .unwrap();
        };
        // 两次并行调用：区间重叠，duration_ms 求和 2000ms 会超过墙钟，并集只能是 1300ms
        insert_usage("mu1", 1000, 50, 900, 1200, 100_000, 101_200);
        insert_usage("mu2", 2000, 80, 1900, 800, 100_500, 101_300);
        connection
            .execute(
                "insert into tool_usage (id, session_id, tool_name) values ('t1', 'sess_z', 'Bash')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into tool_usage (id, session_id, tool_name) values ('t2', 'sess_z', 'Bash')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into tool_usage (id, session_id, tool_name) values ('t3', 'sess_z', 'Edit')",
                [],
            )
            .unwrap();
        insert_zcode_message(
            &connection,
            "m_user_real",
            1,
            json!({ "role": "user", "semantics": { "origin": "real_user" } }),
        );
        insert_zcode_message(
            &connection,
            "m_user_synthetic",
            2,
            json!({ "role": "user", "synthetic": true, "semantics": { "origin": "agent_runtime", "kind": "todo_reminder" } }),
        );
        insert_zcode_message(
            &connection,
            "m_assistant_old",
            3,
            json!({ "role": "assistant", "tokens": { "input": 2500 } }),
        );
        insert_zcode_message(
            &connection,
            "m_assistant_new",
            4,
            json!({ "role": "assistant", "tokens": { "input": 2900 } }),
        );

        let usage_map =
            zcode_usage_by_session(&connection, &["sess_z".to_string()]);
        let usage = usage_map.get("sess_z").unwrap();

        // input_tokens 毛口径已含缓存读取：1000+2000
        assert_eq!(usage.total_input_tokens, Some(3000));
        assert_eq!(usage.cached_input_tokens, Some(2800));
        assert_eq!(usage.total_output_tokens, Some(130));
        assert_eq!(usage.model_calls, Some(2));
        assert_eq!(usage.tool_calls, Some(3));
        // 并行调用取区间并集（100_000→101_300），不是 duration_ms 求和（2000）
        assert_eq!(usage.active_duration_ms, Some(1300));
        assert_eq!(usage.user_turns, Some(1));
        // 上下文取最后一次 assistant 的 tokens.input
        assert_eq!(usage.context_tokens, Some(2900));
        assert_eq!(usage.models, vec!["GLM-5.3"]);
    }

    #[test]
    fn opencode_session_row_builds_usage_from_summary_columns() {
        let scan_time_ms = 1_780_651_255_000;
        let row = OpenCodeSessionRow {
            id: "ses_oc".to_string(),
            title: "重构 storage".to_string(),
            directory: r"X:\Workspace\opencode".to_string(),
            path: None,
            time_created: scan_time_ms - 7_200_000,
            time_updated: scan_time_ms - 60_000,
            time_archived: None,
            cost: 199.53,
            tokens_input: 31_000_000,
            tokens_output: 488_684,
            tokens_cache_read: 28_900_000,
            tokens_cache_write: 100_000,
        };
        let summary = OpenCodeSessionSummary::default();
        let options = resolve_scan_options(None);

        let session =
            read_opencode_session_row(&row, summary, scan_time_ms, &options).unwrap();
        let usage = session.usage.expect("opencode usage must be present");

        // OpenCode 的 cacheRead 不含在 input 里，毛输入要加回去
        assert_eq!(usage.total_input_tokens, Some(31_000_000 + 28_900_000 + 100_000));
        assert_eq!(usage.cached_input_tokens, Some(28_900_000));
        assert_eq!(usage.total_output_tokens, Some(488_684));
        assert_eq!(usage.cost_usd, Some(199.53));
        // 上下文/轮次/工具明细属于懒加载，scan 阶段为空
        assert_eq!(usage.context_tokens, None);
        assert_eq!(usage.user_turns, None);
        assert_eq!(usage.tool_calls, None);
    }

    #[test]
    fn get_session_usage_detail_serves_jsonl_and_missing_sessions() {
        reset_usage_scan_budget();
        let entry = CachedJsonlUsage {
            size: 10,
            modified_ms: 1,
            usage: SessionUsage {
                total_input_tokens: Some(42_000),
                user_turns: Some(3),
                ..SessionUsage::default()
            },
            top_tools: vec![("Bash".to_string(), 7)],
        };
        store_jsonl_usage_detail("claude:detail-test", &entry);

        // 直接测核心入口（GUI command 是它的薄包装）；headless 构建同样覆盖。
        let detail = session_usage_detail("claude:detail-test".to_string());
        assert_eq!(
            detail.usage.as_ref().and_then(|usage| usage.total_input_tokens),
            Some(42_000)
        );
        assert_eq!(detail.top_tools.first().map(|tool| tool.name.as_str()), Some("Bash"));

        let missing = session_usage_detail("claude:missing".to_string());
        assert!(missing.usage.is_none());
        assert!(missing.top_tools.is_empty());
        reset_usage_scan_budget();
    }

    #[cfg(target_os = "windows")]
    mod kill_on_close_job {
        use super::super::spawn_in_kill_on_close_job;
        use std::process::Command;
        use std::time::{Duration, Instant};

        fn snapshot_processes() -> Vec<(u32, u32, String)> {
            use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::System::Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            };

            let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
            if snapshot == INVALID_HANDLE_VALUE {
                return Vec::new();
            }
            let mut entries = Vec::new();
            let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
                loop {
                    entries.push((
                        entry.th32ProcessID,
                        entry.th32ParentProcessID,
                        super::super::wide_null_string(&entry.szExeFile).to_lowercase(),
                    ));
                    entry = unsafe { std::mem::zeroed() };
                    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                    if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                        break;
                    }
                }
            }
            unsafe { CloseHandle(snapshot) };
            entries
        }

        fn process_alive(pid: u32) -> bool {
            snapshot_processes().iter().any(|(entry_pid, _, _)| *entry_pid == pid)
        }

        fn wait_for_descendant(root_pid: u32, image: &str, timeout: Duration) -> Option<u32> {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                for (pid, parent_pid, name) in snapshot_processes() {
                    if parent_pid == root_pid && name.contains(image) {
                        return Some(pid);
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        }

        #[test]
        fn job_handle_drop_terminates_whole_descendant_tree() {
            // 两层树：直接子进程 cmd，孙进程 powershell。先复现旧泄漏机制
            // （杀直接子进程孙进程存活），再证明作业句柄释放能整树终止。
            let mut command = Command::new("cmd");
            command.args([
                "/c",
                "powershell",
                "-NoProfile",
                "-Command",
                "Start-Sleep",
                "-Seconds",
                "30",
            ]);
            let (mut child, job) = spawn_in_kill_on_close_job(command).expect("spawn cmd tree");
            let child_pid = child.id();

            let grandchild = wait_for_descendant(child_pid, "powershell.exe", Duration::from_secs(10))
                .expect("powershell descendant never appeared");

            let _ = child.kill();
            let _ = child.wait();
            std::thread::sleep(Duration::from_millis(600));
            assert!(
                process_alive(grandchild),
                "killing the direct child alone must leave the grandchild running (old leak mechanism)"
            );

            drop(job);
            let deadline = Instant::now() + Duration::from_secs(8);
            while process_alive(grandchild) {
                assert!(
                    Instant::now() < deadline,
                    "grandchild survived kill-on-close job handle drop"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

        // ---- 全历史（--active-days 0）与归档可见性 ----

        fn scan_options_with(active_days: Option<u64>, max: Option<usize>) -> ScanOptions {
            ScanOptions {
                include_playground: None,
                max_sessions: max,
                active_window_days: active_days,
                hide_archived: None,
                include_copilot: None,
                include_copilot_cli: None,
                include_claude: None,
                include_codex: None,
                include_open_code: None,
                include_zcode: None,
                include_workbuddy: None,
                include_antigravity: None,
                include_chatgpt: None,
                workspace_path_blacklist: None,
            }
        }

        #[test]
        fn test_resolve_scan_options_defaults_preserved() {
            // GUI/默认路径：与历史行为逐字段一致（AC-005 的机器验证锚点）。
            let defaults = resolve_scan_options(None);
            assert_eq!(defaults.max_sessions, DEFAULT_MAX_ACTIVE_SESSIONS);
            assert_eq!(
                defaults.active_window_ms,
                DEFAULT_ACTIVE_SESSION_DAYS * 24 * 60 * 60 * 1000
            );
            assert!(defaults.hide_archived);
            assert!(!is_full_history(&defaults));
            assert_eq!(
                sqlite_session_scan_limit(&defaults, OPENCODE_SESSION_SCAN_LIMIT_MAX),
                240
            );

            let clamped = resolve_scan_options(Some(scan_options_with(Some(90), Some(9_999))));
            assert_eq!(clamped.active_window_ms, 30 * 24 * 60 * 60 * 1000);
            assert_eq!(clamped.max_sessions, MAX_ACTIVE_SESSIONS_LIMIT);
            assert_eq!(
                sqlite_session_scan_limit(&clamped, ZCODE_SESSION_SCAN_LIMIT_MAX),
                240
            );
        }

        #[test]
        fn test_resolve_scan_options_full_history_mode() {
            let full = resolve_scan_options(Some(scan_options_with(Some(0), Some(20_000))));
            assert_eq!(full.active_window_ms, u64::MAX);
            assert!(is_full_history(&full));
            assert_eq!(full.max_sessions, FULL_HISTORY_SESSIONS_LIMIT);
            assert_eq!(
                sqlite_session_scan_limit(&full, OPENCODE_SESSION_SCAN_LIMIT_MAX),
                60_000
            );
            // is_active_session 在全历史模式下永真
            assert!(is_active_session(0, current_time_ms(), &full));

            // 全历史模式的 max_sessions 上限同样被夹住
            let over = resolve_scan_options(Some(scan_options_with(Some(0), Some(99_999))));
            assert_eq!(over.max_sessions, FULL_HISTORY_SESSIONS_LIMIT);
        }

        #[test]
        fn test_codex_file_base_name_strips_double_extension() {
            let uuid = "019e83a4-eb13-74e0-8356-59d7a654c7f2";
            let plain = PathBuf::from(format!(r"C:\codex\rollout-2026-06-01T22-44-48-{uuid}.jsonl"));
            let archived = PathBuf::from(format!(
                r"C:\codex\archived_sessions\rollout-2026-06-01T22-44-48-{uuid}.jsonl.zst"
            ));
            assert_eq!(codex_session_id_from_path(&plain).as_deref(), Some(uuid));
            assert_eq!(codex_session_id_from_path(&archived).as_deref(), Some(uuid));
            assert_eq!(
                codex_rollout_session_id_candidates(&archived),
                vec![uuid.to_string()]
            );
        }


#[test]
    fn downsample_lifecycle_caps_points_and_keeps_sums() {
        let mut calls = Vec::new();
        for index in 0..12_000 {
            let model = if index % 2 == 0 { "model-a" } else { "model-b" };
            calls.push(LifecycleCallPoint {
                t_ms: index as u64,
                model: Some(model.to_string()),
                input_tokens: 100,
                cached_input_tokens: Some(90),
                output_tokens: 5,
                context_tokens: Some(1000 + index as u64),
                ..Default::default()
            });
        }
        let input_total: u64 = calls.iter().map(|point| point.input_tokens).sum();
        let output_total: u64 = calls.iter().map(|point| point.output_tokens).sum();

        let (downsampled, degraded) = downsample_lifecycle_calls(calls, 5000);

        assert!(degraded);
        assert!(downsampled.len() <= 5000);
        assert_eq!(
            downsampled.iter().map(|point| point.input_tokens).sum::<u64>(),
            input_total
        );
        assert_eq!(
            downsampled
                .iter()
                .map(|point| point.output_tokens)
                .sum::<u64>(),
            output_total
        );
        // 相邻点都是单模型桶：缓存信息完整保留
        assert!(downsampled
            .iter()
            .all(|point| point.cached_input_tokens.is_some()));
        // 上下文取桶末值：桶内时间戳单调不减
        let contexts: Vec<u64> = downsampled
            .iter()
            .filter_map(|point| point.context_tokens)
            .collect();
        assert_eq!(contexts.len(), downsampled.len());
        let _ = contexts;

        // 预算内原样返回
        let small = vec![LifecycleCallPoint {
            t_ms: 1,
            model: None,
            input_tokens: 7,
            cached_input_tokens: None,
            output_tokens: 3,
            context_tokens: Some(9),
            ..Default::default()
        }];
        let (kept, kept_degraded) = downsample_lifecycle_calls(small, 5000);
        assert_eq!(kept.len(), 1);
        assert!(!kept_degraded);
    }

    fn audit_point(t_ms: u64, model: Option<&str>, output: u64) -> LifecycleCallPoint {
        LifecycleCallPoint {
            t_ms,
            model: model.map(str::to_string),
            input_tokens: 100,
            cached_input_tokens: None,
            output_tokens: output,
            context_tokens: None,
            ..Default::default()
        }
    }

    #[test]
    fn turn_audit_groups_calls_into_turn_windows() {
        let calls = vec![
            audit_point(50, Some("model-a"), 10),
            audit_point(150, Some("model-a"), 20),
            audit_point(200, Some("model-a"), 30),
            audit_point(1_100, Some("model-a"), 40),
        ];
        let turns = vec![100_u64, 1_000];
        let rows = build_turn_audit(&calls, &turns);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].turn_index, 1);
        assert_eq!(rows[0].t_ms, 100);
        assert_eq!(rows[0].output_tokens, 60);
        assert_eq!(rows[1].turn_index, 2);
        assert_eq!(rows[1].t_ms, 1_000);
        assert_eq!(rows[1].output_tokens, 40);
    }

    #[test]
    fn turn_audit_without_turns_yields_single_row() {
        let calls = vec![
            audit_point(10, Some("model-a"), 10),
            audit_point(20, Some("model-a"), 15),
        ];
        let rows = build_turn_audit(&calls, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].turn_index, 1);
        assert_eq!(rows[0].output_tokens, 25);
    }

    #[test]
    fn turn_audit_empty_calls_returns_empty() {
        assert!(build_turn_audit(&[], &[100, 200]).is_empty());
    }

    #[test]
    fn turn_audit_flags_model_change_between_turns() {
        let calls = vec![
            audit_point(150, Some("gpt-a"), 1_000),
            audit_point(1_150, Some("gpt-b"), 1_000),
        ];
        let rows = build_turn_audit(&calls, &[100, 1_100]);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].signals.contains(&"model".to_string()));
        assert!(rows[1].signals.contains(&"model".to_string()));
    }

    #[test]
    fn turn_audit_flags_requested_model_mismatch() {
        let mut point = audit_point(150, Some("gpt-b"), 1_000);
        point.model_requested = Some("gpt-a".to_string());
        let rows = build_turn_audit(&[point], &[100]);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].signals.contains(&"model".to_string()));
    }

    #[test]
    fn turn_audit_flags_effort_change_between_turns() {
        let mut first = audit_point(150, Some("gpt-a"), 1_000);
        first.effort_or_variant = Some("high".to_string());
        let mut second = audit_point(1_150, Some("gpt-a"), 1_000);
        second.effort_or_variant = Some("max".to_string());
        let rows = build_turn_audit(&[first, second], &[100, 1_100]);
        assert!(!rows[0].signals.contains(&"effort".to_string()));
        assert!(rows[1].signals.contains(&"effort".to_string()));
    }

    #[test]
    fn turn_audit_flags_low_output_below_median() {
        let turns: Vec<u64> = (0..4).map(|index| 100 + index * 1_000).collect();
        let outputs = [1_000_u64, 1_000, 1_000, 100];
        let calls: Vec<LifecycleCallPoint> = outputs
            .iter()
            .enumerate()
            .map(|(index, output)| {
                audit_point(150 + index as u64 * 1_000, Some("gpt-a"), *output)
            })
            .collect();
        let rows = build_turn_audit(&calls, &turns);
        assert!(!rows[0].signals.contains(&"low-output".to_string()));
        assert!(!rows[2].signals.contains(&"low-output".to_string()));
        assert!(rows[3].signals.contains(&"low-output".to_string()));
    }

    #[test]
    fn turn_audit_low_output_needs_three_reference_turns() {
        let turns = vec![100_u64, 1_100];
        let calls = vec![
            audit_point(150, Some("gpt-a"), 1_000),
            audit_point(1_150, Some("gpt-a"), 100),
        ];
        let rows = build_turn_audit(&calls, &turns);
        assert!(rows
            .iter()
            .all(|row| !row.signals.contains(&"low-output".to_string())));
    }

    #[test]
    fn turn_audit_flags_reliability_signals() {
        let mut point = audit_point(150, Some("gpt-a"), 1_000);
        point.retries = Some(2);
        point.error_type = Some("rate_limited".to_string());
        point.context_exceeded = true;
        let rows = build_turn_audit(&[point], &[100]);
        assert!(rows[0].signals.contains(&"retry".to_string()));
        assert!(rows[0].signals.contains(&"error".to_string()));
        assert!(rows[0].signals.contains(&"context-exceeded".to_string()));
    }

    #[test]
    fn parse_claude_timeline_matches_usage_totals_and_stamps() {
        let text = concat!(
            r#"{"type":"assistant","timestamp":"2026-09-09T02:56:41.947Z","message":{"id":"msg_1","model":"claude-opus-5","usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":50},"content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Bash","input":{}}]}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-09-09T02:56:42.000Z","message":{"id":"msg_1","model":"claude-opus-5","usage":{"input_tokens":100,"cache_creation_input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":50},"content":[{"type":"text","text":"part two"}]}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-09-09T02:57:00.000Z","message":{"id":"msg_2","model":"claude-sonnet-5","usage":{"input_tokens":200,"cache_creation_input_tokens":0,"cache_read_input_tokens":2100,"output_tokens":30},"content":[]}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:30.000Z","message":{"role":"user","content":"请修复这个缺陷"}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:56:45.000Z","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-09-09T02:57:10.000Z","content":"再来一轮 todo-awzc-abc123"}"#,
            "\n",
        );
        let (usage, _) = parse_claude_usage(text).unwrap();
        let (calls, turns, tools, window, _) = parse_claude_timeline(text).unwrap();

        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls.iter().map(|point| point.input_tokens).sum::<u64>(),
            usage.total_input_tokens.unwrap()
        );
        assert_eq!(
            calls
                .iter()
                .map(|point| point.cached_input_tokens.unwrap_or(0))
                .sum::<u64>(),
            usage.cached_input_tokens.unwrap()
        );
        assert_eq!(
            calls.iter().map(|point| point.output_tokens).sum::<u64>(),
            usage.total_output_tokens.unwrap()
        );
        // 上下文曲线末点等于聚合口径的当前上下文
        assert_eq!(
            calls.last().and_then(|point| point.context_tokens),
            usage.context_tokens
        );
        assert_eq!(calls[0].model.as_deref(), Some("claude-opus-5"));
        assert_eq!(calls[1].model.as_deref(), Some("claude-sonnet-5"));
        assert_eq!(turns.len(), 2);
        assert_eq!(tools.len(), 1);
        assert!(window.is_none());
    }

    #[test]
    fn parse_codex_timeline_skips_zero_input_and_tracks_model() {
        let text = concat!(
            r#"{"timestamp":"2026-09-14T09:46:27.000Z","type":"turn_context","payload":{"model":"gpt-5.6-luna"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:29.000Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"帮我统计用量"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:46:30.000Z","type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{}"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:47:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"output_tokens":400},"last_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"output_tokens":400,"reasoning_output_tokens":100},"model_context_window":258400}}}"#,
            "\n",
            r#"{"timestamp":"2026-09-14T09:47:30.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":42000,"cached_input_tokens":40000,"output_tokens":600},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":200},"model_context_window":258400}}}"#,
            "\n",
        );
        let (calls, turns, tools, window, _) = parse_codex_timeline(text).unwrap();

        // 全零 input 的压缩摘要调用不进时间轴
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].input_tokens, 42000);
        assert_eq!(calls[0].output_tokens, 500);
        assert_eq!(calls[0].cached_input_tokens, Some(40000));
        assert_eq!(calls[0].context_tokens, Some(42500));
        assert_eq!(calls[0].model.as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(window, Some(258400));
        assert_eq!(turns.len(), 1);
        assert_eq!(tools.len(), 1);
    }

    #[test]
    fn parse_copilot_chat_timeline_reads_round_tokens_and_tools() {
        let text = concat!(
            r#"{"kind":0,"v":{"requests":[{"requestId":"r0","timestamp":1783931281722,"modelId":"copilot/gpt-5.6-sol","message":{"text":"第一轮提问"},"promptTokens":45106,"completionTokens":2101,"copilotCredits":48.15}]}}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"message"],"v":{"text":"第二轮提问"}}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"timestamp"],"v":1783935000000}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"promptTokens"],"v":288461}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"completionTokens"],"v":941}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"modelId"],"v":"copilot/gpt-5.6-sol"}"#,
            "\n",
            r#"{"kind":1,"k":["requests",1,"result"],"v":{"metadata":{"resolvedModel":"gpt-5.6-sol","toolCallRounds":[{"toolCalls":[{"toolName":"grep_search"},{"toolName":"read_file"}]},{"toolCalls":[{"toolName":"run_in_terminal"}]}]}}}"#,
            "\n",
        );
        let (calls, turns, tools, window, _) = parse_copilot_chat_timeline(text).unwrap();

        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls.iter().map(|point| point.input_tokens).sum::<u64>(),
            45106 + 288461
        );
        assert_eq!(
            calls.iter().map(|point| point.output_tokens).sum::<u64>(),
            2101 + 941
        );
        assert_eq!(calls[1].context_tokens, Some(288461));
        assert_eq!(turns.len(), 2);
        // 工具调用没有独立时间戳，按所属轮的 timestamp 计入密度
        assert_eq!(tools.len(), 3);
        assert!(tools.iter().all(|stamp| *stamp == 1783935000000));
        assert!(window.is_none());
    }

    #[test]
    fn zcode_session_timeline_reads_model_usage_rows_and_stamps() {
        let connection = zcode_memory_connection();
        connection
            .execute(
                "create table model_usage (
                    id text primary key,
                    session_id text not null,
                    model_id text,
                    input_tokens integer,
                    output_tokens integer,
                    cache_read_input_tokens integer,
                    duration_ms integer,
                    started_at integer,
                    completed_at integer,
                    variant text,
                    reasoning_tokens integer,
                    time_to_first_token_ms integer,
                    retry_count integer,
                    error_type text,
                    context_exceeded integer
                )",
                [],
            )
            .unwrap();
        let insert_usage = |id: &str, model: &str, input: i64, output: i64, cache: i64, started: i64| {
            connection
                .execute(
                    "insert into model_usage (id, session_id, model_id, input_tokens, output_tokens, cache_read_input_tokens, duration_ms, started_at, completed_at) values (?1, 'sess_z', ?2, ?3, ?4, ?5, 100, ?6, ?6)",
                    rusqlite::params![id, model, input, output, cache, started],
                )
                .unwrap();
        };
        insert_usage("mu1", "GLM-5.3", 1000, 50, 900, 100_000);
        insert_usage("mu2", "GLM-5.3", 2000, 80, 1900, 100_500);
        insert_usage("mu3", "GLM-5.3-Flash", 300, 20, 100, 101_000);
        // in-flight 或零行不进时间轴
        insert_usage("mu4", "GLM-5.3", 0, 0, 0, 101_200);
        // 逐轮审计列：档位与重试在真实库里同表，这里补一行带值的
        connection
            .execute(
                "update model_usage set variant = 'max', retry_count = 1, reasoning_tokens = 12, time_to_first_token_ms = 700 where id = 'mu1'",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data, sequence) values ('m1', 'sess_z', 99_000, 99_000, '{\"role\":\"user\",\"semantics\":{\"origin\":\"real_user\"}}', 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data, sequence) values ('m2', 'sess_z', 100_200, 100_200, '{\"role\":\"user\",\"semantics\":{\"origin\":\"agent_runtime\"}}', 2)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values ('p1', 'm1', 'sess_z', 100_100, 100_100, '{\"tool\":\"Bash\"}')",
                [],
            )
            .unwrap();

        let (calls, turns, tools, window, _) =
            zcode_session_timeline_on(&connection, "sess_z").unwrap();

        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].input_tokens, 1000);
        assert_eq!(calls[0].context_tokens, Some(1000));
        assert_eq!(calls[0].effort_or_variant.as_deref(), Some("max"));
        assert_eq!(calls[0].retries, Some(1));
        assert_eq!(calls[0].reasoning_tokens, Some(12));
        assert_eq!(calls[0].ttft_ms, Some(700));
        assert_eq!(calls[1].model.as_deref(), Some("GLM-5.3"));
        assert_eq!(calls[2].model.as_deref(), Some("GLM-5.3-Flash"));
        assert_eq!(
            calls.iter().map(|point| point.input_tokens).sum::<u64>(),
            3300
        );
        assert_eq!(turns, vec![99_000]);
        assert_eq!(tools, vec![100_100]);
        assert!(window.is_none());
    }

    #[test]
    fn opencode_session_timeline_reads_assistant_tokens_and_stamps() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table message (
                    id text primary key,
                    session_id text not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "create table part (
                    id text primary key,
                    message_id text not null,
                    session_id text not null,
                    type text,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values ('a1', 's1', 200_000, 200_000, '{\"role\":\"assistant\",\"modelID\":\"glm-5.3\",\"tokens\":{\"input\":800,\"output\":40,\"cacheRead\":700,\"total\":1540}}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values ('a2', 's1', 200_600, 200_600, '{\"role\":\"assistant\",\"modelID\":\"glm-5.3-flash\",\"tokens\":{\"input\":100,\"output\":10,\"cacheRead\":0,\"total\":110}}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values ('u1', 's1', 199_900, 199_900, '{\"role\":\"user\"}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, type, time_created, time_updated, data) values ('t1', 'a1', 's1', 'tool', 200_300, 200_300, '{\"tool\":\"bash\"}')",
                [],
            )
            .unwrap();

        let (calls, turns, tools, window, _) =
            opencode_session_timeline_on(&connection, "s1").unwrap();

        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].input_tokens, 800);
        assert_eq!(calls[0].context_tokens, Some(1540));
        assert_eq!(calls[0].cached_input_tokens, Some(700));
        assert_eq!(calls[1].model.as_deref(), Some("glm-5.3-flash"));
        assert_eq!(turns, vec![199_900]);
        assert_eq!(tools, vec![200_300]);
        assert!(window.is_none());
    }

    #[test]
    fn codex_subagents_discovers_workers_and_guardians_with_linkage() {
        reset_usage_scan_budget();
        let dir = std::env::temp_dir().join(format!("aw-subagent-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, source: &str, model: &str| {
            let path = dir.join(name);
            let content = format!(
                concat!(
                    r#"{{"timestamp":"2026-10-20T04:19:00.000Z","type":"session_meta","payload":{{"cwd":"X:/Demo","source":{{"subagent":{source}}}}}}}"#,
                    "
",
                    r#"{{"timestamp":"2026-10-20T04:20:00.000Z","type":"turn_context","payload":{{"model":"{model}"}}}}"#,
                    "
",
                    r#"{{"timestamp":"2026-10-20T04:21:00.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1000,"output_tokens":50}},"last_token_usage":{{"input_tokens":1000,"output_tokens":50}}}}}}}}"#,
                    "
",
                ),
                source = source,
                model = model,
            );
            fs::write(&path, content).unwrap();
            path
        };
        let parent = write(
            "rollout-2026-10-20T04-18-00-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl",
            "null",
            "gpt-main",
        );
        // 归属本父会话的 worker
        write(
            "rollout-2026-10-20T04-19-10-11111111-2222-3333-4444-555555555555.jsonl",
            r#"{"thread_spawn":{"parent_thread_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}}"#,
            "gpt-worker",
        );
        // 属于别的父会话的 worker：不得混入
        write(
            "rollout-2026-10-20T04-19-20-99999999-8888-7777-6666-555555555555.jsonl",
            r#"{"thread_spawn":{"parent_thread_id":"other-parent"}}"#,
            "gpt-other",
        );
        // guardian：cwd 相同 + 窗口内 → 近似归属
        write(
            "rollout-2026-10-20T04-19-30-77777777-6666-5555-4444-333333333333.jsonl",
            r#"{"other":"guardian"}"#,
            "codex-auto-review",
        );

        let (agents, truncated) = codex_subagents(
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            &[parent.clone()],
            "X:/Demo",
            1_792_469_880_000,
            1_792_470_480_000,
        );

        assert!(!truncated);
        let workers: Vec<&TrajectoryAgent> =
            agents.iter().filter(|agent| agent.role == "worker").collect();
        let guardians: Vec<&TrajectoryAgent> = agents
            .iter()
            .filter(|agent| agent.role == "guardian")
            .collect();
        assert_eq!(workers.len(), 1);
        assert_eq!(guardians.len(), 1);
        assert_eq!(workers[0].id, "codex:11111111-2222-3333-4444-555555555555");
        assert_eq!(workers[0].model.as_deref(), Some("gpt-worker"));
        assert_eq!(workers[0].input_tokens, Some(1000));
        assert!(!workers[0].approximated);
        assert_eq!(guardians[0].model.as_deref(), Some("codex-auto-review"));
        assert!(guardians[0].approximated);
        // 父文件自身不得被当成子代理
        assert!(agents.iter().all(|agent| !agent.id.contains("aaaaaaaa")));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_subagents_finds_children_across_day_directories() {
        // 跨天会话（如 01a16948：10-23 活跃到 10-26）的子 rollout 按派生日落在
        // 不同日期目录；发现必须覆盖整个时间窗，而不是父首片段所在的那一天
        let root = std::env::temp_dir().join(format!("aw-subagent-days-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let write = |rel: &str, source: &str, model: &str| {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let content = format!(
                concat!(
                    r#"{{"timestamp":"{ts}","type":"session_meta","payload":{{"cwd":"X:/Demo","source":{{"subagent":{source}}}}}}}"#,
                    "
",
                    r#"{{"timestamp":"{ts}","type":"turn_context","payload":{{"model":"{model}"}}}}"#,
                    "
",
                    r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1000,"output_tokens":50}},"last_token_usage":{{"input_tokens":1000,"output_tokens":50}}}}}}}}"#,
                    "
",
                ),
                ts = if rel.starts_with("2026/10/26") { "2026-10-26T08:00:00.000Z" } else { "2026-10-23T15:10:00.000Z" },
                source = source,
                model = model,
            );
            fs::write(&path, content).unwrap();
            path
        };
        let parent = write(
            "2026/10/23/rollout-2026-10-23T15-02-00-aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee.jsonl",
            "null",
            "gpt-main",
        );
        // 当天派生 + 26 号派生（跨天）
        write(
            "2026/10/23/rollout-2026-10-23T15-10-10-11111111-2222-3333-4444-555555555555.jsonl",
            r#"{"thread_spawn":{"parent_thread_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}}"#,
            "gpt-worker-day23",
        );
        write(
            "2026/10/26/rollout-2026-10-26T08-00-10-99999999-8888-7777-6666-555555555555.jsonl",
            r#"{"thread_spawn":{"parent_thread_id":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"}}"#,
            "gpt-worker-day26",
        );

        let (agents, truncated) = codex_subagents(
            "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
            &[parent],
            "X:/Demo",
            iso_timestamp_ms("2026-10-23T15:02:04.142Z").unwrap(),
            iso_timestamp_ms("2026-10-26T11:00:00.000Z").unwrap(),
        );
        let _ = truncated;
        let models: Vec<&str> = agents
            .iter()
            .filter_map(|agent| agent.model.as_deref())
            .collect();
        assert!(
            models.contains(&"gpt-worker-day23") && models.contains(&"gpt-worker-day26"),
            "跨天子代理必须全部发现，实际：{:?}",
            models
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_wait_intervals_pair_spawn_with_next_wait() {
        let events = [
            OrchestrationEvent { t_ms: 100, kind: "spawn".to_string() },
            OrchestrationEvent { t_ms: 200, kind: "send".to_string() },
            OrchestrationEvent { t_ms: 300, kind: "wait".to_string() },
            OrchestrationEvent { t_ms: 50, kind: "spawn".to_string() },
            OrchestrationEvent { t_ms: 3_700_000, kind: "wait".to_string() },
        ];
        let intervals = codex_wait_intervals(&events);
        assert_eq!(intervals, vec![(100, 300)]);
    }

    #[test]
    fn parse_codex_timeline_collects_orchestration_events() {
        let text = concat!(
            r#"{"timestamp":"2026-10-20T04:19:16.765Z","type":"response_item","payload":{"type":"function_call","name":"spawn_agent","arguments":"{}"}}"#,
            "
",
            r#"{"timestamp":"2026-10-20T04:19:17.000Z","type":"response_item","payload":{"type":"function_call","name":"send_message","arguments":"{}"}}"#,
            "
",
            r#"{"timestamp":"2026-10-20T04:26:00.000Z","type":"response_item","payload":{"type":"function_call","name":"wait_agent","arguments":"{}"}}"#,
            "
",
            r#"{"timestamp":"2026-10-20T04:26:01.000Z","type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{}"}}"#,
            "
",
        );
        let (_, _, tools, _, orchestration) = parse_codex_timeline(text).unwrap();
        assert_eq!(tools.len(), 4);
        assert_eq!(orchestration.len(), 3);
        assert_eq!(orchestration[0].kind, "spawn");
        assert_eq!(orchestration[1].kind, "send");
        assert_eq!(orchestration[2].kind, "wait");
        assert_eq!(orchestration[2].t_ms > orchestration[0].t_ms, true);
    }

    // ---------- 会话交接包 ----------

    static SESSION_PACKAGE_TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn session_package_temp_dir(label: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "agentwatcher-session-package-{}-{}-{}",
            label,
            current_time_ms(),
            SESSION_PACKAGE_TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn session_package_request(
        provider: &str,
        id: &str,
        session_path: &str,
    ) -> HandoffSourceContextRequest {
        HandoffSourceContextRequest {
            id: Some(id.to_string()),
            provider: Some(provider.to_string()),
            workspace_path: Some("F:\\Work\\Demo".to_string()),
            session_path: Some(session_path.to_string()),
            session_resource: None,
            title: Some("打包测试会话".to_string()),
        }
    }

    fn session_package_sqlite_connection(provider: &str) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        if provider == "copilot-cli" {
            connection
                .execute(
                    "create table sessions (
                        id text primary key,
                        cwd text,
                        branch text,
                        summary text,
                        created_at text,
                        updated_at text,
                        agent_name text
                    )",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "create table turns (
                        id integer primary key,
                        session_id text not null,
                        turn_index integer not null,
                        timestamp text,
                        user_message text,
                        assistant_response text
                    )",
                    [],
                )
                .unwrap();
        } else {
            connection
                .execute(
                    "create table session (
                        id text primary key,
                        title text,
                        directory text,
                        task_type text,
                        time_created integer,
                        time_updated integer,
                        time_archived integer
                    )",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "create table message (
                        id text primary key,
                        session_id text not null,
                        time_created integer not null,
                        time_updated integer not null,
                        data text not null,
                        sequence integer
                    )",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "create table part (
                        id text primary key,
                        message_id text not null,
                        session_id text not null,
                        time_created integer not null,
                        time_updated integer not null,
                        data text not null,
                        sequence integer
                    )",
                    [],
                )
                .unwrap();
        }
        connection
    }

    #[test]
    fn session_package_covers_all_providers() {
        // Claude：单文件原样进包。
        let claude_dir = session_package_temp_dir("claude");
        let claude_file = claude_dir.join("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0.jsonl");
        fs::write(&claude_file, "{\"type\":\"user\",\"message\":{}}\n").unwrap();
        let claude_entries =
            claude_package_entries(&session_package_request(
                "claude",
                "claude:0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0",
                &path_to_string(&claude_file),
            ))
            .unwrap();
        assert_eq!(claude_entries.len(), 1);
        assert_eq!(
            claude_entries[0].zip_path,
            "raw/claude/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0.jsonl"
        );
        assert_eq!(claude_entries[0].source_kind, "file");
        let _ = fs::remove_dir_all(&claude_dir);

        // Copilot：chatSessions + transcripts 覆盖文件各一条。
        let copilot_dir = session_package_temp_dir("copilot");
        let copilot_storage = copilot_dir.join("storage-hash");
        fs::create_dir_all(copilot_storage.join("chatSessions")).unwrap();
        fs::create_dir_all(copilot_storage.join("GitHub.copilot-chat").join("transcripts")).unwrap();
        let copilot_session = copilot_storage
            .join("chatSessions")
            .join("aaaabbbb-cccc-dddd-eeee-ffff00001111.jsonl");
        fs::write(&copilot_session, "{\"type\":\"user\"}\n").unwrap();
        fs::write(
            copilot_storage
                .join("GitHub.copilot-chat")
                .join("transcripts")
                .join("aaaabbbb-cccc-dddd-eeee-ffff00001111.jsonl"),
            "{\"type\":\"transcript\"}\n",
        )
        .unwrap();
        let copilot_entries =
            copilot_package_entries(&session_package_request(
                "copilot",
                "copilot:aaaabbbb-cccc-dddd-eeee-ffff00001111",
                &path_to_string(&copilot_session),
            ))
            .unwrap();
        let copilot_zip_paths: Vec<&str> = copilot_entries
            .iter()
            .map(|entry| entry.zip_path.as_str())
            .collect();
        assert_eq!(
            copilot_zip_paths,
            vec![
                "raw/copilot/chat-session/aaaabbbb-cccc-dddd-eeee-ffff00001111.jsonl",
                "raw/copilot/transcript/aaaabbbb-cccc-dddd-eeee-ffff00001111.jsonl",
            ]
        );
        let _ = fs::remove_dir_all(&copilot_dir);

        // Codex：sessions 的片段链（resume 副本文件名带 _<新uuid>）+ archived_sessions 的归档副本。
        let codex_dir = session_package_temp_dir("codex");
        let codex_home = codex_dir.join(".codex");
        let day_dir = codex_home.join("sessions").join("2026").join("06").join("23");
        fs::create_dir_all(&day_dir).unwrap();
        let thread_id = "12345678-90ab-cdef-1234-567890abcdef";
        fs::write(
            day_dir.join(format!("rollout-2026-06-23T16-41-04-{}.jsonl", thread_id)),
            "{\"type\":\"session_meta\"}\n",
        )
        .unwrap();
        fs::write(
            day_dir.join(format!(
                "rollout-2026-06-23T16-41-04-{}_fedcba09-8765-4321-fedc-ba0987654321.jsonl",
                thread_id
            )),
            "{\"type\":\"turn\"}\n",
        )
        .unwrap();
        let archive_dir = codex_home.join("archived_sessions").join("2026").join("06").join("24");
        fs::create_dir_all(&archive_dir).unwrap();
        fs::write(
            archive_dir.join(format!("rollout-2026-06-23T16-41-04-{}.jsonl", thread_id)),
            "{\"type\":\"session_meta\"}\n",
        )
        .unwrap();
        let codex_entries = codex_package_entries(&codex_home, thread_id).unwrap();
        let codex_zip_paths: Vec<&str> = codex_entries
            .iter()
            .map(|entry| entry.zip_path.as_str())
            .collect();
        assert_eq!(
            codex_zip_paths,
            vec![
                format!("raw/codex/sessions/rollout-2026-06-23T16-41-04-{}.jsonl", thread_id),
                format!(
                    "raw/codex/sessions/rollout-2026-06-23T16-41-04-{}_fedcba09-8765-4321-fedc-ba0987654321.jsonl",
                    thread_id
                ),
                format!("raw/codex/archived/rollout-2026-06-23T16-41-04-{}.jsonl", thread_id),
            ]
        );
        assert!(codex_entries.iter().all(|entry| entry.source_kind == "file"));
        let _ = fs::remove_dir_all(&codex_dir);

        // Copilot CLI：sessions 行 + turns 全量行。
        let copilot_cli_connection = session_package_sqlite_connection("copilot-cli");
        copilot_cli_connection
            .execute(
                "insert into sessions (id, cwd, summary, created_at, updated_at, agent_name) \
                 values ('cli-sess-1', 'F:\\Work\\Demo', 'cli 会话', '2026-10-27T01:00:00Z', '2026-10-27T02:00:00Z', 'copilotcli')",
                [],
            )
            .unwrap();
        copilot_cli_connection
            .execute(
                "insert into turns (session_id, turn_index, timestamp, user_message, assistant_response) \
                 values ('cli-sess-1', 1, '2026-10-27T01:30:00Z', '帮我看看', '看完了')",
                [],
            )
            .unwrap();
        copilot_cli_connection
            .execute(
                "insert into turns (session_id, turn_index, timestamp, user_message, assistant_response) \
                 values ('cli-sess-1', 2, '2026-10-27T01:45:00Z', '还有一件事', '好的')",
                [],
            )
            .unwrap();
        let copilot_cli_entries =
            copilot_cli_package_entries_from_connection(&copilot_cli_connection, "cli-sess-1")
                .unwrap();
        assert_eq!(copilot_cli_entries.len(), 2);
        assert_eq!(copilot_cli_entries[0].zip_path, "raw/copilot-cli/session.ndjson");
        assert_eq!(copilot_cli_entries[1].zip_path, "raw/copilot-cli/turns.ndjson");
        let SessionPackagePayload::Bytes(session_bytes) = &copilot_cli_entries[0].payload else {
            panic!("copilot-cli session payload should be generated bytes");
        };
        assert_eq!(session_bytes.iter().filter(|byte| **byte == b'\n').count(), 1);
        let SessionPackagePayload::Bytes(turns_bytes) = &copilot_cli_entries[1].payload else {
            panic!("copilot-cli turns payload should be generated bytes");
        };
        assert_eq!(turns_bytes.iter().filter(|byte| **byte == b'\n').count(), 2);

        // OpenCode / ZCode：session 行 + message/part 全量行。
        for provider in ["opencode", "zcode"] {
            let connection = session_package_sqlite_connection(provider);
            connection
                .execute(
                    "insert into session (id, title, directory, time_created, time_updated) \
                     values ('sess-pkg-1', '打包测试', 'F:\\Work\\Demo', 1000, 2000)",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "insert into message (id, session_id, time_created, time_updated, data) \
                     values ('m1', 'sess-pkg-1', 1000, 1000, '{\"role\":\"user\"}')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "insert into message (id, session_id, time_created, time_updated, data) \
                     values ('m2', 'sess-pkg-1', 1100, 1100, '{\"role\":\"assistant\"}')",
                    [],
                )
                .unwrap();
            connection
                .execute(
                    "insert into part (id, message_id, session_id, time_created, time_updated, data) \
                     values ('p1', 'm1', 'sess-pkg-1', 1000, 1000, '{\"type\":\"text\",\"text\":\"你好\"}')",
                    [],
                )
                .unwrap();
            let entries = sqlite_session_package_entries_from_connection(
                provider,
                &connection,
                "sess-pkg-1",
            )
            .unwrap();
            let zip_paths: Vec<&str> = entries.iter().map(|entry| entry.zip_path.as_str()).collect();
            assert_eq!(
                zip_paths,
                vec![
                    format!("raw/{}/session.ndjson", provider),
                    format!("raw/{}/messages.ndjson", provider),
                    format!("raw/{}/parts.ndjson", provider),
                ]
            );
            let SessionPackagePayload::Bytes(messages_bytes) = &entries[1].payload else {
                panic!("sqlite message payload should be generated bytes");
            };
            let messages_text = String::from_utf8(messages_bytes.clone()).unwrap();
            // data 列是字符串：原样转储时内层 JSON 保持转义形态。
            assert!(messages_text.contains("{\\\"role\\\":\\\"user\\\"}"));
            assert!(messages_text.contains("{\\\"role\\\":\\\"assistant\\\"}"));
            assert_eq!(messages_text.lines().count(), 2);
        }
    }

    #[test]
    fn session_package_manifest_matches_files() {
        use sha2::{Digest, Sha256};
        use zip::ZipArchive;

        let connection = session_package_sqlite_connection("zcode");
        connection
            .execute(
                "insert into session (id, title, directory, time_created, time_updated) \
                 values ('sess_z', '打包验证', 'F:\\Work\\Demo', 1000, 2000)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) \
                 values ('m1', 'sess_z', 1000, 1000, '{\"role\":\"user\",\"time\":{\"created\":1000}}')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) \
                 values ('p1', 'm1', 'sess_z', 1000, 1000, '{\"type\":\"text\",\"text\":\"你好\"}')",
                [],
            )
            .unwrap();
        let entries =
            sqlite_session_package_entries_from_connection("zcode", &connection, "sess_z").unwrap();
        let info = SessionPackageInfo {
            provider: "zcode".to_string(),
            session_id: "zcode:sess_z".to_string(),
            title: "打包验证".to_string(),
            workspace_path: "F:\\Work\\Demo".to_string(),
            exported_at_ms: 1_761_500_000_000,
            git: None,
        };
        let output_dir = session_package_temp_dir("manifest");
        let output_path = output_dir.join("zcode-package.zip");
        let (file_count, total_bytes) =
            write_session_package_zip(&entries, &info, &output_path).unwrap();
        assert_eq!(file_count, 3);
        assert!(total_bytes > 0);

        let archive_file = File::open(&output_path).unwrap();
        let mut archive = ZipArchive::new(archive_file).unwrap();
        let mut manifest_text = String::new();
        archive
            .by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut manifest_text)
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest["schema"], SESSION_PACKAGE_SCHEMA);
        assert_eq!(manifest["provider"], "zcode");
        assert_eq!(manifest["sessionId"], "zcode:sess_z");
        assert_eq!(manifest["workspacePath"], "F:\\Work\\Demo");
        assert_eq!(manifest["exportedAt"], "2025-10-26 17:33:20 UTC");
        assert!(manifest["git"].is_null(), "非 git 工作区不应有锚点块");
        let files = manifest["files"].as_array().unwrap();
        assert_eq!(files.len(), entries.len());
        for (record, entry) in files.iter().zip(entries.iter()) {
            assert_eq!(record["path"], entry.zip_path);
            let mut entry_bytes = Vec::new();
            archive
                .by_name(&entry.zip_path)
                .unwrap_or_else(|error| panic!("{} should exist in archive: {}", entry.zip_path, error))
                .read_to_end(&mut entry_bytes)
                .unwrap();
            assert_eq!(record["bytes"].as_u64().unwrap(), entry_bytes.len() as u64);
            let mut hasher = Sha256::new();
            hasher.update(&entry_bytes);
            assert_eq!(record["sha256"], format!("{:x}", hasher.finalize()));
        }

        let mut handoff_text = String::new();
        archive
            .by_name("HANDOFF.md")
            .unwrap()
            .read_to_string(&mut handoff_text)
            .unwrap();
        assert!(handoff_text.contains("会话交接包"));
        assert!(handoff_text.contains("会话 ID：zcode:sess_z"));
        assert!(handoff_text.contains("工作区：F:\\Work\\Demo"));
        assert!(handoff_text.contains("raw/zcode/messages.ndjson（SQLite 表全量导出）"));
        assert!(handoff_text.contains("请只发给信任的对象"));
        assert!(!handoff_text.contains("代码锚点"), "无 git 信息时 HANDOFF 不应带锚点行");
        assert!(!handoff_text.contains("你好")); // 定位块不携带正文
        assert!(archive.file_names().all(|name| !name.contains("transcript.md")));

        let mut readme_text = String::new();
        archive
            .by_name("README.md")
            .unwrap_or_else(|error| panic!("README.md should exist in archive: {}", error))
            .read_to_string(&mut readme_text)
            .unwrap();
        assert!(readme_text.contains("AgentWatcher 会话交接包"));
        assert!(readme_text.contains("字符串化的 JSON，需要二次解析"), "SQLite provider 的 README 要说明双重编码");
        assert!(!readme_text.contains("你好"), "README 不含会话正文");

        let _ = fs::remove_dir_all(&output_dir);
    }

    #[test]
    fn session_package_reports_source_errors() {
        // 源文件不存在：收集阶段报错并带上路径。
        let missing_path = session_package_temp_dir("missing")
            .join("nope-11111111-2222-3333-4444-555555555555.jsonl");
        let error = claude_package_entries(&session_package_request(
            "claude",
            "claude:11111111-2222-3333-4444-555555555555",
            &path_to_string(&missing_path),
        ))
        .unwrap_err();
        assert!(error.contains("not found"), "unexpected error: {}", error);

        // Codex thread 没有任何片段。
        let codex_home = session_package_temp_dir("codex-empty").join(".codex");
        fs::create_dir_all(codex_home.join("sessions")).unwrap();
        let error = codex_package_entries(&codex_home, "00000000-0000-0000-0000-000000000000")
            .unwrap_err();
        assert!(error.contains("No local Codex rollout files"), "unexpected error: {}", error);

        // SQLite 里没有这个会话。
        let connection = session_package_sqlite_connection("zcode");
        let error = sqlite_session_package_entries_from_connection("zcode", &connection, "ghost")
            .unwrap_err();
        assert!(error.contains("not found"), "unexpected error: {}", error);

        // 写包阶段源文件消失：报错、不产出 zip、不残留 .tmp。
        let claude_dir = session_package_temp_dir("write-fail");
        let claude_file = claude_dir.join("11111111-2222-3333-4444-555555555555.jsonl");
        fs::write(&claude_file, "{\"type\":\"user\"}\n").unwrap();
        let entries =
            claude_package_entries(&session_package_request(
                "claude",
                "claude:11111111-2222-3333-4444-555555555555",
                &path_to_string(&claude_file),
            ))
            .unwrap();
        fs::remove_file(&claude_file).unwrap();
        let info = SessionPackageInfo {
            provider: "claude".to_string(),
            session_id: "claude:11111111-2222-3333-4444-555555555555".to_string(),
            title: String::new(),
            workspace_path: String::new(),
            exported_at_ms: 1_761_500_000_000,
            git: None,
        };
        let output_path = claude_dir.join("half-written.zip");
        let error = write_session_package_zip(&entries, &info, &output_path).unwrap_err();
        assert!(error.contains("Failed to read source file"), "unexpected error: {}", error);
        assert!(!output_path.exists());
        assert!(!output_path.with_extension("zip.tmp").exists());
        let _ = fs::remove_dir_all(&claude_dir);
    }

    #[test]
    fn session_package_records_git_anchor() {
        use zip::ZipArchive;

        // 本机没有 git 就跳过（打包命令本身对此也是静默降级）。
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let repo_dir = session_package_temp_dir("git-anchor");
        let run_git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&repo_dir)
                .args(args)
                .stdin(Stdio::null())
                .output()
                .unwrap();
        };
        run_git(&["init"]);
        run_git(&["config", "user.email", "pkg@test.local"]);
        run_git(&["config", "user.name", "pkg test"]);
        fs::write(repo_dir.join("note.txt"), "hello").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "init"]);

        let anchor = session_package_git_anchor(&path_to_string(&repo_dir))
            .expect("git 仓库应产出锚点");
        let head = anchor["head"].as_str().unwrap_or_default().to_string();
        assert_eq!(head.len(), 40, "HEAD 应是 40 位十六进制：{}", head);
        assert!(anchor["branch"].as_str().is_some_and(|b| !b.is_empty()));
        assert!(anchor["repo"].is_null(), "没有远端时 repo 为 null");
        assert!(anchor["unpushedCommits"].is_null(), "没有上游时未推送数为 null");

        let info = SessionPackageInfo {
            provider: "claude".to_string(),
            session_id: "claude:11111111-2222-3333-4444-555555555555".to_string(),
            title: "锚点验证".to_string(),
            workspace_path: path_to_string(&repo_dir),
            exported_at_ms: 1_761_500_000_000,
            git: Some(anchor.clone()),
        };
        let entry = SessionPackageEntry {
            zip_path: "raw/claude/note.jsonl".to_string(),
            source_path: None,
            source_kind: "file",
            payload: SessionPackagePayload::Bytes(b"{\"type\":\"user\"}\n".to_vec()),
        };
        let output_path = repo_dir.join("anchor-package.zip");
        write_session_package_zip(&[entry], &info, &output_path).unwrap();

        let mut archive = ZipArchive::new(File::open(&output_path).unwrap()).unwrap();
        let mut manifest_text = String::new();
        archive
            .by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut manifest_text)
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
        assert_eq!(manifest["git"]["head"], anchor["head"]);
        assert_eq!(
            manifest["git"]["uncommittedChanges"].as_u64(),
            Some(0),
            "干净仓库未提交数为 0"
        );

        let mut handoff_text = String::new();
        archive
            .by_name("HANDOFF.md")
            .unwrap()
            .read_to_string(&mut handoff_text)
            .unwrap();
        assert!(
            handoff_text.contains("代码锚点：（无远端）"),
            "HANDOFF 锚点行应出现，实际：{}",
            handoff_text
        );
        assert!(handoff_text.contains(&head[..10]));

        let _ = fs::remove_dir_all(&repo_dir);
    }

    #[test]
    fn session_package_cleans_stale_temp_artifacts() {
        let root = session_package_temp_dir("cleanup");
        let packages_dir = root.join("session-packages");
        let sources_dir = root.join("handoff-sources").join("opencode");
        fs::create_dir_all(&packages_dir).unwrap();
        fs::create_dir_all(&sources_dir).unwrap();
        let stale_zip = packages_dir.join("codex-old-1.zip");
        let fresh_zip = packages_dir.join("codex-new-1.zip");
        let stale_md = sources_dir.join("sess-old-123-1.md");
        fs::write(&stale_zip, "old zip").unwrap();
        fs::write(&fresh_zip, "new zip").unwrap();
        fs::write(&stale_md, "old export").unwrap();
        let fresh_ms = current_time_ms();
        // 测试无法直接改文件 mtime，用伪造的"现在"把真实新建的文件推到 8 天前。
        let stale_now_ms = fresh_ms + AGENTWATCHER_TEMP_ARTIFACT_MAX_AGE_MS + 24 * 60 * 60 * 1000;

        cleanup_stale_files_under(&root.join("session-packages"), stale_now_ms);
        assert!(!stale_zip.exists(), "超期 zip 应被清理");
        assert!(!fresh_zip.exists(), "同一批文件在超期视角下都该清");

        cleanup_stale_files_under(&root.join("handoff-sources"), stale_now_ms);
        assert!(!stale_md.exists(), "超期接续导出应被清理");

        // 真实"现在"视角：新写的文件必须保留，目录结构不动。
        fs::write(&fresh_zip, "new zip").unwrap();
        fs::write(&stale_md, "old export").unwrap();
        cleanup_stale_files_under(&root.join("session-packages"), current_time_ms());
        cleanup_stale_files_under(&root.join("handoff-sources"), current_time_ms());
        assert!(fresh_zip.exists(), "7 天内的包不能被清");
        assert!(stale_md.exists(), "7 天内的接续导出不能被清");
        assert!(sources_dir.is_dir(), "清理只删文件不删目录");

        let _ = fs::remove_dir_all(&root);
    }

    // ---------- WorkBuddy provider 测试 ----------

    fn scan_options_workbuddy_only() -> ScanOptions {
        ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: Some(true),
            include_antigravity: Some(false),
            include_chatgpt: Some(false),
            workspace_path_blacklist: None,
        }
    }

    fn workbuddy_memory_connection() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table sessions (
                    id text primary key,
                    cwd text,
                    title text,
                    custom_title text,
                    created_at integer,
                    updated_at integer,
                    last_activity_at integer,
                    deleted_at integer,
                    is_playground integer,
                    model text,
                    context_window integer
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "create table session_usage (
                    session_id text primary key,
                    used integer not null,
                    size integer not null,
                    updated_at integer not null,
                    credit_json text
                )",
                [],
            )
            .unwrap();
        connection
    }

    fn insert_workbuddy_session(
        connection: &Connection,
        id: &str,
        cwd: &str,
        title: Option<&str>,
        custom_title: Option<&str>,
        created_at: i64,
        updated_at: i64,
        last_activity_at: Option<i64>,
        deleted_at: Option<i64>,
        is_playground: i64,
        model: Option<&str>,
        context_window: Option<i64>,
    ) {
        connection
            .execute(
                "insert into sessions (id, cwd, title, custom_title, created_at, updated_at, \
                 last_activity_at, deleted_at, is_playground, model, context_window) \
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    id,
                    cwd,
                    title,
                    custom_title,
                    created_at,
                    updated_at,
                    last_activity_at,
                    deleted_at,
                    is_playground,
                    model,
                    context_window
                ],
            )
            .unwrap();
    }

    fn workbuddy_user_message_event(timestamp_ms: u64, text: &str) -> Value {
        serde_json::json!({
            "id": format!("msg-u-{timestamp_ms}"),
            "timestamp": timestamp_ms,
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": text }],
            "sessionId": "wb-test-session",
        })
    }

    fn workbuddy_assistant_message_event(
        timestamp_ms: u64,
        text: &str,
        status: Option<&str>,
        usage: Option<Value>,
    ) -> Value {
        let mut event = serde_json::json!({
            "id": format!("msg-a-{timestamp_ms}"),
            "timestamp": timestamp_ms,
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }],
            "sessionId": "wb-test-session",
        });
        if let Some(status) = status {
            event["status"] = Value::String(status.to_string());
        }
        if let Some(usage) = usage {
            event["message"] = serde_json::json!({ "usage": usage });
        }
        event
    }

    fn workbuddy_function_call_event(
        timestamp_ms: u64,
        call_id: &str,
        name: &str,
    ) -> Value {
        serde_json::json!({
            "id": format!("call-{call_id}"),
            "timestamp": timestamp_ms,
            "type": "function_call",
            "callId": call_id,
            "name": name,
            "arguments": "{}",
        })
    }

    fn workbuddy_function_result_event(timestamp_ms: u64, call_id: &str) -> Value {
        serde_json::json!({
            "id": format!("result-{call_id}"),
            "timestamp": timestamp_ms,
            "type": "function_call_result",
            "callId": call_id,
            "name": "AskUserQuestion",
            "status": "completed",
        })
    }

    fn workbuddy_jsonl_text(events: &[Value]) -> String {
        events
            .iter()
            .map(|event| event.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn scan_options_include_workbuddy_by_default_and_can_disable_it() {
        assert!(resolve_scan_options(None).include_workbuddy);

        let mut options = scan_options_workbuddy_only();
        options.include_workbuddy = Some(false);

        assert!(!resolve_scan_options(Some(options)).include_workbuddy);
    }

    #[test]
    fn workbuddy_candidate_rows_skip_deleted_playground_and_empty_cwd() {
        let connection = workbuddy_memory_connection();
        let scan_time_ms = 1_780_651_255_000_u64;
        let options = resolve_scan_options(Some(scan_options_workbuddy_only()));
        let now = scan_time_ms as i64;
        insert_workbuddy_session(
            &connection,
            "keep-me",
            "F:/AiProject/AgentWatcher",
            Some("正常会话"),
            None,
            now - 600_000,
            now - 60_000,
            Some(now - 60_000),
            None,
            0,
            Some("deepseek-v4.1-flash"),
            Some(1_000_000),
        );
        insert_workbuddy_session(
            &connection,
            "deleted",
            "F:/AiProject/AgentWatcher",
            None,
            None,
            now - 600_000,
            now - 60_000,
            None,
            Some(now),
            0,
            None,
            None,
        );
        insert_workbuddy_session(
            &connection,
            "playground",
            "",
            Some("京东到货监控"),
            None,
            now - 600_000,
            now - 60_000,
            None,
            None,
            1,
            None,
            None,
        );
        insert_workbuddy_session(
            &connection,
            "too-old",
            "F:/AiProject/AgentWatcher",
            None,
            None,
            now - 40 * 24 * 60 * 60 * 1000,
            now - 40 * 24 * 60 * 60 * 1000,
            None,
            None,
            0,
            None,
            None,
        );

        let rows = workbuddy_candidate_rows(&connection, &options, scan_time_ms);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "keep-me");
        assert_eq!(rows[0].cwd, "F:/AiProject/AgentWatcher");
        assert_eq!(rows[0].model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(rows[0].context_window, Some(1_000_000));
    }

    #[test]
    fn workbuddy_candidate_rows_include_playground_with_cwd_by_default() {
        let connection = workbuddy_memory_connection();
        let scan_time_ms = 1_780_651_255_000_u64;
        let options = resolve_scan_options(Some(scan_options_workbuddy_only()));
        let now = scan_time_ms as i64;
        insert_workbuddy_session(
            &connection,
            "playground-with-cwd",
            "C:/Users/pb763/WorkBuddy/2026-11-03-17-01-29",
            Some("珠海航展摄影全流程指南"),
            None,
            now - 600_000,
            now - 60_000,
            Some(now - 60_000),
            None,
            1,
            Some("deepseek-v4.1-flash"),
            Some(1_000_000),
        );

        let rows = workbuddy_candidate_rows(&connection, &options, scan_time_ms);

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "playground-with-cwd");
        assert_eq!(rows[0].cwd, "C:/Users/pb763/WorkBuddy/2026-11-03-17-01-29");
    }

    #[test]
    fn workbuddy_candidate_rows_exclude_playground_when_disabled() {
        let connection = workbuddy_memory_connection();
        let scan_time_ms = 1_780_651_255_000_u64;
        let mut options = scan_options_workbuddy_only();
        options.include_playground = Some(false);
        let resolved = resolve_scan_options(Some(options));
        let now = scan_time_ms as i64;
        insert_workbuddy_session(
            &connection,
            "playground-with-cwd",
            "C:/Users/pb763/WorkBuddy/2026-11-03-17-01-29",
            Some("珠海航展摄影全流程指南"),
            None,
            now - 600_000,
            now - 60_000,
            Some(now - 60_000),
            None,
            1,
            None,
            None,
        );

        let rows = workbuddy_candidate_rows(&connection, &resolved, scan_time_ms);

        assert!(rows.is_empty());
    }

    #[test]
    fn resolve_scan_options_defaults_include_playground_to_true() {
        assert!(resolve_scan_options(None).include_playground);
        let mut options = scan_options_workbuddy_only();
        options.include_playground = Some(false);
        assert!(!resolve_scan_options(Some(options)).include_playground);
    }

    #[test]
    fn workbuddy_tail_marks_pending_question_waiting() {
        let text = workbuddy_jsonl_text(&[
            workbuddy_user_message_event(1_000, "帮我看看构建为什么失败"),
            workbuddy_assistant_message_event(
                2_000,
                "我需要先确认一个选择。",
                Some("completed"),
                Some(serde_json::json!({
                    "input_tokens": 100, "output_tokens": 10,
                    "total_tokens": 110, "cache_read_input_tokens": 50
                })),
            ),
            workbuddy_function_call_event(3_000, "call-q1", "AskUserQuestion"),
        ]);

        let summary = summarize_workbuddy_transcript_tail_text(&text);

        assert_eq!(summary.status_hint, Some(SessionStatusHint::Waiting));
        assert_eq!(summary.latest_event_ms, 3_000);
        assert_eq!(
            summary.last_user_message.as_deref(),
            Some("帮我看看构建为什么失败")
        );
    }

    #[test]
    fn workbuddy_tail_clears_waiting_after_result() {
        let text = workbuddy_jsonl_text(&[
            workbuddy_function_call_event(1_000, "call-q1", "ask_user_question"),
            workbuddy_function_result_event(2_000, "call-q1"),
        ]);

        let summary = summarize_workbuddy_transcript_tail_text(&text);

        // 闭合后既不是 waiting 也不是 running：交给时间窗口判 idle
        assert_eq!(summary.status_hint, None);
    }

    #[test]
    fn workbuddy_tail_marks_running_for_open_assistant_and_open_tool_call() {
        let open_assistant = summarize_workbuddy_transcript_tail_text(&workbuddy_jsonl_text(&[
            workbuddy_user_message_event(1_000, "继续"),
            workbuddy_assistant_message_event(2_000, "正在跑测试……", None, None),
        ]));
        assert_eq!(open_assistant.status_hint, Some(SessionStatusHint::Running));

        let open_tool = summarize_workbuddy_transcript_tail_text(&workbuddy_jsonl_text(&[
            workbuddy_assistant_message_event(
                1_000,
                "开始执行。",
                Some("completed"),
                None,
            ),
            workbuddy_function_call_event(2_000, "call-b1", "Bash"),
        ]));
        assert_eq!(open_tool.status_hint, Some(SessionStatusHint::Running));
    }

    #[test]
    fn workbuddy_tail_extracts_previews_and_filters_injection() {
        let injected = "<system-reminder data-role=\"user-context\">\n身份上下文\n</system-reminder>\n\
            真正的用户输入：跑一下冒烟测试";
        let text = workbuddy_jsonl_text(&[
            workbuddy_user_message_event(1_000, injected),
            workbuddy_assistant_message_event(
                2_000,
                "冒烟测试通过：主窗口、任务面板、接续面板全部识别。",
                Some("completed"),
                None,
            ),
        ]);

        let summary = summarize_workbuddy_transcript_tail_text(&text);

        assert_eq!(
            summary.last_user_message.as_deref(),
            Some("真正的用户输入：跑一下冒烟测试")
        );
        assert!(summary
            .last_ai_message
            .as_deref()
            .is_some_and(|text| text.contains("冒烟测试通过")));
        assert_eq!(summary.status_hint, None);
    }

    #[test]
    fn workbuddy_tail_ignores_unknown_event_types() {
        let text = workbuddy_jsonl_text(&[
            serde_json::json!({
                "timestamp": 5_000,
                "type": "goal-progress",
                "payload": { "anything": true },
            }),
            serde_json::json!({
                "timestamp": "6000",
                "type": "future-event",
            }),
        ]);

        let summary = summarize_workbuddy_transcript_tail_text(&text);

        assert_eq!(summary.latest_event_ms, 6_000);
        assert_eq!(summary.status_hint, None);
        assert_eq!(summary.last_user_message, None);
    }

    #[test]
    fn workbuddy_usage_aggregates_tokens_counts_and_top_tools() {
        let usage = serde_json::json!({
            "input_tokens": 51808,
            "output_tokens": 696,
            "total_tokens": 52504,
            "cache_read_input_tokens": 51328
        });
        let text = workbuddy_jsonl_text(&[
            workbuddy_user_message_event(1_000, "第一轮"),
            workbuddy_assistant_message_event(
                2_000,
                "回复一",
                Some("completed"),
                Some(usage.clone()),
            ),
            workbuddy_function_call_event(3_000, "call-b1", "Bash"),
            workbuddy_function_result_event(4_000, "call-b1"),
            workbuddy_user_message_event(61 * 60 * 1000, "第二轮"),
            workbuddy_assistant_message_event(
                61 * 60 * 1000 + 1_000,
                "回复二",
                Some("completed"),
                Some(usage),
            ),
        ]);

        let (parsed, top_tools) = parse_workbuddy_usage(&text).unwrap();

        assert_eq!(parsed.total_input_tokens, Some(103_616));
        assert_eq!(parsed.cached_input_tokens, Some(102_656));
        assert_eq!(parsed.total_output_tokens, Some(1_392));
        assert_eq!(parsed.user_turns, Some(2));
        assert_eq!(parsed.model_calls, Some(2));
        assert_eq!(parsed.tool_calls, Some(1));
        // 两次调用间隔 61 分钟，超过 5 分钟空闲阈值：活跃时长只累计两段内的活跃
        // 时间（首簇 1s→3s 共 3000ms + 次簇 1s 共 1000ms，61 分钟空档不计入）
        assert_eq!(parsed.active_duration_ms, Some(4_000));
        assert_eq!(
            top_tools.iter().find(|(name, _)| name == "Bash").map(|(_, count)| *count),
            Some(1)
        );
    }

    #[test]
    fn workbuddy_usage_without_model_usage_keeps_tokens_null() {
        let text = workbuddy_jsonl_text(&[
            workbuddy_user_message_event(1_000, "这个会话的模型调用不落 usage"),
            workbuddy_assistant_message_event(2_000, "回复", Some("completed"), None),
            workbuddy_function_call_event(3_000, "call-x", "Read"),
            workbuddy_function_result_event(4_000, "call-x"),
        ]);

        let (parsed, _) = parse_workbuddy_usage(&text).unwrap();

        assert_eq!(parsed.model_calls, None);
        assert_eq!(parsed.total_input_tokens, None);
        assert_eq!(parsed.cached_input_tokens, None);
        assert_eq!(parsed.total_output_tokens, None);
        assert_eq!(parsed.user_turns, Some(1));
        assert_eq!(parsed.tool_calls, Some(1));
    }

    #[test]
    fn workbuddy_usage_rows_parse_credit_json() {
        let connection = workbuddy_memory_connection();
        connection
            .execute(
                "insert into session_usage (session_id, used, size, updated_at, credit_json) \
                 values ('sess-a', 231344, 600000, 1, ?1)",
                rusqlite::params![r#"{"hash1": 34.57, "hash2": 10.65}"#],
            )
            .unwrap();

        let rows = workbuddy_usage_rows(&connection, &["sess-a", "missing"]);

        let usage = rows.get("sess-a").unwrap();
        assert_eq!(usage.used, Some(231_344));
        assert_eq!(usage.size, Some(600_000));
        assert!((usage.credits.unwrap() - 45.22).abs() < 0.01);
        assert!(!rows.contains_key("missing"));
    }

    #[test]
    fn workbuddy_session_row_maps_to_agent_session() {
        let scan_time_ms = 1_780_651_255_000;
        let row = WorkbuddySessionRow {
            id: "ed8dfafb-0a50".to_string(),
            cwd: "F:/AiProject/adt-scene-agent".to_string(),
            title: Some("启动adt-3dgs-to-bim技能".to_string()),
            custom_title: None,
            created_at: scan_time_ms - 600_000,
            updated_at: scan_time_ms - 120_000,
            last_activity_at: Some(scan_time_ms - 120_000),
            model: Some("deepseek-v4.1-flash".to_string()),
            context_window: Some(1_000_000),
        };
        let tail = WorkbuddyTailSummary {
            last_user_message: Some("请启动技能".to_string()),
            last_ai_message: Some("工作区已准备完成。".to_string()),
            latest_event_ms: scan_time_ms - 60_000,
            status_hint: Some(SessionStatusHint::Waiting),
        };
        let options = resolve_scan_options(Some(scan_options_workbuddy_only()));
        let merged_usage = workbuddy_merged_usage(
            &row,
            Some(SessionUsage {
                total_input_tokens: Some(51_808),
                total_output_tokens: Some(696),
                user_turns: Some(1),
                model_calls: Some(1),
                tool_calls: Some(4),
                ..SessionUsage::default()
            }),
            Some(&WorkbuddyUsageRow {
                used: Some(231_344),
                size: Some(600_000),
                credits: Some(45.22),
            }),
        );

        let session = read_workbuddy_session_row(
            &row,
            tail,
            Some(PathBuf::from(r"C:\Users\wb\.workbuddy\projects\f-x\ed8dfafb-0a50.jsonl")),
            scan_time_ms,
            &options,
            merged_usage,
        )
        .unwrap();

        assert_eq!(session.id, "workbuddy:ed8dfafb-0a50");
        assert_eq!(session.provider, "workbuddy");
        assert_eq!(session.provider_label, "WB");
        assert_eq!(session.title, "启动adt-3dgs-to-bim技能");
        assert_eq!(session.workspace_name, "adt-scene-agent");
        // 展示口径按平台：Windows 统一反斜杠，Unix 保持 cwd 原样的正斜杠。
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(workspace_path_display("F:/AiProject/adt-scene-agent").as_str())
        );
        assert_eq!(session.status, "waiting");
        assert_eq!(
            session.session_path.as_deref(),
            Some(r"C:\Users\wb\.workbuddy\projects\f-x\ed8dfafb-0a50.jsonl")
        );
        let usage = session.usage.unwrap();
        assert_eq!(usage.context_tokens, Some(231_344));
        assert_eq!(usage.context_window_tokens, Some(600_000));
        assert_eq!(usage.total_input_tokens, Some(51_808));
        assert_eq!(usage.models, vec!["deepseek-v4.1-flash".to_string()]);
        assert!((usage.copilot_credits.unwrap() - 45.22).abs() < 0.01);
        assert_eq!(session.message_count, 2);
    }

    #[test]
    fn workbuddy_package_entries_use_session_path_as_raw_jsonl() {
        let root = env::temp_dir().join(format!("aw-wb-pkg-{}", current_time_ms()));
        fs::create_dir_all(&root).unwrap();
        let transcript = root.join("sess-pkg.jsonl");
        fs::write(&transcript, "{\"type\":\"message\"}\n").unwrap();

        let request = HandoffSourceContextRequest {
            provider: Some("workbuddy".to_string()),
            id: Some("workbuddy:sess-pkg".to_string()),
            workspace_path: None,
            session_path: Some(path_to_string(&transcript)),
            session_resource: None,
            title: None,
        };

        let entries = workbuddy_package_entries(&request).unwrap();

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].zip_path, "raw/workbuddy/sess-pkg.jsonl");
        assert_eq!(entries[0].source_kind, "file");
        assert!(entries[0].source_path.as_deref().is_some_and(|p| p.ends_with("sess-pkg.jsonl")));

        let missing = workbuddy_package_entries(&HandoffSourceContextRequest {
            provider: Some("workbuddy".to_string()),
            id: Some("workbuddy:no-such-session".to_string()),
            workspace_path: None,
            session_path: None,
            session_resource: None,
            title: None,
        });
        assert!(missing.is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_workbuddy_session_requires_session_id() {
        let error = open_workbuddy_session(&OpenSessionRequest {
            id: None,
            provider: Some("workbuddy".to_string()),
            workspace_path: None,
            session_resource: None,
        })
        .unwrap_err();

        assert!(error.contains("Missing WorkBuddy session id"));
    }

    #[test]
    fn zcode_suggestion_pipeline_contract() {
        // 状态转换：waiting（等审批）与 turn 完成转 idle（官方 live）都触发。
        assert_eq!(
            suggestion_status_transition(Some("idle"), "waiting", true),
            Some(SuggestionTrigger::Waiting)
        );
        assert_eq!(
            suggestion_status_transition(Some("running"), "waiting", true),
            Some(SuggestionTrigger::Waiting)
        );
        assert_eq!(
            suggestion_status_transition(None, "waiting", true),
            Some(SuggestionTrigger::Waiting)
        );
        assert_eq!(
            suggestion_status_transition(Some("running"), "idle", true),
            Some(SuggestionTrigger::Live)
        );
        assert_eq!(
            suggestion_status_transition(Some("waiting"), "idle", true),
            Some(SuggestionTrigger::Live)
        );
        assert_eq!(suggestion_status_transition(Some("waiting"), "waiting", true), None);
        assert_eq!(suggestion_status_transition(Some("idle"), "idle", true), None);
        assert_eq!(suggestion_status_transition(Some("running"), "running", true), None);

        // 提示词契约：v5 改造的关键句都在，待选项与避开上条各就位。
        let context = SuggestionContext {
            workspace_path: "F:\\proj".to_string(),
            turns: vec![
                ("user".to_string(), "帮我把测试跑通".to_string()),
                ("assistant".to_string(), "已跑通 3 个用例，还差 1 个".to_string()),
            ],
            question: Some(PendingQuestion {
                question: "剩下那个用例怎么处理？".to_string(),
                options: vec!["跳过它".to_string(), "继续修".to_string()],
            }),
            fingerprint: "msg-9".to_string(),
        };
        let prompt = build_suggestion_prompt(&context, None);
        assert!(prompt.contains("120 个字"));
        assert!(prompt.contains("具体动作和具体对象"));
        assert!(prompt.contains("不会自动发送"));
        assert!(prompt.contains("原样使用其中一个选项"));
        assert!(prompt.contains("跳过它") && prompt.contains("继续修"));
        assert!(prompt.contains("剩下那个用例怎么处理？"));
        assert!(!prompt.contains("避开"));

        let avoid_prompt = build_suggestion_prompt(&context, Some("跳过它"));
        assert!(avoid_prompt.contains("避开"));
        assert!(avoid_prompt.contains("跳过它"));

        let bare = build_suggestion_prompt(
            &SuggestionContext {
                turns: vec![("user".to_string(), "继续".to_string())],
                ..Default::default()
            },
            None,
        );
        assert!(!bare.contains("原样使用其中一个选项"));

        // 响应契约：正常、null、坏 JSON、超长。
        assert_eq!(
            parse_suggestion_response(r#"{"suggestion":"继续修剩下的用例"}"#, 120),
            Some("继续修剩下的用例".to_string())
        );
        assert_eq!(parse_suggestion_response(r#"{"suggestion":null}"#, 120), None);
        assert_eq!(parse_suggestion_response("不是 JSON", 120), None);
        let too_long = "长".repeat(121);
        assert_eq!(
            parse_suggestion_response(&format!(r#"{{"suggestion":"{too_long}"}}"#), 120),
            None
        );
        let exact = "长".repeat(120);
        assert_eq!(
            parse_suggestion_response(&format!(r#"{{"suggestion":"{exact}"}}"#), 120),
            Some(exact)
        );
        assert_eq!(parse_suggestion_response(r#"{"suggestion":"   "}"#, 120), None);

        // 无头生成：参数与信封解析。
        let gen_args = zcode_generate_args(
            r"C:\ZCode\zcode.cjs",
            r"C:\Temp\suggestion-scratch",
            "预测下一句",
        );
        assert_eq!(gen_args[0], r"C:\ZCode\zcode.cjs");
        assert!(gen_args.contains(&"-p".to_string()));
        assert!(gen_args.contains(&"--json".to_string()));
        assert!(gen_args.contains(&r"C:\Temp\suggestion-scratch".to_string()));
        assert_eq!(
            parse_headless_response(r#"{"sessionId":"sess_x","response":"{\"suggestion\":\"继续修\"}"}"#),
            Some("{\"suggestion\":\"继续修\"}".to_string())
        );
        assert_eq!(parse_headless_response("not json"), None);

        // 指纹防陈旧。
        let suggestion = SessionSuggestion {
            session_id: "zcode:sess-1".to_string(),
            provider: "zcode".to_string(),
            text: "继续修".to_string(),
            question: None,
            options: None,
            fingerprint: "msg-9".to_string(),
            engine_label: Some("zcode".to_string()),
            created_at_ms: 1,
        };
        assert!(suggestion_fingerprint_valid(&suggestion, "msg-9"));
        assert!(!suggestion_fingerprint_valid(&suggestion, "msg-10"));
    }

    #[test]
    fn codex_session_key_accepts_cli_id_and_deep_link() {
        let uuid = "01a1b08c-3b17-7d83-94be-a3ce08ab951a";
        assert_eq!(codex_session_key(&format!("codex:{uuid}")), Some(uuid));
        assert_eq!(
            codex_session_key(&format!("codex://threads/{uuid}")),
            Some(uuid)
        );
        assert_eq!(codex_session_key(uuid), Some(uuid));
        assert_eq!(codex_session_key("codex://threads/not-a-uuid"), None);
        assert_eq!(codex_session_key("zcode:abc"), None);
        assert_eq!(codex_session_key(""), None);
    }

    #[test]
    fn codex_jsonl_event_stream_parses_last_agent_message() {
        let events = [
            r#"{"type":"thread.started","thread_id":"t1"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"error","message":"config warning"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"reasoning","text":"思考中"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"{\"suggestion\":\"第一条\"}"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"{\"suggestion\":\"继续修剩下的用例\"}"}}"#,
            r#"{"type":"turn.completed","usage":{"input_tokens":100}}"#,
        ]
        .join("\n");
        assert_eq!(
            parse_codex_agent_message(&events),
            Some(r#"{"suggestion":"继续修剩下的用例"}"#.to_string())
        );
        assert_eq!(parse_codex_agent_message("not jsonl"), None);
        assert_eq!(
            parse_codex_agent_message(&events).and_then(|raw| parse_suggestion_response(&raw, 120)),
            Some("继续修剩下的用例".to_string())
        );
        // 回归：旧实现把整段事件流当单个 JSON 信封，必然解析失败。
        assert_eq!(parse_headless_response(&events), None);
    }

    #[test]
    fn suggestion_trigger_matches_official_live_and_catch_up_semantics() {
        let now = 1_000_000_u64;
        let fresh = now - 1_000;
        let stale = now - SUGGESTION_LIVE_RECENCY_MS - 1;
        // live：turn 跑完转 idle。
        assert_eq!(
            suggestion_trigger_for(Some("running"), "idle", true, fresh, now),
            Some(SuggestionTrigger::Live)
        );
        // catch_up：曾见过的会话重新出现。
        assert_eq!(
            suggestion_trigger_for(None, "idle", true, fresh, now),
            Some(SuggestionTrigger::CatchUp)
        );
        // 冷启动首见的 idle 不触发，避免对全部历史会话刷模型。
        assert_eq!(
            suggestion_trigger_for(None, "idle", false, fresh, now),
            None
        );
        // 持续 idle 不重复触发。
        assert_eq!(
            suggestion_trigger_for(Some("idle"), "idle", true, fresh, now),
            None
        );
        // 陈旧的 idle 不触发。
        assert_eq!(
            suggestion_trigger_for(Some("running"), "idle", true, stale, now),
            None
        );
        // waiting（等审批）仍触发，且不受采样率影响。
        assert_eq!(
            suggestion_trigger_for(Some("running"), "waiting", true, fresh, now),
            Some(SuggestionTrigger::Waiting)
        );
        assert_eq!(
            suggestion_trigger_for(Some("waiting"), "waiting", true, fresh, now),
            None
        );
        assert_eq!(SuggestionTrigger::Live.sample_rate(), 1.0);
        assert_eq!(SuggestionTrigger::CatchUp.sample_rate(), 0.5);
    }

    #[test]
    fn suggestion_eligibility_blocks_plan_provider_and_blacklist() {
        assert!(suggestion_eligibility(Some("openai"), Some("gpt-6.1-sol"), false).is_ok());
        assert!(suggestion_eligibility(None, None, false).is_ok());
        assert!(suggestion_eligibility(Some("openai"), None, true).is_err());
        assert!(suggestion_eligibility(Some("Sub2API"), None, false).is_err());
        assert!(suggestion_eligibility(Some("openai"), Some("gpt-5.5"), false).is_err());
    }

    #[test]
    fn suggestion_sampling_is_deterministic_and_bounded() {
        let now = 1_000_000_u64;
        assert!(suggestion_sample_allowed("codex:a", 1.0, now));
        assert!(!suggestion_sample_allowed("codex:a", 0.0, now));
        let first = suggestion_sample_allowed("codex:a", 0.5, now);
        assert_eq!(first, suggestion_sample_allowed("codex:a", 0.5, now));
        // 采样率 0.5 时应既有放行也有跳过，不是恒真或恒假。
        let ids: Vec<String> = (0..40).map(|i| format!("codex:session-{i}")).collect();
        let allowed = ids
            .iter()
            .filter(|id| suggestion_sample_allowed(id, 0.5, now))
            .count();
        assert!(allowed > 0 && allowed < ids.len(), "采样分布异常：{allowed}/{}", ids.len());
    }

    #[test]
    fn codex_exec_args_include_required_flags() {
        // 锁定必需 flag，防止后续改动把 --skip-git-repo-check / --ephemeral
        // 弄丢导致整条链路再次静默失败。
        let args = codex_exec_args(
            "codex.js",
            r"C:\Temp\scratch",
            r"C:\Temp\out.txt",
            &SuggestionEngineOptions::default(),
        );
        assert_eq!(args[0], "codex.js");
        assert_eq!(args[1], "exec");
        for flag in [
            "--json",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "-C",
            "-o",
            "-",
        ] {
            assert!(args.contains(&flag.to_string()), "缺少 codex exec 必需参数 {flag}");
        }
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.contains(&r"C:\Temp\scratch".to_string()));
        assert!(args.contains(&r"C:\Temp\out.txt".to_string()));
        // 回归：prompt 不再作为 argv 参数传递（改走 stdin）。
        assert!(!args.iter().any(|arg| arg.contains("预测") || arg.contains("suggestion")));
    }

    #[test]
    fn imagegen_exec_args_flags_and_no_model_pinning() {
        // AC-003 机器判定：生图参数不出现模型覆盖项（-m / model_reasoning_effort），
        // 生图模型由 Codex 云端自动选择；同时锁必需 flag 与 read-only 沙箱。
        let args = imagegen_exec_args("codex.js", r"C:\Temp\img-scratch");
        assert_eq!(args[0], "codex.js");
        assert_eq!(args[1], "exec");
        for flag in [
            "--json",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
            "-C",
            "-",
        ] {
            assert!(args.contains(&flag.to_string()), "缺少生图 exec 必需参数 {flag}");
        }
        assert_eq!(args.last().map(String::as_str), Some("-"));
        assert!(args.contains(&r"C:\Temp\img-scratch".to_string()));
        assert!(!args.contains(&"-m".to_string()), "生图参数不得包含 -m（模型不绑定）");
        assert!(
            !args.iter().any(|arg| arg.contains("model_reasoning_effort")),
            "生图参数不得包含推理档覆盖"
        );
    }

    #[test]
    fn imagegen_prompt_sources() {
        // SystemSkill：只有固定指令与用户提示词，不注入固化副本。
        let system = build_imagegen_prompt("a red circle", ImagegenPromptSource::SystemSkill);
        assert!(system.contains("a red circle"));
        assert!(system.contains("image_gen"));
        assert!(!system.contains("Image Generation Skill"), "系统 skill 在场时不得注入固化副本全文");
        // Embedded：前置固化副本全文 + 指令。
        let embedded = build_imagegen_prompt("a red circle", ImagegenPromptSource::Embedded);
        assert!(embedded.contains("a red circle"));
        assert!(embedded.contains("Image Generation Skill"), "固化副本必须完整注入");
        assert!(embedded.contains("image_gen"));
        // 固化副本是 2026-11-10 版的逐字节冻结，正文含 gpt-image 字样属于引用原文，不违反版本不绑定；
        // 指令本身（非引用部分）不得出现模型名。
        let instruction_only = system;
        assert!(!instruction_only.contains("gpt-image"));
    }

    #[test]
    fn imagegen_parse_codex_thread_id() {
        let stream = concat!(
            "{\"type\":\"thread.started\",\"thread_id\":\"01a1c37f-ca08-7572-bfdc-85a14be11d45\"}\n",
            "2026-11-10T03:28:16Z ERROR rmcp::transport::worker: noise line\n",
            "{\"type\":\"turn.started\"}\n",
            "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_3\",\"type\":\"agent_message\"}}\n",
        );
        assert_eq!(
            parse_codex_thread_id(stream).as_deref(),
            Some("01a1c37f-ca08-7572-bfdc-85a14be11d45")
        );
        assert_eq!(parse_codex_thread_id(""), None);
        assert_eq!(parse_codex_thread_id("{\"type\":\"turn.started\"}"), None);
        assert_eq!(parse_codex_thread_id("not json at all"), None);
    }

    #[test]
    fn imagegen_parse_codex_token_usage_takes_last_turn_completed() {
        let stream = concat!(
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"cached_input_tokens\":0,\"output_tokens\":5}}\n",
            "noise line\n",
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":34317,\"cached_input_tokens\":1200,\"output_tokens\":48}}\n",
        );
        assert_eq!(
            parse_codex_token_usage(stream),
            Some(CodexExecTokenUsage { input_tokens: 34317, cached_input_tokens: 1200, output_tokens: 48 })
        );
        assert_eq!(parse_codex_token_usage(""), None);
        assert_eq!(parse_codex_token_usage("{\"type\":\"turn.started\"}"), None);
    }

    #[test]
    fn imagegen_pick_latest_image_prefers_newest_mtime() {
        let dir = std::env::temp_dir().join("AgentWatcher").join("test-pick-latest-image");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建测试目录失败");
        let older = dir.join("exec-old.png");
        let newer = dir.join("exec-new.png");
        std::fs::write(&older, b"old").expect("写旧文件失败");
        std::thread::sleep(std::time::Duration::from_millis(60));
        std::fs::write(&newer, b"new").expect("写新文件失败");
        std::fs::write(dir.join("notes.txt"), b"ignored").expect("写干扰文件失败");
        assert_eq!(pick_latest_image(&dir).as_deref(), Some(newer.as_path()));
        assert_eq!(pick_latest_image(&dir.join("nonexistent")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_exec_args_apply_model_and_effort_overrides() {
        let options = SuggestionEngineOptions {
            model: Some("gpt-6.1-sol".to_string()),
            effort: Some("high".to_string()),
            engine: SuggestionEngine::Exec,
            ..SuggestionEngineOptions::default()
        };
        let args = codex_exec_args("codex.js", "scratch", "out.txt", &options);
        let model_at = args.iter().position(|arg| arg == "-m").expect("缺少 -m");
        assert_eq!(args[model_at + 1], "gpt-6.1-sol");
        assert!(args.contains(&"model_reasoning_effort=high".to_string()));
        // "-" 必须仍然是最后一个参数，否则 prompt 不再走 stdin。
        assert_eq!(args.last().map(String::as_str), Some("-"));

        // 空值不生成半截参数。
        let blanks = SuggestionEngineOptions {
            model: Some("  ".to_string()),
            engine: SuggestionEngine::Exec,
            ..SuggestionEngineOptions::default()
        };
        let args = codex_exec_args("codex.js", "scratch", "out.txt", &blanks);
        assert!(!args.iter().any(|arg| arg == "-m" || arg.starts_with("model_reasoning_effort=")));
    }

    #[test]
    fn suggestion_engine_parses_known_labels() {
        assert_eq!(SuggestionEngine::parse("auto"), Some(SuggestionEngine::Auto));
        assert_eq!(SuggestionEngine::parse("Sample"), Some(SuggestionEngine::Sample));
        assert_eq!(SuggestionEngine::parse(" exec "), Some(SuggestionEngine::Exec));
        assert_eq!(SuggestionEngine::parse("nope"), None);
        assert_eq!(SuggestionEngine::default(), SuggestionEngine::Auto);
    }

    #[test]
    fn sample_instruction_asks_for_bare_sentence() {
        let plain = build_sample_instruction(None);
        assert!(plain.contains("120"));
        assert!(plain.contains("不要 JSON"));
        assert!(!plain.contains("避开"));

        let avoided = build_sample_instruction(Some("再跑一遍测试"));
        assert!(avoided.contains("再跑一遍测试"));
        assert!(avoided.contains("避开"));
    }

    #[test]
    fn parse_sample_suggestion_strips_wrappers() {
        assert_eq!(
            parse_sample_suggestion("「补一下这个函数的中文注释」", 120).as_deref(),
            Some("补一下这个函数的中文注释")
        );
        assert_eq!(
            parse_sample_suggestion("```\n用户：继续修 CLIManager 的边界\n```", 120).as_deref(),
            Some("继续修 CLIManager 的边界")
        );
        assert_eq!(
            parse_sample_suggestion("- suggestion: \"跑一遍 cargo test --lib\"", 120).as_deref(),
            Some("跑一遍 cargo test --lib")
        );
        // 空输出与超长一律不出建议。
        assert_eq!(parse_sample_suggestion("   ", 120), None);
        assert_eq!(parse_sample_suggestion(&"字".repeat(121), 120), None);
    }

    #[test]
    fn sample_budget_only_covers_small_rollouts() {
        assert!(rollout_within_sample_budget(200 * 1024));
        assert!(rollout_within_sample_budget(CODEX_SAMPLE_MAX_ROLLOUT_BYTES));
        assert!(!rollout_within_sample_budget(CODEX_SAMPLE_MAX_ROLLOUT_BYTES + 1));
        // 4.3MB 这种长会话实测 sample 要 27 秒，必须交给 exec。
        assert!(!rollout_within_sample_budget(4 * 1024 * 1024));
    }

    /// 记录调用的假 RPC，用来锁住 sample 四步的顺序与关键参数。
    #[derive(Default)]
    struct RecordingRpc {
        calls: Vec<(String, serde_json::Value)>,
    }

    impl SampleRpc for RecordingRpc {
        fn rpc(
            &mut self,
            method: &str,
            params: serde_json::Value,
            _timeout_secs: u64,
        ) -> Result<serde_json::Value, String> {
            self.calls.push((method.to_string(), params));
            Ok(match method {
                "thread/read" => serde_json::json!({ "thread": { "turns": [{ "id": "turn-1" }] } }),
                "thread/fork" => serde_json::json!({ "thread": { "id": "fork-1" } }),
                "thread/sample" => serde_json::json!({ "text": "继续检查剩余的缓存目录" }),
                _ => serde_json::json!({}),
            })
        }
    }

    #[test]
    fn sample_flow_orders_calls_and_pins_params() {
        let mut rpc = RecordingRpc::default();
        let text = codex_sample_flow(&mut rpc, "thread-1", "C:/ws", None, 30)
            .expect("four-step flow should succeed");
        assert_eq!(text, "继续检查剩余的缓存目录");

        let methods: Vec<&str> = rpc.calls.iter().map(|(method, _)| method.as_str()).collect();
        assert_eq!(
            methods,
            ["thread/read", "thread/fork", "thread/sample", "thread/archive"]
        );

        // read 必须带 turns，否则拿不到 expectedTurnId。
        assert_eq!(rpc.calls[0].1["threadId"], "thread-1");
        assert_eq!(rpc.calls[0].1["includeTurns"], true);
        // fork 必须在会话自己的工作区里做，否则 cwd 校验会把副本放到 scratch。
        assert_eq!(rpc.calls[1].1["threadId"], "thread-1");
        assert_eq!(rpc.calls[1].1["cwd"], "C:/ws");
        // sample 打的是副本线程，且必须带父线程最后一条 turn id 与 disableMcp。
        let sample = &rpc.calls[2].1;
        assert_eq!(sample["threadId"], "fork-1");
        assert_eq!(sample["expectedTurnId"], "turn-1");
        assert_eq!(sample["disableMcp"], true);
        // 收尾必须归档副本，否则每次预测都往会话列表里多塞一条。
        assert_eq!(rpc.calls[3].1["threadId"], "fork-1");
    }

    #[test]
    fn cross_agent_context_reads_claude_and_copilot_tails() {
        let dir = std::env::temp_dir().join(format!("aw-cross-context-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let claude = dir.join("claude.jsonl");
        let claude_rows = [
            serde_json::json!({"type":"user","uuid":"u1","cwd":"C:/work","message":{"role":"user","content":"帮我看看构建"}}),
            serde_json::json!({"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"构建失败在 link 阶段"}]}}),
            // isMeta 的注入轮不能混进上下文，也不能推进指纹。
            serde_json::json!({"type":"user","uuid":"u2","isMeta":true,"message":{"content":"<system-reminder>noise</system-reminder>"}}),
        ];
        std::fs::write(
            &claude,
            claude_rows
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .expect("write claude fixture");
        let context = cross_agent_suggestion_context("claude:deadbeef", claude.to_str())
            .expect("claude context");
        assert_eq!(context.turns.len(), 2, "注入轮必须被过滤");
        assert_eq!(context.turns[0].0, "user");
        assert_eq!(context.turns[1].0, "assistant");
        assert!(context.fingerprint.starts_with("claude:"));
        assert!(context.fingerprint.ends_with(":a1"));

        let copilot = dir.join("events.jsonl");
        let copilot_rows = [
            serde_json::json!({"type":"session.start","id":"s1","data":{"selectedModel":"gpt"}}),
            serde_json::json!({"type":"user.message","id":"m1","data":{"content":"继续查 link 错误"}}),
            // content 为空的是工具调用轮，不能占一个 assistant 轮次。
            serde_json::json!({"type":"assistant.message","id":"m2","data":{"content":"","toolRequests":[]}}),
            serde_json::json!({"type":"assistant.message","id":"m3","data":{"content":"已定位到 LNK1104"}}),
        ];
        std::fs::write(
            &copilot,
            copilot_rows
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .expect("write copilot fixture");
        let context = cross_agent_suggestion_context("copilot:deadbeef", copilot.to_str())
            .expect("copilot context");
        assert_eq!(context.turns.len(), 2);
        assert_eq!(context.turns[0].0, "user");
        assert_eq!(context.turns[1].0, "assistant");
        assert!(context.turns[1].1.contains("LNK1104"));
        assert!(context.fingerprint.ends_with(":m3"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suggestion_via_only_parses_supported_engines() {
        assert_eq!(SuggestionVia::parse("codex"), Some(SuggestionVia::Codex));
        assert_eq!(SuggestionVia::parse("session"), Some(SuggestionVia::Session));
        assert_eq!(SuggestionVia::parse("auto"), Some(SuggestionVia::Session));
        assert_eq!(SuggestionVia::parse("zcode"), None);
        assert_eq!(SuggestionVia::Codex.label(), "codex");
        assert_eq!(session_provider_key("codex://threads/abc"), "codex");
        assert_eq!(session_provider_key("copilot-cli:abc"), "copilot-cli");
        // opencode 的会话在 sqlite 里，跨引擎走专门的 message/part 抽取器；
        // 读不到（会话不存在）时必须明确失败而不是 hang 住。
        let options = SuggestionEngineOptions {
            via: SuggestionVia::Codex,
            ..SuggestionEngineOptions::default()
        };
        assert!(generate_suggestion_for_session_with("opencode:missing", None, &options).is_none());
    }

    /// OpenCode 的 agent 会连发几十条 assistant 消息，用户的原始意图会被挤出尾部窗口。
    /// 抽取器必须单独把最近一条 user 轮捞回来，否则提示词里全是工具轮、没法预测下一句。
    #[test]
    fn opencode_suggestion_context_recovers_user_turn_outside_window() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "create table session (id text primary key, directory text);
                 create table message (id text primary key, session_id text, time_created integer, time_updated integer, data text);
                 create table part (id text primary key, message_id text, session_id text, time_created integer, time_updated integer, data text);",
            )
            .unwrap();
        connection
            .execute(
                "insert into session (id, directory) values ('ses_3', 'F:/workspace/demo')",
                rusqlite::params![],
            )
            .unwrap();
        // 第一条是唯一的 user 轮，后面 40 条全是 assistant（超过 SUGGESTION_MAX_TURNS）。
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values ('msg_user', 'ses_3', 1, 1, '{\"role\":\"user\"}')",
                rusqlite::params![],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values ('prt_user', 'msg_user', 'ses_3', 1, 1, '{\"type\":\"text\",\"text\":\"把材质改成金属的\"}')",
                rusqlite::params![],
            )
            .unwrap();
        for index in 0..40_i64 {
            let id = format!("msg_a{index}");
            let part_id = format!("prt_a{index}");
            connection
                .execute(
                    "insert into message (id, session_id, time_created, time_updated, data) values (?1, 'ses_3', ?2, ?2, '{\"role\":\"assistant\"}')",
                    rusqlite::params![id, index + 2],
                )
                .unwrap();
            connection
                .execute(
                    "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, 'ses_3', 1, 1, ?3)",
                    rusqlite::params![
                        part_id,
                        id,
                        format!("{{\"type\":\"text\",\"text\":\"第 {index} 步的处理结果\"}}")
                    ],
                )
                .unwrap();
        }

        let context = opencode_suggestion_context_from_db(&connection, "opencode:ses_3")
            .expect("user turn must be recovered from outside the window");
        assert!(
            context.turns.iter().any(|(role, text)| role == "user" && text.contains("材质")),
            "user 轮必须在提示词上下文里：{:?}",
            context.turns
        );
        // 尾部仍是最近的几条 assistant，不能被 user 轮顶掉。
        assert!(context.turns.len() <= SUGGESTION_MAX_TURNS + 1);
    }

    /// 发送通道打的是运行中 opencode server 的 `/session/<id>/prompt_async`。
    /// 这里用一个最小的本地 HTTP server 验证：方法、路径、请求体、204 判定都对。
    #[test]
    fn opencode_http_post_json_sends_prompt_async_payload() {
        use std::io::Read;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().expect("local addr").port();
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buffer = [0u8; 4096];
            let Ok(read_len) = stream.read(&mut buffer) else {
                return;
            };
            let request = String::from_utf8_lossy(&buffer[..read_len]).to_string();
            let _ = tx.send(request);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        });

        let body = serde_json::json!({ "parts": [{ "type": "text", "text": "你好" }] });
        let result = opencode_http_post_json(port, "/session/ses_1/prompt_async", &body);
        assert!(result.is_ok(), "204 应被当作成功：{result:?}");

        let request = rx.recv_timeout(Duration::from_secs(5)).expect("收到请求");
        assert!(request.starts_with("POST /session/ses_1/prompt_async HTTP/1.1"), "{request}");
        assert!(request.contains("Content-Type: application/json"), "{request}");
        assert!(request.contains("\"text\":\"你好\""), "{request}");
    }

    /// 服务端返回非 2xx 时必须报错，不能当成发送成功。
    #[test]
    fn opencode_http_post_json_rejects_non_2xx() {
        use std::io::Read;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n");
        });

        let body = serde_json::json!({ "parts": [] });
        let error = opencode_http_post_json(port, "/session/ses_missing/prompt_async", &body)
            .expect_err("404 必须报错");
        assert!(error.contains("404"), "{error}");
    }

    /// `opencode run --format json` 吐的是事件流，解析器要能把 text 部件拼回来。
    #[test]
    fn parse_opencode_run_output_handles_event_stream() {
        // 事件流：每行一个 JSON，text 分散在多个部件里。
        let stream = concat!(
            "{\"type\":\"text\",\"text\":\"可以直接改成这样：\"}\n",
            "{\"type\":\"text\",\"text\":\"在构建函数里加一层缓存。\"}\n"
        );
        let text = parse_opencode_run_output(stream, 120).expect("event stream should parse");
        assert!(text.contains("在构建函数里加一层缓存"));

        // 纯文本输出：宽松解析兜底。
        let plain = "这是建议的第一行\n这是第二行\n";
        let text = parse_opencode_run_output(plain, 120).expect("plain text should parse");
        assert!(text.contains("第一行"));

        // 围栏包裹：去围栏后取首个非空行。
        let fenced = "```\n围栏里的建议\n```\n";
        let text = parse_opencode_run_output(fenced, 120).expect("fenced text should parse");
        assert!(text.contains("围栏里的建议"));

        // 事件流里收集到的正文本身是那行 JSON 信封——必须解出 suggestion 字段，
        // 不能把整段 JSON 当建议文本返回。
        let envelope = concat!(
            "{\"type\":\"text\",\"text\":\"{\\\"suggestion\\\":\\\"这是一条真建议\\\"}\"}\n"
        );
        let text = parse_opencode_run_output(envelope, 120).expect("envelope should be unwrapped");
        assert_eq!(text, "这是一条真建议");
    }

    /// OpenCode 的会话存在 sqlite 的 `message` + `part` 两张表里，
    /// 没有 JSONL 转写——抽取器必须直接从库里还原尾部轮次。
    #[test]
    fn opencode_suggestion_context_reads_message_and_part_tables() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "create table session (id text primary key, directory text);
                 create table message (id text primary key, session_id text, time_created integer, time_updated integer, data text);
                 create table part (id text primary key, message_id text, session_id text, time_created integer, time_updated integer, data text);",
            )
            .unwrap();
        connection
            .execute(
                "insert into session (id, directory) values (?1, ?2)",
                rusqlite::params!["ses_1", "F:/workspace/demo"],
            )
            .unwrap();

        let rows = [
            ("msg_1", 100_i64, "user", "帮我看下这个函数"),
            ("msg_2", 200_i64, "assistant", "好的，我先读一下"),
            ("msg_3", 300_i64, "user", "顺便修掉报错"),
        ];
        for (id, ts, role, _) in rows {
            connection
                .execute(
                    "insert into message (id, session_id, time_created, time_updated, data) values (?1, 'ses_1', ?2, ?2, ?3)",
                    rusqlite::params![
                        id,
                        ts,
                        format!("{{\"role\":\"{role}\"}}")
                    ],
                )
                .unwrap();
        }
        // 每条消息一个 text 部件，另外塞一个 tool 部件和一个 reasoning 部件——
        // 后两者必须被过滤掉，否则工具调用噪声会污染提示词。
        let parts = [
            ("prt_1", "msg_1", "text", "帮我看下这个函数"),
            ("prt_2", "msg_2", "text", "好的，我先读一下"),
            ("prt_3", "msg_3", "text", "顺便修掉报错"),
            ("prt_4", "msg_3", "tool", "{\"tool\":\"bash\"}"),
            ("prt_5", "msg_2", "reasoning", "内部思考不该进提示词"),
        ];
        for (id, message_id, kind, body) in parts {
            let data = if kind == "text" {
                format!("{{\"type\":\"text\",\"text\":\"{body}\"}}")
            } else {
                format!("{{\"type\":\"{kind}\",\"text\":\"{body}\"}}")
            };
            connection
                .execute(
                    "insert into part (id, message_id, session_id, time_created, time_updated, data) values (?1, ?2, 'ses_1', 1, 1, ?3)",
                    rusqlite::params![id, message_id, data],
                )
                .unwrap();
        }

        let context = opencode_suggestion_context_from_db(&connection, "opencode:ses_1")
            .expect("opencode context should be extracted from sqlite");
        assert_eq!(context.workspace_path, "F:/workspace/demo");
        assert_eq!(
            context.turns,
            vec![
                ("user".to_string(), "帮我看下这个函数".to_string()),
                ("assistant".to_string(), "好的，我先读一下".to_string()),
                ("user".to_string(), "顺便修掉报错".to_string()),
            ]
        );
        assert!(context.fingerprint.starts_with("opencode:"));
        // 消息前缀沿用 opencode 的自然键，不是通用 JSONL 路径。
        assert!(!context.fingerprint.contains('\\'));
    }

    /// 会话里只有工具部件、没有正文时，抽取器必须返回 None 而不是空轮次。
    #[test]
    fn opencode_suggestion_context_returns_none_without_text_parts() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "create table session (id text primary key, directory text);
                 create table message (id text primary key, session_id text, time_created integer, time_updated integer, data text);
                 create table part (id text primary key, message_id text, session_id text, time_created integer, time_updated integer, data text);",
            )
            .unwrap();
        connection
            .execute(
                "insert into session (id, directory) values ('ses_2', 'F:/workspace/demo')",
                rusqlite::params![],
            )
            .unwrap();
        connection
            .execute(
                "insert into message (id, session_id, time_created, time_updated, data) values ('msg_x', 'ses_2', 1, 1, '{\"role\":\"assistant\"}')",
                rusqlite::params![],
            )
            .unwrap();
        connection
            .execute(
                "insert into part (id, message_id, session_id, time_created, time_updated, data) values ('prt_x', 'msg_x', 'ses_2', 1, 1, '{\"type\":\"tool\"}')",
                rusqlite::params![],
            )
            .unwrap();
        assert!(opencode_suggestion_context_from_db(&connection, "opencode:ses_2").is_none());
        // 不带 opencode 前缀的 id 不该被当成 opencode 会话。
        assert!(opencode_suggestion_context_from_db(&connection, "ses_2").is_none());
    }

    #[test]
    fn zcode_auto_answer_guardrails() {
        let options = vec!["跳过它".to_string(), "继续修".to_string()];
        let now = 1_000_000_u64;

        // 没有待选项：不放行。
        assert!(!auto_answer_decision(60_000, "继续修", &[], &[], true, &[], now).allowed);

        // 等待未满 20 秒：不放行。
        assert!(!auto_answer_decision(19_000, "继续修", &options, &[], true, &[], now).allowed);

        // 每小时第 7 次：预算拦下。
        let spent: Vec<u64> = (0..6).map(|i| now - i * 60_000).collect();
        let budget = auto_answer_decision( 60_000, "继续修", &options, &[], true, &spent, now);
        assert!(!budget.allowed);
        assert!(budget.reason.contains("预算"));

        // 连续两次同答案且用户没手动发过：熔断。
        let fused = auto_answer_decision(
            60_000,
            "继续修",
            &options,
            &["继续修".to_string(), "继续修".to_string()],
            false,
            &[],
            now,
        );
        assert!(!fused.allowed);
        assert!(fused.reason.contains("熔断"));

        // 熔断后用户手动发过一条：解除。
        let unfused = auto_answer_decision(
            60_000,
            "继续修",
            &options,
            &["继续修".to_string(), "继续修".to_string()],
            true,
            &[],
            now,
        );
        assert!(unfused.allowed);

        // 建议不在选项集里：不放行。
        let stray = auto_answer_decision( 60_000, "都重跑", &options, &[], true, &[], now);
        assert!(!stray.allowed);
        assert!(stray.reason.contains("选项"));

        // 全部满足：放行。
        let ok = auto_answer_decision( 60_000, "继续修", &options, &[], true, &[], now);
        assert!(ok.allowed);

        // 审计行：JSON 字段齐全。
        let line = auto_answer_audit_line(now, "zcode:sess-1", "剩下那个用例怎么处理？", &options, "继续修", "sent");
        let audit: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(audit["sessionId"], "zcode:sess-1");
        assert_eq!(audit["question"], "剩下那个用例怎么处理？");
        assert_eq!(audit["options"][1], "继续修");
        assert_eq!(audit["chosen"], "继续修");
        assert_eq!(audit["outcome"], "sent");
        assert!(audit["atMs"].as_u64() == Some(now));
    }

    /// 自动回复的触发判定：只有「确实干过活才停下」才算。
    #[test]
    fn auto_reply_triggers_only_after_working() {
        // running → idle：干活干完了，触发。
        assert!(auto_reply_trigger_for(Some("running"), "idle"));
        // waiting → idle：等审批后停下，触发。
        assert!(auto_reply_trigger_for(Some("waiting"), "idle"));
        // idle → idle：本来就没在动，不触发。
        assert!(!auto_reply_trigger_for(Some("idle"), "idle"));
        // 首见 idle（冷启动）：没干过活，不触发。
        assert!(!auto_reply_trigger_for(None, "idle"));
        // 还在跑：不是「停止工作」。
        assert!(!auto_reply_trigger_for(Some("running"), "running"));
        // 转 waiting：还在等，不触发。
        assert!(!auto_reply_trigger_for(Some("running"), "waiting"));
    }

    /// 自动回复的护栏：每小时预算、冷却、熔断。
    #[test]
    fn auto_reply_guardrails() {
        // 时间基准要够大，才能表达「两小时前」这种相对时间。
        let now = 10_000_000_u64;

        // 全部满足：放行。
        let ok = auto_reply_decision(now, AUTO_REPLY_COOLDOWN_MS, None, &[], false, false);
        assert!(ok.allowed);
        assert_eq!(ok.wait_remaining_ms, None);

        // 每小时第 7 次：预算拦下。
        let spent: Vec<u64> = (0..6).map(|i| now - i * 60_000).collect();
        let budget = auto_reply_decision(now, AUTO_REPLY_COOLDOWN_MS, None, &spent, false, false);
        assert!(!budget.allowed);
        assert!(budget.reason.contains("预算"));

        // 预算窗口只看最近一小时：两小时前的记录不算数。
        let old: Vec<u64> = vec![now - 7_200_000];
        let stale_budget = auto_reply_decision(now, AUTO_REPLY_COOLDOWN_MS, None, &old, false, false);
        assert!(stale_budget.allowed);

        // 冷却未满：不放行，但给出剩余等待时间（延后派发而不是直接丢弃）。
        let cooling = auto_reply_decision(
            now,
            AUTO_REPLY_COOLDOWN_MS,
            Some(now - 30_000),
            &[],
            false,
            false,
        );
        assert!(!cooling.allowed);
        assert!(cooling.reason.contains("冷却"));
        assert_eq!(cooling.wait_remaining_ms, Some(AUTO_REPLY_COOLDOWN_MS - 30_000));

        // 冷却满：放行。
        let cooled = auto_reply_decision(
            now,
            AUTO_REPLY_COOLDOWN_MS,
            Some(now - AUTO_REPLY_COOLDOWN_MS),
            &[],
            false,
            false,
        );
        assert!(cooled.allowed);

        // 连续两次同回复且用户没手动发过：熔断。
        let fused = auto_reply_decision(now, AUTO_REPLY_COOLDOWN_MS, None, &[], false, true);
        assert!(!fused.allowed);
        assert!(fused.reason.contains("熔断"));

        // 熔断后用户手动发过一条：解除。
        let unfused = auto_reply_decision(now, AUTO_REPLY_COOLDOWN_MS, None, &[], true, true);
        assert!(unfused.allowed);
    }

    /// 自动回复只对有发送通道的 provider 开放。
    #[test]
    fn auto_reply_supports_only_providers_with_send_channel() {
        assert!(auto_reply_supported_provider("codex"));
        assert!(auto_reply_supported_provider("zcode"));
        assert!(auto_reply_supported_provider("opencode"));
        // workbuddy 能生成建议但没有发送通道，claude/copilot 两者都没有。
        assert!(!auto_reply_supported_provider("workbuddy"));
        assert!(!auto_reply_supported_provider("claude"));
        assert!(!auto_reply_supported_provider("copilot"));
    }

    /// 自动回复的审计行：字段齐全，能看出发的是什么、结果如何。
    #[test]
    fn auto_reply_audit_line_has_fields() {
        let now = 1_000_000_u64;
        let line = auto_reply_audit_line(
            now,
            "opencode:ses-1",
            "opencode",
            "opencode/run",
            "我来补一下测试",
            "sent",
            "sent",
        );
        let audit: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(audit["sessionId"], "opencode:ses-1");
        assert_eq!(audit["provider"], "opencode");
        assert_eq!(audit["engine"], "opencode/run");
        assert_eq!(audit["text"], "我来补一下测试");
        assert_eq!(audit["outcome"], "sent");
        assert_eq!(audit["atMs"].as_u64(), Some(now));
    }

    /// 自动回复的端到端发送：往真实 OpenCode 会话发一条消息，确认它真的落进会话。
    /// 需要本机装有可用的 opencode（server 或 CLI），默认不跑：
    /// `cargo test --lib auto_reply_send_reaches_real_opencode -- --ignored --nocapture`
    #[test]
    #[ignore = "需要本机可用的 opencode 环境"]
    fn auto_reply_send_reaches_real_opencode() {
        // 找一个 scratch 目录下的会话，避免污染用户的真实工作会话。
        let db_path = opencode_db_path().expect("opencode db");
        let connection = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)
            .expect("open opencode db");
        let session_key: String = connection
            .query_row(
                "select id from session where directory like '%AgentWatcher%' order by time_updated desc limit 1",
                [],
                |row| row.get(0),
            )
            .expect("存在 scratch 会话");
        let session_id = format!("opencode:{session_key}");
        let marker = format!("auto-reply-e2e-{}", current_time_ms());

        auto_reply_send(&session_id, &marker).expect("自动回复发送应成功");

        // prompt_async 是异步的：发出去就返回 204，消息由 server 稍后落库。
        // 这里轮询等它出现，而不是发完立刻查。查询只按 marker 匹配，
        // 不限定会话——落库发生在另一个连接上，会话归属以 server 为准。
        let mut landed = false;
        for _ in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let Some(connection) = open_readonly_sqlite(&db_path, ZCODE_SQLITE_BUSY_TIMEOUT_MS)
            else {
                continue;
            };
            let count: i64 = connection
                .query_row(
                    "select count(*) from part where data like '%' || ?1 || '%'",
                    rusqlite::params![marker],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if count > 0 {
                landed = true;
                break;
            }
        }
        assert!(landed, "发送的消息应落进 opencode 会话");
    }

    #[test]
    fn zcode_send_resolves_exe_from_registry_string() {
        assert_eq!(
            parse_exe_from_command(r#""C:\Program Files\ZCode\ZCode.exe" -- "%1""#),
            Some(r"C:\Program Files\ZCode\ZCode.exe".to_string())
        );
        assert_eq!(
            parse_exe_from_command(r#"D:\ZCode\ZCode.exe -- "%1""#),
            Some(r"D:\ZCode\ZCode.exe".to_string())
        );
        assert_eq!(parse_exe_from_command(r#"" "%1""#), None);
        assert_eq!(parse_exe_from_command(""), None);
    }

    #[test]
    fn zcode_send_args_assemble() {
        let with_cwd = zcode_send_args(
            r"C:\ZCode\zcode.cjs",
            "sess_1",
            r"F:\proj",
            "继续修",
        );
        assert_eq!(
            with_cwd,
            vec![
                r"C:\ZCode\zcode.cjs".to_string(),
                "--resume".to_string(),
                "sess_1".to_string(),
                "--cwd".to_string(),
                r"F:\proj".to_string(),
                "-p".to_string(),
                "继续修".to_string(),
                "--json".to_string(),
            ]
        );
        let without_cwd = zcode_send_args(r"C:\ZCode\zcode.cjs", "sess_1", "  ", "继续");
        assert!(!without_cwd.contains(&"--cwd".to_string()));
        assert_eq!(without_cwd.last().unwrap(), "--json");
    }

    #[test]
    fn zcode_send_classifies_child_failure() {
        // 非零退出：错误信息要带上退出码。Windows 用 cmd，Unix 用 /bin/sh。
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "exit 2"]).env_remove("ELECTRON_RUN_AS_NODE");
            command
        } else {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg("exit 2");
            command
        };
        let error = run_child_with_timeout(&mut command, 10, "超时").unwrap_err();
        assert!(error.contains("退出码 2"), "actual: {error}");

        // 正常退出：成功。
        let mut ok_command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "exit 0"]);
            command
        } else {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg("exit 0");
            command
        };
        assert!(run_child_with_timeout(&mut ok_command, 10, "超时").is_ok());

        // 超时：长进程配 1 秒超时，要被杀掉并报超时。
        let mut slow_command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "ping -n 5 127.0.0.1 > nul"]);
            command
        } else {
            let mut command = std::process::Command::new("/bin/sh");
            command.arg("-c").arg("sleep 5");
            command
        };
        let timeout_error = run_child_with_timeout(&mut slow_command, 1, "子进程超时").unwrap_err();
        assert_eq!(timeout_error, "子进程超时");
    }

    #[test]
    fn zcode_auto_answer_audit_appends_to_disk() {
        let dir = std::env::temp_dir().join(format!("agentwatcher-audit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = auto_answer_audit_line(1, "zcode:s1", "选哪个？", &["A".to_string(), "B".to_string()], "A", "sent");
        let second = auto_answer_audit_line(2, "zcode:s1", "选哪个？", &["A".to_string(), "B".to_string()], "B", "failed");
        append_audit_line_in_dir(&dir, &first);
        append_audit_line_in_dir(&dir, &second);
        let content = std::fs::read_to_string(dir.join("audit.jsonl")).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        let parsed: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(parsed["chosen"], "B");
        assert_eq!(parsed["outcome"], "failed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- Antigravity provider 测试 ----------

    fn scan_options_antigravity_only() -> ScanOptions {
        ScanOptions {
            include_playground: None,
            max_sessions: None,
            active_window_days: None,
            hide_archived: None,
            include_copilot: Some(false),
            include_copilot_cli: Some(false),
            include_claude: Some(false),
            include_codex: Some(false),
            include_open_code: Some(false),
            include_zcode: Some(false),
            include_workbuddy: Some(false),
            include_antigravity: Some(true),
            include_chatgpt: Some(true),
            workspace_path_blacklist: None,
        }
    }

    // ---- protobuf 测试编码器（与生产解析器互为往返校验） ----

    fn agy_varint(value: u64) -> Vec<u8> {
        let mut value = value;
        let mut out = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                return out;
            }
        }
    }

    fn agy_field_bytes(field: u32, data: &[u8]) -> Vec<u8> {
        let mut out = agy_varint((u64::from(field) << 3) | 2);
        out.extend(agy_varint(data.len() as u64));
        out.extend_from_slice(data);
        out
    }

    fn agy_field_str(field: u32, text: &str) -> Vec<u8> {
        agy_field_bytes(field, text.as_bytes())
    }

    fn agy_field_u64(field: u32, value: u64) -> Vec<u8> {
        let mut out = agy_varint(u64::from(field) << 3);
        out.extend(agy_varint(value));
        out
    }

    /// 类型 14 用户轮：f5 时间戳 + f19.f2 正文。
    fn agy_user_step(text: &str, seconds: u64) -> Vec<u8> {
        let meta = [agy_field_u64(1, seconds), agy_field_u64(2, 0)].concat();
        [
            agy_field_u64(1, 14),
            agy_field_bytes(5, &meta),
            agy_field_bytes(19, &agy_field_str(2, text)),
        ]
        .concat()
    }

    /// 类型 15 模型轮：f5 时间戳 + f20（f3 文本段 × f7 工具调用）+ f9 用量。
    fn agy_model_step(
        texts: &[&str],
        tools: &[&str],
        tokens: Option<(u64, u64, u64, u64, u64)>,
        seconds: u64,
    ) -> Vec<u8> {
        let meta = [agy_field_u64(1, seconds), agy_field_u64(2, 0)].concat();
        let mut content = Vec::new();
        for text in texts {
            content.extend(agy_field_str(3, text));
        }
        for tool in tools {
            content.extend(agy_field_bytes(7, &agy_field_str(2, tool)));
        }
        let mut out = [
            agy_field_u64(1, 15),
            agy_field_bytes(5, &meta),
            agy_field_bytes(20, &content),
        ]
        .concat();
        if let Some((model, input, output, cached, thoughts)) = tokens {
            let usage = [
                agy_field_u64(1, model),
                agy_field_u64(2, input),
                agy_field_u64(3, output),
                agy_field_u64(5, cached),
                agy_field_u64(6, thoughts),
            ]
            .concat();
            out.extend(agy_field_bytes(9, &usage));
        }
        out
    }

    /// 类型 132 工具调用加结果：f5.f4.f2 工具名。
    fn agy_tool_result_step(name: &str) -> Vec<u8> {
        let call = agy_field_str(2, name);
        let meta = agy_field_bytes(4, &call);
        [agy_field_u64(1, 132), agy_field_bytes(5, &meta)].concat()
    }

    fn antigravity_memory_conversation() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table steps (
                    idx integer primary key,
                    step_type integer,
                    status integer,
                    has_subtrajectory integer,
                    metadata blob,
                    error_details blob,
                    permissions blob,
                    task_details blob,
                    render_info blob,
                    step_payload blob,
                    step_format integer
                )",
                [],
            )
            .unwrap();
        connection
    }

    fn agy_insert_step(connection: &Connection, step_type: i64, payload: &[u8]) {
        connection
            .execute(
                "insert into steps (step_type, step_payload) values (?1, ?2)",
                rusqlite::params![step_type, payload],
            )
            .unwrap();
    }

    fn antigravity_memory_summaries() -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute(
                "create table conversation_summaries (
                    conversation_id text primary key,
                    title text,
                    workspace_uris text,
                    status text,
                    killed numeric,
                    last_modified_time datetime,
                    step_count integer,
                    project_id text,
                    not_fully_idle numeric,
                    parent_conversation_id text default ''
                )",
                [],
            )
            .unwrap();
        connection
    }

    fn agy_insert_summary(
        connection: &Connection,
        id: &str,
        status: &str,
        killed: i64,
        parent: &str,
        modified: &str,
    ) {
        connection
            .execute(
                "insert into conversation_summaries \
                 (conversation_id, title, workspace_uris, status, killed, last_modified_time, \
                  step_count, parent_conversation_id) \
                 values (?1, 'V27 审查', '[\"file:///f%3A/AiProject/adt-scene-agent\"]', \
                         ?2, ?3, ?4, 10, ?5)",
                rusqlite::params![id, status, killed, modified, parent],
            )
            .unwrap();
    }

    fn agy_summary_row(id: &str, run_status: &str) -> AntigravitySummaryRow {
        AntigravitySummaryRow {
            conversation_id: id.to_string(),
            title: "V27 审查".to_string(),
            workspace_path: Some("f:/AiProject/adt-scene-agent".to_string()),
            run_status: run_status.to_string(),
            last_modified_ms: 0,
        }
    }

    #[test]
    fn antigravity_wire_roundtrip_varint() {
        for value in [0u64, 1, 127, 128, 300, 16_383, u64::MAX] {
            let encoded = agy_varint(value);
            let mut cursor = 0usize;
            assert_eq!(
                antigravity_wire_read_varint(&encoded, &mut cursor),
                Some(value)
            );
            assert_eq!(cursor, encoded.len());
        }
    }

    #[test]
    fn antigravity_parse_step_user_text() {
        let payload = agy_user_step("继续 review 那个方案", 1_795_398_370);
        let parsed = antigravity_parse_step_payload(&payload);
        assert_eq!(parsed.step_type, Some(14));
        assert_eq!(parsed.user_text.as_deref(), Some("继续 review 那个方案"));
        assert_eq!(parsed.content_ms, 1_795_398_370_000);
        assert!(parsed.model_text.is_none());
    }

    #[test]
    fn antigravity_parse_step_model_text_and_tools() {
        let payload = agy_model_step(
            &["我先看下文件。", "看完了。"],
            &["read_file", "ask_question"],
            Some((1402, 35_457, 97, 9_587, 26)),
            1_795_398_374,
        );
        let parsed = antigravity_parse_step_payload(&payload);
        assert_eq!(parsed.step_type, Some(15));
        assert_eq!(
            parsed.model_text.as_deref(),
            Some("我先看下文件。\n\n看完了。")
        );
        assert_eq!(
            parsed.tool_names,
            vec!["read_file".to_string(), "ask_question".to_string()]
        );
        assert!(parsed.ask_question_called);
        assert_eq!(parsed.token_input, Some(35_457));
        assert_eq!(parsed.token_output, Some(97));
        assert_eq!(parsed.token_cached, Some(9_587));
        assert_eq!(parsed.token_thoughts, Some(26));
        assert_eq!(parsed.model_enum, Some(1402));
    }

    #[test]
    fn antigravity_parse_step_tool_result_name() {
        let payload = agy_tool_result_step("edit_file");
        let parsed = antigravity_parse_step_payload(&payload);
        assert_eq!(parsed.step_type, Some(132));
        assert_eq!(parsed.tool_names, vec!["edit_file".to_string()]);
        assert!(parsed.user_text.is_none());
        assert!(parsed.model_text.is_none());
    }

    #[test]
    fn antigravity_workspace_uri_decoding() {
        assert_eq!(
            antigravity_decode_workspace_uri("file:///f%3A/AiProject/adt-scene-agent").as_deref(),
            Some("f:/AiProject/adt-scene-agent")
        );
        assert_eq!(antigravity_decode_workspace_uri("https://example.com/x"), None);
        assert_eq!(antigravity_decode_workspace_uri("file:///"), None);
    }

    #[test]
    fn antigravity_candidate_rows_filters_killed_and_children() {
        let connection = antigravity_memory_summaries();
        agy_insert_summary(
            &connection,
            "alive-1",
            "CASCADE_RUN_STATUS_IDLE",
            0,
            "",
            "2026-11-23 01:00:00.0000000+00:00",
        );
        agy_insert_summary(
            &connection,
            "killed-1",
            "CASCADE_RUN_STATUS_IDLE",
            1,
            "",
            "2026-11-23 01:30:00.0000000+00:00",
        );
        agy_insert_summary(
            &connection,
            "child-1",
            "CASCADE_RUN_STATUS_RUNNING",
            0,
            "alive-1",
            "2026-11-23 02:00:00.0000000+00:00",
        );
        agy_insert_summary(
            &connection,
            "alive-2",
            "CASCADE_RUN_STATUS_RUNNING",
            0,
            "",
            "2026-11-23 02:30:00.0000000+00:00",
        );
        let options = resolve_scan_options(Some(scan_options_antigravity_only()));
        let scan_time_ms = iso_timestamp_ms("2026-11-23 03:00:00.0000000+00:00").unwrap();
        let rows = antigravity_candidate_rows(&connection, &options, scan_time_ms);
        let ids: Vec<&str> = rows.iter().map(|row| row.conversation_id.as_str()).collect();
        // killed 与子会话被滤掉，按清单时间倒序。
        assert_eq!(ids, vec!["alive-2", "alive-1"]);
        assert_eq!(
            rows[0].workspace_path.as_deref(),
            Some("f:/AiProject/adt-scene-agent")
        );
    }

    #[test]
    fn antigravity_lookup_select_matches_shared_mapper() {
        // 回归锁：定向查询与候选查询共享行映射器，列清单错位会让
        // session show 对窗口外会话静默报 not found（评审黑盒实证过）。
        let connection = antigravity_memory_summaries();
        agy_insert_summary(
            &connection,
            "lookup-1",
            "CASCADE_RUN_STATUS_IDLE",
            0,
            "",
            "2026-11-23 01:00:00.0000000+00:00",
        );
        let lookup_sql = format!(
            "select {} from conversation_summaries where conversation_id = ?1",
            ANTIGRAVITY_SUMMARY_COLUMNS
        );
        let row = connection
            .prepare(&lookup_sql)
            .unwrap()
            .query_row(rusqlite::params!["lookup-1"], antigravity_summary_row_from_sql)
            .unwrap();
        assert_eq!(row.conversation_id, "lookup-1");
        assert_eq!(row.run_status, "CASCADE_RUN_STATUS_IDLE");
        assert!(row.last_modified_ms > 0);
        assert_eq!(
            row.workspace_path.as_deref(),
            Some("f:/AiProject/adt-scene-agent")
        );
    }

    #[test]
    fn antigravity_default_include_flag() {
        assert!(resolve_scan_options(None).include_antigravity);
        let options = ScanOptions {
            include_antigravity: Some(false),
            include_chatgpt: Some(false),
            ..scan_options_antigravity_only()
        };
        assert!(!resolve_scan_options(Some(options)).include_antigravity);
    }

    #[test]
    fn antigravity_status_running_within_window() {
        let scan_time_ms = 1_800_000_000_000u64;
        let options = resolve_scan_options(Some(scan_options_antigravity_only()));
        let tail = AntigravityTailSummary {
            latest_event_ms: scan_time_ms - 60_000,
            ..AntigravityTailSummary::default()
        };
        let session = read_antigravity_session_row(
            &agy_summary_row("run-1", "CASCADE_RUN_STATUS_RUNNING"),
            tail,
            None,
            scan_time_ms,
            &options,
        )
        .unwrap();
        assert_eq!(session.status, "running");
        assert_eq!(session.id, "antigravity:run-1");
        assert_eq!(session.provider, "antigravity");
        assert_eq!(session.provider_label, "AG");
    }

    #[test]
    fn antigravity_status_stale_running_is_idle() {
        // 状态列会滞留：429 配额停掉的会话仍标 RUNNING，超窗后按闲着处理。
        let scan_time_ms = 1_800_000_000_000u64;
        let options = resolve_scan_options(Some(scan_options_antigravity_only()));
        let tail = AntigravityTailSummary {
            latest_event_ms: scan_time_ms - 30 * 60_000,
            ..AntigravityTailSummary::default()
        };
        let session = read_antigravity_session_row(
            &agy_summary_row("stale-1", "CASCADE_RUN_STATUS_RUNNING"),
            tail,
            None,
            scan_time_ms,
            &options,
        )
        .unwrap();
        assert_eq!(session.status, "idle");
    }

    #[test]
    fn antigravity_status_ask_question_pending_is_waiting() {
        let scan_time_ms = 1_800_000_000_000u64;
        let options = resolve_scan_options(Some(scan_options_antigravity_only()));
        let tail = AntigravityTailSummary {
            latest_event_ms: scan_time_ms - 60_000,
            last_user_message: Some("帮我看看".to_string()),
            ask_question_pending: true,
            ..AntigravityTailSummary::default()
        };
        let session = read_antigravity_session_row(
            &agy_summary_row("wait-1", "CASCADE_RUN_STATUS_RUNNING"),
            tail,
            None,
            scan_time_ms,
            &options,
        )
        .unwrap();
        assert_eq!(session.status, "waiting");
        assert_eq!(session.last_user_message.as_deref(), Some("帮我看看"));
    }

    #[test]
    fn antigravity_tail_ask_question_pending() {
        let connection = antigravity_memory_conversation();
        agy_insert_step(&connection, 14, &agy_user_step("开始", 1_000));
        agy_insert_step(
            &connection,
            15,
            &agy_model_step(&["要选哪个"], &["ask_question"], None, 1_001),
        );
        let (tail, _) = antigravity_summarize_conversation(&connection).unwrap();
        assert!(tail.ask_question_pending);
        assert_eq!(tail.last_user_message.as_deref(), Some("开始"));
        assert_eq!(tail.last_ai_message.as_deref(), Some("要选哪个"));

        // 用户在 ask_question 之后又说了话：等回复解除。
        let connection = antigravity_memory_conversation();
        agy_insert_step(
            &connection,
            15,
            &agy_model_step(&["要选哪个"], &["ask_question"], None, 1_000),
        );
        agy_insert_step(&connection, 14, &agy_user_step("选 A", 1_001));
        let (tail, _) = antigravity_summarize_conversation(&connection).unwrap();
        assert!(!tail.ask_question_pending);
    }

    #[test]
    fn antigravity_usage_counts_and_tokens() {
        let connection = antigravity_memory_conversation();
        agy_insert_step(&connection, 14, &agy_user_step("第一问", 1_000));
        agy_insert_step(
            &connection,
            15,
            &agy_model_step(&["答一"], &["read_file"], Some((1402, 100, 10, 50, 5)), 1_010),
        );
        agy_insert_step(&connection, 132, &agy_tool_result_step("read_file"));
        agy_insert_step(&connection, 14, &agy_user_step("第二问", 2_000));
        agy_insert_step(
            &connection,
            15,
            &agy_model_step(&["答二"], &[], Some((1402, 200, 20, 80, 6)), 2_010),
        );
        let (tail, usage) = antigravity_summarize_conversation(&connection).unwrap();
        assert_eq!(usage.user_turns, 2);
        assert_eq!(usage.model_calls, 2);
        // 模型轮里的 read_file + 132 工具结果的 read_file。
        assert_eq!(usage.tool_calls, 2);
        assert_eq!(usage.token_input, 300);
        assert_eq!(usage.token_output, 30);
        assert_eq!(usage.token_cached, 130);
        assert_eq!(usage.token_thoughts, 11);
        assert_eq!(
            usage
                .top_tools
                .first()
                .map(|(name, count)| (name.as_str(), *count)),
            Some(("read_file", 2))
        );
        assert_eq!(tail.latest_event_ms, 2_010_000);
        let session_usage = antigravity_usage_to_session_usage(&usage).unwrap();
        assert_eq!(session_usage.total_input_tokens, Some(300));
        assert_eq!(session_usage.user_turns, Some(2));
        assert_eq!(session_usage.models, vec!["1402".to_string()]);
        assert!(session_usage.active_duration_ms.is_some());
    }

    #[test]
    fn antigravity_usage_degrades_when_no_steps() {
        let connection = antigravity_memory_conversation();
        let (_, usage) = antigravity_summarize_conversation(&connection).unwrap();
        assert_eq!(usage.user_turns, 0);
        assert!(antigravity_usage_to_session_usage(&usage).is_none());
    }

    #[test]
    fn antigravity_handoff_collect_and_render() {
        let connection = antigravity_memory_conversation();
        agy_insert_step(&connection, 14, &agy_user_step("交接前的问题", 1_000));
        agy_insert_step(
            &connection,
            15,
            &agy_model_step(&["交接前的回答"], &["edit_file"], None, 1_010),
        );
        let (messages, latest_ms) = antigravity_collect_handoff_messages(&connection).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(latest_ms, 1_010_000);
        let markdown = render_antigravity_handoff_markdown(
            "conv-1",
            Some("标题"),
            Some("F:/AiProject/x"),
            &messages,
        );
        assert!(markdown.contains("Session ID: conv-1"));
        assert!(markdown.contains("交接前的问题"));
        assert!(markdown.contains("交接前的回答"));
        assert!(markdown.contains("- tool call: edit_file"));
    }

    #[test]
    fn antigravity_package_summary_entry_layout() {
        let connection = antigravity_memory_summaries();
        agy_insert_summary(
            &connection,
            "conv-9",
            "CASCADE_RUN_STATUS_IDLE",
            0,
            "",
            "2026-11-23 01:00:00.0000000+00:00",
        );
        let entry = antigravity_package_summary_entry(
            &connection,
            Path::new(r"C:\home\.gemini\antigravity\conversation_summaries.db"),
            "conv-9",
        )
        .unwrap();
        assert_eq!(entry.zip_path, "raw/antigravity/conv-9-summary.json");
        match entry.payload {
            SessionPackagePayload::Bytes(bytes) => {
                let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(value["conversationId"], "conv-9");
                assert_eq!(value["status"], "CASCADE_RUN_STATUS_IDLE");
                assert_eq!(value["stepCount"], 10);
            }
            _ => panic!("expected generated bytes payload"),
        }
        assert!(antigravity_package_summary_entry(&connection, Path::new("x.db"), "missing").is_none());
    }

}
