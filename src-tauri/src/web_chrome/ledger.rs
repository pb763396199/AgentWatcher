//! Unified local usage ledger & official quota snapshot store for Chrome-driven web AI studios
//! (`gemini-web` and `google-flow`).
//! - Append-only JSONL ledger: `<data-dir>/web-usage/ledger.jsonl`
//! - Atomic quota snapshot: `<data-dir>/web-usage/quota-snapshot.json`
//! Never fabricates official quotas: Flow records exact numeric remaining credits & reset window
//! captured from the live page; Gemini Web records exact turn counts by model/mode/think,
//! transparent estimated token throughput (clearly marked `estimated`), estimated local tokens
//! saved via zero-copy offloading, and any live rate-limit/approaching-limit warning banner.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_ENTRIES: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebUsageEntry {
    pub timestamp_ms: u64,
    pub service: String,
    pub action: String,
    pub account_index: Option<u32>,
    pub model: String,
    pub think: Option<String>,
    pub mode: String,
    pub status: String,
    pub elapsed_ms: u64,
    pub url: Option<String>,
    pub prompt_chars: usize,
    pub uploaded_files: usize,
    pub uploaded_bytes: u64,
    pub output_chars: usize,
    pub estimated_input_tokens: u64,
    pub estimated_output_tokens: u64,
    pub estimated_saved_local_tokens: u64,
    pub estimated_credits: Option<u32>,
    pub credits_before: Option<u64>,
    pub credits_after: Option<u64>,
    pub credits_delta: Option<i64>,
    pub output_count: usize,
    pub output_bytes: u64,
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowQuotaSnapshot {
    pub updated_at_ms: u64,
    pub account_index: Option<u32>,
    pub plan_tier: Option<String>,
    pub credits_remaining: Option<u64>,
    pub credits_reset_text: Option<String>,
    pub deep_think_remaining_pct: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiQuotaSnapshot {
    pub updated_at_ms: u64,
    pub account_index: Option<u32>,
    pub last_limit_warning: Option<String>,
    pub last_limit_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebQuotaSnapshot {
    pub updated_at_ms: u64,
    pub flow: Option<FlowQuotaSnapshot>,
    pub gemini: Option<GeminiQuotaSnapshot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiUsageTotals {
    pub total_requests: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub by_model: BTreeMap<String, usize>,
    pub by_mode: BTreeMap<String, usize>,
    pub uploaded_bytes: u64,
    pub output_chars: usize,
    pub estimated_input_tokens: u64,
    pub estimated_output_tokens: u64,
    pub estimated_saved_local_tokens: u64,
    pub quota_note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowUsageTotals {
    pub total_requests: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub image_outputs: usize,
    pub video_outputs: usize,
    pub zero_credit_runs: usize,
    pub estimated_credits_spent: u64,
    pub measured_credits_delta: i64,
    pub by_model: BTreeMap<String, usize>,
    pub total_output_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebUsageSummary {
    pub window_days: u64,
    pub generated_at_ms: u64,
    pub ledger_path: PathBuf,
    pub quota: WebQuotaSnapshot,
    pub gemini: GeminiUsageTotals,
    pub flow: FlowUsageTotals,
    pub recent_entries: Vec<WebUsageEntry>,
}

pub fn web_usage_dir() -> PathBuf {
    if let Ok(custom) = env::var("AGENTWATCHER_WEB_USAGE_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("AgentWatcher")
                    .join("web-usage");
            }
        }
    }
    if let Ok(home) = env::var("HOME").or_else(|_| env::var("USERPROFILE")) {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".agentwatcher")
                .join("web-usage");
        }
    }
    env::temp_dir().join("AgentWatcher").join("web-usage")
}

pub fn ledger_path() -> PathBuf {
    web_usage_dir().join("ledger.jsonl")
}

pub fn quota_snapshot_path() -> PathBuf {
    web_usage_dir().join("quota-snapshot.json")
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Conservative CJK-aware token heuristic (explicitly surfaced as `estimated*` in output).
pub fn estimate_text_tokens(text: &str) -> u64 {
    let mut cjk: u64 = 0;
    let mut other: u64 = 0;
    for ch in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch)
            || ('\u{3040}'..='\u{30FF}').contains(&ch)
            || ('\u{AC00}'..='\u{D7AF}').contains(&ch)
        {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    // ~1.5 CJK chars/token, ~4 ASCII/code chars/token.
    ((cjk * 2 + 2) / 3) + ((other + 3) / 4)
}

pub fn estimate_bytes_tokens(bytes: u64) -> u64 {
    (bytes + 3) / 4
}

pub fn record_entry(entry: &WebUsageEntry) {
    let path = ledger_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(mut line) = serde_json::to_string(entry) else {
        return;
    };
    line.push('\n');
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
    }
}

pub fn load_quota_snapshot() -> WebQuotaSnapshot {
    let path = quota_snapshot_path();
    let Ok(raw) = fs::read(&path) else {
        return WebQuotaSnapshot::default();
    };
    serde_json::from_slice(&raw).unwrap_or_default()
}

fn save_quota_snapshot(snap: &WebQuotaSnapshot) {
    let path = quota_snapshot_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(bytes) = serde_json::to_vec_pretty(snap) else {
        return;
    };
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn update_flow_quota(
    account_index: Option<u32>,
    plan_tier: Option<String>,
    credits_remaining: Option<u64>,
    credits_reset_text: Option<String>,
    deep_think_remaining_pct: Option<u8>,
) {
    if plan_tier.is_none()
        && credits_remaining.is_none()
        && credits_reset_text.is_none()
        && deep_think_remaining_pct.is_none()
    {
        return;
    }
    let ts = now_ms();
    let mut snap = load_quota_snapshot();
    let mut cur = snap.flow.unwrap_or_default();
    cur.updated_at_ms = ts;
    if account_index.is_some() {
        cur.account_index = account_index;
    }
    if plan_tier.is_some() {
        cur.plan_tier = plan_tier;
    }
    if credits_remaining.is_some() {
        cur.credits_remaining = credits_remaining;
    }
    if credits_reset_text.is_some() {
        cur.credits_reset_text = credits_reset_text;
    }
    if deep_think_remaining_pct.is_some() {
        cur.deep_think_remaining_pct = deep_think_remaining_pct;
    }
    snap.updated_at_ms = ts;
    snap.flow = Some(cur);
    save_quota_snapshot(&snap);
}

pub fn update_gemini_quota_warning(account_index: Option<u32>, warning: Option<String>) {
    let ts = now_ms();
    let mut snap = load_quota_snapshot();
    let mut cur = snap.gemini.unwrap_or_default();
    cur.updated_at_ms = ts;
    if account_index.is_some() {
        cur.account_index = account_index;
    }
    if let Some(msg) = warning {
        cur.last_limit_warning = Some(msg);
        cur.last_limit_at_ms = Some(ts);
    }
    snap.updated_at_ms = ts;
    snap.gemini = Some(cur);
    save_quota_snapshot(&snap);
}

pub fn summarize_usage(service_filter: Option<&str>, window_days: u64) -> WebUsageSummary {
    let now = now_ms();
    let cutoff_ms = if window_days == 0 {
        0
    } else {
        now.saturating_sub(window_days.saturating_mul(86_400_000))
    };

    let path = ledger_path();
    let mut gemini = GeminiUsageTotals {
        quota_note: "Gemini 网页端采用包月滑动时间窗软限额（官方不暴露精确剩余次数或 Token 账单）；以下为本地真实请求计数、吞吐估算与替主控省下的本地 Token。".to_string(),
        ..Default::default()
    };
    let mut flow = FlowUsageTotals::default();
    let mut recent: Vec<WebUsageEntry> = Vec::new();

    if let Ok(content) = fs::read_to_string(&path) {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<WebUsageEntry>(trimmed) else {
                continue;
            };
            if entry.timestamp_ms < cutoff_ms {
                continue;
            }
            if let Some(svc) = service_filter {
                if entry.service != svc {
                    continue;
                }
            }
            match entry.service.as_str() {
                "gemini-web" => {
                    gemini.total_requests += 1;
                    if entry.status == "ok" {
                        gemini.succeeded += 1;
                    } else {
                        gemini.failed += 1;
                    }
                    *gemini.by_model.entry(entry.model.clone()).or_insert(0) += 1;
                    *gemini.by_mode.entry(entry.mode.clone()).or_insert(0) += 1;
                    gemini.uploaded_bytes = gemini.uploaded_bytes.saturating_add(entry.uploaded_bytes);
                    gemini.output_chars = gemini.output_chars.saturating_add(entry.output_chars);
                    gemini.estimated_input_tokens = gemini
                        .estimated_input_tokens
                        .saturating_add(entry.estimated_input_tokens);
                    gemini.estimated_output_tokens = gemini
                        .estimated_output_tokens
                        .saturating_add(entry.estimated_output_tokens);
                    gemini.estimated_saved_local_tokens = gemini
                        .estimated_saved_local_tokens
                        .saturating_add(entry.estimated_saved_local_tokens);
                }
                "google-flow" => {
                    flow.total_requests += 1;
                    if entry.status == "ok" {
                        flow.succeeded += 1;
                    } else {
                        flow.failed += 1;
                    }
                    if entry.action == "image" {
                        flow.image_outputs += entry.output_count;
                    } else if entry.action == "video" {
                        flow.video_outputs += entry.output_count;
                    }
                    if entry.status == "ok" && entry.estimated_credits == Some(0) {
                        flow.zero_credit_runs += 1;
                    }
                    if entry.status == "ok" {
                        if let Some(est) = entry.estimated_credits {
                            flow.estimated_credits_spent =
                                flow.estimated_credits_spent.saturating_add(est as u64);
                        }
                    }
                    if let Some(delta) = entry.credits_delta {
                        flow.measured_credits_delta += delta;
                    }
                    *flow.by_model.entry(entry.model.clone()).or_insert(0) += 1;
                    flow.total_output_bytes =
                        flow.total_output_bytes.saturating_add(entry.output_bytes);
                }
                _ => {}
            }
            recent.push(entry);
        }
    }

    if recent.len() > MAX_RECENT_ENTRIES {
        let keep_from = recent.len() - MAX_RECENT_ENTRIES;
        recent = recent.split_off(keep_from);
    }
    recent.reverse();

    WebUsageSummary {
        window_days,
        generated_at_ms: now,
        ledger_path: path,
        quota: load_quota_snapshot(),
        gemini,
        flow,
        recent_entries: recent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_summarizes_gemini_and_flow_usage_and_quotas() {
        let dir = env::temp_dir().join(format!("aw-ledger-test-{}", uuid::Uuid::new_v4()));
        env::set_var("AGENTWATCHER_WEB_USAGE_DIR", &dir);

        let ts = now_ms();
        record_entry(&WebUsageEntry {
            timestamp_ms: ts,
            service: "gemini-web".to_string(),
            action: "ask".to_string(),
            account_index: Some(1),
            model: "carbon".to_string(),
            think: Some("low".to_string()),
            mode: "chat".to_string(),
            status: "ok".to_string(),
            elapsed_ms: 12000,
            url: Some("https://gemini.google.com/u/1/app/abc".to_string()),
            prompt_chars: 100,
            uploaded_files: 2,
            uploaded_bytes: 400_000,
            output_chars: 8_000,
            estimated_input_tokens: 100_025,
            estimated_output_tokens: 2_500,
            estimated_saved_local_tokens: 102_500,
            estimated_credits: None,
            credits_before: None,
            credits_after: None,
            credits_delta: None,
            output_count: 1,
            output_bytes: 12_000,
            resolution: None,
        });
        record_entry(&WebUsageEntry {
            timestamp_ms: ts,
            service: "google-flow".to_string(),
            action: "image".to_string(),
            account_index: Some(1),
            model: "Nano Banana 3".to_string(),
            think: Some("medium".to_string()),
            mode: "/image".to_string(),
            status: "ok".to_string(),
            elapsed_ms: 48000,
            url: Some("https://flow.google.com/u/1/project/p1".to_string()),
            prompt_chars: 220,
            uploaded_files: 3,
            uploaded_bytes: 900_000,
            output_chars: 0,
            estimated_input_tokens: 0,
            estimated_output_tokens: 0,
            estimated_saved_local_tokens: 0,
            estimated_credits: Some(0),
            credits_before: Some(25050),
            credits_after: Some(25050),
            credits_delta: Some(0),
            output_count: 1,
            output_bytes: 1_897_009,
            resolution: Some("2K".to_string()),
        });
        update_flow_quota(
            Some(1),
            Some("ULTRA".to_string()),
            Some(25050),
            Some("重置时间：1月22日22:39".to_string()),
            Some(100),
        );

        let all = summarize_usage(None, 7);
        assert_eq!(all.gemini.total_requests, 1);
        assert_eq!(all.gemini.estimated_saved_local_tokens, 102_500);
        assert_eq!(all.flow.total_requests, 1);
        assert_eq!(all.flow.image_outputs, 1);
        assert_eq!(all.flow.zero_credit_runs, 1);
        assert_eq!(
            all.quota.flow.as_ref().and_then(|f| f.credits_remaining),
            Some(25050)
        );
        assert_eq!(all.recent_entries.len(), 2);

        env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
        let _ = fs::remove_dir_all(&dir);
    }
}
