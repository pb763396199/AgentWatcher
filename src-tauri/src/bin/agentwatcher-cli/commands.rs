// 命令编排层：解析好的参数 -> 复用 agentwatcher_lib 的扫描/用量/导出 -> 输出。

use crate::cli::ChromeTargetArgs;
use crate::output;
use agentwatcher_lib::web_chrome::bridge as web_chrome_bridge;
use agentwatcher_lib::web_flow::{
    web_flow_image, web_flow_status, web_flow_video, FlowImageModel, FlowImageRequest,
    FlowImageResolution, FlowMediaResult, FlowThinkLevel, FlowVideoModel, FlowVideoRequest,
    FlowVideoResolution,
};
use agentwatcher_lib::web_gemini::{
    web_gemini_ask, web_gemini_pack_dir, web_gemini_status, ChromeChannel, ChromeTargetOptions,
    PackDirOptions, WebGeminiAskRequest, WebGeminiMode, WebGeminiModel, WebGeminiThink,
};
use agentwatcher_lib::{
    codex_session_key, generate_suggestion_for_session_with, lookup_session_full_history,
    prepare_handoff_source_context_blocking, scan_sessions_blocking, session_usage_detail,
    suggestion_prompt_preview, AgentSession, CodexImagegenError, HandoffSourceContextRequest,
    ScanOptions, SuggestionEngine, SuggestionEngineOptions, SuggestionVia,
};
use std::io::Read;
use std::path::PathBuf;

/// 列表只暴露卡片级元数据；最后输入/输出等预览文本一律不进 list。
const LIST_KEYS: &[&str] = &[
    "id",
    "provider",
    "providerLabel",
    "title",
    "workspaceLabel",
    "workspacePath",
    "status",
    "timeLabel",
    "updatedMs",
    "messageCount",
    "branch",
    "usage",
];

fn scan_options(
    provider: &[String],
    limit: Option<usize>,
    active_days: Option<u64>,
    include_archived: bool,
    exclude_playground: bool,
) -> ScanOptions {
    let mut options = ScanOptions {
        max_sessions: limit,
        active_window_days: active_days,
        hide_archived: Some(!include_archived),
        include_playground: Some(!exclude_playground),
        include_copilot: None,
        include_copilot_cli: None,
        include_claude: None,
        include_codex: None,
        include_open_code: None,
        include_zcode: None,
        include_workbuddy: None,
        include_antigravity: None,
        workspace_path_blacklist: None,
    };
    if !provider.is_empty() {
        let selected: Vec<String> = provider
            .iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .collect();
        let picks = |name: &str| Some(selected.iter().any(|item| item == name));
        options.include_copilot = picks("copilot");
        options.include_copilot_cli = picks("copilot-cli");
        options.include_claude = picks("claude");
        options.include_codex = picks("codex");
        options.include_open_code = picks("opencode");
        options.include_zcode = picks("zcode");
        options.include_workbuddy = picks("workbuddy");
        options.include_antigravity = picks("antigravity");
    }
    options
}

fn serialize_session(session: &AgentSession) -> serde_json::Value {
    serde_json::to_value(session).expect("AgentSession always serializes")
}

fn project_list_item(session: &AgentSession) -> serde_json::Value {
    let full = serialize_session(session);
    let mut out = serde_json::Map::new();
    if let serde_json::Value::Object(map) = full {
        for key in LIST_KEYS {
            if let Some(value) = map.get(*key) {
                out.insert((*key).to_string(), value.clone());
            }
        }
    }
    serde_json::Value::Object(out)
}

fn truncate_chars(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let mut truncated: String = text.chars().take(width.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    }
}

pub fn session_list(
    provider: &[String],
    status: Option<&str>,
    workspace: Option<&str>,
    limit: Option<usize>,
    active_days: Option<u64>,
    include_archived: bool,
    exclude_playground: bool,
    no_cache: bool,
) {
    // 全历史模式是分钟级重扫描，走跨进程缓存把同参数并发/紧随调用合并为一次；
    // 默认活跃窗口扫描轻量，不碰缓存。
    let full_history = active_days == Some(0) || include_archived;
    // 投影项带一个内部键 `workspaceFallback`（session.workspace 原值），供
    // workspace 过滤在缓存命中后仍按原语义（workspacePath 优先、缺省回退）执行；
    // 输出前剥掉，保证命中缓存与真实扫描的输出逐字段等价。
    let project_with_fallback = |session: &AgentSession| {
        let mut item = project_list_item(session);
        if let serde_json::Value::Object(map) = &mut item {
            map.insert(
                "workspaceFallback".to_string(),
                serde_json::Value::String(session.workspace.clone()),
            );
        }
        item
    };
    let items: Vec<serde_json::Value> = if full_history && !no_cache {
        let key = crate::scan_cache::ScanCacheKey {
            provider: provider.to_vec(),
            limit,
            active_days,
            include_archived,
            exclude_playground,
        };
        let scanned = crate::scan_cache::cached_full_history_scan(&key, || {
            let sessions = scan_sessions_blocking(Some(scan_options(
                provider, limit, active_days, include_archived, exclude_playground,
            )));
            serde_json::Value::Array(sessions.iter().map(project_with_fallback).collect::<Vec<_>>())
        });
        // 缓存里存的是未过滤的全量投影；status/workspace 过滤在内存里做，不进缓存键。
        scanned
            .as_array()
            .cloned()
            .unwrap_or_default()
    } else {
        let sessions = scan_sessions_blocking(Some(scan_options(
            provider, limit, active_days, include_archived, exclude_playground,
        )));
        sessions.iter().map(project_with_fallback).collect::<Vec<_>>()
    };
    let filtered = items
        .iter()
        .filter(|item| {
            status
                .map(|wanted| {
                    item.get("status")
                        .and_then(|value| value.as_str())
                        .map(|value| value.eq_ignore_ascii_case(wanted.trim()))
                        .unwrap_or(false)
                })
                .unwrap_or(true)
        })
        .filter(|item| {
            workspace
                .map(|wanted| {
                    let wanted = wanted.trim();
                    item.get("workspacePath")
                        .and_then(|value| value.as_str())
                        .map(|value| value.trim().eq_ignore_ascii_case(wanted))
                        .or_else(|| {
                            item.get("workspaceFallback")
                                .and_then(|value| value.as_str())
                                .map(|value| value.trim().eq_ignore_ascii_case(wanted))
                        })
                        .unwrap_or(false)
                })
                .unwrap_or(true)
        })
        .collect::<Vec<&serde_json::Value>>();

    let data = serde_json::json!({
        "sessions": filtered
            .iter()
            .map(|item| {
                let mut clean = (*item).clone();
                if let serde_json::Value::Object(map) = &mut clean {
                    map.remove("workspaceFallback");
                }
                clean
            })
            .collect::<Vec<_>>(),
        "total": filtered.len(),
    });

    let mut human = String::new();
    human.push_str(&format!(
        "{:<9}{:<13}{:<18}{:<40}{}\n",
        "STATUS", "PROVIDER", "TIME", "TITLE", "WORKSPACE"
    ));
    for item in &filtered {
        let field = |name: &str| item.get(name).and_then(|value| value.as_str()).unwrap_or("");
        let title = truncate_chars(field("title"), 38);
        let workspace = truncate_chars(
            item.get("workspacePath")
                .and_then(|value| value.as_str())
                .or_else(|| item.get("workspaceFallback").and_then(|value| value.as_str()))
                .unwrap_or(""),
            38,
        );
        human.push_str(&format!(
            "{:<9}{:<13}{:<18}{:<40}{}\n",
            field("status"),
            field("provider"),
            field("timeLabel"),
            title,
            workspace
        ));
    }

    output::finish_success("session list", data, Some(human));
}

