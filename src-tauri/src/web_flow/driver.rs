//! Google Flow (`https://flow.google.com`) CDP automation state machine.
//! Built directly against live 2026 Flow DOM:
//! - Multi-account `/u/<n>/` auto-detection & explicit `--account` routing
//! - Onboarding modal (`最新资讯` / `开始使用`) and `.walkthrough-click-shield` (`跳过`) auto-dismissal
//! - Direct generation slash modes (`/image`, `/video`, `/animate`) bypassing conversational agent
//! - Settings popup (`button.settings-trigger-button`) configuration & live credit-cost guard
//! - Zero-copy `<input type="file">` uploads (`DOM.setFileInputFiles`) and `Browser.setDownloadBehavior` downloads
//! - Trusted CDP click (`Input.dispatchMouseEvent`) for reCAPTCHA-protected `开始生成` submission

use crate::web_chrome::cdp::CdpClient;
use crate::web_chrome::{detect_preferred_google_account, extract_google_account_index};
use crate::web_flow::{
    env_flow_account, move_downloaded_file, resolve_output_path, FlowImageRequest, FlowMediaResult,
    FlowStatus, FlowTabStatus, FlowThinkLevel, FlowVideoRequest, WebFlowError,
    DEFAULT_FLOW_DOWNLOAD_TIMEOUT_SECS, FLOW_HOST_PREFIX,
};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const READY_WAIT_SECS: u64 = 30;
const UPLOAD_WAIT_SECS: u64 = 60;
const POLL_INTERVAL: Duration = Duration::from_millis(1200);

struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Read-only inspection of all open Google Flow tabs (0 credits, never opens new tabs).
pub fn inspect_flow_status(
    cdp: &mut CdpClient,
    endpoint_source: &str,
    requested_account: Option<u32>,
) -> Result<FlowStatus, WebFlowError> {
    let chrome_version = cdp
        .send_browser("Browser.getVersion", json!({}))
        .ok()
        .and_then(|v| v.get("product").and_then(Value::as_str).map(str::to_string));

    let targets = cdp.send_browser("Target.getTargets", json!({}))?;
    let infos = targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut flow_tabs = Vec::new();
    for info in infos {
        if info.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        let url = info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !url.contains("flow.google.com") {
            continue;
        }
        let target_id = info
            .get("targetId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = info
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let account_index = extract_google_account_index(&url, FLOW_HOST_PREFIX);
        let project_id = extract_flow_project_id(&url).map(str::to_string);

        let mut logged_in = !url.contains("accounts.google.com");
        let mut is_generating = false;
        let mut plan_tier = None;
        let mut credits_remaining = None;
        let mut credits_reset_text = None;

        if let Ok(attached) = cdp.send_browser(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        ) {
            if let Some(sid) = attached.get("sessionId").and_then(Value::as_str) {
                let probe_js = r#"(async () => {
                    const sleep = (ms) => new Promise(r => setTimeout(r, ms));
                    const url = location.href;
                    const isLogin = url.includes('accounts.google.com');
                    const editor = document.querySelector('.ProseMirror[role="textbox"], [role="textbox"]');
                    const stopBtn = Array.from(document.querySelectorAll('button')).find(b =>
                        /^(停止|Stop)$/i.test((b.getAttribute('aria-label') || '').trim())
                        || /(^|\n|\s)(停止|Stop)$/i.test((b.innerText || '').trim())
                    );
                    let planTier = null;
                    let credits = null;
                    let resetText = null;

                    const nav = document.querySelector('[role="navigation"]');
                    if (nav) {
                        const navText = nav.innerText || '';
                        if (/\bULTRA\b/i.test(navText)) planTier = 'ULTRA';
                        else if (/\bPRO\b/i.test(navText)) planTier = 'PRO';
                        // Non-destructive quick peek at account popover if no modal/shield blocks it
                        if (!document.querySelector('.walkthrough-click-shield, .cdk-overlay-pane')) {
                            const accBtn = Array.from(nav.querySelectorAll('button')).find(b =>
                                /账号详情|Account details/i.test((b.getAttribute('aria-label') || '') + ' ' + (b.innerText || ''))
                            );
                            if (accBtn) {
                                accBtn.click();
                                await sleep(350);
                                const pane = document.querySelector('.cdk-overlay-pane');
                                if (pane) {
                                    const txt = pane.innerText || '';
                                    if (/\bULTRA\b/i.test(txt)) planTier = 'ULTRA';
                                    else if (/\bPRO\b/i.test(txt)) planTier = 'PRO';
                                    const cm = txt.match(/([\d,]+)\s*(个\s*Google\s*Flow\s*点数|Google\s*Flow\s*credits?|AI\s*credits?|credits?)/i);
                                    if (cm) credits = parseInt(cm[1].replace(/,/g, ''), 10);
                                    const rm = txt.match(/(重置时间[：:][^\n]+|Resets?[^\n]+)/i);
                                    if (rm) resetText = rm[1].trim();
                                    const closeBtn = pane.querySelector('button[aria-label*="关闭"], button[aria-label*="Close"]');
                                    if (closeBtn) closeBtn.click();
                                    else document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
                                    await sleep(150);
                                }
                            }
                        }
                    }

                    return {
                        loggedIn: !isLogin && (!!editor || !!nav),
                        isGenerating: !!stopBtn,
                        planTier,
                        credits,
                        resetText
                    };
                })()"#;

                if let Ok(val) = cdp.eval_json(sid, probe_js, true, Duration::from_secs(8)) {
                    logged_in = val.get("loggedIn").and_then(Value::as_bool).unwrap_or(logged_in);
                    is_generating = val
                        .get("isGenerating")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    plan_tier = val
                        .get("planTier")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    credits_remaining = val.get("credits").and_then(Value::as_u64);
                    credits_reset_text = val
                        .get("resetText")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                let _ = cdp.send_browser("Target.detachFromTarget", json!({ "sessionId": sid }));
            }
        }

        if plan_tier.is_some() || credits_remaining.is_some() || credits_reset_text.is_some() {
            crate::web_chrome::ledger::update_flow_quota(
                account_index,
                plan_tier.clone(),
                credits_remaining,
                credits_reset_text.clone(),
                None,
            );
        }

        flow_tabs.push(FlowTabStatus {
            target_id,
            url,
            title,
            account_index,
            project_id,
            logged_in,
            is_generating,
            plan_tier,
            credits_remaining,
            credits_reset_text,
        });
    }

    let saved_state = crate::web_chrome::state::load_state();
    let preferred_account = requested_account
        .or_else(env_flow_account)
        .or_else(|| flow_tabs.iter().find_map(|t| t.account_index))
        .or(saved_state.flow_default_account)
        .or_else(|| detect_preferred_google_account(cdp, "https://gemini.google.com"));

    let cached_quota = crate::web_chrome::ledger::load_quota_snapshot().flow;

    Ok(FlowStatus {
        connected: true,
        endpoint_source: endpoint_source.to_string(),
        chrome_version,
        preferred_account,
        default_project_url: saved_state.flow_default_project_url,
        cached_quota,
        flow_tabs,
    })
}

/// Execute Google Flow `/image` generation and zero-copy download outputs to disk.
pub fn execute_image(
    cdp: &mut CdpClient,
    request: &FlowImageRequest,
) -> Result<FlowMediaResult, WebFlowError> {
    with_flow_session(
        cdp,
        request.project.as_deref(),
        request.account,
        request.keep_tab,
        |cdp, sid, resolved_account, started| {
            let plan = FlowExecutionPlan {
                kind: "image",
                mode: "/image",
                model_label: request.model.ui_needle(),
                think_label: request.think.map(|t| format!("{t:?}").to_ascii_lowercase()),
                aspect: &request.aspect,
                download_resolution: request.resolution.download_label(),
                count: request.count,
                prompt: &request.prompt,
                out: request.out.as_deref(),
                default_ext: "png",
                file_prefix: "flow-image",
                max_credits: request.max_credits,
                dry_run: request.dry_run,
                is_default_project: request.project.is_none(),
                timeout: Duration::from_secs(request.effective_timeout_secs()),
                uploaded_files: request.refs.clone(),
            };
            run_media_pipeline(
                cdp,
                sid,
                resolved_account,
                started,
                &plan,
                |cdp, sid| {
                    configure_image_settings(
                        cdp,
                        sid,
                        request.model.ui_needle(),
                        &request.aspect,
                        request.resolution.generation_label(),
                        request.think,
                        request.count,
                    )
                },
                |cdp, sid| {
                    if !request.refs.is_empty() {
                        upload_reference_media(cdp, sid, &request.refs)?;
                    }
                    Ok(())
                },
            )
        },
    )
}

