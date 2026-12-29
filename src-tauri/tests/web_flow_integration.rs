//! Reliable, zero-flake integration tests for `web_flow` & unified `web_chrome` bridge
//! using an in-process real TCP + RFC 6455 WebSocket Mock Chrome DevTools Protocol server.

use agentwatcher_lib::web_chrome::bridge::{
    bridge_card_path, disconnect_bridge, run_bridge_daemon,
};
use agentwatcher_lib::web_chrome::ChromeTargetOptions;
use agentwatcher_lib::web_flow::{
    web_flow_image, web_flow_status, web_flow_video, FlowImageModel, FlowImageRequest,
    FlowImageResolution, FlowThinkLevel, FlowVideoModel, FlowVideoRequest, FlowVideoResolution,
};
use agentwatcher_lib::web_gemini::web_gemini_status;
use serde_json::{json, Value};
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tungstenite::{accept, Message};

static FLOW_BRIDGE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
enum FlowMockScenario {
    HappyPath,
    PolicyBlocked,
    RateLimited,
    NotLoggedIn,
    CaptchaBlocked,
    DownloadCanceled,
}

struct MockFlowChromeServer {
    ws_url: String,
    stop: Arc<AtomicBool>,
    uploaded_files: Arc<Mutex<Vec<String>>>,
    created_targets: Arc<Mutex<Vec<String>>>,
    navigated_urls: Arc<Mutex<Vec<String>>>,
    closed_targets: Arc<Mutex<Vec<String>>>,
    mouse_clicks: Arc<AtomicUsize>,
}

impl MockFlowChromeServer {
    fn start(scenario: FlowMockScenario) -> Self {
        Self::start_with_initial_tabs(scenario, true)
    }

    fn start_with_initial_tabs(scenario: FlowMockScenario, include_existing_flow_tab: bool) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock flow cdp");
        let port = listener.local_addr().unwrap().port();
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/mock-flow");
        let stop = Arc::new(AtomicBool::new(false));
        let uploaded_files = Arc::new(Mutex::new(Vec::new()));
        let created_targets = Arc::new(Mutex::new(Vec::new()));
        let navigated_urls = Arc::new(Mutex::new(Vec::new()));
        let closed_targets = Arc::new(Mutex::new(Vec::new()));
        let mouse_clicks = Arc::new(AtomicUsize::new(0));

        let stop_ws = stop.clone();
        let up_clone = uploaded_files.clone();
        let cr_clone = created_targets.clone();
        let nv_clone = navigated_urls.clone();
        let closed_clone = closed_targets.clone();
        let clicks_clone = mouse_clicks.clone();
        let _ = listener.set_nonblocking(true);

        thread::spawn(move || {
            while !stop_ws.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let up = up_clone.clone();
                        let cr = cr_clone.clone();
                        let nv = nv_clone.clone();
                        let cl = closed_clone.clone();
                        let ck = clicks_clone.clone();
                        let st = stop_ws.clone();
                        thread::spawn(move || {
                            serve_flow_cdp(
                                stream,
                                scenario,
                                include_existing_flow_tab,
                                up,
                                cr,
                                nv,
                                cl,
                                ck,
                                st,
                            );
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(20)),
                }
            }
        });

        Self {
            ws_url,
            stop,
            uploaded_files,
            created_targets,
            navigated_urls,
            closed_targets,
            mouse_clicks,
        }
    }
}