/// 把调用方顺手粘来的 Codex 会话 ID 归一化成 `codex:<uuid>`：
/// `codex://threads/<uuid>`（Codex 桌面端的跳转深链）与裸 UUID（suggest 链路同口径）
/// 都收敛，其余形态原样返回。session show / session usage / handoff export 共用，
/// 让 find_session 与 session_usage_detail 两条解析路拿到同一规范形态。
/// 裸 UUID 先按 Codex 解释；不命中时 find_session 末尾会按自然键跨 provider 兜底（2026-11-24 用户拍板）。
/// 注意 codex_session_key 对「任何以 UUID 结尾的串」都放行（如别家应用的 URL），
/// 这里先限定三种明确形态再交它做形状校验，不把无关串吸进 codex 命名空间。
fn normalize_lookup_id(id: &str) -> String {
    let trimmed = id.trim();
    let codex_shaped = trimmed.starts_with("codex://threads/")
        || trimmed.starts_with("codex:")
        // 裸 UUID 不含 ':' 与 '/'；含任一的是别的 provider 或 URL，原样放行。
        || (!trimmed.contains(':') && !trimmed.contains('/'));
    if !codex_shaped {
        return trimmed.to_string();
    }
    match codex_session_key(trimmed) {
        Some(uuid) => format!("codex:{uuid}"),
        None => trimmed.to_string(),
    }
}

fn find_session(id: &str) -> Option<AgentSession> {
    let trimmed = id.trim();
    // id 形如 provider:key：先按该 provider 窄扫描。显式点名查询不该跟全量扫描
    // 抢共享 JSONL 用量预算——扫描顺序靠后的 provider（如 workbuddy）在全量模式下
    // 可能被前面的 provider 把预算花光，拿到没有 usage 的会话。
    if let Some((provider, _)) = trimmed.split_once(':') {
        if KNOWN_PROVIDERS.contains(&provider) {
            if let Some(session) = scan_sessions_blocking(Some(ScanOptions {
                include_copilot: Some(provider == "copilot"),
                include_copilot_cli: Some(provider == "copilot-cli"),
                include_claude: Some(provider == "claude"),
                include_codex: Some(provider == "codex"),
                include_open_code: Some(provider == "opencode"),
                include_zcode: Some(provider == "zcode"),
                include_workbuddy: Some(provider == "workbuddy"),
                include_antigravity: Some(provider == "antigravity"),
                ..scan_options(&[], None, None, false, false)
            }))
            .into_iter()
            .find(|session| session.id == trimmed)
            {
                return Some(session);
            }
        }
    }
    let default_sessions = scan_sessions_blocking(None);
    if let Some(session) = default_sessions
        .iter()
        .find(|session| session.id == trimmed)
    {
        return Some(session.clone());
    }
    // 默认参数查不到：会话可能已归档或在 30 天窗口外，定向兜底再查一次。
    if let Some(session) = lookup_session_full_history(trimmed) {
        return Some(session);
    }
    // 自然键兜底（用户拍板 2026-11-24）：裸 UUID 按 Codex 解释、带前缀定向查都落空时，
    // 按「去掉 provider: 前缀的自然键」继续找，返回会话的 id 自带真实 provider 前缀。
    // 两档：① 复用上面的默认窗口扫描（近 7 天，覆盖刚聊过的会话，零额外扫描）；
    // ② SQLite 系 provider 逐个按 <provider>:<key> 走各自的定向全历史查找（索引直查，
    // 覆盖更早的会话）。copilot/claude 的窗口外会话不在此档——自然键是长 UUID 极少被
    // 裸引，需要时用带前缀 ID 或 session list --active-days 0。
    let natural_key = trimmed
        .split_once(':')
        .map(|(_, key)| key)
        .unwrap_or(trimmed);
    if natural_key.is_empty() || natural_key.contains(':') {
        return None;
    }
    if let Some(session) = default_sessions.iter().find(|session| {
        session
            .id
            .split_once(':')
            .map(|(_, natural)| natural == natural_key)
            .unwrap_or(false)
    }) {
        return Some(session.clone());
    }
    for provider in ["zcode", "opencode", "workbuddy", "antigravity", "codex"] {
        if let Some(session) = lookup_session_full_history(&format!("{provider}:{natural_key}")) {
            return Some(session);
        }
    }
    None
}