/// Execute Google Flow `/video` or `/animate` generation and zero-copy download outputs to disk.
pub fn execute_video(
    cdp: &mut CdpClient,
    request: &FlowVideoRequest,
) -> Result<FlowMediaResult, WebFlowError> {
    with_flow_session(
        cdp,
        request.project.as_deref(),
        request.account,
        request.keep_tab,
        |cdp, sid, resolved_account, started| {
            let mode = if request.is_animate_mode() {
                "/animate"
            } else {
                "/video"
            };
            let mut uploaded_files = Vec::new();
            if let Some(ref f) = request.first_frame {
                uploaded_files.push(f.clone());
            }
            if let Some(ref l) = request.last_frame {
                uploaded_files.push(l.clone());
            }
            uploaded_files.extend(request.refs.iter().cloned());

            let plan = FlowExecutionPlan {
                kind: "video",
                mode,
                model_label: request.model.ui_needle(),
                think_label: None,
                aspect: &request.aspect,
                download_resolution: request.resolution.download_label(),
                count: request.count,
                prompt: &request.prompt,
                out: request.out.as_deref(),
                default_ext: "mp4",
                file_prefix: "flow-video",
                max_credits: request.max_credits,
                dry_run: request.dry_run,
                is_default_project: request.project.is_none(),
                timeout: Duration::from_secs(request.effective_timeout_secs()),
                uploaded_files,
            };
            run_media_pipeline(
                cdp,
                sid,
                resolved_account,
                started,
                &plan,
                |cdp, sid| {
                    configure_video_settings(
                        cdp,
                        sid,
                        request.model.ui_needle(),
                        &request.aspect,
                        request.resolution.generation_label(),
                        request.count,
                    )
                },
                |cdp, sid| {
                    if request.is_animate_mode() {
                        if let Some(ref first) = request.first_frame {
                            upload_animate_frame(cdp, sid, true, first)?;
                        }
                        if let Some(ref last) = request.last_frame {
                            upload_animate_frame(cdp, sid, false, last)?;
                        }
                    } else if !request.refs.is_empty() {
                        upload_reference_media(cdp, sid, &request.refs)?;
                    }
                    Ok(())
                },
            )
        },
    )
}

fn with_flow_session<F>(
    cdp: &mut CdpClient,
    project: Option<&str>,
    account: Option<u32>,
    _keep_tab: bool,
    f: F,
) -> Result<FlowMediaResult, WebFlowError>
where
    F: FnOnce(&mut CdpClient, &str, Option<u32>, Instant) -> Result<FlowMediaResult, WebFlowError>,
{
    let started = Instant::now();
    let (target_id, _created_tab, resolved_account, navigate_url) =
        acquire_flow_target(cdp, project, account)?;
    let attach = cdp.send_browser(
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
    )?;
    let session_id = attach
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| WebFlowError::ProtocolError {
            detail: "Target.attachToTarget 未返回 sessionId".to_string(),
        })?
        .to_string();

    if let Some(url) = navigate_url {
        let _ = cdp.navigate_in_place(&session_id, &url);
        thread::sleep(Duration::from_millis(600));
    }

    let res = f(cdp, &session_id, resolved_account, started);

    let _ = cdp.send_browser("Target.detachFromTarget", json!({ "sessionId": session_id }));
    // Keep the single pinned Flow worker tab warm across calls so we never spawn extra tabs.
    res
}

struct FlowExecutionPlan<'a> {
    kind: &'static str,
    mode: &'static str,
    model_label: &'static str,
    think_label: Option<String>,
    aspect: &'a str,
    download_resolution: &'static str,
    count: u8,
    prompt: &'a str,
    out: Option<&'a std::path::Path>,
    default_ext: &'static str,
    file_prefix: &'static str,
    max_credits: Option<u32>,
    dry_run: bool,
    is_default_project: bool,
    timeout: Duration,
    uploaded_files: Vec<PathBuf>,
}

fn run_media_pipeline<FConfig, FUpload>(
    cdp: &mut CdpClient,
    sid: &str,
    resolved_account: Option<u32>,
    started: Instant,
    plan: &FlowExecutionPlan<'_>,
    configure_settings: FConfig,
    upload_media: FUpload,
) -> Result<FlowMediaResult, WebFlowError>
where
    FConfig: FnOnce(&mut CdpClient, &str) -> Result<(Option<String>, Option<u32>), WebFlowError>,
    FUpload: FnOnce(&mut CdpClient, &str) -> Result<(), WebFlowError>,
{
    let (project_url, created_new_project) = ensure_flow_project_media_workspace(cdp, sid)?;
    let account_index =
        extract_google_account_index(&project_url, FLOW_HOST_PREFIX).or(resolved_account);

    if plan.is_default_project && project_url.contains("/project/") {
        if created_new_project {
            rename_flow_project_best_effort(cdp, sid, "AgentWatcher Studio");
        }
        let persisted_url = canonical_flow_project_url(&project_url);
        crate::web_chrome::state::update_state(|s| {
            s.flow_default_project_url = Some(persisted_url);
            if account_index.is_some() {
                s.flow_default_account = account_index;
            }
        });
    }

    // Non-destructive 0-credit quota peek from the project sidebar before submission.
    let (tier_before, credits_before, reset_before) = peek_flow_account_quota(cdp, sid);
    crate::web_chrome::ledger::update_flow_quota(
        account_index,
        tier_before,
        credits_before,
        reset_before,
        None,
    );

    activate_slash_command(cdp, sid, plan.mode)?;
    let (active_settings_label, estimated_credits) = configure_settings(cdp, sid)?;
    check_credit_guard(estimated_credits, plan.max_credits)?;

    if plan.dry_run {
        return Ok(FlowMediaResult {
            engine: "chrome-cdp/google-flow".to_string(),
            kind: plan.kind.to_string(),
            mode: plan.mode.to_string(),
            output_paths: Vec::new(),
            byte_sizes: Vec::new(),
            project_url,
            account_index,
            model: plan.model_label.to_string(),
            active_settings_label,
            aspect: plan.aspect.to_string(),
            resolution: plan.download_resolution.to_string(),
            count: plan.count,
            estimated_credits,
            credits_remaining: credits_before,
            credits_delta: None,
            dry_run: true,
            uploaded_files: plan.uploaded_files.clone(),
            capture_method: "dry-run".to_string(),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    let uploaded_bytes: u64 = plan
        .uploaded_files
        .iter()
        .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum();

    let run_res: Result<(Vec<PathBuf>, Vec<u64>, String), WebFlowError> = (|| {
        upload_media(cdp, sid)?;
        let baseline_tiles = count_media_tiles(cdp, sid)?;
        fill_prompt_and_submit(cdp, sid, plan.prompt)?;
        let new_tile_count =
            wait_for_generation_tiles(cdp, sid, baseline_tiles, plan.count as usize, plan.timeout)?;

        download_new_tiles(
            cdp,
            sid,
            new_tile_count.min(plan.count as usize),
            plan.out,
            plan.default_ext,
            plan.file_prefix,
            Some(plan.download_resolution),
        )
    })();

    let (tier_after, credits_after, reset_after) = peek_flow_account_quota(cdp, sid);
    crate::web_chrome::ledger::update_flow_quota(
        account_index,
        tier_after,
        credits_after,
        reset_after,
        None,
    );
    let credits_delta = match (credits_before, credits_after) {
        (Some(before), Some(after)) => Some(before as i64 - after as i64),
        _ => None,
    };

    match run_res {
        Ok((output_paths, byte_sizes, capture_method)) => {
            let output_bytes: u64 = byte_sizes.iter().copied().sum();
            let elapsed_ms = started.elapsed().as_millis() as u64;
            crate::web_chrome::ledger::record_entry(&crate::web_chrome::ledger::WebUsageEntry {
                timestamp_ms: crate::web_chrome::ledger::now_ms(),
                service: "google-flow".to_string(),
                action: plan.kind.to_string(),
                account_index,
                model: plan.model_label.to_string(),
                think: plan.think_label.clone(),
                mode: plan.mode.to_string(),
                status: "ok".to_string(),
                elapsed_ms,
                url: Some(project_url.clone()),
                prompt_chars: plan.prompt.chars().count(),
                uploaded_files: plan.uploaded_files.len(),
                uploaded_bytes,
                output_chars: 0,
                estimated_input_tokens: 0,
                estimated_output_tokens: 0,
                estimated_saved_local_tokens: 0,
                estimated_credits,
                credits_before,
                credits_after,
                credits_delta,
                output_count: output_paths.len(),
                output_bytes,
                resolution: Some(plan.download_resolution.to_string()),
            });
            Ok(FlowMediaResult {
                engine: "chrome-cdp/google-flow".to_string(),
                kind: plan.kind.to_string(),
                mode: plan.mode.to_string(),
                output_paths,
                byte_sizes,
                project_url,
                account_index,
                model: plan.model_label.to_string(),
                active_settings_label,
                aspect: plan.aspect.to_string(),
                resolution: plan.download_resolution.to_string(),
                count: plan.count,
                estimated_credits,
                credits_remaining: credits_after.or(credits_before),
                credits_delta,
                dry_run: false,
                uploaded_files: plan.uploaded_files.clone(),
                capture_method,
                elapsed_ms,
            })
        }
        Err(err) => {
            crate::web_chrome::ledger::record_entry(&crate::web_chrome::ledger::WebUsageEntry {
                timestamp_ms: crate::web_chrome::ledger::now_ms(),
                service: "google-flow".to_string(),
                action: plan.kind.to_string(),
                account_index,
                model: plan.model_label.to_string(),
                think: plan.think_label.clone(),
                mode: plan.mode.to_string(),
                status: err.code().to_string(),
                elapsed_ms: started.elapsed().as_millis() as u64,
                url: Some(project_url),
                prompt_chars: plan.prompt.chars().count(),
                uploaded_files: plan.uploaded_files.len(),
                uploaded_bytes,
                output_chars: 0,
                estimated_input_tokens: 0,
                estimated_output_tokens: 0,
                estimated_saved_local_tokens: 0,
                estimated_credits,
                credits_before,
                credits_after,
                credits_delta,
                output_count: 0,
                output_bytes: 0,
                resolution: Some(plan.download_resolution.to_string()),
            });
            Err(err)
        }
    }
}

fn canonical_flow_project_url(url: &str) -> String {
    if let Some((prefix, tail)) = url.split_once("/project/") {
        if let Some(proj_id) = tail.split(['/', '?', '#']).next().filter(|s| !s.is_empty()) {
            return format!("{prefix}/project/{proj_id}");
        }
    }
    url.to_string()
}

fn rename_flow_project_best_effort(cdp: &mut CdpClient, sid: &str, name: &str) {
    let name_js = serde_json::to_string(name).unwrap_or_else(|_| "\"AgentWatcher Studio\"".to_string());
    let js = format!(
        r#"(async () => {{
            const input = document.querySelector('input.editable-text-input, [class*="project-title"] input');
            if (!input) return false;
            input.focus();
            input.value = {name_js};
            input.dispatchEvent(new Event('input', {{ bubbles: true }}));
            input.dispatchEvent(new Event('change', {{ bubbles: true }}));
            input.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Enter', bubbles: true }}));
            input.blur();
            return true;
        }})()"#
    );
    let _ = cdp.eval_json(sid, &js, true, Duration::from_secs(4));
}

