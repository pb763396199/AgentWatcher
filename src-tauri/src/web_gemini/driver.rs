//! Gemini Web (`https://gemini.google.com`) CDP automation state machine.
//! Supports model/thinking selection, Canvas/Deep Research modes, zero-copy file uploads via
//! `DOM.setFileInputFiles`, stall-aware streaming watchdog, and native raw Markdown capture
//! via in-page `navigator.clipboard.write` interception (zero OS clipboard pollution).

use crate::web_gemini::cdp::CdpClient;
use crate::web_gemini::{
    GeminiTabStatus, WebGeminiAskRequest, WebGeminiError, WebGeminiMode, WebGeminiModel,
    WebGeminiThink,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const GEMINI_APP_URL: &str = "https://gemini.google.com/app";
const READY_WAIT_SECS: u64 = 25;
const UPLOAD_WAIT_SECS: u64 = 60;
const POLL_INTERVAL: Duration = Duration::from_millis(1000);

pub struct DriverExecution {
    pub markdown: String,
    pub capture_method: String,
    pub conversation_url: String,
    pub active_model_label: Option<String>,
    pub elapsed_ms: u64,
}

/// Inspect running Gemini tabs without sending prompts or opening new tabs.
pub fn inspect_gemini_tabs(cdp: &mut CdpClient) -> Result<(Option<String>, Vec<GeminiTabStatus>), WebGeminiError> {
    let version = cdp
        .send_browser("Browser.getVersion", json!({}))
        .ok()
        .and_then(|v| v.get("product").and_then(Value::as_str).map(str::to_string));

    let targets = cdp.send_browser("Target.getTargets", json!({}))?;
    let infos = targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut tabs = Vec::new();
    for info in infos {
        if info.get("type").and_then(Value::as_str) != Some("page") {
            continue;
        }
        let url = info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !url.contains("gemini.google.com") {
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

        let mut model_label = None;
        let mut logged_in = true;
        let mut is_generating = false;

        if let Ok(attached) = cdp.send_browser(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        ) {
            if let Some(sid) = attached.get("sessionId").and_then(Value::as_str) {
                let probe_js = r#"(() => {
                    const url = location.href;
                    const editor = document.querySelector('[contenteditable="true"]');
                    const stopBtn = document.querySelector('button[aria-label*="停止"], button[aria-label*="Stop"]');
                    const modelBtn = Array.from(document.querySelectorAll('button')).find(b =>
                        /已选模型|Selected model/i.test(b.getAttribute('aria-label') || '')
                    );
                    return {
                        loggedIn: !url.includes('accounts.google.com') && !!editor,
                        modelLabel: modelBtn ? (modelBtn.getAttribute('aria-label') || modelBtn.innerText || '').trim() : null,
                        isGenerating: !!stopBtn
                    };
                })()"#;
                if let Ok(val) = cdp.eval_json(sid, probe_js, false, Duration::from_secs(5)) {
                    logged_in = val.get("loggedIn").and_then(Value::as_bool).unwrap_or(false);
                    model_label = val
                        .get("modelLabel")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    is_generating = val
                        .get("isGenerating")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                }
                let _ = cdp.send_browser("Target.detachFromTarget", json!({ "sessionId": sid }));
            }
        }

        tabs.push(GeminiTabStatus {
            target_id,
            url,
            title,
            logged_in,
            model_label,
            is_generating,
        });
    }

    Ok((version, tabs))
}

/// Run a complete Gemini Web turn: open/attach tab -> configure model/mode -> upload files ->
/// submit prompt -> stream watchdog -> native raw Markdown capture -> cleanup.
pub fn execute_ask(
    cdp: &mut CdpClient,
    request: &WebGeminiAskRequest,
    prompt_text: &str,
    upload_files: &[PathBuf],
) -> Result<DriverExecution, WebGeminiError> {
    let started = Instant::now();
    let target_url = normalize_conversation_url(request.conversation.as_deref())?;
    let ephemeral = request.temporary && !request.keep_tab && target_url.is_none();
    let (target_id, created_tab, navigate_url) =
        acquire_target(cdp, target_url.as_deref(), ephemeral)?;

    let attach = cdp.send_browser(
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
    )?;
    let session_id = attach
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| WebGeminiError::ProtocolError {
            detail: "Target.attachToTarget 未返回 sessionId".to_string(),
        })?
        .to_string();

    if let Some(url) = navigate_url {
        let _ = cdp.navigate_in_place(&session_id, &url);
        thread::sleep(Duration::from_millis(600));
    }

    let exec_result = run_turn_in_session(
        cdp,
        &session_id,
        request,
        prompt_text,
        upload_files,
        started,
    );

    let _ = cdp.send_browser("Target.detachFromTarget", json!({ "sessionId": session_id }));
    // Close temporary ephemeral tabs; pinned reusable worker tabs stay warm so we never spawn new tabs.
    if created_tab && ephemeral {
        cdp.close_target_best_effort(&target_id);
    }

    exec_result
}