/// id 前缀里认识的 provider 名单；不认识的前缀直接走全量扫描与兜底。
const KNOWN_PROVIDERS: &[&str] = &[
    "copilot",
    "copilot-cli",
    "claude",
    "codex",
    "opencode",
    "zcode",
    "workbuddy",
    "antigravity",
];

fn handoff_request_for(session: &AgentSession) -> HandoffSourceContextRequest {
    HandoffSourceContextRequest {
        id: Some(session.id.clone()),
        provider: Some(session.provider.clone()),
        workspace_path: session.workspace_path.clone(),
        session_path: session.session_path.clone(),
        session_resource: session.session_resource.clone(),
        title: Some(session.title.clone()),
    }
}

fn render_session_human(session: &AgentSession) -> String {
    let value = serialize_session(session);
    let mut lines = Vec::new();
    let ordered = [
        "id",
        "provider",
        "title",
        "status",
        "workspaceLabel",
        "workspacePath",
        "timeLabel",
        "messageCount",
        "branch",
        "lastUserMessage",
        "lastAiMessage",
    ];
    for key in ordered {
        if let Some(text) = value.get(key).and_then(|item| item.as_str()) {
            lines.push(format!("{key}: {text}"));
        }
    }
    format!("{}\n", lines.join("\n"))
}

pub fn session_show(id: &str, content: bool) {
    let lookup = normalize_lookup_id(id);
    let Some(session) = find_session(&lookup) else {
        output::finish_failure(
            "session show",
            "session_not_found",
            format!("找不到会话 {id}：已按 provider 前缀精确查并按自然键跨 provider 兜底；先跑 session list 拿有效 ID（形如 antigravity:<id>）"),
        );
    };
    let mut data = serde_json::json!({ "session": serialize_session(&session) });
    if content {
        data["content"] = content_block_for(&session);
    }
    output::finish_success("session show", data, Some(render_session_human(&session)));
}

fn content_block_for(session: &AgentSession) -> serde_json::Value {
    let provider = session.provider.as_str();
    if provider == "opencode" || provider == "zcode" || provider == "antigravity" {
        let request = handoff_request_for(session);
        return match prepare_handoff_source_context_blocking(request) {
            Ok(context) => serde_json::to_value(&context).expect("context always serializes"),
            Err(message) => serde_json::json!({ "warning": message }),
        };
    }
    // Codex 归档的 .zst 对调用方不可读，--content 给解压后的 JSONL 副本。
    if let Some(path) = session.session_path.as_deref() {
        if path.to_ascii_lowercase().ends_with(".zst") {
            return match agentwatcher_lib::export_codex_zst_transcript(path) {
                Ok(decompressed) => serde_json::json!({
                    "rawSessionPath": decompressed,
                    "rawSessionArchive": path,
                }),
                Err(message) => serde_json::json!({
                    "rawSessionPath": path,
                    "warning": format!("解压归档失败：{message}"),
                }),
            };
        }
    }
    serde_json::json!({ "rawSessionPath": session.session_path })
}

pub fn session_usage(id: &str) {
    let lookup = normalize_lookup_id(id);
    if find_session(&lookup).is_none() {
        output::finish_failure(
            "session usage",
            "session_not_found",
            format!("找不到会话 {id}：已按 provider 前缀精确查并按自然键跨 provider 兜底；先跑 session list 拿有效 ID（形如 antigravity:<id>）"),
        );
    }
    let detail = session_usage_detail(lookup);
    let value = serde_json::to_value(&detail).expect("usage detail always serializes");
    let mut human = String::new();
    for key in ["totalInputTokens", "totalOutputTokens", "userTurns", "toolCalls"] {
        if let Some(number) = value.get("usage").and_then(|usage| usage.get(key)) {
            if !number.is_null() {
                human.push_str(&format!("{key}: {number}\n"));
            }
        }
    }
    output::finish_success("session usage", value, Some(human));
}

pub fn handoff_export(id: &str) {
    let lookup = normalize_lookup_id(id);
    let Some(session) = find_session(&lookup) else {
        output::finish_failure(
            "handoff export",
            "session_not_found",
            format!("找不到会话 {id}：已按 provider 前缀精确查并按自然键跨 provider 兜底；先跑 session list 拿有效 ID（形如 antigravity:<id>）"),
        );
    };
    let request = handoff_request_for(&session);
    match prepare_handoff_source_context_blocking(request) {
        Ok(mut context) => {
            // zst 归档换成解压副本路径，接续方才能读到内容；原始归档路径留在 CLI 层换，GUI 不受影响。
            if let Some(path) = context.primary_source_file.clone() {
                if path.to_ascii_lowercase().ends_with(".zst") {
                    if let Ok(decompressed) = agentwatcher_lib::export_codex_zst_transcript(&path) {
                        context.primary_source_file = Some(decompressed);
                    }
                }
            }
            let human = context
                .primary_source_file
                .as_deref()
                .map(|path| format!("exported: {path}\n"))
                .unwrap_or_else(|| "exported: (no source file)\n".to_string());
            let data = serde_json::to_value(&context).expect("context always serializes");
            output::finish_success("handoff export", data, Some(human));
        }
        Err(message) => output::finish_failure("handoff export", "export_failed", message),
    }
}