fn peek_flow_account_quota(
    cdp: &mut CdpClient,
    sid: &str,
) -> (Option<String>, Option<u64>, Option<String>) {
    let probe_js = r#"(async () => {
        const sleep = (ms) => new Promise(r => setTimeout(r, ms));
        let planTier = null;
        let credits = null;
        let resetText = null;
        const nav = document.querySelector('[role="navigation"]');
        if (!nav) return { planTier, credits, resetText };
        const navText = nav.innerText || '';
        if (/\bULTRA\b/i.test(navText)) planTier = 'ULTRA';
        else if (/\bPRO\b/i.test(navText)) planTier = 'PRO';
        if (!document.querySelector('.walkthrough-click-shield, .cdk-overlay-pane')) {
            const accBtn = Array.from(nav.querySelectorAll('button')).find(b =>
                /账号详情|Account details/i.test((b.getAttribute('aria-label') || '') + ' ' + (b.innerText || ''))
            );
            if (accBtn) {
                accBtn.click();
                await sleep(320);
                const pane = document.querySelector('.cdk-overlay-pane');
                if (pane) {
                    const txt = pane.innerText || '';
                    if (/\bULTRA\b/i.test(txt)) planTier = 'ULTRA';
                    else if (/\bPRO\b/i.test(txt)) planTier = 'PRO';
                    const cm = txt.match(/([\d,]+)\s*(个\s*Google\s*Flow\s*点数|Google\s*Flow\s*credits?|AI\s*credits?|credits?)/i);
                    if (cm) credits = parseInt(cm[1].replace(/,/g, ''), 10);
                    const rm = txt.match(/(重置时间[：:][^\n]+|Resets?[^\n]+)/i);
                    if (rm) resetText = rm[1].trim();
                    const closeBtn = pane.querySelector('button[aria-label*="关闭"], button[aria-label*="Close"]');
                    if (closeBtn) closeBtn.click();
                    else document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
                    await sleep(150);
                }
            }
        }
        return { planTier, credits, resetText };
    })()"#;

    let Ok(val) = cdp.eval_json(sid, probe_js, true, Duration::from_secs(6)) else {
        return (None, None, None);
    };
    let plan_tier = val
        .get("planTier")
        .and_then(Value::as_str)
        .map(str::to_string);
    let credits = val.get("credits").and_then(Value::as_u64);
    let reset_text = val
        .get("resetText")
        .and_then(Value::as_str)
        .map(str::to_string);
    (plan_tier, credits, reset_text)
}

fn acquire_flow_target(
    cdp: &mut CdpClient,
    explicit_project: Option<&str>,
    explicit_account: Option<u32>,
) -> Result<(String, bool, Option<u32>, Option<String>), WebFlowError> {
    // Validate explicit project URL/ID first so invalid/non-Flow URLs never touch Chrome targets.
    if explicit_project.is_some() {
        let _ = normalize_flow_target_url(explicit_project, explicit_account)?;
    }

    let saved_state = crate::web_chrome::state::load_state();
    let preferred_account = explicit_account
        .or_else(env_flow_account)
        .or_else(|| detect_preferred_google_account(cdp, FLOW_HOST_PREFIX))
        .or(saved_state.flow_default_account)
        .or_else(|| detect_preferred_google_account(cdp, "https://gemini.google.com"));

    // Reuse saved default project when caller did not specify --project and account matches.
    let saved_default_project = saved_state.flow_default_project_url.as_deref().filter(|url| {
        match explicit_account {
            None => true,
            Some(acc) => {
                extract_google_account_index(url, FLOW_HOST_PREFIX) == Some(acc)
                    || saved_state.flow_default_account == Some(acc)
            }
        }
    });
    let effective_project = explicit_project.or(saved_default_project);
    let desired_url = normalize_flow_target_url(effective_project, preferred_account)?;
    let desired_project_id = effective_project.and_then(extract_flow_project_id);

    let targets = cdp.send_browser("Target.getTargets", json!({}))?;
    let page_infos: Vec<Value> = targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.get("type").and_then(Value::as_str) == Some("page"))
        .collect();

    // 1. Reuse already-open tab on the exact target project (0 new tabs, 0 navigation).
    if let Some(needle) = desired_project_id {
        for info in &page_infos {
            let existing_url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if existing_url.contains("flow.google.com") && existing_url.contains(needle) {
                if let Some(tid) = info.get("targetId").and_then(Value::as_str) {
                    let acc = extract_google_account_index(existing_url, FLOW_HOST_PREFIX)
                        .or(preferred_account);
                    if explicit_project.is_none() {
                        let tid_owned = tid.to_string();
                        crate::web_chrome::state::update_state(|s| {
                            s.flow_worker_target_id = Some(tid_owned);
                        });
                    }
                    return Ok((tid.to_string(), false, acc, None));
                }
            }
        }
    }

    // 2. Reuse our pinned Flow worker tab in-place (0 new tabs!).
    if let Some(ref pinned_tid) = saved_state.flow_worker_target_id {
        if let Some(info) = page_infos
            .iter()
            .find(|i| i.get("targetId").and_then(Value::as_str) == Some(pinned_tid.as_str()))
        {
            let existing_url = info.get("url").and_then(Value::as_str).unwrap_or("");
            let acc = extract_google_account_index(existing_url, FLOW_HOST_PREFIX)
                .or(preferred_account);
            let nav = if let Some(needle) = desired_project_id {
                if existing_url.contains("flow.google.com") && existing_url.contains(needle) {
                    None
                } else {
                    Some(desired_url.clone())
                }
            } else if existing_url.contains("flow.google.com")
                && existing_url.contains("/project/")
                && (preferred_account.is_none()
                    || extract_google_account_index(existing_url, FLOW_HOST_PREFIX)
                        == preferred_account)
            {
                None
            } else if existing_url == desired_url {
                None
            } else {
                Some(desired_url.clone())
            };
            return Ok((pinned_tid.clone(), false, acc, nav));
        }
    }

    // 3. Adopt an existing open Flow tab on the matching account and pin it (0 new tabs!).
    let matching_flow_tab = page_infos
        .iter()
        .filter(|i| {
            let url = i.get("url").and_then(Value::as_str).unwrap_or("");
            url.contains("flow.google.com")
                && (preferred_account.is_none()
                    || extract_google_account_index(url, FLOW_HOST_PREFIX) == preferred_account)
        })
        .max_by_key(|i| {
            let url = i.get("url").and_then(Value::as_str).unwrap_or("");
            usize::from(url.contains("/project/"))
        });

    if let Some(info) = matching_flow_tab {
        if let Some(tid) = info.get("targetId").and_then(Value::as_str) {
            let existing_url = info.get("url").and_then(Value::as_str).unwrap_or("");
            let acc = extract_google_account_index(existing_url, FLOW_HOST_PREFIX)
                .or(preferred_account);
            let tid_owned = tid.to_string();
            crate::web_chrome::state::update_state(|s| {
                s.flow_worker_target_id = Some(tid_owned.clone());
            });
            let nav = if let Some(needle) = desired_project_id {
                if existing_url.contains(needle) {
                    None
                } else {
                    Some(desired_url.clone())
                }
            } else {
                None
            };
            return Ok((tid_owned, false, acc, nav));
        }
    }

    // 4. Only when ZERO matching Flow tabs exist, create ONE background worker tab and pin it.
    let resolved_acc =
        extract_google_account_index(&desired_url, FLOW_HOST_PREFIX).or(preferred_account);
    let created = cdp.send_browser(
        "Target.createTarget",
        json!({
            "url": desired_url,
            "background": true,
        }),
    )?;
    let tid = created
        .get("targetId")
        .and_then(Value::as_str)
        .ok_or_else(|| WebFlowError::ProtocolError {
            detail: "Target.createTarget 未返回 targetId".to_string(),
        })?
        .to_string();
    let tid_clone = tid.clone();
    crate::web_chrome::state::update_state(|s| {
        s.flow_worker_target_id = Some(tid_clone);
    });
    Ok((tid, true, resolved_acc, None))
}