fn acquire_target(
    cdp: &mut CdpClient,
    conversation_url: Option<&str>,
    ephemeral: bool,
) -> Result<(String, bool, Option<String>), WebGeminiError> {
    let targets = cdp.send_browser("Target.getTargets", json!({}))?;
    let infos = targets
        .get("targetInfos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // 1. If continuing an existing conversation that is already open in a Chrome tab, reuse it.
    if let Some(conv_url) = conversation_url {
        let needle = extract_conversation_id(conv_url).unwrap_or(conv_url);
        for info in &infos {
            if info.get("type").and_then(Value::as_str) != Some("page") {
                continue;
            }
            let url = info.get("url").and_then(Value::as_str).unwrap_or("");
            if url.contains("gemini.google.com") && url.contains(needle) {
                if let Some(tid) = info.get("targetId").and_then(Value::as_str) {
                    return Ok((tid.to_string(), false, None));
                }
            }
        }
    }

    let resolved_url = match conversation_url {
        Some(u) => u.to_string(),
        None => detect_preferred_gemini_base_url(cdp).unwrap_or_else(|| GEMINI_APP_URL.to_string()),
    };

    // 2. For non-ephemeral runs, reuse the pinned AgentWatcher Gemini worker tab in-place
    //    (zero new tabs opened across repeated runs!).
    if !ephemeral {
        let saved_tid = crate::web_chrome::state::load_state().gemini_worker_target_id;
        if let Some(ref pinned) = saved_tid {
            if let Some(info) = infos.iter().find(|i| {
                i.get("type").and_then(Value::as_str) == Some("page")
                    && i.get("targetId").and_then(Value::as_str) == Some(pinned.as_str())
            }) {
                let current_url = info.get("url").and_then(Value::as_str).unwrap_or("");
                let need_nav = if conversation_url.is_some() {
                    current_url != resolved_url
                } else {
                    !current_url.ends_with("/app")
                };
                return Ok((
                    pinned.clone(),
                    false,
                    if need_nav { Some(resolved_url) } else { None },
                ));
            }
        }
    }

    // 3. Create one clean background tab; if non-ephemeral, pin it as the reusable worker tab.
    let created = cdp.send_browser(
        "Target.createTarget",
        json!({
            "url": resolved_url,
            "background": true,
        }),
    )?;
    let tid = created
        .get("targetId")
        .and_then(Value::as_str)
        .ok_or_else(|| WebGeminiError::ProtocolError {
            detail: "Target.createTarget 未返回 targetId".to_string(),
        })?
        .to_string();
    if !ephemeral {
        let tid_clone = tid.clone();
        crate::web_chrome::state::update_state(|s| {
            s.gemini_worker_target_id = Some(tid_clone);
        });
    }
    Ok((tid, true, None))
}

fn detect_preferred_gemini_base_url(cdp: &mut CdpClient) -> Option<String> {
    crate::web_chrome::detect_preferred_google_account(cdp, "https://gemini.google.com")
        .map(|idx| format!("https://gemini.google.com/u/{idx}/app"))
}

fn run_turn_in_session(
    cdp: &mut CdpClient,
    sid: &str,
    request: &WebGeminiAskRequest,
    prompt_text: &str,
    upload_files: &[PathBuf],
    started: Instant,
) -> Result<DriverExecution, WebGeminiError> {
    // 1. Wait for Gemini composer to be interactive (or detect login / CAPTCHA block).
    wait_for_composer_ready(cdp, sid)?;

    // 2. Toggle temporary chat when requested on a fresh conversation.
    if request.temporary && request.conversation.is_none() {
        let js = r#"(async () => {
            const btn = Array.from(document.querySelectorAll('button')).find(b =>
                /临时对话|Temporary chat/i.test((b.getAttribute('aria-label') || '') + ' ' + (b.innerText || ''))
            );
            if (btn) {
                btn.click();
                await new Promise(r => setTimeout(r, 350));
                return { clicked: true };
            }
            return { clicked: false };
        })()"#;
        let _ = cdp.eval_json(sid, js, true, Duration::from_secs(10))?;
    }

    // 3. Select model & thinking level (supports zh-CN + en UI labels).
    let active_model_label = select_model_and_think(cdp, sid, request.model, request.think)?;

    // 4. Select mode (Canvas / Deep Research) if requested.
    if request.mode != WebGeminiMode::Chat {
        select_tool_mode(cdp, sid, request.mode)?;
    }

    // 5. Upload local files via native CDP `DOM.setFileInputFiles` (zero LLM tokens).
    if !upload_files.is_empty() {
        upload_attachments(cdp, sid, upload_files)?;
    }

    // 6. Snapshot baseline before submitting so we accurately track new output.
    let baseline = probe_page_state(cdp, sid)?;
    let baseline_copy_count = baseline.copy_btn_count;
    let baseline_article_len = baseline.article_len;

    // 7. Paste prompt via ClipboardEvent('paste') and click Send.
    submit_prompt(cdp, sid, prompt_text)?;

    // 8. Watchdog loop: poll generation progress, handle Deep Research start button, detect stalls.
    let total_timeout = Duration::from_secs(request.effective_timeout_secs());
    let stall_timeout = Duration::from_secs(request.effective_stall_timeout_secs());
    wait_for_completion(
        cdp,
        sid,
        request.mode,
        baseline_copy_count,
        baseline_article_len,
        started,
        total_timeout,
        stall_timeout,
    )?;

    // 9. Capture exact raw Markdown via in-page clipboard interception (with Canvas & DOM fallback).
    let (markdown, capture_method, conversation_url) =
        capture_response_markdown(cdp, sid, request.mode, baseline_article_len)?;

    if markdown.trim().is_empty() {
        return Err(WebGeminiError::EmptyResponse {
            detail: "Gemini 网页端已结束生成，但未提取到任何正文内容。".to_string(),
        });
    }

    Ok(DriverExecution {
        markdown,
        capture_method,
        conversation_url,
        active_model_label,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

fn wait_for_composer_ready(cdp: &mut CdpClient, sid: &str) -> Result<(), WebGeminiError> {
    let deadline = Instant::now() + Duration::from_secs(READY_WAIT_SECS);
    loop {
        let probe = cdp.eval_json(
            sid,
            r#"(() => {
                const url = location.href;
                const body = (document.body?.innerText || '').slice(0, 1200);
                const captcha = /recaptcha|verify you are human|人机身份验证|captcha/i.test(body)
                    || !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="turnstile"]');
                const editor = document.querySelector('[contenteditable="true"]');
                return {
                    url,
                    isLogin: url.includes('accounts.google.com'),
                    captcha,
                    ready: !!editor && document.readyState !== 'loading'
                };
            })()"#,
            false,
            Duration::from_secs(5),
        )?;

        if probe.get("isLogin").and_then(Value::as_bool) == Some(true) {
            return Err(WebGeminiError::NotLoggedIn {
                detail: "Chrome 中的 Gemini 页面跳转到了登录页：请先在 Chrome 手动登录你的 Google AI Ultra 账号后重试。".to_string(),
            });
        }
        if probe.get("captcha").and_then(Value::as_bool) == Some(true) {
            return Err(WebGeminiError::CaptchaBlocked {
                detail: "检测到人机验证（CAPTCHA），已立即停止自动化操作：请在 Chrome 页面手动完成后重试。".to_string(),
            });
        }
        if probe.get("ready").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(WebGeminiError::DriverError {
                detail: format!(
                    "等待 Gemini 输入框就绪超时（{READY_WAIT_SECS} 秒），当前 URL：{}",
                    probe.get("url").and_then(Value::as_str).unwrap_or("unknown")
                ),
            });
        }
        thread::sleep(Duration::from_millis(400));
    }
}