/// 建议生成：按会话所属 agent 路由，未接线的 provider 明确报错而不是静默空结果。
pub fn suggest_generate(
    id: &str,
    avoid: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    timeout_secs: Option<u64>,
    engine: Option<&str>,
    via: Option<&str>,
    session_path: Option<&str>,
) {
    let via = match via {
        Some(value) => SuggestionVia::parse(value).unwrap_or_else(|| {
            output::finish_failure(
                "suggest generate",
                "invalid_argument",
                format!("未知引擎归属 {value}，可选 session / codex"),
            )
        }),
        None => SuggestionVia::Session,
    };
    // 跨引擎时任意 provider 都可以尝试（上下文从转写里抽），
    // 读不到就由后端明确返回失败，不在 CLI 层按前缀拦掉。
    let is_supported = via == SuggestionVia::Codex
        || id.starts_with("codex:")
        || id.starts_with("codex://")
        || id.starts_with("zcode:")
        || id.starts_with("workbuddy:")
        || id.starts_with("opencode:");
    if !is_supported {
        output::finish_failure(
            "suggest generate",
            "unsupported_provider",
            format!(
                "会话 {id} 的 agent 未接线，目前只支持 codex / zcode / workbuddy / opencode；其他 agent 可加 --via codex"
            ),
        );
    }
    let engine = match engine {
        Some(value) => SuggestionEngine::parse(value).unwrap_or_else(|| {
            output::finish_failure(
                "suggest generate",
                "invalid_argument",
                format!("未知引擎 {value}，可选 auto / sample / exec"),
            )
        }),
        None => SuggestionEngine::Auto,
    };
    let options = SuggestionEngineOptions {
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        timeout_secs,
        engine,
        via,
        transcript_path: session_path.map(str::to_string),
    };
    // sample 继承 fork 出的父线程配置，模型与档位不由 CLI 决定。
    // 显式指定时要说明清楚，否则会误以为改档生效了。
    if engine == SuggestionEngine::Sample && (model.is_some() || effort.is_some()) {
        eprintln!(
            "提示：--engine sample 继承会话本身的模型与档位，--model / --effort 对它不生效；需要指定档位请用 --engine exec"
        );
    }
    match generate_suggestion_for_session_with(id, avoid, &options) {
        Some(suggestion) => {
            let data = serde_json::to_value(&suggestion).expect("suggestion always serializes");
            let human = format!("{}\n", suggestion.text);
            output::finish_success("suggest generate", data, Some(human));
        }
        None => output::finish_failure(
            "suggest generate",
            "generation_failed",
            "建议生成失败：可能是会话文件不存在、资格校验未通过、引擎超时或输出无法解析；stderr 里有分类日志".to_string(),
        ),
    }
}

/// 经 Codex 原生通道生图：复用 lib 的 generate_image_via_codex（提示词双来源、
/// 产物搬运都在 lib 侧），CLI 只做参数校验、错误码映射与信封收尾。
pub fn imagegen_generate(prompt: &str, out: Option<&str>, timeout_secs: Option<u64>) {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        output::finish_failure(
            "imagegen generate",
            "invalid_argument",
            "提示词为空：给一段非空的图片描述".to_string(),
        );
    }
    let out_path = out.map(std::path::PathBuf::from);
    match agentwatcher_lib::generate_image_via_codex(trimmed, out_path.as_deref(), timeout_secs) {
        Ok(outcome) => {
            let data = serde_json::json!({
                "engine": "codex/imagegen",
                "outputPath": outcome.output_path.to_string_lossy(),
                "sourcePath": outcome.source_path.to_string_lossy(),
                "promptSource": outcome.prompt_source,
                "threadId": outcome.thread_id,
                "elapsedMs": outcome.elapsed_ms,
                "tokenUsage": match outcome.token_usage {
                    Some(usage) => serde_json::json!({
                        "inputTokens": usage.input_tokens,
                        "cachedInputTokens": usage.cached_input_tokens,
                        "outputTokens": usage.output_tokens,
                    }),
                    None => serde_json::Value::Null,
                },
                "prompt": trimmed,
            });
            let human = format!(
                "已生成：{}（引擎 codex/imagegen，模板 {}，耗时 {} ms）\n",
                outcome.output_path.to_string_lossy(),
                outcome.prompt_source,
                outcome.elapsed_ms
            );
            output::finish_success("imagegen generate", data, Some(human));
        }
        Err(error) => {
            let (code, message) = match &error {
                CodexImagegenError::CodexUnavailable => (
                    "codex_unavailable",
                    "找不到 codex CLI（需要 %APPDATA%\\npm\\node_modules\\@openai\\codex）或 node；装好并登录 Codex 后重试".to_string(),
                ),
                CodexImagegenError::Timeout { secs } => (
                    "codex_timeout",
                    format!(
                        "生图超时（{secs} 秒）：可用 --timeout 调大重试；若反复超时，先在终端跑一次 codex 确认登录态与网络（未登录有时表现为静默挂起而非立即报错）"
                    ),
                ),
                CodexImagegenError::AuthFailed => (
                    "codex_auth_failed",
                    "Codex 未登录或登录态失效：先在终端跑一次 codex 登录".to_string(),
                ),
                CodexImagegenError::GenerationFailed { detail } => {
                    eprintln!("imagegen: {detail}");
                    ("generation_failed", "生图失败：可能是编排模型没调起 image_gen 工具、产物缺失或 Codex 服务端错误；stderr 有分类日志".to_string())
                }
            };
            output::finish_failure("imagegen generate", code, message);
        }
    }
}