fn check_credit_guard(
    estimated_credits: Option<u32>,
    max_credits: Option<u32>,
) -> Result<(), WebFlowError> {
    if let (Some(est), Some(cap)) = (estimated_credits, max_credits) {
        if est > cap {
            return Err(WebFlowError::InsufficientCredits {
                detail: format!(
                    "预估消耗 {est} 个 Google Flow 点数，超过 --max-credits 上限（{cap}），已中止提交（本次消耗 0 点数）。"
                ),
            });
        }
    }
    Ok(())
}

/// Wait for Flow page load, check auth/CAPTCHA, create a project if currently on home page,
/// switch from `/chat/new` to `/project/<uuid>` media gallery view, and dismiss onboarding shields.
fn ensure_flow_project_media_workspace(
    cdp: &mut CdpClient,
    sid: &str,
) -> Result<(String, bool), WebFlowError> {
    let deadline = Instant::now() + Duration::from_secs(READY_WAIT_SECS);
    let mut clicked_new_project = false;
    let mut clicked_all_media = false;

    loop {
        let js = r#"(async () => {
            const url = location.href;
            const isLogin = url.includes('accounts.google.com');
            const captcha = !!document.querySelector('iframe[src*="recaptcha/api2/bframe"], iframe[title*="recaptcha challenge"]');
            if (isLogin || captcha) {
                return { state: isLogin ? 'login' : 'captcha', url };
            }

            // Dismiss onboarding modals / walkthrough shields / cookie banners whenever present.
            const getStarted = Array.from(document.querySelectorAll('[role="dialog"] button')).find(b =>
                /开始使用|Get started|Got it/i.test((b.innerText || '').trim())
            );
            if (getStarted) { getStarted.click(); return { state: 'dismissed-modal', url }; }

            const skipTour = Array.from(document.querySelectorAll('.walkthrough-dialog button, .walkthrough-overlay button')).find(b =>
                /跳过|Skip/i.test((b.innerText || '').trim())
            );
            if (skipTour) { skipTour.click(); return { state: 'dismissed-tour', url }; }

            const cookieOk = document.querySelector('.glue-cookie-notification-bar__accept');
            if (cookieOk) { cookieOk.click(); }

            const isProject = /\/project\/[^/]+/.test(url);
            const isSubRoute = /\/project\/[^/]+\/(chat|tools|trash|edit)/.test(url);
            const editor = document.querySelector('.ProseMirror[role="textbox"]');
            const shield = !!document.querySelector('.walkthrough-click-shield');

            if (isProject && !isSubRoute && editor && !shield) {
                return { state: 'ready', url };
            }

            if (isProject && isSubRoute) {
                const allMediaLink = Array.from(document.querySelectorAll('[role="navigation"] a')).find(a =>
                    /所有媒体|All media/i.test((a.innerText || '') + ' ' + (a.getAttribute('aria-label') || ''))
                    || (/\/project\/[^/]+$/.test(a.getAttribute('href') || ''))
                );
                if (allMediaLink) {
                    return { state: 'need-all-media', url };
                }
            }

            // On home page: check whether "项目" tab / "新建项目" button is available
            const newProjBtn = Array.from(document.querySelectorAll('button')).find(b =>
                /新建项目|New project/i.test((b.innerText || '') + ' ' + (b.getAttribute('aria-label') || ''))
            );
            if (newProjBtn) {
                return { state: 'need-new-project', url };
            }
            const projectsTab = Array.from(document.querySelectorAll('[role="tab"], button')).find(b =>
                /(^|\n|\s)(项目|Projects)$/i.test((b.innerText || '').trim())
                || /^(项目|Projects)$/i.test((b.getAttribute('aria-label') || '').trim())
            );
            if (projectsTab && projectsTab.getAttribute('aria-selected') !== 'true') {
                projectsTab.click();
                return { state: 'switched-projects-tab', url };
            }

            return { state: 'loading', url };
        })()"#;

        let val = cdp.eval_json(sid, js, true, Duration::from_secs(10))?;
        let state = val.get("state").and_then(Value::as_str).unwrap_or("loading");
        let url = val
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        match state {
            "ready" => return Ok((url, clicked_new_project)),
            "login" => {
                return Err(WebFlowError::NotLoggedIn {
                    detail: format!(
                        "Chrome 中的 Google Flow 未登录（当前跳到 {url}）。请先在 Chrome 手动登录 Google Flow 账号后重试。"
                    ),
                });
            }
            "captcha" => {
                return Err(WebFlowError::CaptchaBlocked {
                    detail: "Google Flow 页面出现人机验证（CAPTCHA）。请在 Chrome 手动完成验证后重试；AgentWatcher 不会绕过验证码。".to_string(),
                });
            }
            "need-new-project" if !clicked_new_project => {
                let _ = cdp.eval_json(
                    sid,
                    r#"(() => {
                        const btn = Array.from(document.querySelectorAll('button')).find(b =>
                            /新建项目|New project/i.test((b.innerText || '') + ' ' + (b.getAttribute('aria-label') || ''))
                        );
                        if (btn) btn.click();
                        return !!btn;
                    })()"#,
                    false,
                    Duration::from_secs(5),
                );
                clicked_new_project = true;
            }
            "need-all-media" if !clicked_all_media => {
                let _ = cdp.eval_json(
                    sid,
                    r#"(() => {
                        const link = Array.from(document.querySelectorAll('[role="navigation"] a')).find(a =>
                            /所有媒体|All media/i.test((a.innerText || '') + ' ' + (a.getAttribute('aria-label') || ''))
                            || (/\/project\/[^/]+$/.test(a.getAttribute('href') || ''))
                        );
                        if (link) link.click();
                        return !!link;
                    })()"#,
                    false,
                    Duration::from_secs(5),
                );
                clicked_all_media = true;
            }
            _ => {}
        }

        if Instant::now() >= deadline {
            return Err(WebFlowError::DriverError {
                detail: format!(
                    "等待 Google Flow 项目工作区就绪超时（{READY_WAIT_SECS} 秒，当前状态={state}，URL={url}）"
                ),
            });
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Activate `/image`, `/video`, or `/animate` direct generation mode (skipping conversational agent).
fn activate_slash_command(
    cdp: &mut CdpClient,
    sid: &str,
    slash_cmd: &str,
) -> Result<(), WebFlowError> {
    let cmd_json = serde_json::to_string(slash_cmd).unwrap_or_else(|_| "\"/image\"".to_string());
    let js = format!(
        r#"(async () => {{
            const sleep = (ms) => new Promise(r => setTimeout(r, ms));
            const targetCmd = {cmd_json};
            const closeOverlays = async () => {{
                for (let i = 0; i < 3; i++) {{
                    const b = document.querySelector('.cdk-overlay-backdrop');
                    if (b) {{ b.click(); await sleep(150); }} else break;
                }}
            }};
            await closeOverlays();

            // Clear any previously active direct command chip first.
            const prevRemove = document.querySelector('button.direct-command-chip-remove, button[aria-label="移除命令"], button[aria-label*="Remove command" i]');
            if (prevRemove) {{
                prevRemove.click();
                await sleep(200);
            }}

            const editor = document.querySelector('.ProseMirror[role="textbox"]');
            if (!editor) return {{ ok: false, reason: 'no-editor' }};
            editor.focus();
            document.execCommand('selectAll', false);
            document.execCommand('delete', false);
            await sleep(120);
            document.execCommand('insertText', false, '/');
            await sleep(450);

            const opt = Array.from(document.querySelectorAll('.cdk-overlay-pane button, .cdk-overlay-pane [role="option"], .cdk-overlay-pane [role="menuitem"]'))
                .find(el => (el.innerText || '').includes(targetCmd));
            if (!opt) return {{ ok: false, reason: 'slash-option-not-found:' + targetCmd }};
            opt.click();
            await sleep(450);

            const pill = document.querySelector('button.settings-trigger-button');
            return {{ ok: true, pillText: pill ? (pill.innerText || '').trim().replace(/\s+/g, ' ') : null }};
        }})()"#
    );
    let val = cdp.eval_json(sid, &js, true, Duration::from_secs(12))?;
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = val
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(WebFlowError::DriverError {
            detail: format!("切换 Google Flow 直接生成模式 {slash_cmd} 失败：{reason}"),
        });
    }
    Ok(())
}

