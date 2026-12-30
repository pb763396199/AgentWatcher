//! Shared local Chrome DevTools Protocol (CDP), pure single-approval persistent relay,
//! worker-tab/project state store, and unified web usage ledger (`web_gemini` + `web_flow`).

pub mod bridge;
pub mod cdp;
pub mod chrome;
pub mod ledger;
pub mod state;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChromeChannel {
    Stable,
    Beta,
    Dev,
    Canary,
}

impl ChromeChannel {
    pub fn parse(raw: &str) -> Result<Self, WebChromeError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "beta" => Ok(Self::Beta),
            "dev" => Ok(Self::Dev),
            "canary" => Ok(Self::Canary),
            other => Err(WebChromeError::InvalidArgument(format!(
                "不支持的 Chrome 渠道：{other}（可选：stable / beta / dev / canary）"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
            Self::Dev => "dev",
            Self::Canary => "canary",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeTargetOptions {
    pub ws_endpoint: Option<String>,
    pub browser_url: Option<String>,
    pub user_data_dir: Option<String>,
    pub channel: Option<ChromeChannel>,
}

impl ChromeTargetOptions {
    pub fn has_explicit_override(&self) -> bool {
        self.ws_endpoint.is_some() || self.browser_url.is_some() || self.user_data_dir.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretHit {
    pub file: String,
    pub line: usize,
    pub kind: String,
}

#[derive(Debug)]
pub enum WebChromeError {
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
    InsufficientCredits { detail: String },
    PolicyBlocked { detail: String },
    RateLimited { detail: String },
    DownloadFailed { detail: String },
    ProtocolError { detail: String },
    DriverError { detail: String },
    IoError { detail: String },
}

impl WebChromeError {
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
            Self::InsufficientCredits { .. } => "flow_insufficient_credits",
            Self::PolicyBlocked { .. } => "flow_policy_blocked",
            Self::RateLimited { .. } => "flow_rate_limited",
            Self::DownloadFailed { .. } => "download_failed",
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
            | Self::InsufficientCredits { detail }
            | Self::PolicyBlocked { detail }
            | Self::RateLimited { detail }
            | Self::DownloadFailed { detail }
            | Self::ProtocolError { detail }
            | Self::DriverError { detail }
            | Self::IoError { detail } => detail.clone(),
            Self::Timeout { secs, detail } => detail.clone().unwrap_or_else(|| {
                format!("网页端生成超时（{secs} 秒）：可用 --timeout 放宽后重试。")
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

fn should_auto_start_cli_bridge() -> bool {
    if std::env::var("AGENTWATCHER_NO_AUTO_BRIDGE")
        .ok()
        .map(|v| matches!(v.trim(), "1" | "true" | "yes"))
        .unwrap_or(false)
    {
        return false;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().eq_ignore_ascii_case("agentwatcher-cli")))
        .unwrap_or(false)
}

/// Prefer connecting through the active pure CDP relay (zero Chrome Allow popups!) unless the
/// caller explicitly overrode `--ws-endpoint` / `--browser-url` / `--user-data-dir`.
/// When invoked from `agentwatcher-cli` and no desktop/CLI relay is running yet, automatically
/// starts a standalone persistent CLI relay on demand (matching `workflow`'s auto-start behavior)
/// so users NEVER have to launch AgentWatcher desktop app or approve Chrome on every command.
pub fn connect_preferred(
    options: &ChromeTargetOptions,
    handshake_timeout: Duration,
) -> Result<(String, cdp::CdpClient), WebChromeError> {
    if !options.has_explicit_override() {
        if let Some(res) = bridge::try_open_relay_session() {
            return res;
        }
        if should_auto_start_cli_bridge() {
            let wait_secs = handshake_timeout.as_secs().max(15);
            match bridge::connect_bridge(options, Some(wait_secs)) {
                Ok(_) => {
                    if let Some(res) = bridge::try_open_relay_session() {
                        return res;
                    }
                }
                Err(WebChromeError::IoError { .. }) => {
                    // If process spawning is blocked in a restricted sandbox, fall back to direct CDP.
                }
                Err(err) => {
                    // Surface Chrome unavailable / timeout directly instead of double-prompting Chrome.
                    return Err(err);
                }
            }
        }
    }
    let (resolved, cdp) = connect_direct(options, handshake_timeout)?;
    Ok((resolved.source, cdp))
}

/// Resolve and connect directly to a local Chrome instance (bypassing relay).
pub fn connect_direct(
    options: &ChromeTargetOptions,
    handshake_timeout: Duration,
) -> Result<(chrome::ResolvedChromeEndpoint, cdp::CdpClient), WebChromeError> {
    let resolved = chrome::resolve_chrome_endpoint(options)?;
    let focus_channel = chrome::focus_channel_for_source(&resolved.source, options.channel);
    let cdp = cdp::CdpClient::connect_with_options(
        &resolved.ws_url,
        handshake_timeout,
        focus_channel,
    )?;
    Ok((resolved, cdp))
}

/// Extract the numeric Google multi-login account index (`N` in `<host_prefix>/u/N/...`).
pub fn extract_google_account_index(url: &str, host_prefix: &str) -> Option<u32> {
    let needle = format!("{}/u/", host_prefix.trim_end_matches('/'));
    let idx = url.find(&needle)?;
    let after = &url[idx + needle.len()..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

/// Inspect open browser tabs to find a preferred `/u/<n>/` Google account index for `host_prefix`.
pub fn detect_preferred_google_account(
    cdp: &mut cdp::CdpClient,
    host_prefix: &str,
) -> Option<u32> {
    let targets = cdp.send_browser("Target.getTargets", json!({})).ok()?;
    let infos = targets.get("targetInfos")?.as_array()?;
    for info in infos {
        if info.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        let Some(url) = info.get("url").and_then(Value::as_str) else {
            continue;
        };
        if let Some(idx) = extract_google_account_index(url, host_prefix) {
            return Some(idx);
        }
    }
    None
}

/// Canonicalize a local input file path and strip Windows `\\?\` verbatim prefix so Chrome
/// `DOM.setFileInputFiles` always accepts it cleanly.
pub fn normalize_upload_path(path: &std::path::Path) -> Result<PathBuf, WebChromeError> {
    let canonical = std::fs::canonicalize(path).map_err(|err| {
        WebChromeError::InvalidArgument(format!("无法访问输入文件 {}：{err}", path.display()))
    })?;
    if !canonical.is_file() {
        return Err(WebChromeError::InvalidArgument(format!(
            "上传路径不是文件：{}",
            canonical.display()
        )));
    }
    let s = canonical.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(clean) => PathBuf::from(clean),
        None => canonical,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_google_account_index_from_urls() {
        assert_eq!(
            extract_google_account_index(
                "https://flow.google.com/u/2/project/abc",
                "https://flow.google.com"
            ),
            Some(2)
        );
        assert_eq!(
            extract_google_account_index(
                "https://gemini.google.com/u/1/app",
                "https://gemini.google.com"
            ),
            Some(1)
        );
        assert_eq!(
            extract_google_account_index("https://flow.google.com/", "https://flow.google.com"),
            None
        );
    }
}