/// 只出提示词不调模型，便于核对 v5 契约与上下文。
pub fn suggest_prompt(id: &str) {
    match suggestion_prompt_preview(id) {
        Ok(preview) => {
            let human = format!("{}\n", preview.prompt);
            let data = serde_json::to_value(&preview).expect("preview always serializes");
            output::finish_success("suggest prompt", data, Some(human));
        }
        Err(message) => output::finish_failure("suggest prompt", "preview_failed", message),
    }
}

pub struct GeminiAskCliArgs {
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    pub files: Vec<String>,
    pub dir: Option<String>,
    pub model: String,
    pub think: Option<String>,
    pub mode: String,
    pub temporary: bool,
    pub conversation: Option<String>,
    pub out: Option<String>,
    pub stdout_content: bool,
    pub timeout: Option<u64>,
    pub stall_timeout: Option<u64>,
    pub keep_tab: bool,
    pub allow_secrets: bool,
    pub chrome: ChromeTargetArgs,
}

fn build_chrome_target(command: &str, args: &ChromeTargetArgs) -> ChromeTargetOptions {
    let parsed_channel = match args.channel.as_deref() {
        Some(raw) => match ChromeChannel::parse(raw) {
            Ok(ch) => Some(ch),
            Err(err) => output::finish_failure(command, err.code(), err.message()),
        },
        None => None,
    };
    ChromeTargetOptions {
        ws_endpoint: args.ws_endpoint.clone(),
        browser_url: args.browser_url.clone(),
        user_data_dir: args.user_data_dir.clone(),
        channel: parsed_channel,
    }
}

pub fn gemini_connect(timeout: Option<u64>, chrome: &ChromeTargetArgs) {
    chrome_bridge_connect("gemini connect", timeout, chrome);
}

pub fn gemini_disconnect() {
    chrome_bridge_disconnect("gemini disconnect");
}

pub fn flow_connect(timeout: Option<u64>, chrome: &ChromeTargetArgs) {
    chrome_bridge_connect("flow connect", timeout, chrome);
}

pub fn flow_disconnect() {
    chrome_bridge_disconnect("flow disconnect");
}

fn chrome_bridge_connect(command: &str, timeout: Option<u64>, chrome: &ChromeTargetArgs) {
    let target = build_chrome_target(command, chrome);
    match web_chrome_bridge::connect_bridge(&target, timeout) {
        Ok(res) => {
            let human = format!(
                "Chrome 共享桥接已就绪（pid={}，端口 {}，{}，{}，Gemini 标签页 {} 个，Flow 标签页 {} 个）\n",
                res.pid,
                res.port,
                if res.already_running {
                    "复用现有连接"
                } else {
                    "新建常驻连接"
                },
                res.chrome_version.as_deref().unwrap_or("unknown"),
                res.gemini_tab_count,
                res.flow_tab_count
            );
            let data = serde_json::to_value(&res).expect("connect result serializes");
            output::finish_success(command, data, Some(human));
        }
        Err(err) => output::finish_failure(command, err.code(), err.message()),
    }
}

fn chrome_bridge_disconnect(command: &str) {
    match web_chrome_bridge::disconnect_bridge() {
        Ok(res) => {
            let human = if res.was_running {
                format!(
                    "已断开 Chrome 共享常驻桥接（pid={}）\n",
                    res.pid.map(|p| p.to_string()).unwrap_or_default()
                )
            } else {
                "Chrome 共享常驻桥接未在运行\n".to_string()
            };
            let data = serde_json::to_value(&res).expect("disconnect result serializes");
            output::finish_success(command, data, Some(human));
        }
        Err(err) => output::finish_failure(command, err.code(), err.message()),
    }
}

pub fn gemini_bridge_daemon(
    ready_file: Option<&str>,
    timeout: Option<u64>,
    chrome: &ChromeTargetArgs,
) {
    let target = build_chrome_target("gemini bridge", chrome);
    let ready = ready_file.map(PathBuf::from);
    if web_chrome_bridge::run_bridge_daemon(&target, ready.as_deref(), timeout).is_err() {
        std::process::exit(1);
    }
}

pub fn gemini_status(chrome: &ChromeTargetArgs) {
    let target = build_chrome_target("gemini status", chrome);
    match web_gemini_status(&target) {
        Ok(status) => {
            let mut human = format!(
                "Chrome 已连通（{}，{}），检测到 {} 个 Gemini 标签页\n",
                status.chrome_version.as_deref().unwrap_or("unknown"),
                status.endpoint_source,
                status.gemini_tabs.len()
            );
            for tab in &status.gemini_tabs {
                human.push_str(&format!(
                    "- [{}] {} | loggedIn={} | generating={} | {}\n",
                    tab.model_label.as_deref().unwrap_or("-"),
                    tab.url,
                    tab.logged_in,
                    tab.is_generating,
                    tab.title
                ));
            }
            let data = serde_json::to_value(&status).expect("status serializes");
            output::finish_success("gemini status", data, Some(human));
        }
        Err(err) => output::finish_failure("gemini status", err.code(), err.message()),
    }
}