fn configure_image_settings(
    cdp: &mut CdpClient,
    sid: &str,
    model_needle: &str,
    aspect: &str,
    res_label: &str,
    think: Option<FlowThinkLevel>,
    count: u8,
) -> Result<(Option<String>, Option<u32>), WebFlowError> {
    let model_js = serde_json::to_string(model_needle).unwrap();
    let aspect_js = serde_json::to_string(aspect).unwrap();
    let res_js = serde_json::to_string(res_label).unwrap();
    let think_js = match think {
        Some(FlowThinkLevel::Low) => serde_json::to_string("低|Low").unwrap(),
        Some(FlowThinkLevel::Medium) => serde_json::to_string("中|Medium").unwrap(),
        Some(FlowThinkLevel::High) => serde_json::to_string("高|High").unwrap(),
        None => "null".to_string(),
    };
    let count_label = format!("x{count}");
    let count_js = serde_json::to_string(&count_label).unwrap();

    let js = format!(
        r#"(async () => {{
            const sleep = (ms) => new Promise(r => setTimeout(r, ms));
            const pill = document.querySelector('button.settings-trigger-button');
            if (!pill) return {{ ok: false, reason: 'no-settings-trigger' }};
            pill.click();
            await sleep(400);

            const mainPane = () => document.querySelector('.cdk-overlay-pane');
            const escapeRe = (s) => s.replace(/[.*+?^${{}}()|[\]\\]/g, '\\$&');
            const clickSubMenu = async (triggerSelector, needle, exactToken) => {{
                const p = mainPane();
                if (!p) return false;
                const trigger = p.querySelector(triggerSelector);
                if (!trigger) return false;
                const cur = (trigger.innerText || '').trim();
                const matches = (t) => exactToken
                    ? new RegExp('(^|\\s)' + escapeRe(needle) + '($|\\s)').test(t)
                    : t.includes(needle);
                if (matches(cur)) return true;
                trigger.click();
                await sleep(350);
                const panes = Array.from(document.querySelectorAll('.cdk-overlay-pane'));
                const sub = panes[panes.length - 1];
                if (!sub) return false;
                const opt = Array.from(sub.querySelectorAll('button, [role="option"], [role="menuitem"]'))
                    .find(el => matches((el.innerText || '').trim()));
                if (opt) {{ opt.click(); await sleep(300); return true; }}
                return false;
            }};

            // 1. Model series
            await clickSubMenu('button[aria-label="选择模型系列"], button[aria-label*="model" i]', {model_js}, false);
            // 2. Aspect ratio (exact token match avoids 4:1 matching 14:1 or 1:4)
            await clickSubMenu('button[aria-label^="宽高比"], button[aria-label*="Aspect ratio" i]', {aspect_js}, true);

            // 3. Resolution / Think / Output count radios
            const clickRadio = (pattern) => {{
                const p = mainPane();
                if (!p) return false;
                const re = new RegExp('^(' + pattern + ')$', 'i');
                const btn = Array.from(p.querySelectorAll('button[role="radio"]'))
                    .find(b => re.test((b.innerText || '').trim()));
                if (btn) {{ btn.click(); return true; }}
                return false;
            }};
            clickRadio({res_js});
            if ({think_js}) clickRadio({think_js});
            const countOk = clickRadio({count_js});
            await sleep(250);

            const p = mainPane();
            const txt = p ? (p.innerText || '') : '';
            const m = txt.match(/(?:生成将消耗|Generates?\s+for|Uses?)\s*([\d,]+)\s*(?:个点数|credits?)/i);
            const estimatedCredits = m ? parseInt(m[1].replace(/,/g, ''), 10) : null;

            const backdrop = document.querySelector('.cdk-overlay-backdrop');
            if (backdrop) backdrop.click();
            else document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
            await sleep(200);

            if (!countOk) {{
                return {{ ok: false, reason: 'count-radio-not-applied:' + {count_js} }};
            }}
            return {{
                ok: true,
                activeLabel: (pill.innerText || '').trim().replace(/\s+/g, ' '),
                estimatedCredits
            }};
        }})()"#
    );
    parse_settings_eval_result("生图", cdp.eval_json(sid, &js, true, Duration::from_secs(15))?)
}

fn configure_video_settings(
    cdp: &mut CdpClient,
    sid: &str,
    model_needle: &str,
    aspect: &str,
    res_label: &str,
    count: u8,
) -> Result<(Option<String>, Option<u32>), WebFlowError> {
    let model_js = serde_json::to_string(model_needle).unwrap();
    let aspect_js = serde_json::to_string(aspect).unwrap();
    let res_js = serde_json::to_string(res_label).unwrap();
    let count_label = format!("x{count}");
    let count_js = serde_json::to_string(&count_label).unwrap();

    let js = format!(
        r#"(async () => {{
            const sleep = (ms) => new Promise(r => setTimeout(r, ms));
            const pill = document.querySelector('button.settings-trigger-button');
            if (!pill) return {{ ok: false, reason: 'no-settings-trigger' }};
            pill.click();
            await sleep(400);

            const mainPane = () => document.querySelector('.cdk-overlay-pane');

            // 1. Model series dropdown
            const p0 = mainPane();
            const modelTrigger = p0?.querySelector('button[aria-label="选择模型系列"], button[aria-label*="model" i]');
            if (modelTrigger && !(modelTrigger.innerText || '').includes({model_js})) {{
                modelTrigger.click();
                await sleep(350);
                const panes = Array.from(document.querySelectorAll('.cdk-overlay-pane'));
                const sub = panes[panes.length - 1];
                if (sub) {{
                    const opt = Array.from(sub.querySelectorAll('button, [role="option"], [role="menuitem"]'))
                        .find(el => {{
                            const t = (el.innerText || '').trim();
                            if ({model_js} === 'Veo 3.1 - Lite') return t.includes('Veo 3.1 - Lite') && !t.includes('Lower Priority');
                            return t.includes({model_js});
                        }});
                    if (opt) {{ opt.click(); await sleep(300); }}
                }}
            }}

            // 2. Aspect ratio, resolution, output count radios
            const clickRadioContains = (needle) => {{
                const p = mainPane();
                if (!p) return false;
                const btn = Array.from(p.querySelectorAll('button[role="radio"]'))
                    .find(b => (b.innerText || '').includes(needle));
                if (btn) {{ btn.click(); return true; }}
                return false;
            }};
            const clickRadioExact = (exact) => {{
                const p = mainPane();
                if (!p) return false;
                const btn = Array.from(p.querySelectorAll('button[role="radio"]'))
                    .find(b => (b.innerText || '').trim().toLowerCase() === exact.toLowerCase());
                if (btn) {{ btn.click(); return true; }}
                return false;
            }};
            clickRadioContains({aspect_js});
            clickRadioContains({res_js});
            const countOk = clickRadioExact({count_js});
            await sleep(300);

            const p = mainPane();
            const txt = p ? (p.innerText || '') : '';
            const m = txt.match(/(?:生成将消耗|Generates?\s+for|Uses?)\s*([\d,]+)\s*(?:个点数|credits?)/i);
            const estimatedCredits = m ? parseInt(m[1].replace(/,/g, ''), 10) : null;

            const backdrop = document.querySelector('.cdk-overlay-backdrop');
            if (backdrop) backdrop.click();
            else document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
            await sleep(200);

            if (!countOk) {{
                return {{ ok: false, reason: 'count-radio-not-applied:' + {count_js} }};
            }}
            return {{
                ok: true,
                activeLabel: (pill.innerText || '').trim().replace(/\s+/g, ' '),
                estimatedCredits
            }};
        }})()"#
    );
    parse_settings_eval_result("视频", cdp.eval_json(sid, &js, true, Duration::from_secs(15))?)
}

fn parse_settings_eval_result(
    kind_label: &str,
    val: Value,
) -> Result<(Option<String>, Option<u32>), WebFlowError> {
    if val.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WebFlowError::DriverError {
            detail: format!("配置 Flow {kind_label}参数失败：{val}"),
        });
    }
    let label = val
        .get("activeLabel")
        .and_then(Value::as_str)
        .map(str::to_string);
    let credits = val
        .get("estimatedCredits")
        .and_then(Value::as_u64)
        .map(|n| n as u32);
    Ok((label, credits))
}