fn select_model_and_think(
    cdp: &mut CdpClient,
    sid: &str,
    model: WebGeminiModel,
    think: Option<WebGeminiThink>,
) -> Result<Option<String>, WebGeminiError> {
    let model_pattern = match model {
        WebGeminiModel::Auto => "自动|Auto",
        WebGeminiModel::Helium => "Helium",
        WebGeminiModel::Neon => "Neon",
        WebGeminiModel::Carbon => "Carbon",
    };
    let think_pattern = if matches!(model, WebGeminiModel::Carbon | WebGeminiModel::Neon) {
        think.map(|t| match t {
            WebGeminiThink::Low => "^(低|Low)",
            WebGeminiThink::Medium => "^(中|Medium)",
            WebGeminiThink::High => "^(高|High)",
        })
    } else {
        None
    };

    let js = format!(
        r#"(async () => {{
            const modelRe = new RegExp({model_pat}, 'i');
            const thinkRe = {think_re};
            const findModelBtn = () => Array.from(document.querySelectorAll('button')).find(b =>
                /已选模型|Selected model/i.test(b.getAttribute('aria-label') || '')
            );
            const btn = findModelBtn();
            if (!btn) return {{ ok: false, label: null }};
            btn.click();
            await new Promise(r => setTimeout(r, 350));

            const items = Array.from(document.querySelectorAll('[role="menuitemradio"], [role="menuitem"], [role="option"]'))
                .filter(el => {{ const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
            const target = items.find(el => modelRe.test((el.innerText || '').trim()));
            if (target) {{
                target.click();
                await new Promise(r => setTimeout(r, 350));
            }} else {{
                document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
                await new Promise(r => setTimeout(r, 200));
            }}

            if (thinkRe) {{
                const btn2 = findModelBtn();
                if (btn2) {{
                    btn2.click();
                    await new Promise(r => setTimeout(r, 350));
                    const thinkMenu = Array.from(document.querySelectorAll('[role="menuitem"]'))
                        .filter(el => {{ const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }})
                        .find(el => /思考等级|Thinking/i.test(el.innerText || ''));
                    if (thinkMenu) {{
                        thinkMenu.dispatchEvent(new MouseEvent('mouseenter', {{ bubbles: true }}));
                        thinkMenu.click();
                        await new Promise(r => setTimeout(r, 350));
                        const levels = Array.from(document.querySelectorAll('[role="menuitemradio"], [role="menuitem"]'))
                            .filter(el => {{ const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }});
                        const lvl = levels.find(el => thinkRe.test((el.innerText || '').trim()));
                        if (lvl) {{
                            lvl.click();
                            await new Promise(r => setTimeout(r, 300));
                        }}
                    }}
                    document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
                    await new Promise(r => setTimeout(r, 150));
                }}
            }}

            const finalBtn = findModelBtn();
            return {{
                ok: true,
                label: finalBtn ? (finalBtn.getAttribute('aria-label') || finalBtn.innerText || '').trim() : null
            }};
        }})()"#,
        model_pat = serde_json::to_string(model_pattern).unwrap(),
        think_re = match think_pattern {
            Some(pat) => format!("new RegExp({}, 'i')", serde_json::to_string(pat).unwrap()),
            None => "null".to_string(),
        }
    );

    let res = cdp.eval_json(sid, &js, true, Duration::from_secs(15))?;
    Ok(res
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_string))
}