pub fn gemini_usage(days: u64) {
    let summary = agentwatcher_lib::web_chrome::ledger::summarize_usage(Some("gemini-web"), days);
    let window_label = if days == 0 {
        "全历史".to_string()
    } else {
        format!("最近 {days} 天")
    };
    let mut human = format!(
        "Gemini 网页端用量账本（{window_label}）：共 {} 次（成功 {}，失败 {}）\n",
        summary.gemini.total_requests, summary.gemini.succeeded, summary.gemini.failed
    );
    if !summary.gemini.by_model.is_empty() {
        let models: Vec<String> = summary
            .gemini
            .by_model
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        human.push_str(&format!("模型分布：{}\n", models.join(" / ")));
    }
    if !summary.gemini.by_mode.is_empty() {
        let modes: Vec<String> = summary
            .gemini
            .by_mode
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        human.push_str(&format!("模式分布：{}\n", modes.join(" / ")));
    }
    human.push_str(&format!(
        "吞吐估算：上传 {} 字节，产出 {} 字，估算输入 {} tokens，估算输出 {} tokens，替主控省下约 {} 本地 tokens\n",
        summary.gemini.uploaded_bytes,
        summary.gemini.output_chars,
        summary.gemini.estimated_input_tokens,
        summary.gemini.estimated_output_tokens,
        summary.gemini.estimated_saved_local_tokens
    ));
    if let Some(ref gq) = summary.quota.gemini {
        if let Some(ref warn) = gq.last_limit_warning {
            human.push_str(&format!("最近限额提醒：{warn}\n"));
        }
    }
    human.push_str(&format!("说明：{}\n", summary.gemini.quota_note));
    let data = serde_json::to_value(&summary).expect("gemini usage serializes");
    output::finish_success("gemini usage", data, Some(human));
}

pub fn gemini_pack(
    dir: &str,
    out_dir: Option<&str>,
    max_mb: Option<usize>,
    allow_secrets: bool,
) {
    let max_volume_bytes = max_mb.map(|mb| mb.saturating_mul(1024 * 1024));
    match web_gemini_pack_dir(&PackDirOptions {
        dir: PathBuf::from(dir),
        out_dir: out_dir.map(PathBuf::from),
        max_volume_bytes,
        allow_secrets,
    }) {
        Ok(packed) => {
            let mut human = format!(
                "已打包 {}（方式 {}，{} 个源码文件，跳过 {} 个，共 {} 字节 → {} 个分卷）\n",
                packed.root_dir.display(),
                packed.source_mode,
                packed.included_files,
                packed.skipped_files,
                packed.total_bundle_bytes,
                packed.bundle_paths.len()
            );
            for path in &packed.bundle_paths {
                human.push_str(&format!("- {}\n", path.display()));
            }
            let data = serde_json::to_value(&packed).expect("pack result serializes");
            output::finish_success("gemini pack", data, Some(human));
        }
        Err(err) => output::finish_failure("gemini pack", err.code(), err.message()),
    }
}

fn resolve_prompt_input(
    command: &str,
    prompt: Option<&str>,
    prompt_file: Option<&str>,
) -> String {
    let prompt_text = match (prompt, prompt_file) {
        (Some(_), Some(_)) => output::finish_failure(
            command,
            "invalid_argument",
            "位置参数 prompt 与 --prompt-file 不能同时提供，请二选一".to_string(),
        ),
        (Some(inline), None) => inline.to_string(),
        (None, Some("-")) => {
            let mut buf = String::new();
            if let Err(err) = std::io::stdin().read_to_string(&mut buf) {
                output::finish_failure(
                    command,
                    "io_error",
                    format!("从 stdin 读取提示词失败：{err}"),
                );
            }
            buf
        }
        (None, Some(path)) => match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => output::finish_failure(
                command,
                "invalid_argument",
                format!("读取 --prompt-file ({path}) 失败：{err}"),
            ),
        },
        (None, None) => output::finish_failure(
            command,
            "invalid_argument",
            "缺少提示词：请传入位置参数 prompt 或指定 --prompt-file <路径或->".to_string(),
        ),
    };
    if prompt_text.trim().is_empty() {
        output::finish_failure(
            command,
            "invalid_argument",
            "提示词为空：请提供非空提示词".to_string(),
        );
    }
    prompt_text
}

pub fn gemini_ask(args: GeminiAskCliArgs) {
    let prompt_text = resolve_prompt_input(
        "gemini ask",
        args.prompt.as_deref(),
        args.prompt_file.as_deref(),
    );

    let model = match WebGeminiModel::parse(&args.model) {
        Ok(m) => m,
        Err(err) => output::finish_failure("gemini ask", err.code(), err.message()),
    };
    let think = match args.think.as_deref() {
        Some(raw) => match WebGeminiThink::parse(raw) {
            Ok(t) => Some(t),
            Err(err) => output::finish_failure("gemini ask", err.code(), err.message()),
        },
        None => None,
    };
    let mode = match WebGeminiMode::parse(&args.mode) {
        Ok(m) => m,
        Err(err) => output::finish_failure("gemini ask", err.code(), err.message()),
    };
    let chrome = build_chrome_target("gemini ask", &args.chrome);

    let request = WebGeminiAskRequest {
        prompt: prompt_text,
        files: args.files.into_iter().map(PathBuf::from).collect(),
        dir: args.dir.map(PathBuf::from),
        model,
        think,
        mode,
        temporary: args.temporary,
        conversation: args.conversation,
        out: args.out.map(PathBuf::from),
        timeout_secs: args.timeout,
        stall_timeout_secs: args.stall_timeout,
        keep_tab: args.keep_tab,
        allow_secrets: args.allow_secrets,
        chrome,
    };

    match web_gemini_ask(&request, args.stdout_content) {
        Ok(result) => {
            let mut human = format!(
                "已落盘：{}（{} 字 / {} 行，耗时 {} ms，抓取 {}）\n对话链接：{}\n",
                result.output_path.display(),
                result.char_count,
                result.line_count,
                result.elapsed_ms,
                result.capture_method,
                result.conversation_url
            );
            if !result.headings.is_empty() {
                human.push_str("目录摘要：\n");
                for h in &result.headings {
                    human.push_str(&format!("- {h}\n"));
                }
            }
            if let Some(content) = &result.content {
                human.push_str("\n---\n");
                human.push_str(content);
                if !content.ends_with('\n') {
                    human.push('\n');
                }
            }
            let data = serde_json::to_value(&result).expect("ask result serializes");
            output::finish_success("gemini ask", data, Some(human));
        }
        Err(err) => output::finish_failure("gemini ask", err.code(), err.message()),
    }
}