fn ensure_file_input_mounted(cdp: &mut CdpClient, sid: &str) -> Result<(), WebFlowError> {
    let val = cdp.eval_json(
        sid,
        r#"(async () => {
            const sleep = (ms) => new Promise(r => setTimeout(r, ms));
            if (document.querySelector('input[type="file"]')) {
                return { ok: true, stage: 'already-present' };
            }

            // IMPORTANT: never match bare /Upload/i because Material icon text `drive_folder_upload`
            // on the "上传的内容" tab contains "upload". Match explicit button labels only.
            const findUploadBtn = () => Array.from(document.querySelectorAll('.cdk-overlay-pane button')).find(b =>
                /上传媒体|上传文件|Upload media|Upload file/i.test((b.innerText || '') + ' ' + (b.getAttribute('aria-label') || ''))
            );

            let uploadBtn = findUploadBtn();
            if (!uploadBtn) {
                for (let i = 0; i < 6; i++) {
                    const bd = document.querySelector('.cdk-overlay-backdrop');
                    if (!bd) break;
                    bd.click();
                    await sleep(150);
                }
                const addBtn = Array.from(document.querySelectorAll('button.add-menu-trigger, button[aria-label="在提示框中添加素材"], button[aria-label*="Add" i]'))
                    .find(b => !b.closest('[role="navigation"]'));
                if (!addBtn) {
                    return { ok: false, reason: 'no-add-btn' };
                }
                addBtn.click();
                for (let i = 0; i < 15; i++) {
                    if (document.querySelector('input[type="file"]')) {
                        return { ok: true, stage: 'after-add-btn' };
                    }
                    uploadBtn = findUploadBtn();
                    if (uploadBtn) break;
                    await sleep(100);
                }
            }

            if (!uploadBtn) {
                const paneText = Array.from(document.querySelectorAll('.cdk-overlay-pane'))
                    .map(p => (p.innerText || '').trim().slice(0, 120))
                    .join(' | ');
                return { ok: false, reason: 'no-upload-btn', paneText };
            }

            // Flow dynamically creates and clicks <input type="file"> when clicking "上传媒体 / Upload media".
            // Suppress native OS file picker briefly while Flow mounts the input into the DOM.
            const origClick = HTMLInputElement.prototype.click;
            HTMLInputElement.prototype.click = function() {
                if (this.type === 'file') return;
                return origClick.apply(this, arguments);
            };
            try {
                uploadBtn.click();
                for (let i = 0; i < 15; i++) {
                    if (document.querySelector('input[type="file"]')) {
                        return { ok: true, stage: 'after-upload-btn' };
                    }
                    await sleep(100);
                }
            } finally {
                HTMLInputElement.prototype.click = origClick;
            }
            return { ok: false, reason: 'no-file-input-after-upload-click' };
        })()"#,
        true,
        Duration::from_secs(12),
    )?;
    if val.as_bool() == Some(true) || val.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(WebFlowError::DriverError {
        detail: format!("Google Flow 页面未挂载文件上传节点 input[type=\"file\"]：{val}"),
    })
}

fn upload_reference_media(
    cdp: &mut CdpClient,
    sid: &str,
    files: &[PathBuf],
) -> Result<(), WebFlowError> {
    let baseline_chips = count_attached_chips(cdp, sid).unwrap_or(0);
    ensure_file_input_mounted(cdp, sid)?;
    let paths: Vec<String> = files
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let names: Vec<String> = files
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    cdp.set_file_input_files(sid, r#"input[type="file"]"#, &paths)?;
    wait_and_attach_uploaded_media(cdp, sid, &names, baseline_chips, files.len())
}

fn upload_animate_frame(
    cdp: &mut CdpClient,
    sid: &str,
    is_start: bool,
    file: &PathBuf,
) -> Result<(), WebFlowError> {
    let baseline_chips = count_attached_chips(cdp, sid).unwrap_or(0);
    let target_re = if is_start {
        "开始|Start|First"
    } else {
        "结束|End|Last"
    };
    let clicked = cdp.eval_json(
        sid,
        &format!(
            r#"(async () => {{
                const re = new RegExp('{target_re}', 'i');
                const chip = Array.from(document.querySelectorAll('button.empty-chip, button')).find(b =>
                    !b.closest('[role="navigation"]') && re.test((b.innerText || '').trim())
                );
                if (!chip) return false;
                chip.click();
                await new Promise(r => setTimeout(r, 400));
                return true;
            }})()"#
        ),
        true,
        Duration::from_secs(8),
    )?;
    if clicked.as_bool() != Some(true) {
        return Err(WebFlowError::DriverError {
            detail: format!(
                "未找到 Google Flow /animate {}帧上传槽位",
                if is_start { "起始" } else { "结束" }
            ),
        });
    }
    ensure_file_input_mounted(cdp, sid)?;
    let path_str = file.to_string_lossy().to_string();
    let names: Vec<String> = file
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();
    cdp.set_file_input_files(sid, r#"input[type="file"]"#, &[path_str])?;
    wait_and_attach_uploaded_media(cdp, sid, &names, baseline_chips, 1)
}

fn count_attached_chips(cdp: &mut CdpClient, sid: &str) -> Result<usize, WebFlowError> {
    let val = cdp.eval_json(
        sid,
        r#"(() => document.querySelectorAll('img.chip-image, .chip-image-wrapper img, [class*="attachment"]').length)()"#,
        false,
        Duration::from_secs(4),
    )?;
    Ok(val.as_u64().unwrap_or(0) as usize)
}

fn wait_and_attach_uploaded_media(
    cdp: &mut CdpClient,
    sid: &str,
    file_names: &[String],
    baseline_chips: usize,
    expected_count: usize,
) -> Result<(), WebFlowError> {
    let deadline = Instant::now() + Duration::from_secs(UPLOAD_WAIT_SECS);
    let names_json = serde_json::to_string(file_names).unwrap_or_else(|_| "[]".to_string());

    loop {
        let state = cdp.eval_json(
            sid,
            &format!(
                r#"(async () => {{
                    // Accept Flow's one-time image rights confirmation modal ("此图片的使用权" / "我同意") if shown.
                    const agreeBtn = Array.from(document.querySelectorAll('[role="dialog"] button')).find(b =>
                        /^(我同意|I agree|Agree|Accept)$/i.test((b.innerText || '').trim())
                    );
                    if (agreeBtn) {{
                        agreeBtn.click();
                        await new Promise(r => setTimeout(r, 350));
                    }}

                    const busy = !!document.querySelector('[role="progressbar"], mat-progress-spinner, mat-progress-bar, [class*="uploading"], [class*="spinner"]');
                    const snackbar = (document.querySelector('mat-snack-bar-container, [role="alert"]')?.innerText || '').trim();
                    const err = /失败|failed|error|不支持|unsupported/i.test(snackbar) ? snackbar : null;

                    const attached = document.querySelectorAll(
                        'img.chip-image, .chip-image-wrapper img, flow-rich-text-editor img, .ProseMirror img, [class*="prompt"] img, [class*="chip"] img, [class*="attachment"]'
                    ).length;

                    const wanted = {names_json};
                    const pickerBtns = Array.from(document.querySelectorAll('.cdk-overlay-pane button.asset-item'));
                    const readyPickerBtns = pickerBtns.filter(b => {{
                        const img = b.querySelector('img');
                        return !b.disabled && (!img || (img.complete && img.naturalWidth > 0));
                    }});
                    const matchedInPicker = wanted.filter(name =>
                        readyPickerBtns.some(b => (b.textContent || '').includes(name))
                    ).length;
                    const overlayOpen = !!document.querySelector('.cdk-overlay-pane');

                    return {{ busy, err, attached, matchedInPicker, overlayOpen, expected: {expected_count} }};
                }})()"#
            ),
            true,
            Duration::from_secs(6),
        )?;

        if let Some(err) = state.get("err").and_then(Value::as_str) {
            return Err(WebFlowError::DriverError {
                detail: format!("上传参考素材到 Google Flow 失败：{err}"),
            });
        }
        let busy = state.get("busy").and_then(Value::as_bool).unwrap_or(false);
        let attached = state
            .get("attached")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let matched_in_picker = state
            .get("matchedInPicker")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let overlay_open = state
            .get("overlayOpen")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let newly_attached = attached.saturating_sub(baseline_chips);

        if !busy && newly_attached >= expected_count {
            let _ = cdp.eval_json(
                sid,
                r#"(() => {
                    const b = document.querySelector('.cdk-overlay-backdrop');
                    if (b) b.click();
                })()"#,
                false,
                Duration::from_secs(3),
            );
            return Ok(());
        }

        if !busy && !overlay_open && newly_attached < expected_count {
            let _ = cdp.eval_json(
                sid,
                r#"(() => {
                    const addBtn = Array.from(document.querySelectorAll('button.add-menu-trigger, button[aria-label="在提示框中添加素材"], button[aria-label*="Add" i]'))
                        .find(b => !b.closest('[role="navigation"]'));
                    if (addBtn) addBtn.click();
                })()"#,
                false,
                Duration::from_secs(4),
            );
            thread::sleep(Duration::from_millis(450));
            continue;
        }

        // Flow may auto-attach the first uploaded file into the prompt bar (and hide it from the
        // `+` picker), leaving the remaining uploaded files inside `.cdk-overlay-pane button.asset-item`.
        // Click one ready matching item per poll cycle (no one-shot latch, so if an item was still
        // settling we naturally re-check and attach all remaining items until newly_attached == expected).
        if !busy && matched_in_picker > 0 && newly_attached < expected_count {
            let _ = cdp.eval_json(
                sid,
                &format!(
                    r#"(async () => {{
                        const wanted = {names_json};
                        const readyBtns = Array.from(document.querySelectorAll('.cdk-overlay-pane button.asset-item')).filter(b => {{
                            const img = b.querySelector('img');
                            return !b.disabled && (!img || (img.complete && img.naturalWidth > 0));
                        }});
                        for (const name of wanted) {{
                            const item = readyBtns.find(b => (b.textContent || '').includes(name));
                            if (item) {{
                                item.click();
                                await new Promise(r => setTimeout(r, 400));
                                return true;
                            }}
                        }}
                        return false;
                    }})()"#
                ),
                true,
                Duration::from_secs(8),
            )?;
        }

        if Instant::now() >= deadline {
            return Err(WebFlowError::DriverError {
                detail: format!(
                    "等待参考素材上传并附加到提示词超时（{UPLOAD_WAIT_SECS} 秒，已附加={newly_attached}/{expected_count}，选择器匹配={matched_in_picker}/{expected_count}）"
                ),
            });
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn count_media_tiles(cdp: &mut CdpClient, sid: &str) -> Result<usize, WebFlowError> {
    let val = cdp.eval_json(
        sid,
        r#"(() => {
            const cards = document.querySelectorAll('flow-grid-tile-container, .tile-row button.download-button');
            if (cards.length > 0) {
                let n = 0;
                for (const c of document.querySelectorAll('flow-grid-tile-container')) {
                    if (c.querySelector('img, video')) n++;
                }
                return n > 0 ? n : cards.length;
            }
            const tiles = document.querySelectorAll('.tile-row.virtual-item-container, [class*="tile-row"]');
            let mediaCount = 0;
            for (const t of tiles) {
                if (t.querySelector('img, video')) mediaCount++;
            }
            return mediaCount;
        })()"#,
        false,
        Duration::from_secs(5),
    )?;
    Ok(val.as_u64().unwrap_or(0) as usize)
}