impl Drop for MockFlowChromeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn serve_flow_cdp(
    stream: TcpStream,
    scenario: FlowMockScenario,
    include_existing_flow_tab: bool,
    uploaded_files: Arc<Mutex<Vec<String>>>,
    created_targets: Arc<Mutex<Vec<String>>>,
    navigated_urls: Arc<Mutex<Vec<String>>>,
    closed_targets: Arc<Mutex<Vec<String>>>,
    mouse_clicks: Arc<AtomicUsize>,
    stop_flag: Arc<AtomicBool>,
) {
    let mut ws = match accept(stream) {
        Ok(ws) => ws,
        Err(_) => return,
    };
    let _ = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));

    let mut download_dir: Option<PathBuf> = None;
    let poll_count = AtomicUsize::new(0);
    let submitted = AtomicBool::new(false);

    while !stop_flag.load(Ordering::Relaxed) {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        let Message::Text(text) = msg else { continue };
        let req: Value = match serde_json::from_str(text.as_str()) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        let mut post_events: Vec<Value> = Vec::new();

        let result = match method {
            "Browser.getVersion" => json!({ "product": "Chrome/159.0.mock-flow" }),
            "Target.getTargets" => {
                let mut infos = vec![json!({
                    "targetId": "T_GEMINI_1",
                    "type": "page",
                    "url": "https://gemini.google.com/u/1/app/mock",
                    "title": "Gemini"
                })];
                if include_existing_flow_tab {
                    infos.push(json!({
                        "targetId": "T_FLOW_1",
                        "type": "page",
                        "url": "https://flow.google.com/u/1/project/proj-existing-1",
                        "title": "Google Flow - Existing Project"
                    }));
                }
                let closed = closed_targets.lock().unwrap();
                for tid in created_targets.lock().unwrap().iter() {
                    if !closed.contains(tid) {
                        infos.push(json!({
                            "targetId": tid,
                            "type": "page",
                            "url": "https://flow.google.com/u/1/project/proj-mock-999",
                            "title": "AgentWatcher Studio"
                        }));
                    }
                }
                json!({ "targetInfos": infos })
            }
            "Target.createTarget" => {
                let mut guard = created_targets.lock().unwrap();
                let tid = if guard.is_empty() {
                    "T_FLOW_BG".to_string()
                } else {
                    format!("T_FLOW_BG_{}", guard.len() + 1)
                };
                guard.push(tid.clone());
                json!({ "targetId": tid })
            }
            "Page.navigate" => {
                if let Some(u) = params.get("url").and_then(Value::as_str) {
                    navigated_urls.lock().unwrap().push(u.to_string());
                }
                json!({ "frameId": "F_FLOW" })
            }
            "Target.attachToTarget" => {
                let tid = params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("T");
                json!({ "sessionId": format!("S_{tid}") })
            }
            "Target.detachFromTarget" => json!({}),
            "Target.closeTarget" => {
                if let Some(tid) = params.get("targetId").and_then(Value::as_str) {
                    closed_targets.lock().unwrap().push(tid.to_string());
                }
                json!({ "success": true })
            }
            "Browser.setDownloadBehavior" => {
                if params.get("behavior").and_then(Value::as_str) == Some("allowAndName") {
                    download_dir = params
                        .get("downloadPath")
                        .and_then(Value::as_str)
                        .map(PathBuf::from);
                } else {
                    download_dir = None;
                }
                json!({})
            }
            "DOM.enable" => json!({}),
            "DOM.getDocument" => json!({ "root": { "nodeId": 1 } }),
            "DOM.querySelector" => json!({ "nodeId": 77 }),
            "DOM.setFileInputFiles" => {
                if let Some(files) = params.get("files").and_then(Value::as_array) {
                    let mut guard = uploaded_files.lock().unwrap();
                    for f in files {
                        if let Some(s) = f.as_str() {
                            guard.push(s.to_string());
                        }
                    }
                }
                json!({})
            }
            "Input.dispatchMouseEvent" => {
                if params.get("type").and_then(Value::as_str) == Some("mouseReleased") {
                    mouse_clicks.fetch_add(1, Ordering::Relaxed);
                    submitted.store(true, Ordering::Relaxed);
                }
                json!({})
            }
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                // Trigger real CDP download events when download button JS runs!
                if expr.contains("download-button-not-found") {
                    if let Some(ref dir) = download_dir {
                        let guid = "dl-guid-0001";
                        let _ = fs::create_dir_all(dir);
                        if !matches!(scenario, FlowMockScenario::DownloadCanceled) {
                            let fake_png = b"\x89PNG\r\n\x1a\nMOCK_FLOW_IMAGE_BYTES_ZERO_COPY";
                            let _ = fs::write(dir.join(guid), fake_png);
                        }
                        // Deliberately emit an unrelated pre-existing downloadProgress event first
                        // to verify CdpClient::capture_download ignores orphaned downloads!
                        post_events.push(json!({
                            "method": "Browser.downloadProgress",
                            "params": {
                                "guid": "unrelated-user-download",
                                "totalBytes": 100,
                                "receivedBytes": 100,
                                "state": "completed"
                            }
                        }));
                        post_events.push(json!({
                            "method": "Browser.downloadWillBegin",
                            "params": {
                                "guid": guid,
                                "suggestedFilename": "nano-banana-3-output.png",
                                "url": "https://flow.google.com/asb/mock-image"
                            }
                        }));
                        post_events.push(json!({
                            "method": "Browser.downloadProgress",
                            "params": {
                                "guid": guid,
                                "totalBytes": 41,
                                "receivedBytes": 20,
                                "state": "inProgress"
                            }
                        }));
                        let final_state = if matches!(scenario, FlowMockScenario::DownloadCanceled) {
                            "canceled"
                        } else {
                            "completed"
                        };
                        post_events.push(json!({
                            "method": "Browser.downloadProgress",
                            "params": {
                                "guid": guid,
                                "totalBytes": 41,
                                "receivedBytes": 41,
                                "state": final_state
                            }
                        }));
                    }
                    json!({ "result": { "value": { "ok": true, "usedMenu": true } } })
                } else {
                    let val = eval_mock_flow_js(
                        expr,
                        scenario,
                        &poll_count,
                        &submitted,
                        &uploaded_files,
                    );
                    json!({ "result": { "value": val } })
                }
            }
            _ => json!({}),
        };

        let resp = json!({ "id": id, "result": result });
        if ws.send(Message::text(resp.to_string())).is_err() {
            break;
        }
        for ev in post_events {
            let _ = ws.send(Message::text(ev.to_string()));
        }
    }
}