fn select_tool_mode(
    cdp: &mut CdpClient,
    sid: &str,
    mode: WebGeminiMode,
) -> Result<(), WebGeminiError> {
    let pat = match mode {
        WebGeminiMode::Chat => return Ok(()),
        WebGeminiMode::Canvas => "Canvas",
        WebGeminiMode::DeepResearch => "Deep Research",
    };
    let js = format!(
        r#"(async () => {{
            const plusBtn = document.querySelector('button[aria-label*="打开输入菜单"], button[aria-label*="Add files"], button[aria-label*="Tools"], button[aria-label*="工具"]');
            if (!plusBtn) return {{ ok: false, reason: 'no_plus_button' }};
            plusBtn.click();
            await new Promise(r => setTimeout(r, 350));
            const re = new RegExp({pat}, 'i');
            const item = Array.from(document.querySelectorAll('[role="menuitemcheckbox"], [role="menuitem"], [role="option"]'))
                .filter(el => {{ const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; }})
                .find(el => re.test((el.innerText || '').trim()));
            if (!item) {{
                document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
                return {{ ok: false, reason: 'mode_item_not_found' }};
            }}
            const checked = item.getAttribute('aria-checked');
            if (checked !== 'true') {{
                item.click();
                await new Promise(r => setTimeout(r, 350));
            }} else {{
                document.dispatchEvent(new KeyboardEvent('keydown', {{ key: 'Escape', bubbles: true }}));
            }}
            return {{ ok: true }};
        }})()"#,
        pat = serde_json::to_string(pat).unwrap()
    );
    let res = cdp.eval_json(sid, &js, true, Duration::from_secs(10))?;
    if res.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WebGeminiError::DriverError {
            detail: format!(
                "未能开启网页端模式 {pat}：{}",
                res.get("reason").and_then(Value::as_str).unwrap_or("unknown")
            ),
        });
    }
    Ok(())
}