fn fill_prompt_and_submit(
    cdp: &mut CdpClient,
    sid: &str,
    prompt_text: &str,
) -> Result<(), WebFlowError> {
    let prompt_json = serde_json::to_string(prompt_text).map_err(|err| {
        WebFlowError::InvalidArgument(format!("序列化提示词失败：{err}"))
    })?;

    // Fill ProseMirror editor and get coordinates of enabled `开始生成` button for trusted CDP click.
    let coords = cdp.eval_json(
        sid,
        &format!(
            r#"(async () => {{
                const sleep = (ms) => new Promise(r => setTimeout(r, ms));
                const editor = document.querySelector('.ProseMirror[role="textbox"]');
                if (!editor) return {{ ok: false, reason: 'no-editor' }};
                editor.focus();
                document.execCommand('insertText', false, {prompt_json});
                await sleep(350);

                for (let i = 0; i < 15; i++) {{
                    const genBtn = document.querySelector('button.generate-icon-button, button[aria-label="开始生成"], button[aria-label="Generate"]');
                    if (genBtn && !genBtn.disabled && genBtn.getAttribute('aria-disabled') !== 'true') {{
                        genBtn.scrollIntoView({{ block: 'center', inline: 'center' }});
                        const r = genBtn.getBoundingClientRect();
                        return {{ ok: true, x: r.x + r.width / 2, y: r.y + r.height / 2 }};
                    }}
                    await sleep(200);
                }}
                return {{ ok: false, reason: 'generate-button-still-disabled' }};
            }})()"#
        ),
        true,
        Duration::from_secs(12),
    )?;

    if coords.get("ok").and_then(Value::as_bool) != Some(true) {
        let reason = coords
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(WebFlowError::DriverError {
            detail: format!("填写 Google Flow 提示词失败：{reason}"),
        });
    }
    let x = coords.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = coords.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    if x <= 0.0 || y <= 0.0 {
        return Err(WebFlowError::DriverError {
            detail: "Google Flow「开始生成」按钮坐标不可见".to_string(),
        });
    }
    // Trusted CDP mouse click is required for reCAPTCHA-protected submission in Flow.
    cdp.click_at(sid, x, y)?;
    Ok(())
}

fn wait_for_generation_tiles(
    cdp: &mut CdpClient,
    sid: &str,
    baseline_tiles: usize,
    expected_new: usize,
    timeout: Duration,
) -> Result<usize, WebFlowError> {
    let deadline = Instant::now() + timeout;
    let mut settled_ticks: usize = 0;

    loop {
        let probe = cdp.eval_json(
            sid,
            r#"(() => {
                const stopBtn = Array.from(document.querySelectorAll('button')).find(b =>
                    /^(停止|Stop)$/i.test((b.getAttribute('aria-label') || '').trim())
                    || /(^|\n|\s)(停止|Stop)$/i.test((b.innerText || '').trim())
                );
                const captcha = !!document.querySelector('iframe[src*="recaptcha/api2/bframe"], iframe[title*="recaptcha challenge"]');
                const gridTiles = Array.from(document.querySelectorAll('flow-grid-tile-container'));
                const tiles = gridTiles.length > 0
                    ? gridTiles
                    : Array.from(document.querySelectorAll('.tile-row.virtual-item-container, [class*="tile-row"]'));
                let readyMedia = 0;
                for (const t of tiles) {
                    const img = t.querySelector('img');
                    const vid = t.querySelector('video');
                    const imgReady = img && (img.naturalWidth > 0 || (img.src || '').includes('/asb/'));
                    const vidReady = vid && (vid.readyState >= 1 || !!(vid.src || vid.querySelector('source')?.src));
                    if (imgReady || vidReady) readyMedia++;
                }
                const alerts = Array.from(document.querySelectorAll('mat-snack-bar-container, [role="alert"], [class*="error-banner"], [class*="error-message"]'))
                    .map(el => (el.innerText || '').trim())
                    .filter(Boolean)
                    .join(' | ');
                return {
                    isGenerating: !!stopBtn,
                    captcha,
                    readyMedia,
                    alerts: alerts || null
                };
            })()"#,
            false,
            Duration::from_secs(6),
        )?;

        if probe.get("captcha").and_then(Value::as_bool) == Some(true) {
            return Err(WebFlowError::CaptchaBlocked {
                detail: "Google Flow 生成过程中触发人机验证（CAPTCHA）。请在 Chrome 手动处理后重试。".to_string(),
            });
        }

        if let Some(alert) = probe.get("alerts").and_then(Value::as_str) {
            if let Some(err) = classify_flow_error_text(alert) {
                return Err(err);
            }
        }

        let is_generating = probe
            .get("isGenerating")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ready_media = probe
            .get("readyMedia")
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let new_ready = ready_media.saturating_sub(baseline_tiles);

        if !is_generating && new_ready >= expected_new.max(1) {
            settled_ticks += 1;
            if settled_ticks >= 2 {
                return Ok(new_ready);
            }
        } else if !is_generating && new_ready > 0 {
            settled_ticks += 1;
            if settled_ticks >= 3 {
                return Ok(new_ready);
            }
        } else {
            settled_ticks = 0;
        }

        if Instant::now() >= deadline {
            return Err(WebFlowError::Timeout {
                secs: timeout.as_secs(),
                detail: Some(format!(
                    "Google Flow 生成超时（{} 秒）：项目仍在你的 Flow 账号里运行，请稍后在浏览器中查看或增大 --timeout 重试（本次未自动重试，避免重复扣点数）。",
                    timeout.as_secs()
                )),
            });
        }
        thread::sleep(POLL_INTERVAL);
    }
}