pub struct FlowImageCliArgs {
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    pub refs: Vec<String>,
    pub model: String,
    pub aspect: String,
    pub resolution: String,
    pub think: Option<String>,
    pub count: u8,
    pub project: Option<String>,
    pub account: Option<u32>,
    pub out: Option<String>,
    pub max_credits: Option<u32>,
    pub dry_run: bool,
    pub timeout: Option<u64>,
    pub keep_tab: bool,
    pub chrome: ChromeTargetArgs,
}

pub struct FlowVideoCliArgs {
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    pub first_frame: Option<String>,
    pub last_frame: Option<String>,
    pub refs: Vec<String>,
    pub model: String,
    pub aspect: String,
    pub resolution: String,
    pub count: u8,
    pub project: Option<String>,
    pub account: Option<u32>,
    pub out: Option<String>,
    pub max_credits: Option<u32>,
    pub dry_run: bool,
    pub timeout: Option<u64>,
    pub keep_tab: bool,
    pub chrome: ChromeTargetArgs,
}

pub fn flow_status(account: Option<u32>, chrome: &ChromeTargetArgs) {
    let target = build_chrome_target("flow status", chrome);
    match web_flow_status(&target, account) {
        Ok(status) => {
            let mut human = format!(
                "Chrome 已连通（{}，{}），首选账号 /u/{}/，检测到 {} 个 Google Flow 标签页\n",
                status.chrome_version.as_deref().unwrap_or("unknown"),
                status.endpoint_source,
                status
                    .preferred_account
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "auto".to_string()),
                status.flow_tabs.len()
            );
            if let Some(ref default_proj) = status.default_project_url {
                human.push_str(&format!("默认复用项目：{default_proj}\n"));
            }
            if let Some(ref q) = status.cached_quota {
                let credits = q
                    .credits_remaining
                    .map(|c| format!("{c} 点数"))
                    .unwrap_or_else(|| "未知".to_string());
                let reset = q.credits_reset_text.as_deref().unwrap_or("-");
                human.push_str(&format!(
                    "官方点数快照：[{} | {} | {}]\n",
                    q.plan_tier.as_deref().unwrap_or("-"),
                    credits,
                    reset
                ));
            }
            for tab in &status.flow_tabs {
                let credits = tab
                    .credits_remaining
                    .map(|c| format!("{c} credits"))
                    .unwrap_or_else(|| "-".to_string());
                human.push_str(&format!(
                    "- [{} | {}] {} | loggedIn={} | generating={} | {}\n",
                    tab.plan_tier.as_deref().unwrap_or("-"),
                    credits,
                    tab.url,
                    tab.logged_in,
                    tab.is_generating,
                    tab.title
                ));
            }
            let data = serde_json::to_value(&status).expect("flow status serializes");
            output::finish_success("flow status", data, Some(human));
        }
        Err(err) => output::finish_failure("flow status", err.code(), err.message()),
    }
}

pub fn flow_usage(days: u64) {
    let summary = agentwatcher_lib::web_chrome::ledger::summarize_usage(Some("google-flow"), days);
    let window_label = if days == 0 {
        "全历史".to_string()
    } else {
        format!("最近 {days} 天")
    };
    let mut human = format!(
        "Google Flow 用量与点数账本（{window_label}）：共 {} 次（成功 {}，失败 {}）\n",
        summary.flow.total_requests, summary.flow.succeeded, summary.flow.failed
    );
    if let Some(ref fq) = summary.quota.flow {
        let credits = fq
            .credits_remaining
            .map(|c| format!("{c} 点数"))
            .unwrap_or_else(|| "未知".to_string());
        let reset = fq.credits_reset_text.as_deref().unwrap_or("-");
        human.push_str(&format!(
            "官方点数池快照：套餐 {} | 剩余 {} | {}\n",
            fq.plan_tier.as_deref().unwrap_or("-"),
            credits,
            reset
        ));
    } else {
        human.push_str("官方点数池快照：尚无记录（先跑一次 flow status 或在 Flow 项目页生成一次即可捕获精确剩余点数）\n");
    }
    human.push_str(&format!(
        "产出汇总：图片 {} 张，视频 {} 条，0 点数免费生成 {} 次，预估消耗 {} 点数，实测净扣 {} 点数，总落盘 {} 字节\n",
        summary.flow.image_outputs,
        summary.flow.video_outputs,
        summary.flow.zero_credit_runs,
        summary.flow.estimated_credits_spent,
        summary.flow.measured_credits_delta,
        summary.flow.total_output_bytes
    ));
    if !summary.flow.by_model.is_empty() {
        let models: Vec<String> = summary
            .flow
            .by_model
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        human.push_str(&format!("模型分布：{}\n", models.join(" / ")));
    }
    let data = serde_json::to_value(&summary).expect("flow usage serializes");
    output::finish_success("flow usage", data, Some(human));
}

pub fn flow_image(args: FlowImageCliArgs) {
    let prompt_text = resolve_prompt_input(
        "flow image",
        args.prompt.as_deref(),
        args.prompt_file.as_deref(),
    );
    let model = match FlowImageModel::parse(&args.model) {
        Ok(m) => m,
        Err(err) => output::finish_failure("flow image", err.code(), err.message()),
    };
    let resolution = match FlowImageResolution::parse(&args.resolution) {
        Ok(r) => r,
        Err(err) => output::finish_failure("flow image", err.code(), err.message()),
    };
    let think = match args.think.as_deref() {
        Some(raw) => match FlowThinkLevel::parse(raw) {
            Ok(t) => Some(t),
            Err(err) => output::finish_failure("flow image", err.code(), err.message()),
        },
        None => None,
    };
    let chrome = build_chrome_target("flow image", &args.chrome);

    let request = FlowImageRequest {
        prompt: prompt_text,
        refs: args.refs.into_iter().map(PathBuf::from).collect(),
        model,
        aspect: args.aspect,
        resolution,
        think,
        count: args.count,
        project: args.project,
        account: args.account,
        out: args.out.map(PathBuf::from),
        max_credits: args.max_credits,
        dry_run: args.dry_run,
        timeout_secs: args.timeout,
        keep_tab: args.keep_tab,
        chrome,
    };

    match web_flow_image(&request) {
        Ok(result) => finish_flow_media_success("flow image", &result),
        Err(err) => output::finish_failure("flow image", err.code(), err.message()),
    }
}