fn upload_attachments(
    cdp: &mut CdpClient,
    sid: &str,
    upload_files: &[PathBuf],
) -> Result<(), WebGeminiError> {
    if upload_files.is_empty() {
        return Ok(());
    }
    let mut abs_files = Vec::with_capacity(upload_files.len());
    for p in upload_files {
        let resolved = std::fs::canonicalize(p).map_err(|err| {
            WebGeminiError::InvalidArgument(format!("待上传文件不存在或不可读 {}：{err}", p.display()))
        })?;
        // Strip Windows `\\?\` verbatim prefix which Chromium's file input rejects.
        let s = resolved.to_string_lossy().into_owned();
        abs_files.push(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string());
    }

    // Ensure the hidden file input is present and attach files directly via CDP.
    cdp.set_file_input_files(
        sid,
        r#"input[type="file"][multiple]:not([webkitdirectory])"#,
        &abs_files,
    )?;

    // Handle one-time "同意 / Agree" file-upload consent dialog if Gemini displays it.
    let deadline = Instant::now() + Duration::from_secs(UPLOAD_WAIT_SECS);
    let expected_names: Vec<String> = upload_files
        .iter()
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .collect();
    let names_json = serde_json::to_string(&expected_names).unwrap_or_else(|_| "[]".to_string());

    loop {
        let check_js = format!(
            r#"(() => {{
                const dialog = document.querySelector('[role="dialog"]');
                if (dialog) {{
                    const agree = Array.from(dialog.querySelectorAll('button')).find(b =>
                        /^(同意|Agree|Continue|继续)$/i.test((b.innerText || '').trim())
                    );
                    if (agree) agree.click();
                }}
                const body = document.body?.innerText || '';
                const alertEl = document.querySelector('[role="alert"], .mat-mdc-snack-bar-label');
                const alertText = alertEl ? (alertEl.innerText || '').trim() : '';
                const uploadErr = /无法上传|不支持此文件|couldn.?t upload|unsupported file|file.*too large|exceeds/i.test(alertText)
                    ? alertText : null;
                const ariaLabels = Array.from(document.querySelectorAll('button[aria-label], [role="listitem"][aria-label], li[aria-label]'))
                    .map(el => el.getAttribute('aria-label') || '');
                const names = {names_json};
                const matched = names.filter(n =>
                    ariaLabels.some(lbl => lbl.includes(n)) || body.includes(n)
                ).length;
                const progress = document.querySelector('mat-progress-spinner, [role="progressbar"], .upload-progress');
                return {{ matched, total: names.length, uploading: !!progress, uploadErr }};
            }})()"#
        );
        let status = cdp.eval_json(sid, &check_js, false, Duration::from_secs(5))?;
        if let Some(err_text) = status.get("uploadErr").and_then(Value::as_str) {
            return Err(WebGeminiError::DriverError {
                detail: format!("Gemini 网页端拒绝了上传文件：{err_text}"),
            });
        }
        let matched = status.get("matched").and_then(Value::as_u64).unwrap_or(0) as usize;
        let uploading = status
            .get("uploading")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if matched >= expected_names.len() && !uploading {
            thread::sleep(Duration::from_millis(500));
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(WebGeminiError::DriverError {
                detail: format!(
                    "等待文件上传完成超时（已识别 {matched}/{} 个附件）",
                    expected_names.len()
                ),
            });
        }
        thread::sleep(Duration::from_millis(400));
    }
}