fn eval_mock_flow_js(
    expr: &str,
    scenario: FlowMockScenario,
    poll_count: &AtomicUsize,
    submitted: &AtomicBool,
    uploaded_files: &Arc<Mutex<Vec<String>>>,
) -> Value {
    // Gemini status probe (for shared bridge verification)
    if expr.contains("loggedIn: !url.includes") {
        return json!({
            "loggedIn": true,
            "modelLabel": "已选模型：Carbon",
            "isGenerating": false
        });
    }
    // Flow status probe
    if expr.contains("credits = parseInt") && expr.contains("planTier") {
        return json!({
            "loggedIn": true,
            "isGenerating": false,
            "planTier": "ULTRA",
            "credits": 25050,
            "resetText": "重置时间：1月22日22:39"
        });
    }
    // Workspace ready check
    if expr.contains("need-all-media") && expr.contains("dismissed-tour") {
        return match scenario {
            FlowMockScenario::NotLoggedIn => json!({
                "state": "login",
                "url": "https://accounts.google.com/ServiceLogin"
            }),
            FlowMockScenario::CaptchaBlocked => json!({
                "state": "captcha",
                "url": "https://flow.google.com/u/1/"
            }),
            _ => json!({
                "state": "ready",
                "url": "https://flow.google.com/u/1/project/proj-mock-999"
            }),
        };
    }
    // Slash command activation
    if expr.contains("slash-option-not-found") {
        return json!({ "ok": true, "pillText": "Nano Banana 3 16:9 x1" });
    }
    // Image settings configuration
    if expr.contains("选择模型系列") && expr.contains("宽高比") {
        return json!({
            "ok": true,
            "activeLabel": "🍌 Nano Banana 3 crop_16_9 x1",
            "estimatedCredits": 0
        });
    }
    // Video settings configuration
    if expr.contains("Veo 3.1 - Lite") && expr.contains("estimatedCredits") {
        return json!({
            "ok": true,
            "activeLabel": "Omni 1.2 Flash crop_16_9 8 秒 x1",
            "estimatedCredits": 24
        });
    }
    // File input mounted check
    if expr.contains("add-menu-trigger") && expr.contains("input[type=\"file\"]") {
        return json!(true);
    }
    // Upload settled check
    if expr.contains("uploading") && expr.contains("attached") {
        let n = uploaded_files.lock().unwrap().len();
        return json!({ "busy": false, "err": Value::Null, "attached": n, "expected": n });
    }
    // Baseline tile counter
    if expr.contains("let mediaCount = 0;") {
        return json!(0);
    }
    // Prompt fill + submit button coords
    if expr.contains("generate-button-still-disabled") {
        return json!({ "ok": true, "x": 880.0, "y": 920.0 });
    }
    // Generation poll
    if expr.contains("readyMedia") && expr.contains("isGenerating") {
        if !submitted.load(Ordering::Relaxed) {
            return json!({
                "isGenerating": false,
                "captcha": false,
                "readyMedia": 0,
                "alerts": Value::Null
            });
        }
        return match scenario {
            FlowMockScenario::PolicyBlocked => json!({
                "isGenerating": false,
                "captcha": false,
                "readyMedia": 0,
                "alerts": "Generation blocked by safety policy"
            }),
            FlowMockScenario::RateLimited => json!({
                "isGenerating": false,
                "captcha": false,
                "readyMedia": 0,
                "alerts": "Too many requests, please wait"
            }),
            _ => {
                let step = poll_count.fetch_add(1, Ordering::Relaxed);
                if step == 0 {
                    json!({
                        "isGenerating": true,
                        "captcha": false,
                        "readyMedia": 0,
                        "alerts": Value::Null
                    })
                } else {
                    json!({
                        "isGenerating": false,
                        "captcha": false,
                        "readyMedia": 1,
                        "alerts": Value::Null
                    })
                }
            }
        };
    }
    json!(true)
}

