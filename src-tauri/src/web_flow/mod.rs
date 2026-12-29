//! Standalone Chrome-CDP Google Flow pipeline (`agentwatcher-cli flow ...`).
//! Pure Rust, zero GUI/Antigravity/MCP dependency, zero-copy reference upload & CDP binary download.
//! Shares the unified single-approval Chrome bridge (`crate::web_chrome::bridge`) with `web_gemini`.

pub mod driver;

pub use crate::web_chrome::{
    bridge, cdp, chrome, ChromeChannel, ChromeTargetOptions, WebChromeError as WebFlowError,
};

use serde::{Deserialize, Serialize};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FLOW_HOST_PREFIX: &str = "https://flow.google.com";
pub const MAX_FLOW_REF_FILES: usize = 14;
pub const DEFAULT_FLOW_IMAGE_TIMEOUT_SECS: u64 = 180;
pub const DEFAULT_FLOW_VIDEO_TIMEOUT_SECS: u64 = 420;
pub const DEFAULT_FLOW_DOWNLOAD_TIMEOUT_SECS: u64 = 120;

const ALLOWED_IMAGE_ASPECTS: &[&str] = &[
    "16:9", "9:16", "1:1", "3:2", "4:3", "5:4", "2:3", "3:4", "4:5", "21:9", "4:1", "8:1", "1:4",
    "1:8",
];
const ALLOWED_VIDEO_ASPECTS: &[&str] = &["16:9", "9:16"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowImageModel {
    NanoBanana3,
    NanoBanana21,
    NanoBanana2Lite,
}

impl FlowImageModel {
    pub fn parse(raw: &str) -> Result<Self, WebFlowError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nano-banana-3" | "nb3" | "3" => Ok(Self::NanoBanana3),
            "nano-banana-2.1" | "nano-banana-2-1" | "nb2.1" | "2.1" => Ok(Self::NanoBanana21),
            "nano-banana-2-lite" | "nb2-lite" | "lite" => Ok(Self::NanoBanana2Lite),
            other => Err(WebFlowError::InvalidArgument(format!(
                "不支持的 Flow 生图模型：{other}（可选：nano-banana-3 / nano-banana-2.1 / nano-banana-2-lite）"
            ))),
        }
    }

    pub fn ui_needle(self) -> &'static str {
        match self {
            Self::NanoBanana3 => "Nano Banana 3",
            Self::NanoBanana21 => "Nano Banana 2.1",
            Self::NanoBanana2Lite => "Nano Banana 2 Lite",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowVideoModel {
    Omni12Flash,
    Veo31Lite,
    Veo31LiteLowPriority,
}

impl FlowVideoModel {
    pub fn parse(raw: &str) -> Result<Self, WebFlowError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "omni" | "omni-1.2-flash" | "omni-flash" => Ok(Self::Omni12Flash),
            "veo-lite" | "veo-3.1-lite" | "veo3.1-lite" | "veo" => Ok(Self::Veo31Lite),
            "veo-lite-low" | "veo-3.1-lite-low" | "veo-low" => Ok(Self::Veo31LiteLowPriority),
            other => Err(WebFlowError::InvalidArgument(format!(
                "不支持的 Flow 视频模型：{other}（可选：omni / veo-lite / veo-lite-low）"
            ))),
        }
    }

    pub fn ui_needle(self) -> &'static str {
        match self {
            Self::Omni12Flash => "Omni 1.2 Flash",
            Self::Veo31Lite => "Veo 3.1 - Lite",
            Self::Veo31LiteLowPriority => "Lower Priority",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowImageResolution {
    R1k,
    R2k,
    R4k,
}

impl FlowImageResolution {
    pub fn parse(raw: &str) -> Result<Self, WebFlowError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1k" => Ok(Self::R1k),
            "2k" => Ok(Self::R2k),
            "4k" => Ok(Self::R4k),
            other => Err(WebFlowError::InvalidArgument(format!(
                "不支持的 Flow 图片分辨率：{other}（可选：1k / 2k / 4k）"
            ))),
        }
    }

    /// Native generation radio button label in Flow `/image` settings (`1K` or `2K`).
    pub fn generation_label(self) -> &'static str {
        match self {
            Self::R1k => "1K",
            Self::R2k | Self::R4k => "2K",
        }
    }

    /// Download menu resolution label (`1K`, `2K`, or `4K` upscale).
    pub fn download_label(self) -> &'static str {
        match self {
            Self::R1k => "1K",
            Self::R2k => "2K",
            Self::R4k => "4K",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowVideoResolution {
    R360p,
    R720p,
    R1080p,
    R4k,
}

impl FlowVideoResolution {
    pub fn parse(raw: &str) -> Result<Self, WebFlowError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "360p" => Ok(Self::R360p),
            "720p" => Ok(Self::R720p),
            "1080p" => Ok(Self::R1080p),
            "4k" => Ok(Self::R4k),
            other => Err(WebFlowError::InvalidArgument(format!(
                "不支持的 Flow 视频分辨率：{other}（可选：360p / 720p / 1080p / 4k）"
            ))),
        }
    }

    pub fn generation_label(self) -> &'static str {
        match self {
            Self::R360p => "360p",
            Self::R720p | Self::R1080p | Self::R4k => "720p",
        }
    }

    pub fn download_label(self) -> &'static str {
        match self {
            Self::R360p => "360p",
            Self::R720p => "720p",
            Self::R1080p => "1080p",
            Self::R4k => "4K",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowThinkLevel {
    Low,
    Medium,
    High,
}

impl FlowThinkLevel {
    pub fn parse(raw: &str) -> Result<Self, WebFlowError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" | "med" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            other => Err(WebFlowError::InvalidArgument(format!(
                "不支持的 Flow 思考等级：{other}（可选：low / medium / high）"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowTabStatus {
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub account_index: Option<u32>,
    pub project_id: Option<String>,
    pub logged_in: bool,
    pub is_generating: bool,
    pub plan_tier: Option<String>,
    pub credits_remaining: Option<u64>,
    pub credits_reset_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowStatus {
    pub connected: bool,
    pub endpoint_source: String,
    pub chrome_version: Option<String>,
    pub preferred_account: Option<u32>,
    pub default_project_url: Option<String>,
    pub cached_quota: Option<crate::web_chrome::ledger::FlowQuotaSnapshot>,
    pub flow_tabs: Vec<FlowTabStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowImageRequest {
    pub prompt: String,
    pub refs: Vec<PathBuf>,
    pub model: FlowImageModel,
    pub aspect: String,
    pub resolution: FlowImageResolution,
    pub think: Option<FlowThinkLevel>,
    pub count: u8,
    pub project: Option<String>,
    pub account: Option<u32>,
    pub out: Option<PathBuf>,
    pub max_credits: Option<u32>,
    pub dry_run: bool,
    pub timeout_secs: Option<u64>,
    pub keep_tab: bool,
    #[serde(default)]
    pub chrome: ChromeTargetOptions,
}

impl FlowImageRequest {
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs.unwrap_or(DEFAULT_FLOW_IMAGE_TIMEOUT_SECS)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowVideoRequest {
    pub prompt: String,
    pub first_frame: Option<PathBuf>,
    pub last_frame: Option<PathBuf>,
    pub refs: Vec<PathBuf>,
    pub model: FlowVideoModel,
    pub aspect: String,
    pub resolution: FlowVideoResolution,
    pub count: u8,
    pub project: Option<String>,
    pub account: Option<u32>,
    pub out: Option<PathBuf>,
    pub max_credits: Option<u32>,
    pub dry_run: bool,
    pub timeout_secs: Option<u64>,
    pub keep_tab: bool,
    #[serde(default)]
    pub chrome: ChromeTargetOptions,
}

impl FlowVideoRequest {
    pub fn effective_timeout_secs(&self) -> u64 {
        self.timeout_secs.unwrap_or(DEFAULT_FLOW_VIDEO_TIMEOUT_SECS)
    }

    pub fn is_animate_mode(&self) -> bool {
        self.first_frame.is_some() || self.last_frame.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowMediaResult {
    pub engine: String,
    pub kind: String,
    pub mode: String,
    pub output_paths: Vec<PathBuf>,
    pub byte_sizes: Vec<u64>,
    pub project_url: String,
    pub account_index: Option<u32>,
    pub model: String,
    pub active_settings_label: Option<String>,
    pub aspect: String,
    pub resolution: String,
    pub count: u8,
    pub estimated_credits: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits_remaining: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits_delta: Option<i64>,
    pub dry_run: bool,
    pub uploaded_files: Vec<PathBuf>,
    pub capture_method: String,
    pub elapsed_ms: u64,
}

pub fn validate_image_aspect(raw: &str) -> Result<String, WebFlowError> {
    let trimmed = raw.trim();
    if ALLOWED_IMAGE_ASPECTS.contains(&trimmed) {
        Ok(trimmed.to_string())
    } else {
        Err(WebFlowError::InvalidArgument(format!(
            "不支持的 Flow 图片宽高比：{trimmed}（可选：{}）",
            ALLOWED_IMAGE_ASPECTS.join(" / ")
        )))
    }
}

pub fn validate_video_aspect(raw: &str) -> Result<String, WebFlowError> {
    let trimmed = raw.trim();
    if ALLOWED_VIDEO_ASPECTS.contains(&trimmed) {
        Ok(trimmed.to_string())
    } else {
        Err(WebFlowError::InvalidArgument(format!(
            "不支持的 Flow 视频宽高比：{trimmed}（可选：16:9 / 9:16）"
        )))
    }
}

pub fn validate_count(count: u8) -> Result<u8, WebFlowError> {
    if (1..=4).contains(&count) {
        Ok(count)
    } else {
        Err(WebFlowError::InvalidArgument(format!(
            "输出数量 --count 必须在 1 到 4 之间，收到：{count}"
        )))
    }
}

pub fn env_flow_account() -> Option<u32> {
    env::var("AGENTWATCHER_FLOW_ACCOUNT")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
}

/// Read-only Flow status check (0 credits): reuses pure CDP relay when active.
pub fn web_flow_status(
    options: &ChromeTargetOptions,
    account: Option<u32>,
) -> Result<FlowStatus, WebFlowError> {
    let (source, mut cdp) =
        crate::web_chrome::connect_preferred(options, Duration::from_secs(30))?;
    driver::inspect_flow_status(&mut cdp, &source, account)
}

/// Generate image(s) via Google Flow `/image` (Nano Banana 3 / 2.1 / 2 Lite) and save zero-copy to disk.
pub fn web_flow_image(request: &FlowImageRequest) -> Result<FlowMediaResult, WebFlowError> {
    validate_image_request(request)?;
    let mut normalized = request.clone();
    normalized.prompt = request.prompt.trim().to_string();
    normalized.refs = request
        .refs
        .iter()
        .map(|p| crate::web_chrome::normalize_upload_path(p))
        .collect::<Result<Vec<_>, _>>()?;

    let (_source, mut cdp) =
        crate::web_chrome::connect_preferred(&request.chrome, Duration::from_secs(30))?;
    driver::execute_image(&mut cdp, &normalized)
}

/// Generate video(s) via Google Flow `/video` or `/animate` (Omni 1.2 Flash / Veo 3.1 Lite) and save zero-copy to disk.
pub fn web_flow_video(request: &FlowVideoRequest) -> Result<FlowMediaResult, WebFlowError> {
    validate_video_request(request)?;
    let mut normalized = request.clone();
    normalized.prompt = request.prompt.trim().to_string();
    normalized.first_frame = match &request.first_frame {
        Some(p) => Some(crate::web_chrome::normalize_upload_path(p)?),
        None => None,
    };
    normalized.last_frame = match &request.last_frame {
        Some(p) => Some(crate::web_chrome::normalize_upload_path(p)?),
        None => None,
    };
    normalized.refs = request
        .refs
        .iter()
        .map(|p| crate::web_chrome::normalize_upload_path(p))
        .collect::<Result<Vec<_>, _>>()?;

    let (_source, mut cdp) =
        crate::web_chrome::connect_preferred(&request.chrome, Duration::from_secs(30))?;
    driver::execute_video(&mut cdp, &normalized)
}

fn validate_image_request(req: &FlowImageRequest) -> Result<(), WebFlowError> {
    if req.prompt.trim().is_empty() {
        return Err(WebFlowError::InvalidArgument(
            "提示词为空：请通过位置参数或 --prompt-file 提供非空提示词".to_string(),
        ));
    }
    validate_image_aspect(&req.aspect)?;
    validate_count(req.count)?;
    let _ = driver::normalize_flow_target_url(req.project.as_deref(), req.account)?;
    if req.refs.len() > MAX_FLOW_REF_FILES {
        return Err(WebFlowError::InvalidArgument(format!(
            "参考图数量（{}）超过 Google Flow 上限（{MAX_FLOW_REF_FILES} 张）",
            req.refs.len()
        )));
    }
    Ok(())
}

fn validate_video_request(req: &FlowVideoRequest) -> Result<(), WebFlowError> {
    if req.prompt.trim().is_empty() {
        return Err(WebFlowError::InvalidArgument(
            "提示词为空：请通过位置参数或 --prompt-file 提供非空提示词".to_string(),
        ));
    }
    validate_video_aspect(&req.aspect)?;
    validate_count(req.count)?;
    let _ = driver::normalize_flow_target_url(req.project.as_deref(), req.account)?;
    if req.refs.len() > MAX_FLOW_REF_FILES {
        return Err(WebFlowError::InvalidArgument(format!(
            "参考素材数量（{}）超过 Google Flow 上限（{MAX_FLOW_REF_FILES} 个）",
            req.refs.len()
        )));
    }
    if req.is_animate_mode() && !req.refs.is_empty() {
        return Err(WebFlowError::InvalidArgument(
            "首尾帧动画（--first-frame / --last-frame）与 --ref 不可同时使用，请二选一".to_string(),
        ));
    }
    Ok(())
}

/// Resolve destination path for output item `index` (0-based) out of `total` items.
pub(crate) fn resolve_output_path(
    out: Option<&Path>,
    default_ext: &str,
    suggested_filename: &str,
    prefix: &str,
    index: usize,
    total: usize,
) -> PathBuf {
    let ext = Path::new(suggested_filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| default_ext.to_string());

    if let Some(target) = out {
        if target.is_dir()
            || target
                .to_string_lossy()
                .ends_with(['/', '\\'])
        {
            let ts = now_ms();
            let short = &uuid::Uuid::new_v4().to_string()[..6];
            let suffix = if total > 1 {
                format!("-{}", index + 1)
            } else {
                String::new()
            };
            return target.join(format!("{prefix}-{ts}-{short}{suffix}.{ext}"));
        }
        if total <= 1 {
            return target.to_path_buf();
        }
        let stem = target
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(prefix);
        let target_ext = target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(&ext);
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        return parent.join(format!("{stem}-{}.{target_ext}", index + 1));
    }

    let ts = now_ms();
    let short = &uuid::Uuid::new_v4().to_string()[..8];
    let suffix = if total > 1 {
        format!("-{}", index + 1)
    } else {
        String::new()
    };
    env::temp_dir()
        .join("AgentWatcher")
        .join("web-flow")
        .join("outputs")
        .join(format!("{prefix}-{ts}-{short}{suffix}.{ext}"))
}

/// Move downloaded file from isolated staging directory into final target path cleanly
/// (falls back to copy+remove when staging and target reside on different drives/filesystems).
pub(crate) fn move_downloaded_file(src: &Path, dst: &Path) -> Result<u64, WebFlowError> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| WebFlowError::IoError {
                detail: format!("创建输出目录 {} 失败：{err}", parent.display()),
            })?;
        }
    }
    if fs::rename(src, dst).is_err() {
        fs::copy(src, dst).map_err(|err| WebFlowError::IoError {
            detail: format!("写入输出文件 {} 失败：{err}", dst.display()),
        })?;
        let _ = fs::remove_file(src);
    }
    fs::metadata(dst)
        .map(|m| m.len())
        .map_err(|err| WebFlowError::IoError {
            detail: format!("读取输出文件 {} 元数据失败：{err}", dst.display()),
        })
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flow_models_resolutions_aspects_and_counts() {
        assert_eq!(
            FlowImageModel::parse("nano-banana-3").unwrap(),
            FlowImageModel::NanoBanana3
        );
        assert_eq!(
            FlowImageModel::parse("nb2.1").unwrap(),
            FlowImageModel::NanoBanana21
        );
        assert!(FlowImageModel::parse("unknown").is_err());

        assert_eq!(
            FlowVideoModel::parse("omni").unwrap(),
            FlowVideoModel::Omni12Flash
        );
        assert_eq!(
            FlowVideoModel::parse("veo-lite").unwrap(),
            FlowVideoModel::Veo31Lite
        );
        assert_eq!(
            FlowVideoModel::parse("veo-lite-low").unwrap(),
            FlowVideoModel::Veo31LiteLowPriority
        );
        assert!(FlowVideoModel::parse("sora").is_err());

        assert_eq!(
            FlowImageResolution::parse("4k").unwrap().generation_label(),
            "2K"
        );
        assert_eq!(
            FlowImageResolution::parse("4k").unwrap().download_label(),
            "4K"
        );
        assert_eq!(
            FlowVideoResolution::parse("720p").unwrap(),
            FlowVideoResolution::R720p
        );
        assert_eq!(FlowThinkLevel::parse("med").unwrap(), FlowThinkLevel::Medium);
        assert!(validate_image_aspect("16:9").is_ok());
        assert!(validate_image_aspect("99:1").is_err());
        assert!(validate_video_aspect("9:16").is_ok());
        assert!(validate_video_aspect("1:1").is_err());
        assert!(validate_count(1).is_ok());
        assert!(validate_count(4).is_ok());
        assert!(validate_count(0).is_err());
        assert!(validate_count(5).is_err());
    }

    #[test]
    fn resolves_single_and_multi_output_paths() {
        let single = resolve_output_path(
            Some(Path::new("out/icon.png")),
            "png",
            "generated.png",
            "flow-image",
            0,
            1,
        );
        assert_eq!(single, PathBuf::from("out/icon.png"));

        let multi = resolve_output_path(
            Some(Path::new("out/icon.png")),
            "png",
            "generated.png",
            "flow-image",
            1,
            2,
        );
        assert_eq!(multi, PathBuf::from("out/icon-2.png"));
    }
}