fn submit_prompt(cdp: &mut CdpClient, sid: &str, prompt_text: &str) -> Result<(), WebGeminiError> {
    let prompt_json = serde_json::to_string(prompt_text).map_err(|err| {
        WebGeminiError::DriverError {
            detail: format!("序列化提示词失败：{err}"),
        }
    })?;
    let js = format!(
        r#"(async () => {{
            const editor = document.querySelector('[contenteditable="true"]');
            if (!editor) return {{ ok: false, reason: 'no_editor' }};
            editor.focus();
            const dt = new DataTransfer();
            dt.setData('text/plain', {prompt_json});
            editor.dispatchEvent(new ClipboardEvent('paste', {{
                clipboardData: dt,
                bubbles: true,
                cancelable: true
            }}));
            await new Promise(r => setTimeout(r, 400));

            if ((editor.innerText || '').trim().length === 0) {{
                // Fallback for editors ignoring synthetic paste
                document.execCommand('insertText', false, {prompt_json});
                await new Promise(r => setTimeout(r, 300));
            }}

            const sendBtn = document.querySelector('button[aria-label*="发送"], button[aria-label*="Send"]');
            if (!sendBtn || sendBtn.disabled) {{
                return {{ ok: false, reason: 'send_disabled', editorLen: (editor.innerText || '').length }};
            }}
            sendBtn.click();
            await new Promise(r => setTimeout(r, 800));
            return {{ ok: true }};
        }})()"#
    );
    let res = cdp.eval_json(sid, &js, true, Duration::from_secs(15))?;
    if res.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WebGeminiError::DriverError {
            detail: format!(
                "发送提示词失败：{}",
                res.get("reason").and_then(Value::as_str).unwrap_or("unknown")
            ),
        });
    }
    Ok(())
}

struct PageState {
    is_generating: bool,
    article_len: usize,
    copy_btn_count: usize,
    captcha: bool,
    has_start_research: bool,
    canvas_len: usize,
    error_banner: Option<String>,
}

fn probe_page_state(cdp: &mut CdpClient, sid: &str) -> Result<PageState, WebGeminiError> {
    let val = cdp.eval_json(
        sid,
        r#"(() => {
            const stopBtn = document.querySelector('button[aria-label*="停止"], button[aria-label*="Stop"]');
            const article = document.querySelector('article');
            const articleText = article ? (article.innerText || '') : '';
            const copyBtns = Array.from(document.querySelectorAll('article button')).filter(b =>
                /复制回答|Copy response/i.test(b.getAttribute('aria-label') || '')
            );
            const startResearch = Array.from(document.querySelectorAll('button')).some(b =>
                /^(开始研究|Start research)$/i.test((b.innerText || '').trim())
            );
            const canvas = document.querySelector('code-immersive-panel, response-container [class*="canvas"], [data-test-id*="canvas"]');
            const bodyHead = (document.body?.innerText || '').slice(0, 800);
            const captcha = /recaptcha|verify you are human|人机身份验证/i.test(bodyHead)
                || !!document.querySelector('iframe[src*="recaptcha"], iframe[src*="turnstile"]');
            const alertEl = document.querySelector('[role="alert"], .error-message, .mat-mdc-snack-bar-label');
            const alertText = alertEl ? (alertEl.innerText || '').trim() : '';
            const errorBanner = /出错了|出了点问题|已达上限|something went wrong|reached your limit|unable to respond/i.test(alertText)
                ? alertText : null;
            return {
                isGenerating: !!stopBtn,
                articleLen: articleText.length,
                copyBtnCount: copyBtns.length,
                captcha,
                hasStartResearch: startResearch,
                canvasLen: canvas ? (canvas.innerText || '').length : 0,
                errorBanner
            };
        })()"#,
        false,
        Duration::from_secs(8),
    )?;
    Ok(PageState {
        is_generating: val
            .get("isGenerating")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        article_len: val.get("articleLen").and_then(Value::as_u64).unwrap_or(0) as usize,
        copy_btn_count: val.get("copyBtnCount").and_then(Value::as_u64).unwrap_or(0) as usize,
        captcha: val.get("captcha").and_then(Value::as_bool).unwrap_or(false),
        has_start_research: val
            .get("hasStartResearch")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        canvas_len: val.get("canvasLen").and_then(Value::as_u64).unwrap_or(0) as usize,
        error_banner: val
            .get("errorBanner")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

#[allow(clippy::too_many_arguments)]
fn wait_for_completion(
    cdp: &mut CdpClient,
    sid: &str,
    mode: WebGeminiMode,
    baseline_copy_count: usize,
    baseline_article_len: usize,
    started: Instant,
    total_timeout: Duration,
    stall_timeout: Duration,
) -> Result<(), WebGeminiError> {
    let mut last_progress_at = Instant::now();
    let mut last_metric = baseline_article_len;
    let mut saw_generation = false;
    let mut clicked_start_research = false;
    let mut settled_ticks = 0u32;

    loop {
        let state = probe_page_state(cdp, sid)?;
        if state.captcha {
            return Err(WebGeminiError::CaptchaBlocked {
                detail: "生成过程中检测到人机验证（CAPTCHA），已中止等待。".to_string(),
            });
        }
        if !state.is_generating {
            if let Some(banner) = state.error_banner {
                let lower = banner.to_ascii_lowercase();
                if lower.contains("limit")
                    || lower.contains("quota")
                    || lower.contains("too many")
                    || banner.contains("上限")
                    || banner.contains("限额")
                    || banner.contains("重置")
                {
                    crate::web_chrome::ledger::update_gemini_quota_warning(
                        None,
                        Some(banner.clone()),
                    );
                }
                return Err(WebGeminiError::DriverError {
                    detail: format!("Gemini 网页端返回错误：{banner}"),
                });
            }
        }

        // In Deep Research mode, auto-confirm the generated research plan once.
        if mode == WebGeminiMode::DeepResearch
            && state.has_start_research
            && !clicked_start_research
        {
            let _ = cdp.eval_json(
                sid,
                r#"(() => {
                    const b = Array.from(document.querySelectorAll('button')).find(x =>
                        /^(开始研究|Start research)$/i.test((x.innerText || '').trim())
                    );
                    if (b) b.click();
                    return !!b;
                })()"#,
                false,
                Duration::from_secs(5),
            );
            clicked_start_research = true;
            last_progress_at = Instant::now();
            thread::sleep(Duration::from_secs(2));
            continue;
        }

        let metric = state.article_len + state.canvas_len;
        if state.is_generating {
            saw_generation = true;
            settled_ticks = 0;
        }
        if metric != last_metric {
            last_metric = metric;
            last_progress_at = Instant::now();
        }

        let has_new_copy = state.copy_btn_count > baseline_copy_count;
        let has_growth = metric > baseline_article_len + 10;
        if !state.is_generating && (has_new_copy || (saw_generation && has_growth)) {
            settled_ticks += 1;
            // Wait 2 consecutive idle polls (~2s) so final copy buttons mount cleanly.
            if settled_ticks >= 2 {
                return Ok(());
            }
        }

        if started.elapsed() >= total_timeout {
            stop_generation_best_effort(cdp, sid);
            return Err(WebGeminiError::Timeout {
                secs: total_timeout.as_secs(),
                detail: None,
            });
        }

        if state.is_generating && last_progress_at.elapsed() >= stall_timeout {
            stop_generation_best_effort(cdp, sid);
            return Err(WebGeminiError::StreamStalled {
                stall_secs: stall_timeout.as_secs(),
                detail: format!(
                    "Gemini 网页端连续 {} 秒无任何新内容输出（常见于高思考档处理超长/含攻击性安全词提示词时服务端空心跳），已自动点击停止。建议改用 --model carbon --think low 或精简提示词后重试。",
                    stall_timeout.as_secs()
                ),
            });
        }

        thread::sleep(POLL_INTERVAL);
    }
}