#[test]
fn mock_flow_shared_bridge_status_image_download_and_video_dry_run() {
    let _guard = FLOW_BRIDGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = MockFlowChromeServer::start(FlowMockScenario::HappyPath);

    let temp_root = std::env::temp_dir().join(format!("aw-flow-it-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_root).unwrap();
    let bridge_file = temp_root.join("bridge.json");
    let ready_file = temp_root.join("ready.json");
    let state_file = temp_root.join("state.json");
    let usage_dir = temp_root.join("usage");
    let ref_img = temp_root.join("ref.png");
    fs::write(&ref_img, b"\x89PNG\r\n\x1a\nREF").unwrap();
    let out_img = temp_root.join("out").join("hero.png");

    std::env::set_var("AGENTWATCHER_CHROME_BRIDGE_FILE", &bridge_file);
    std::env::set_var("AGENTWATCHER_WEB_STATE_FILE", &state_file);
    std::env::set_var("AGENTWATCHER_WEB_USAGE_DIR", &usage_dir);

    let ws_url = server.ws_url.clone();
    let ready_clone = ready_file.clone();
    let daemon = thread::spawn(move || {
        run_bridge_daemon(
            &ChromeTargetOptions {
                ws_endpoint: Some(ws_url),
                ..Default::default()
            },
            Some(&ready_clone),
            Some(10),
        )
    });

    for _ in 0..50 {
        if ready_file.is_file() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready_file.is_file(), "shared bridge ready");
    assert!(bridge_card_path().is_file(), "shared bridge card exists");
    let card: Value = serde_json::from_str(&fs::read_to_string(&bridge_file).unwrap()).unwrap();
    assert_eq!(card["relayProtocol"], 2, "must run pure raw CDP relay protocol v2");

    // 1. Both Gemini and Flow transparently share the SINGLE bridge!
    let gemini_st = web_gemini_status(&ChromeTargetOptions::default()).expect("gemini status");
    assert!(gemini_st.endpoint_source.starts_with("bridge("));
    assert_eq!(gemini_st.gemini_tabs.len(), 1);

    let flow_st = web_flow_status(&ChromeTargetOptions::default(), None).expect("flow status");
    assert!(flow_st.endpoint_source.starts_with("bridge("));
    assert_eq!(flow_st.preferred_account, Some(1));
    assert_eq!(flow_st.flow_tabs.len(), 1);
    assert_eq!(flow_st.flow_tabs[0].plan_tier.as_deref(), Some("ULTRA"));
    assert_eq!(flow_st.flow_tabs[0].credits_remaining, Some(25050));

    // 2. Flow image with reference upload + zero-copy CDP download!
    let img_req = FlowImageRequest {
        prompt: "Minimal isometric glass cube icon".to_string(),
        refs: vec![ref_img.clone()],
        model: FlowImageModel::NanoBanana3,
        aspect: "16:9".to_string(),
        resolution: FlowImageResolution::R2k,
        think: Some(FlowThinkLevel::Low),
        count: 1,
        project: None,
        account: None,
        out: Some(out_img.clone()),
        max_credits: Some(0),
        dry_run: false,
        timeout_secs: Some(30),
        keep_tab: false,
        chrome: ChromeTargetOptions::default(),
    };
    let img_res = web_flow_image(&img_req).expect("flow image succeeds");
    assert_eq!(img_res.kind, "image");
    assert_eq!(img_res.mode, "/image");
    assert_eq!(img_res.capture_method, "cdp-download");
    assert_eq!(img_res.estimated_credits, Some(0));
    assert_eq!(img_res.credits_remaining, Some(25050));
    assert_eq!(img_res.credits_delta, Some(0));
    assert_eq!(img_res.output_paths, vec![out_img.clone()]);
    assert_eq!(server.mouse_clicks.load(Ordering::Relaxed), 1);
    assert_eq!(server.uploaded_files.lock().unwrap().len(), 1);
    let saved_bytes = fs::read(&out_img).expect("downloaded png exists on disk");
    assert_eq!(saved_bytes, b"\x89PNG\r\n\x1a\nMOCK_FLOW_IMAGE_BYTES_ZERO_COPY");
    // Because an existing Flow tab (T_FLOW_1) was already open, ZERO new tabs should be created
    // and the adopted tab must remain open (no tab sprawl!).
    assert!(
        server.created_targets.lock().unwrap().is_empty(),
        "must adopt existing Flow tab instead of creating new tabs"
    );
    assert!(
        server.closed_targets.lock().unwrap().is_empty(),
        "must keep pinned worker tab alive across runs"
    );

    // 2b. Official Flow quota & usage ledger recorded cleanly!
    let usage = agentwatcher_lib::web_chrome::ledger::summarize_usage(Some("google-flow"), 7);
    assert_eq!(usage.flow.total_requests, 1);
    assert_eq!(usage.flow.succeeded, 1);
    assert_eq!(usage.flow.image_outputs, 1);
    assert_eq!(usage.flow.zero_credit_runs, 1);
    assert_eq!(usage.flow.measured_credits_delta, 0);
    assert_eq!(
        usage.quota.flow.as_ref().and_then(|q| q.credits_remaining),
        Some(25050)
    );
    let flow_st_after =
        web_flow_status(&ChromeTargetOptions::default(), None).expect("flow status after run");
    assert_eq!(
        flow_st_after.default_project_url.as_deref(),
        Some("https://flow.google.com/u/1/project/proj-mock-999")
    );
    assert_eq!(
        flow_st_after
            .cached_quota
            .as_ref()
            .and_then(|q| q.credits_remaining),
        Some(25050)
    );

    // 3. Flow video dry-run (animate mode with first-frame): 0 clicks, 0 downloads, reports 24 credits!
    let clicks_before = server.mouse_clicks.load(Ordering::Relaxed);
    let vid_req = FlowVideoRequest {
        prompt: "Smooth camera orbit around cube".to_string(),
        first_frame: Some(ref_img.clone()),
        last_frame: None,
        refs: Vec::new(),
        model: FlowVideoModel::Omni12Flash,
        aspect: "16:9".to_string(),
        resolution: FlowVideoResolution::R720p,
        count: 1,
        project: None,
        account: Some(1),
        out: None,
        max_credits: Some(50),
        dry_run: true,
        timeout_secs: Some(30),
        keep_tab: false,
        chrome: ChromeTargetOptions::default(),
    };
    let vid_res = web_flow_video(&vid_req).expect("video dry-run succeeds");
    assert!(vid_res.dry_run);
    assert_eq!(vid_res.mode, "/animate");
    assert_eq!(vid_res.estimated_credits, Some(24));
    assert!(vid_res.output_paths.is_empty());
    assert_eq!(
        server.mouse_clicks.load(Ordering::Relaxed),
        clicks_before,
        "dry-run must NEVER click generate"
    );

    // 4. Credit budget guard: --max-credits 10 aborts BEFORE clicking generate!
    let mut over_budget = vid_req.clone();
    over_budget.dry_run = false;
    over_budget.max_credits = Some(10);
    let err = web_flow_video(&over_budget).unwrap_err();
    assert_eq!(err.code(), "flow_insufficient_credits");
    assert_eq!(
        server.mouse_clicks.load(Ordering::Relaxed),
        clicks_before,
        "credit guard must abort before clicking generate"
    );

    let disc = disconnect_bridge().expect("disconnect shared bridge");
    assert!(disc.stopped && disc.was_running);
    daemon.join().unwrap().unwrap();
    assert!(!bridge_file.exists());

    std::env::remove_var("AGENTWATCHER_CHROME_BRIDGE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn mock_flow_from_zero_tabs_creates_only_one_pinned_tab_across_consecutive_calls() {
    let _guard = FLOW_BRIDGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = MockFlowChromeServer::start_with_initial_tabs(FlowMockScenario::HappyPath, false);

    let temp_root = std::env::temp_dir().join(format!("aw-flow-reuse-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_root).unwrap();
    std::env::set_var("AGENTWATCHER_WEB_STATE_FILE", temp_root.join("state.json"));
    std::env::set_var("AGENTWATCHER_WEB_USAGE_DIR", temp_root.join("usage"));

    let mut req = FlowImageRequest {
        prompt: "First pass".to_string(),
        refs: Vec::new(),
        model: FlowImageModel::NanoBanana3,
        aspect: "16:9".to_string(),
        resolution: FlowImageResolution::R2k,
        think: None,
        count: 1,
        project: None,
        account: Some(1),
        out: Some(temp_root.join("first.png")),
        max_credits: Some(0),
        dry_run: false,
        timeout_secs: Some(30),
        keep_tab: false,
        chrome: ChromeTargetOptions {
            ws_endpoint: Some(server.ws_url.clone()),
            ..Default::default()
        },
    };
    let r1 = web_flow_image(&req).expect("first image call succeeds");
    assert_eq!(server.created_targets.lock().unwrap().len(), 1);
    assert!(server.closed_targets.lock().unwrap().is_empty());

    req.prompt = "Second pass".to_string();
    req.out = Some(temp_root.join("second.png"));
    let r2 = web_flow_image(&req).expect("second image call succeeds");
    assert_eq!(
        server.created_targets.lock().unwrap().len(),
        1,
        "second consecutive call must reuse the single pinned worker tab (0 extra tabs!)"
    );
    assert!(
        server.navigated_urls.lock().unwrap().is_empty(),
        "when pinned worker tab is already on the saved default project, zero reloads needed"
    );
    assert_eq!(r1.project_url, r2.project_url);

    let usage = agentwatcher_lib::web_chrome::ledger::summarize_usage(Some("google-flow"), 7);
    assert_eq!(usage.flow.total_requests, 2);
    assert_eq!(usage.flow.image_outputs, 2);

    std::env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn mock_flow_failure_modes_map_to_exact_error_codes() {
    let _guard = FLOW_BRIDGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let iso_root = std::env::temp_dir().join(format!("aw-flow-fail-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&iso_root).unwrap();
    std::env::set_var("AGENTWATCHER_WEB_STATE_FILE", iso_root.join("state.json"));
    std::env::set_var("AGENTWATCHER_WEB_USAGE_DIR", iso_root.join("usage"));
    for (scenario, expected_code) in [
        (FlowMockScenario::NotLoggedIn, "not_logged_in"),
        (FlowMockScenario::CaptchaBlocked, "captcha_blocked"),
        (FlowMockScenario::PolicyBlocked, "flow_policy_blocked"),
        (FlowMockScenario::RateLimited, "flow_rate_limited"),
        (FlowMockScenario::DownloadCanceled, "download_failed"),
    ] {
        let server = MockFlowChromeServer::start(scenario);
        let req = FlowImageRequest {
            prompt: "test failure".to_string(),
            refs: Vec::new(),
            model: FlowImageModel::NanoBanana3,
            aspect: "16:9".to_string(),
            resolution: FlowImageResolution::R1k,
            think: None,
            count: 1,
            project: None,
            account: Some(1),
            out: None,
            max_credits: None,
            dry_run: false,
            timeout_secs: Some(15),
            keep_tab: false,
            chrome: ChromeTargetOptions {
                ws_endpoint: Some(server.ws_url.clone()),
                ..Default::default()
            },
        };
        let err = web_flow_image(&req).unwrap_err();
        assert_eq!(
            err.code(),
            expected_code,
            "unexpected code for scenario: got {:?} ({})",
            err.code(),
            err.message()
        );
    }

    // Security check: non-Flow project URL must be rejected BEFORE touching Chrome!
    let evil_req = FlowImageRequest {
        prompt: "test ssrf guard".to_string(),
        refs: Vec::new(),
        model: FlowImageModel::NanoBanana3,
        aspect: "16:9".to_string(),
        resolution: FlowImageResolution::R1k,
        think: None,
        count: 1,
        project: Some("http://127.0.0.1:8080/admin".to_string()),
        account: Some(1),
        out: None,
        max_credits: None,
        dry_run: false,
        timeout_secs: Some(15),
        keep_tab: false,
        chrome: ChromeTargetOptions {
            ws_endpoint: Some("ws://127.0.0.1:1/never-dialed".to_string()),
            ..Default::default()
        },
    };
    assert_eq!(web_flow_image(&evil_req).unwrap_err().code(), "invalid_argument");

    std::env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
    let _ = fs::remove_dir_all(&iso_root);
}