pub(crate) fn classify_flow_error_text(text: &str) -> Option<WebFlowError> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("not enough credits")
        || lower.contains("insufficient credits")
        || lower.contains("out of credits")
        || text.contains("点数不足")
        || text.contains("积分不足")
    {
        return Some(WebFlowError::InsufficientCredits {
            detail: format!("Google Flow 点数不足：{text}"),
        });
    }
    if lower.contains("policy")
        || lower.contains("violat")
        || lower.contains("safety")
        || lower.contains("blocked")
        || text.contains("违反")
        || text.contains("政策")
        || text.contains("安全")
    {
        return Some(WebFlowError::PolicyBlocked {
            detail: format!("Google Flow 内容政策拦截：{text}"),
        });
    }
    if lower.contains("too many requests")
        || lower.contains("rate limit")
        || lower.contains("quota")
        || text.contains("请求过多")
        || text.contains("达到上限")
    {
        return Some(WebFlowError::RateLimited {
            detail: format!("Google Flow 触发频控/配额限制：{text}"),
        });
    }
    if lower.contains("failed")
        || lower.contains("something went wrong")
        || text.contains("生成失败")
        || text.contains("出错")
    {
        return Some(WebFlowError::DriverError {
            detail: format!("Google Flow 返回错误：{text}"),
        });
    }
    None
}

fn download_new_tiles(
    cdp: &mut CdpClient,
    sid: &str,
    count: usize,
    out: Option<&std::path::Path>,
    default_ext: &str,
    prefix: &str,
    resolution_label: Option<&str>,
) -> Result<(Vec<PathBuf>, Vec<u64>, String), WebFlowError> {
    let staging = env::temp_dir()
        .join("AgentWatcher")
        .join("web-flow")
        .join(format!("dl-{}", uuid::Uuid::new_v4()));
    let _guard = StagingDirGuard(staging.clone());

    let mut output_paths = Vec::new();
    let mut byte_sizes = Vec::new();
    let res_label_js = match resolution_label {
        Some(r) => serde_json::to_string(r).unwrap(),
        None => "null".to_string(),
    };

    // Flow prepends newest generated tiles at the top of `.tile-row.virtual-item-container` list.
    for idx in 0..count {
        let item_staging = staging.join(format!("item-{idx}"));
        let mut entered_detail = false;
        let captured = cdp.capture_download(
            &item_staging,
            Duration::from_secs(DEFAULT_FLOW_DOWNLOAD_TIMEOUT_SECS),
            |cdp_inner| {
                // Click the tile's native download button. For 4K upscaled downloads when the
                // gallery tile button does not expose a resolution submenu, open the tile detail
                // view (`/edit/<id>`) where Flow exposes the `1K / 2K / 4K` download menu.
                let trigger_js = format!(
                    r#"(async () => {{
                        const sleep = (ms) => new Promise(r => setTimeout(r, ms));
                        for (let i = 0; i < 3; i++) {{
                            const b = document.querySelector('.cdk-overlay-backdrop');
                            if (b) {{ b.click(); await sleep(150); }} else break;
                        }}
                        const gridTiles = Array.from(document.querySelectorAll('flow-grid-tile-container'));
                        const rawTiles = gridTiles.length > 0
                            ? gridTiles
                            : Array.from(document.querySelectorAll('.tile-row.virtual-item-container, [class*="tile-row"]'));
                        const tiles = rawTiles.filter(t => t.querySelector('img, video'));
                        const tile = tiles[{idx}];
                        if (!tile) return {{ ok: false, reason: 'tile-not-found:' + {idx} }};
                        const want = {res_label_js};
                        const dlBtn = tile.querySelector('button.download-button, button[aria-label="下载"], button[aria-label="Download"]');
                        if (!dlBtn) return {{ ok: false, reason: 'download-button-not-found' }};

                        const pickFromMenu = async () => {{
                            const pane = document.querySelector('.cdk-overlay-pane');
                            if (!pane) return false;
                            const items = Array.from(pane.querySelectorAll('button, [role="menuitem"], [role="option"]'));
                            let pick = want ? items.find(el => (el.innerText || '').toUpperCase().includes(want.toUpperCase())) : null;
                            if (!pick) pick = items[0];
                            if (pick) {{
                                pick.click();
                                return true;
                            }}
                            return false;
                        }};

                        if (want && want.toUpperCase() === '4K' && !dlBtn.getAttribute('aria-haspopup')) {{
                            const media = tile.querySelector('img, video');
                            if (media) {{
                                media.click();
                                await sleep(600);
                                const detailDl = Array.from(document.querySelectorAll('button')).find(b =>
                                    /下载媒体内容|Download media/i.test(b.getAttribute('aria-label') || '')
                                    || (b.getAttribute('aria-haspopup') === 'menu' && /下载|Download/i.test(b.getAttribute('aria-label') || ''))
                                );
                                if (detailDl) {{
                                    detailDl.click();
                                    await sleep(350);
                                    if (await pickFromMenu()) {{
                                        return {{ ok: true, usedMenu: true, enteredDetail: true }};
                                    }}
                                }}
                            }}
                        }}

                        dlBtn.click();
                        await sleep(350);
                        const usedMenu = await pickFromMenu();
                        return {{ ok: true, usedMenu, enteredDetail: false }};
                    }})()"#
                );
                let res = cdp_inner.eval_json(sid, &trigger_js, true, Duration::from_secs(15))?;
                if res.get("ok").and_then(Value::as_bool) != Some(true) {
                    return Err(WebFlowError::DownloadFailed {
                        detail: format!("触发 Google Flow 产物下载失败：{res}"),
                    });
                }
                entered_detail = res
                    .get("enteredDetail")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(())
            },
        )?;

        if entered_detail && idx + 1 < count {
            let _ = cdp.eval_json(
                sid,
                r#"(async () => {
                    const back = document.querySelector('button[aria-label*="返回"], button[aria-label*="Back"]');
                    if (back) { back.click(); await new Promise(r => setTimeout(r, 500)); }
                })()"#,
                true,
                Duration::from_secs(5),
            );
        }

        let final_path = resolve_output_path(
            out,
            default_ext,
            &captured.suggested_filename,
            prefix,
            idx,
            count,
        );
        let size = move_downloaded_file(&captured.path, &final_path)?;
        output_paths.push(final_path);
        byte_sizes.push(size);
    }

    Ok((output_paths, byte_sizes, "cdp-download".to_string()))
}

pub fn normalize_flow_target_url(
    project: Option<&str>,
    account: Option<u32>,
) -> Result<String, WebFlowError> {
    if let Some(raw) = project.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.starts_with("https://") || raw.starts_with("http://") {
            let valid_host = raw.starts_with("https://flow.google.com/")
                || raw == "https://flow.google.com";
            if !valid_host {
                return Err(WebFlowError::InvalidArgument(format!(
                    "安全限制：--project 仅接受 https://flow.google.com/ 链接或项目 ID，收到：{raw}"
                )));
            }
            return Ok(raw.to_string());
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(WebFlowError::InvalidArgument(format!(
                "无效的 Google Flow 项目 ID：{raw}"
            )));
        }
        return Ok(match account {
            Some(n) => format!("{FLOW_HOST_PREFIX}/u/{n}/project/{raw}"),
            None => format!("{FLOW_HOST_PREFIX}/project/{raw}"),
        });
    }
    Ok(match account {
        Some(n) => format!("{FLOW_HOST_PREFIX}/u/{n}/"),
        None => format!("{FLOW_HOST_PREFIX}/"),
    })
}

pub fn extract_flow_project_id(url_or_id: &str) -> Option<&str> {
    let trimmed = url_or_id.trim().trim_end_matches('/');
    if let Some((_, tail)) = trimmed.split_once("/project/") {
        let id = tail.split(['/', '?', '#']).next().unwrap_or("");
        if !id.is_empty() {
            return Some(id);
        }
    }
    if !trimmed.contains('/') && !trimmed.is_empty() {
        return Some(trimmed);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_flow_urls_and_project_ids() {
        assert_eq!(
            normalize_flow_target_url(None, Some(2)).unwrap(),
            "https://flow.google.com/u/2/"
        );
        assert_eq!(
            normalize_flow_target_url(Some("proj-123"), Some(1)).unwrap(),
            "https://flow.google.com/u/1/project/proj-123"
        );
        assert_eq!(
            normalize_flow_target_url(
                Some("https://flow.google.com/u/2/project/abc-def"),
                Some(1)
            )
            .unwrap(),
            "https://flow.google.com/u/2/project/abc-def"
        );
        assert!(normalize_flow_target_url(Some("http://127.0.0.1:8080/admin"), Some(1)).is_err());
        assert!(normalize_flow_target_url(Some("https://evil.example/u/1"), Some(1)).is_err());
        assert!(normalize_flow_target_url(Some("../escape"), Some(1)).is_err());
        assert_eq!(
            extract_flow_project_id("https://flow.google.com/u/1/project/0b912961/chat/new"),
            Some("0b912961")
        );
    }

    #[test]
    fn classifies_flow_error_banners() {
        assert_eq!(
            classify_flow_error_text("Google Flow 点数不足").unwrap().code(),
            "flow_insufficient_credits"
        );
        assert_eq!(
            classify_flow_error_text("Blocked by safety policy").unwrap().code(),
            "flow_policy_blocked"
        );
        assert_eq!(
            classify_flow_error_text("Too many requests").unwrap().code(),
            "flow_rate_limited"
        );
        assert!(classify_flow_error_text("Saved to project").is_none());
    }
}