fn stop_generation_best_effort(cdp: &mut CdpClient, sid: &str) {
    let _ = cdp.eval_json(
        sid,
        r#"(() => {
            const stopBtn = document.querySelector('button[aria-label*="停止"], button[aria-label*="Stop"]');
            if (stopBtn) stopBtn.click();
            return !!stopBtn;
        })()"#,
        false,
        Duration::from_secs(4),
    );
}

fn capture_response_markdown(
    cdp: &mut CdpClient,
    sid: &str,
    mode: WebGeminiMode,
    baseline_article_len: usize,
) -> Result<(String, String, String), WebGeminiError> {
    let is_canvas = mode == WebGeminiMode::Canvas;

    let js = format!(
        r#"(async () => {{
            const url = location.href;
            let captured = null;
            let method = null;

            const origWriteText = navigator.clipboard?.writeText?.bind(navigator.clipboard);
            const origWrite = navigator.clipboard?.write?.bind(navigator.clipboard);
            const onCopy = (e) => {{
                const t = e.clipboardData?.getData('text/plain');
                if (t) {{ captured = t; method = 'copy-event'; }}
            }};
            document.addEventListener('copy', onCopy, true);
            if (navigator.clipboard) {{
                navigator.clipboard.writeText = async (text) => {{
                    captured = String(text);
                    method = 'native-copy-writeText';
                }};
                navigator.clipboard.write = async (items) => {{
                    for (const item of items) {{
                        if (item.types && item.types.includes('text/plain')) {{
                            const blob = await item.getType('text/plain');
                            captured = await blob.text();
                            method = 'native-copy-clipboard';
                            return;
                        }}
                    }}
                }};
            }}

            try {{
                if ({is_canvas}) {{
                    const canvasCopy = Array.from(document.querySelectorAll('button')).find(b =>
                        /复制内容|Copy content|Copy code|复制代码/i.test(b.getAttribute('aria-label') || '')
                    );
                    if (canvasCopy) {{
                        canvasCopy.click();
                        await new Promise(r => setTimeout(r, 450));
                    }}
                }}
                if (!captured) {{
                    const copyBtns = Array.from(document.querySelectorAll('article button')).filter(b =>
                        /复制回答|Copy response/i.test(b.getAttribute('aria-label') || '')
                    );
                    const lastBtn = copyBtns[copyBtns.length - 1];
                    if (lastBtn) {{
                        lastBtn.click();
                        await new Promise(r => setTimeout(r, 450));
                    }}
                }}
            }} finally {{
                document.removeEventListener('copy', onCopy, true);
                if (navigator.clipboard && origWriteText) navigator.clipboard.writeText = origWriteText;
                if (navigator.clipboard && origWrite) navigator.clipboard.write = origWrite;
            }}

            if (captured && captured.trim().length > 0) {{
                return {{ url, method, markdown: captured }};
            }}

            // Fallback: read only the newly appended text slice beyond the baseline turn length.
            const article = document.querySelector('article');
            const full = article ? (article.innerText || '') : '';
            const delta = full.length > {baseline_article_len} ? full.slice({baseline_article_len}) : full;
            return {{ url, method: 'dom-text-fallback', markdown: delta.trim() }};
        }})()"#
    );

    let val = cdp.eval_json(sid, &js, true, Duration::from_secs(15))?;
    let markdown = val
        .get("markdown")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let method = val
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let url = val
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or(GEMINI_APP_URL)
        .to_string();
    Ok((markdown, method, url))
}

