//! Standalone Chrome-CDP Gemini Web pipeline (`agentwatcher-cli gemini ...`).
//! Pure Rust, zero GUI/Antigravity/MCP dependency, zero-copy file upload & disk output.

pub mod bridge;
pub mod bundle;
pub mod cdp;
pub mod chrome;
pub mod driver;

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_TIMEOUT_SECS: u64 = 180;
pub const DEFAULT_DEEP_RESEARCH_TIMEOUT_SECS: u64 = 600;
pub const DEFAULT_STALL_TIMEOUT_SECS: u64 = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChromeChannel {
    Stable,
    Beta,
    Dev,
    Canary,
}

impl ChromeChannel {
    pub fn parse(raw: &str) -> Result<Self, WebGeminiError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "beta" => Ok(Self::Beta),
            "dev" => Ok(Self::Dev),
            "canary" => Ok(Self::Canary),
            other => Err(WebGeminiError::InvalidArgument(format!(
                "不支持的 Chrome 渠道：{other}（可选：stable / beta / dev / canary）"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebGeminiModel {
    Auto,
    Helium,
    Neon,
    Carbon,
}

impl WebGeminiModel {
    pub fn parse(raw: &str) -> Result<Self, WebGeminiError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "helium" => Ok(Self::Helium),
            "neon" => Ok(Self::Neon),
            "carbon" => Ok(Self::Carbon),
            other => Err(WebGeminiError::InvalidArgument(format!(
                "不支持的模型：{other}（可选：carbon / neon / helium / auto）"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebGeminiThink {
    Low,
    Medium,
    High,
}

impl WebGeminiThink {
    pub fn parse(raw: &str) -> Result<Self, WebGeminiError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" | "med" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            other => Err(WebGeminiError::InvalidArgument(format!(
                "不支持的思考档位：{other}（可选：low / medium / high）"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebGeminiMode {
    Chat,
    Canvas,
    DeepResearch,
}

impl WebGeminiMode {
    pub fn parse(raw: &str) -> Result<Self, WebGeminiError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat" => Ok(Self::Chat),
            "canvas" => Ok(Self::Canvas),
            "deep-research" | "deep_research" | "research" => Ok(Self::DeepResearch),
            other => Err(WebGeminiError::InvalidArgument(format!(
                "不支持的模式：{other}（可选：chat / canvas / deep-research）"
            ))),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ChromeTargetOptions {
    pub ws_endpoint: Option<String>,
    pub browser_url: Option<String>,
    pub user_data_dir: Option<String>,
    pub channel: Option<ChromeChannel>,
}

#[derive(Debug, Clone)]
pub struct PackDirOptions {
    pub dir: PathBuf,
    pub out_dir: Option<PathBuf>,
    pub max_volume_bytes: Option<usize>,
    pub allow_secrets: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretHit {
    pub file: String,
    pub line: usize,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackDirResult {
    pub root_dir: PathBuf,
    pub out_dir: PathBuf,
    pub source_mode: String,
    pub included_files: usize,
    pub skipped_files: usize,
    pub total_source_bytes: usize,
    pub total_bundle_bytes: usize,
    pub bundle_paths: Vec<PathBuf>,
    pub secret_hits: Vec<SecretHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiTabStatus {
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub logged_in: bool,
    pub model_label: Option<String>,
    pub is_generating: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebGeminiStatus {
    pub connected: bool,
    pub endpoint_source: String,
    pub chrome_version: Option<String>,
    pub gemini_tabs: Vec<GeminiTabStatus>,
}

#[derive(Debug, Clone)]
pub struct WebGeminiAskRequest {
    pub prompt: String,
    pub files: Vec<PathBuf>,
    pub dir: Option<PathBuf>,
    pub model: WebGeminiModel,
    pub think: Option<WebGeminiThink>,
    pub mode: WebGeminiMode,
    pub temporary: bool,
    pub conversation: Option<String>,
    pub out: Option<PathBuf>,
    pub timeout_secs: Option<u64>,
    pub stall_timeout_secs: Option<u64>,
    pub keep_tab: bool,
    pub allow_secrets: bool,
    pub chrome: ChromeTargetOptions,
}

impl WebGeminiAskRequest {
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs.unwrap_or(match self.mode {
            WebGeminiMode::DeepResearch => DEFAULT_DEEP_RESEARCH_TIMEOUT_SECS,
            _ => DEFAULT_TIMEOUT_SECS,
        })
    }

    pub fn effective_stall_timeout_secs(&self) -> u64 {
        self.stall_timeout_secs
            .unwrap_or(match self.mode {
                WebGeminiMode::DeepResearch => 240,
                _ => DEFAULT_STALL_TIMEOUT_SECS,
            })
            .min(self.effective_timeout_secs())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebGeminiAskResult {
    pub engine: String,
    pub output_path: PathBuf,
    pub conversation_url: String,
    pub model: WebGeminiModel,
    pub think: Option<WebGeminiThink>,
    pub active_model_label: Option<String>,
    pub mode: WebGeminiMode,
    pub temporary: bool,
    pub capture_method: String,
    pub uploaded_files: Vec<PathBuf>,
    pub char_count: usize,
    pub line_count: usize,
    pub headings: Vec<String>,
    pub preview: String,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug)]
pub enum WebGeminiError {
    InvalidArgument(String),
    ChromeUnavailable { detail: String },
    ChromeConnectTimeout { detail: String },
    PermissionDenied { detail: String },
    NotLoggedIn { detail: String },
    CaptchaBlocked { detail: String },
    SecretsDetected { total: usize, hits: Vec<SecretHit> },
    StreamStalled { stall_secs: u64, detail: String },
    Timeout { secs: u64, detail: Option<String> },
    EmptyResponse { detail: String },
    ProtocolError { detail: String },
    DriverError { detail: String },
    IoError { detail: String },
}

impl WebGeminiError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidArgument(_) => "invalid_argument",
            Self::ChromeUnavailable { .. } => "chrome_unavailable",
            Self::ChromeConnectTimeout { .. } => "chrome_connect_timeout",
            Self::PermissionDenied { .. } => "permission_denied",
            Self::NotLoggedIn { .. } => "not_logged_in",
            Self::CaptchaBlocked { .. } => "captcha_blocked",
            Self::SecretsDetected { .. } => "secrets_detected",
            Self::StreamStalled { .. } => "stream_stalled",
            Self::Timeout { .. } => "generation_timeout",
            Self::EmptyResponse { .. } => "empty_response",
            Self::ProtocolError { .. } => "cdp_protocol_error",
            Self::DriverError { .. } => "driver_failed",
            Self::IoError { .. } => "io_error",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::InvalidArgument(m) => m.clone(),
            Self::ChromeUnavailable { detail }
            | Self::ChromeConnectTimeout { detail }
            | Self::PermissionDenied { detail }
            | Self::NotLoggedIn { detail }
            | Self::CaptchaBlocked { detail }
            | Self::StreamStalled { detail, .. }
            | Self::EmptyResponse { detail }
            | Self::ProtocolError { detail }
            | Self::DriverError { detail }
            | Self::IoError { detail } => detail.clone(),
            Self::Timeout { secs, detail } => detail.clone().unwrap_or_else(|| {
                format!(
                    "Gemini 网页端回复超时（{secs} 秒）：可用 --timeout 放宽，或切到 --think low / --model carbon 重试。"
                )
            }),
            Self::SecretsDetected { total, hits } => {
                let sample = hits
                    .iter()
                    .take(5)
                    .map(|h| format!("{}:{} ({})", h.file, h.line, h.kind))
                    .collect::<Vec<_>>()
                    .join("; ");
                format!(
                    "上传前安全扫描拦截：发现 {total} 处疑似凭据/密钥（{sample}）。请先脱敏或移出后再上传；如确认为测试占位符可显式加 --allow-secrets 放行。"
                )
            }
        }
    }
}

/// Read-only status check: reuses persistent local bridge when no explicit override is set,
/// otherwise connects directly to local Chrome CDP.
pub fn web_gemini_status(
    options: &ChromeTargetOptions,
) -> Result<WebGeminiStatus, WebGeminiError> {
    let has_explicit_override = options.ws_endpoint.is_some()
        || options.browser_url.is_some()
        || options.user_data_dir.is_some();
    if !has_explicit_override {
        if let Some(res) = bridge::try_status_via_bridge() {
            return res;
        }
    }
    let resolved = chrome::resolve_chrome_endpoint(options)?;
    let focus_channel = focus_channel_for_source(&resolved.source, options.channel);
    let mut cdp = cdp::CdpClient::connect_with_options(
        &resolved.ws_url,
        std::time::Duration::from_secs(30),
        focus_channel,
    )?;
    let (chrome_version, gemini_tabs) = driver::inspect_gemini_tabs(&mut cdp)?;
    Ok(WebGeminiStatus {
        connected: true,
        endpoint_source: resolved.source,
        chrome_version,
        gemini_tabs,
    })
}

/// Pure local pack + secret scan (zero network, zero model quota).
pub fn web_gemini_pack_dir(options: &PackDirOptions) -> Result<PackDirResult, WebGeminiError> {
    bundle::pack_directory(options)
}

/// RAII guard that removes auto-generated temporary bundle directories when `web_gemini_ask` ends.
struct TempDirGuard(Option<PathBuf>);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Zero-copy Gemini Web turn: pack/upload local files -> run Chrome Gemini -> save raw Markdown to disk.
pub fn web_gemini_ask(
    request: &WebGeminiAskRequest,
    include_content: bool,
) -> Result<WebGeminiAskResult, WebGeminiError> {
    let trimmed_prompt = request.prompt.trim();
    if trimmed_prompt.is_empty() {
        return Err(WebGeminiError::InvalidArgument(
            "提示词为空：请通过位置参数或 --prompt-file 提供非空提示词".to_string(),
        ));
    }

    // Collect attachments (explicit --file + optional --dir packed bundles) with secret pre-check.
    let mut upload_files: Vec<PathBuf> = Vec::new();
    let mut _auto_bundle_guard = TempDirGuard(None);
    if !request.files.is_empty() {
        let (total, hits) = bundle::scan_standalone_files(&request.files)?;
        if total > 0 && !request.allow_secrets {
            return Err(WebGeminiError::SecretsDetected { total, hits });
        }
        upload_files.extend(request.files.iter().cloned());
    }
    if let Some(dir) = &request.dir {
        let packed = bundle::pack_directory(&PackDirOptions {
            dir: dir.clone(),
            out_dir: None,
            max_volume_bytes: None,
            allow_secrets: request.allow_secrets,
        })?;
        _auto_bundle_guard = TempDirGuard(Some(packed.out_dir));
        upload_files.extend(packed.bundle_paths);
    }
    if upload_files.len() > bundle::MAX_UPLOAD_FILES {
        return Err(WebGeminiError::InvalidArgument(format!(
            "单次上传附件数（{}）超过 Gemini 网页端上限（{} 个文件）",
            upload_files.len(),
            bundle::MAX_UPLOAD_FILES
        )));
    }

    let has_explicit_override = request.chrome.ws_endpoint.is_some()
        || request.chrome.browser_url.is_some()
        || request.chrome.user_data_dir.is_some();
    if !has_explicit_override {
        if let Some(res) =
            bridge::try_ask_via_bridge(request, trimmed_prompt, &upload_files, include_content)
        {
            return res;
        }
    }

    let resolved = chrome::resolve_chrome_endpoint(&request.chrome)?;
    let focus_channel = focus_channel_for_source(&resolved.source, request.chrome.channel);
    let mut cdp = cdp::CdpClient::connect_with_options(
        &resolved.ws_url,
        std::time::Duration::from_secs(30),
        focus_channel,
    )?;
    let exec = driver::execute_ask(&mut cdp, request, trimmed_prompt, &upload_files)?;
    finalize_ask_result(request, upload_files, exec, include_content)
}

pub(crate) fn finalize_ask_result(
    request: &WebGeminiAskRequest,
    upload_files: Vec<PathBuf>,
    exec: driver::DriverExecution,
    include_content: bool,
) -> Result<WebGeminiAskResult, WebGeminiError> {
    // Zero-copy write directly to disk.
    let output_path = match &request.out {
        Some(path) => path.clone(),
        None => default_output_path(),
    };
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| WebGeminiError::IoError {
                detail: format!("创建输出目录 {} 失败：{err}", parent.display()),
            })?;
        }
    }
    fs::write(&output_path, exec.markdown.as_bytes()).map_err(|err| WebGeminiError::IoError {
        detail: format!("写入回复文件 {} 失败：{err}", output_path.display()),
    })?;

    let char_count = exec.markdown.chars().count();
    let line_count = exec.markdown.lines().count();
    let headings = extract_markdown_headings(&exec.markdown, 24);
    let preview = build_preview(&exec.markdown, 240);

    Ok(WebGeminiAskResult {
        engine: "chrome-cdp/gemini-web".to_string(),
        output_path,
        conversation_url: exec.conversation_url,
        model: request.model,
        think: request.think,
        active_model_label: exec.active_model_label,
        mode: request.mode,
        temporary: request.temporary,
        capture_method: exec.capture_method,
        uploaded_files: upload_files,
        char_count,
        line_count,
        headings,
        preview,
        elapsed_ms: exec.elapsed_ms,
        content: if include_content {
            Some(exec.markdown)
        } else {
            None
        },
    })
}

fn focus_channel_for_source(
    source: &str,
    channel: Option<ChromeChannel>,
) -> Option<ChromeChannel> {
    if source.starts_with("devtools-active-port:") || source.starts_with("user-data-dir:") {
        Some(channel.unwrap_or(ChromeChannel::Stable))
    } else {
        None
    }
}

fn default_output_path() -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let short_id = &uuid::Uuid::new_v4().to_string()[..8];
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-gemini")
        .join(format!("reply-{ts}-{short_id}.md"))
}

pub fn extract_markdown_headings(markdown: &str, max_items: usize) -> Vec<String> {
    let mut headings = Vec::new();
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
        {
            let clean = rest.trim();
            if !clean.is_empty() {
                headings.push(clean.to_string());
                if headings.len() >= max_items {
                    break;
                }
            }
        }
    }
    headings
}

pub fn build_preview(markdown: &str, max_chars: usize) -> String {
    let collapsed: String = markdown
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut s: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_headings_skipping_code_fences() {
        let md = "# Title\n\n```bash\n# not a heading\n```\n\n## Section A\n### Detail 1\n";
        assert_eq!(
            extract_markdown_headings(md, 10),
            vec!["Title", "Section A", "Detail 1"]
        );
    }

    #[test]
    fn parses_model_think_mode_and_channel() {
        assert_eq!(WebGeminiModel::parse("carbon").unwrap(), WebGeminiModel::Carbon);
        assert_eq!(WebGeminiModel::parse("NEON").unwrap(), WebGeminiModel::Neon);
        assert!(WebGeminiModel::parse("unknown").is_err());

        assert_eq!(WebGeminiThink::parse("med").unwrap(), WebGeminiThink::Medium);
        assert_eq!(WebGeminiThink::parse("high").unwrap(), WebGeminiThink::High);
        assert!(WebGeminiThink::parse("xhigh").is_err());

        assert_eq!(
            WebGeminiMode::parse("deep-research").unwrap(),
            WebGeminiMode::DeepResearch
        );
        assert_eq!(WebGeminiMode::parse("canvas").unwrap(), WebGeminiMode::Canvas);
        assert_eq!(ChromeChannel::parse("canary").unwrap(), ChromeChannel::Canary);
    }
}