pub fn flow_video(args: FlowVideoCliArgs) {
    let prompt_text = resolve_prompt_input(
        "flow video",
        args.prompt.as_deref(),
        args.prompt_file.as_deref(),
    );
    let model = match FlowVideoModel::parse(&args.model) {
        Ok(m) => m,
        Err(err) => output::finish_failure("flow video", err.code(), err.message()),
    };
    let resolution = match FlowVideoResolution::parse(&args.resolution) {
        Ok(r) => r,
        Err(err) => output::finish_failure("flow video", err.code(), err.message()),
    };
    let chrome = build_chrome_target("flow video", &args.chrome);

    let request = FlowVideoRequest {
        prompt: prompt_text,
        first_frame: args.first_frame.map(PathBuf::from),
        last_frame: args.last_frame.map(PathBuf::from),
        refs: args.refs.into_iter().map(PathBuf::from).collect(),
        model,
        aspect: args.aspect,
        resolution,
        count: args.count,
        project: args.project,
        account: args.account,
        out: args.out.map(PathBuf::from),
        max_credits: args.max_credits,
        dry_run: args.dry_run,
        timeout_secs: args.timeout,
        keep_tab: args.keep_tab,
        chrome,
    };

    match web_flow_video(&request) {
        Ok(result) => finish_flow_media_success("flow video", &result),
        Err(err) => output::finish_failure("flow video", err.code(), err.message()),
    }
}

fn finish_flow_media_success(command: &str, result: &FlowMediaResult) {
    let credits_str = result
        .estimated_credits
        .map(|c| format!("{c} 点数"))
        .unwrap_or_else(|| "未知点数".to_string());
    let mut human = if result.dry_run {
        format!(
            "[dry-run] Google Flow {} ({}) 预检通过：模型 {}，{} / {} / x{}，预估消耗 {}\n项目：{}\n",
            result.mode,
            result.kind,
            result.model,
            result.aspect,
            result.resolution,
            result.count,
            credits_str,
            result.project_url
        )
    } else {
        let remaining_suffix = match (result.credits_remaining, result.credits_delta) {
            (Some(rem), Some(delta)) => format!("，实测扣 {delta} 点 / 剩余 {rem} 点"),
            (Some(rem), None) => format!("，剩余 {rem} 点"),
            _ => String::new(),
        };
        format!(
            "Google Flow {} 已落盘 {} 个文件（模型 {}，{} / {}，预估 {}{}，耗时 {} ms）\n项目：{}\n",
            result.mode,
            result.output_paths.len(),
            result.model,
            result.aspect,
            result.resolution,
            credits_str,
            remaining_suffix,
            result.elapsed_ms,
            result.project_url
        )
    };
    for (idx, p) in result.output_paths.iter().enumerate() {
        let size = result.byte_sizes.get(idx).copied().unwrap_or(0);
        human.push_str(&format!("- {} ({size} bytes)\n", p.display()));
    }
    let data = serde_json::to_value(result).expect("flow media result serializes");
    output::finish_success(command, data, Some(human));
}

#[cfg(test)]
mod tests {
    use super::normalize_lookup_id;

    const UUID: &str = "01a1c945-78f0-7882-a2cb-6ae5539162eb";

    #[test]
    fn test_normalize_lookup_id_accepts_codex_forms() {
        // 桌面端深链与 CLI 内部形态收敛到同一个规范 ID。
        assert_eq!(
            normalize_lookup_id(&format!("codex://threads/{UUID}")),
            format!("codex:{UUID}")
        );
        // 已是规范形态时幂等，不改写。
        assert_eq!(
            normalize_lookup_id(&format!("codex:{UUID}")),
            format!("codex:{UUID}")
        );
        // 前后空白剥掉。
        assert_eq!(
            normalize_lookup_id(&format!("  codex://threads/{UUID} \n")),
            format!("codex:{UUID}")
        );
    }

    #[test]
    fn test_normalize_lookup_id_accepts_bare_uuid() {
        // 裸 UUID 按 Codex 解释（与 suggest 链路同口径）。
        assert_eq!(normalize_lookup_id(UUID), format!("codex:{UUID}"));
    }

    #[test]
    fn test_normalize_lookup_id_passthrough_non_codex() {
        // 其他 provider 的 provider:key 与非 UUID 形态原样通过，保持精确匹配语义。
        for raw in [
            "zcode:sess_44b48522-25d8-445c-892b-e6f2438da375",
            "claude:01a1360f-7573-7ed0-b25b-35cddae9eeaf",
            "opencode:ses_abc123",
            "workbuddy:sess_x",
            "codex:not-a-uuid",
            "nosuch:000000000000",
            "",
        ] {
            assert_eq!(normalize_lookup_id(raw), raw);
        }
        // 带其他前缀的串即使内含 UUID 片段也不归一化。
        assert_eq!(
            normalize_lookup_id("vscode://threads/01a1c945-78f0-7882-a2cb-6ae5539162eb"),
            "vscode://threads/01a1c945-78f0-7882-a2cb-6ae5539162eb"
        );
    }
}