pub fn normalize_conversation_url(raw: Option<&str>) -> Result<Option<String>, WebGeminiError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        let valid_host = trimmed.starts_with("https://gemini.google.com/")
            || trimmed == "https://gemini.google.com";
        if !valid_host {
            return Err(WebGeminiError::InvalidArgument(format!(
                "安全限制：--conversation 仅接受 https://gemini.google.com/ 链接或会话 ID，收到：{trimmed}"
            )));
        }
        return Ok(Some(trimmed.to_string()));
    }
    let clean_id = trimmed.strip_prefix("c_").unwrap_or(trimmed);
    if !clean_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(WebGeminiError::InvalidArgument(format!(
            "无效的 Gemini 会话 ID：{trimmed}"
        )));
    }
    Ok(Some(format!("https://gemini.google.com/app/{clean_id}")))
}

pub fn extract_conversation_id(url_or_id: &str) -> Option<&str> {
    let trimmed = url_or_id.trim().trim_end_matches('/');
    if let Some((_, tail)) = trimmed.rsplit_once("/app/") {
        let id = tail.split(['?', '#']).next().unwrap_or("");
        if !id.is_empty() {
            return Some(id);
        }
    }
    if !trimmed.contains('/') && !trimmed.is_empty() {
        return Some(trimmed.strip_prefix("c_").unwrap_or(trimmed));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_conversation_id_and_url() {
        assert_eq!(
            normalize_conversation_url(Some("9dcc2afd4e43a4a3")).unwrap().as_deref(),
            Some("https://gemini.google.com/app/9dcc2afd4e43a4a3")
        );
        assert_eq!(
            normalize_conversation_url(Some("c_9dcc2afd4e43a4a3")).unwrap().as_deref(),
            Some("https://gemini.google.com/app/9dcc2afd4e43a4a3")
        );
        assert_eq!(
            normalize_conversation_url(Some("https://gemini.google.com/u/1/app/9dcc2afd4e43a4a3"))
                .unwrap()
                .as_deref(),
            Some("https://gemini.google.com/u/1/app/9dcc2afd4e43a4a3")
        );
        assert!(normalize_conversation_url(Some("http://127.0.0.1:8080/evil")).is_err());
        assert_eq!(
            extract_conversation_id("https://gemini.google.com/u/1/app/9dcc2afd4e43a4a3"),
            Some("9dcc2afd4e43a4a3")
        );
    }
}
