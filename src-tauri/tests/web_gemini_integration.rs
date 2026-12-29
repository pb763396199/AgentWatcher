//! Reliable, zero-flake integration tests for `web_gemini` using an in-process
//! real TCP + RFC 6455 WebSocket Mock Chrome DevTools Protocol server.

use agentwatcher_lib::web_gemini::bridge::{
    bridge_card_path, disconnect_bridge, run_bridge_daemon,
};
use agentwatcher_lib::web_gemini::cdp::CdpClient;
use agentwatcher_lib::web_gemini::{
    web_gemini_ask, web_gemini_status, ChromeTargetOptions, WebGeminiAskRequest, WebGeminiError,
    WebGeminiMode, WebGeminiModel, WebGeminiThink,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tungstenite::{accept, Message};

/// Global mutex so tests touching `AGENTWATCHER_GEMINI_BRIDGE_FILE` never race each other.
static BRIDGE_ENV_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
enum MockScenario {
    HappyPath,
    NotLoggedIn,
    CaptchaBlocked,
    ErrorBanner,
    StreamStall,
    OverallTimeout,
}

struct MockChromeServer {
    ws_url: String,
    http_url: Option<String>,
    stop: Arc<AtomicBool>,
    uploaded_files: Arc<Mutex<Vec<String>>>,
    created_targets: Arc<Mutex<Vec<String>>>,
    navigated_urls: Arc<Mutex<Vec<String>>>,
    closed_targets: Arc<Mutex<Vec<String>>>,
    stop_clicked: Arc<AtomicBool>,
}

impl MockChromeServer {
    fn start(scenario: MockScenario, with_http_discovery: bool) -> Self {
        let ws_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock cdp");
        let ws_port = ws_listener.local_addr().unwrap().port();
        let ws_url = format!("ws://127.0.0.1:{ws_port}/devtools/browser/mock-test");
        let stop = Arc::new(AtomicBool::new(false));
        let uploaded_files = Arc::new(Mutex::new(Vec::new()));
        let created_targets = Arc::new(Mutex::new(Vec::new()));
        let navigated_urls = Arc::new(Mutex::new(Vec::new()));
        let closed_targets = Arc::new(Mutex::new(Vec::new()));
        let stop_clicked = Arc::new(AtomicBool::new(false));

        let http_url = if with_http_discovery {
            let http_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock http");
            let http_port = http_listener.local_addr().unwrap().port();
            let ws_url_clone = ws_url.clone();
            let stop_http = stop.clone();
            let _ = http_listener.set_nonblocking(true);
            thread::spawn(move || {
                while !stop_http.load(Ordering::Relaxed) {
                    if let Ok((mut stream, _)) = http_listener.accept() {
                        let mut buf = [0u8; 1024];
                        let _ = stream.read(&mut buf);
                        let body = json!({
                            "Browser": "Chrome/159.0.mock",
                            "webSocketDebuggerUrl": ws_url_clone
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            });
            Some(format!("http://127.0.0.1:{http_port}"))
        } else {
            None
        };

        let stop_ws = stop.clone();
        let uploaded_clone = uploaded_files.clone();
        let created_clone = created_targets.clone();
        let nav_clone = navigated_urls.clone();
        let closed_clone = closed_targets.clone();
        let stop_clicked_clone = stop_clicked.clone();
        let _ = ws_listener.set_nonblocking(true);

        thread::spawn(move || {
            while !stop_ws.load(Ordering::Relaxed) {
                match ws_listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let uploaded = uploaded_clone.clone();
                        let created = created_clone.clone();
                        let nav = nav_clone.clone();
                        let closed = closed_clone.clone();
                        let sc = stop_clicked_clone.clone();
                        let stop_conn = stop_ws.clone();
                        thread::spawn(move || {
                            serve_cdp_connection(
                                stream, scenario, uploaded, created, nav, closed, sc, stop_conn,
                            );
                        });
                    }
                    Err(_) => thread::sleep(Duration::from_millis(20)),
                }
            }
        });

        Self {
            ws_url,
            http_url,
            stop,
            uploaded_files,
            created_targets,
            navigated_urls,
            closed_targets,
            stop_clicked,
        }
    }
}

impl Drop for MockChromeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn serve_cdp_connection(
    stream: TcpStream,
    scenario: MockScenario,
    uploaded_files: Arc<Mutex<Vec<String>>>,
    created_targets: Arc<Mutex<Vec<String>>>,
    navigated_urls: Arc<Mutex<Vec<String>>>,
    closed_targets: Arc<Mutex<Vec<String>>>,
    stop_clicked: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
) {
    let mut ws = match accept(stream) {
        Ok(ws) => ws,
        Err(_) => return,
    };
    let _ = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)));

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

        let result = match method {
            "Browser.getVersion" => {
                // Deliberately send a Ping + unsolicited event before responding to verify resilience.
                let _ = ws.send(Message::Ping(vec![1, 2, 3].into()));
                let _ = ws.send(Message::text(
                    json!({ "method": "Target.targetInfoChanged", "params": {} }).to_string(),
                ));
                json!({ "product": "Chrome/159.0.mock" })
            }
            "Target.getTargets" => {
                let mut infos = vec![json!({
                    "targetId": "T_EXISTING",
                    "type": "page",
                    "url": "https://gemini.google.com/u/1/app/mockconv123",
                    "title": "Mock Gemini Tab"
                })];
                let closed = closed_targets.lock().unwrap();
                for tid in created_targets.lock().unwrap().iter() {
                    if !closed.contains(tid) {
                        infos.push(json!({
                            "targetId": tid,
                            "type": "page",
                            "url": "https://gemini.google.com/u/1/app/mocknew789",
                            "title": "Mock Gemini Worker"
                        }));
                    }
                }
                json!({ "targetInfos": infos })
            }
            "Target.createTarget" => {
                let mut guard = created_targets.lock().unwrap();
                let tid = if guard.is_empty() {
                    "T_NEW_BG".to_string()
                } else {
                    format!("T_NEW_BG_{}", guard.len() + 1)
                };
                guard.push(tid.clone());
                json!({ "targetId": tid })
            }
            "Page.navigate" => {
                if let Some(u) = params.get("url").and_then(Value::as_str) {
                    navigated_urls.lock().unwrap().push(u.to_string());
                }
                json!({ "frameId": "F_MOCK" })
            }
            "Target.attachToTarget" => {
                // Reset per-turn mock state on each new tab session attached over the shared relay WS.
                submitted.store(false, Ordering::Relaxed);
                poll_count.store(0, Ordering::Relaxed);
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
            "DOM.enable" => json!({}),
            "DOM.getDocument" => json!({ "root": { "nodeId": 1 } }),
            "DOM.querySelector" => json!({ "nodeId": 42 }),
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
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if expr.contains("THROW_MOCK_EXCEPTION") {
                    let resp = json!({
                        "id": id,
                        "result": {
                            "exceptionDetails": {
                                "text": "Uncaught Error",
                                "exception": { "description": "Error: boom" }
                            }
                        }
                    });
                    let _ = ws.send(Message::text(resp.to_string()));
                    continue;
                }
                let val = eval_mock_expression(
                    expr,
                    scenario,
                    &poll_count,
                    &submitted,
                    &uploaded_files,
                    &stop_clicked,
                );
                json!({ "result": { "value": val } })
            }
            _ => json!({}),
        };

        let resp = json!({ "id": id, "result": result });
        if ws.send(Message::text(resp.to_string())).is_err() {
            break;
        }
    }
}

fn eval_mock_expression(
    expr: &str,
    scenario: MockScenario,
    poll_count: &AtomicUsize,
    submitted: &AtomicBool,
    uploaded_files: &Arc<Mutex<Vec<String>>>,
    stop_clicked: &AtomicBool,
) -> Value {
    // 1. Status tab probe
    if expr.contains("loggedIn: !url.includes") {
        return json!({
            "loggedIn": true,
            "modelLabel": "已选模型：Carbon",
            "isGenerating": false
        });
    }
    // 2. Composer ready check
    if expr.contains("isLogin: url.includes('accounts.google.com')") {
        return match scenario {
            MockScenario::NotLoggedIn => json!({
                "url": "https://accounts.google.com/ServiceLogin",
                "isLogin": true,
                "captcha": false,
                "ready": false
            }),
            MockScenario::CaptchaBlocked => json!({
                "url": "https://gemini.google.com/app",
                "isLogin": false,
                "captcha": true,
                "ready": false
            }),
            _ => json!({
                "url": "https://gemini.google.com/u/1/app",
                "isLogin": false,
                "captcha": false,
                "ready": true
            }),
        };
    }
    // 3. Temporary chat toggle
    if expr.contains("Temporary chat") {
        return json!({ "clicked": true });
    }
    // 4. Model selection
    if expr.contains("findModelBtn") {
        return json!({ "ok": true, "label": "已选模型：Carbon" });
    }
    // 5. Upload completion probe
    if expr.contains("uploading: !!progress") {
        let count = uploaded_files.lock().unwrap().len();
        return json!({
            "matched": count,
            "total": count,
            "uploading": false,
            "uploadErr": Value::Null
        });
    }
    // 6. Prompt submit
    if expr.contains("ClipboardEvent('paste'") {
        submitted.store(true, Ordering::Relaxed);
        return json!({ "ok": true });
    }
    // 7. Stop button click
    if expr.contains("if (stopBtn) stopBtn.click()") {
        stop_clicked.store(true, Ordering::Relaxed);
        return json!(true);
    }
    // 8. Page state probe (baseline + streaming loop)
    if expr.contains("copyBtnCount: copyBtns.length") {
        if !submitted.load(Ordering::Relaxed) {
            return json!({
                "isGenerating": false,
                "articleLen": 0,
                "copyBtnCount": 0,
                "captcha": false,
                "hasStartResearch": false,
                "canvasLen": 0,
                "errorBanner": Value::Null
            });
        }
        let step = poll_count.fetch_add(1, Ordering::Relaxed);
        return match scenario {
            MockScenario::HappyPath => {
                if step == 0 {
                    json!({
                        "isGenerating": true,
                        "articleLen": 120,
                        "copyBtnCount": 0,
                        "captcha": false,
                        "hasStartResearch": false,
                        "canvasLen": 0,
                        "errorBanner": Value::Null
                    })
                } else {
                    json!({
                        "isGenerating": false,
                        "articleLen": 640,
                        "copyBtnCount": 1,
                        "captcha": false,
                        "hasStartResearch": false,
                        "canvasLen": 0,
                        "errorBanner": Value::Null
                    })
                }
            }
            MockScenario::ErrorBanner => json!({
                "isGenerating": false,
                "articleLen": 20,
                "copyBtnCount": 0,
                "captcha": false,
                "hasStartResearch": false,
                "canvasLen": 0,
                "errorBanner": "Something went wrong. Please try again."
            }),
            MockScenario::StreamStall => json!({
                "isGenerating": true,
                "articleLen": 42,
                "copyBtnCount": 0,
                "captcha": false,
                "hasStartResearch": false,
                "canvasLen": 0,
                "errorBanner": Value::Null
            }),
            MockScenario::OverallTimeout => json!({
                "isGenerating": true,
                "articleLen": 50 + step * 30,
                "copyBtnCount": 0,
                "captcha": false,
                "hasStartResearch": false,
                "canvasLen": 0,
                "errorBanner": Value::Null
            }),
            _ => json!({
                "isGenerating": false,
                "articleLen": 0,
                "copyBtnCount": 0,
                "captcha": false,
                "hasStartResearch": false,
                "canvasLen": 0,
                "errorBanner": Value::Null
            }),
        };
    }
    // 9. Native raw Markdown capture
    if expr.contains("native-copy-clipboard") {
        return json!({
            "url": "https://gemini.google.com/u/1/app/mocknew789",
            "method": "native-copy-clipboard",
            "markdown": "# Mock Architecture Report\n\n## Finding 1\n\n- Verified zero-copy disk write.\n- Verified native Markdown capture.\n\n### Action\n\n```rust\nfn ok() -> bool { true }\n```\n"
        });
    }
    json!({ "ok": true })
}

#[test]
fn mock_cdp_client_handles_ping_events_eval_and_file_upload() {
    let server = MockChromeServer::start(MockScenario::HappyPath, false);
    let mut cdp = CdpClient::connect(&server.ws_url).expect("connect to mock cdp");

    let ver = cdp
        .send_browser("Browser.getVersion", json!({}))
        .expect("getVersion succeeds despite interleaved Ping & events");
    assert_eq!(ver["product"], "Chrome/159.0.mock");

    let err = cdp
        .eval_json("S_1", "THROW_MOCK_EXCEPTION", false, Duration::from_secs(5))
        .unwrap_err();
    assert_eq!(err.code(), "driver_failed");

    cdp.set_file_input_files("S_1", "input[type=file]", &["demo.md".to_string()])
        .expect("setFileInputFiles succeeds");
    assert_eq!(*server.uploaded_files.lock().unwrap(), vec!["demo.md"]);
}

#[test]
fn mock_browser_url_http_discovery_end_to_end() {
    let server = MockChromeServer::start(MockScenario::HappyPath, true);
    let status = web_gemini_status(&ChromeTargetOptions {
        browser_url: server.http_url.clone(),
        ..Default::default()
    })
    .expect("http /json/version discovery + cdp status succeeds");

    assert!(status.connected);
    assert_eq!(status.chrome_version.as_deref(), Some("Chrome/159.0.mock"));
    assert_eq!(status.gemini_tabs.len(), 1);
    assert_eq!(
        status.gemini_tabs[0].url,
        "https://gemini.google.com/u/1/app/mockconv123"
    );
}

#[test]
fn mock_bridge_full_lifecycle_status_ask_security_and_shutdown() {
    let _guard = BRIDGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = MockChromeServer::start(MockScenario::HappyPath, false);

    let temp_root = std::env::temp_dir().join(format!("aw-bridge-it-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(temp_root.join("repo")).unwrap();
    fs::write(
        temp_root.join("repo").join("main.rs"),
        "fn main() { println!(\"hello\"); }\n",
    )
    .unwrap();
    let bridge_file = temp_root.join("bridge.json");
    let ready_file = temp_root.join("ready.json");
    let state_file = temp_root.join("state.json");
    let usage_dir = temp_root.join("usage");
    let out_md = temp_root.join("report.md");

    std::env::set_var("AGENTWATCHER_GEMINI_BRIDGE_FILE", &bridge_file);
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

    // Wait for bridge daemon ready signal.
    for _ in 0..50 {
        if ready_file.is_file() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(ready_file.is_file(), "bridge wrote ready signal");
    assert!(bridge_card_path().is_file(), "bridge.json exists");

    // 1. Security check: wrong token must be rejected with permission_denied, and relayProtocol == 2.
    let card: Value = serde_json::from_str(&fs::read_to_string(&bridge_file).unwrap()).unwrap();
    assert_eq!(card["relayProtocol"], 2, "must run pure raw CDP relay protocol v2");
    let port = card["port"].as_u64().unwrap() as u16;
    {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"{\"token\":\"wrong-token\",\"op\":\"ping\"}\n")
            .unwrap();
        let mut resp = String::new();
        BufReader::new(s).read_line(&mut resp).unwrap();
        let parsed: Value = serde_json::from_str(resp.trim()).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["code"], "permission_denied");
    }

    // 2. Status transparently routes via bridge.
    let status = web_gemini_status(&ChromeTargetOptions::default()).expect("status via bridge");
    assert!(status.endpoint_source.starts_with("bridge("));
    assert_eq!(status.gemini_tabs.len(), 1);

    // 3. Ask with --dir packs, uploads, writes raw Markdown to --out, omits inline content,
    //    closes temp background tab, and cleans up auto-packed temp bundle dir.
    let req = WebGeminiAskRequest {
        prompt: "Review this repo".to_string(),
        files: Vec::new(),
        dir: Some(temp_root.join("repo")),
        model: WebGeminiModel::Carbon,
        think: Some(WebGeminiThink::Low),
        mode: WebGeminiMode::Chat,
        temporary: true,
        conversation: None,
        out: Some(out_md.clone()),
        timeout_secs: Some(30),
        stall_timeout_secs: Some(15),
        keep_tab: false,
        allow_secrets: false,
        chrome: ChromeTargetOptions::default(),
    };
    let result = web_gemini_ask(&req, false).expect("ask via bridge succeeds");
    assert!(result.content.is_none(), "default zero-copy omits content");
    assert_eq!(result.output_path, out_md);
    assert_eq!(result.capture_method, "native-copy-clipboard");
    assert_eq!(
        result.headings,
        vec!["Mock Architecture Report", "Finding 1", "Action"]
    );
    assert_eq!(result.uploaded_files.len(), 1);
    // Auto-packed temporary bundle directory must have been cleaned up by TempDirGuard!
    assert!(
        !result.uploaded_files[0].exists(),
        "auto-packed temp bundle should be cleaned after upload"
    );
    // Full raw Markdown written directly to disk!
    let saved = fs::read_to_string(&out_md).unwrap();
    assert!(saved.contains("# Mock Architecture Report"));
    assert!(saved.contains("fn ok() -> bool { true }"));
    // Background tab must have been closed cleanly for temporary ephemeral run!
    assert!(server
        .closed_targets
        .lock()
        .unwrap()
        .contains(&"T_NEW_BG".to_string()));

    // 3b. Two consecutive non-ephemeral asks must create ONLY ONE pinned worker tab and reuse it!
    let created_before = server.created_targets.lock().unwrap().len();
    let mut persistent_req = req.clone();
    persistent_req.temporary = false;
    persistent_req.dir = None;
    let out_md_2 = temp_root.join("report2.md");
    let out_md_3 = temp_root.join("report3.md");
    persistent_req.out = Some(out_md_2);
    web_gemini_ask(&persistent_req, false).expect("first persistent ask succeeds");
    assert_eq!(
        server.created_targets.lock().unwrap().len(),
        created_before + 1,
        "first non-ephemeral ask creates one worker tab and pins it"
    );
    persistent_req.out = Some(out_md_3);
    web_gemini_ask(&persistent_req, false).expect("second persistent ask reuses pinned tab");
    assert_eq!(
        server.created_targets.lock().unwrap().len(),
        created_before + 1,
        "second non-ephemeral ask must NOT create another tab"
    );
    assert!(
        !server.navigated_urls.lock().unwrap().is_empty(),
        "second non-ephemeral ask navigates the pinned worker tab in-place"
    );

    // 3c. Usage ledger recorded all 3 asks with estimated saved local tokens!
    let usage = agentwatcher_lib::web_chrome::ledger::summarize_usage(Some("gemini-web"), 7);
    assert_eq!(usage.gemini.total_requests, 3);
    assert_eq!(usage.gemini.succeeded, 3);
    assert!(usage.gemini.estimated_saved_local_tokens > 0);

    // 4. Disconnect stops bridge cleanly & removes bridge.json.
    let disc = disconnect_bridge().expect("disconnect succeeds");
    assert!(disc.stopped && disc.was_running);
    daemon.join().expect("daemon thread exits cleanly").unwrap();
    assert!(!bridge_file.exists(), "bridge.json cleaned up on shutdown");

    std::env::remove_var("AGENTWATCHER_GEMINI_BRIDGE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn mock_driver_failure_modes_and_wire_error_preservation() {
    let _guard = BRIDGE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let iso_root = std::env::temp_dir().join(format!("aw-fail-iso-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&iso_root).unwrap();
    std::env::set_var("AGENTWATCHER_WEB_STATE_FILE", iso_root.join("state.json"));
    std::env::set_var("AGENTWATCHER_WEB_USAGE_DIR", iso_root.join("usage"));

    // Direct driver error cases: not_logged_in, captcha_blocked, error_banner
    for (scenario, expected_code) in [
        (MockScenario::NotLoggedIn, "not_logged_in"),
        (MockScenario::CaptchaBlocked, "captcha_blocked"),
        (MockScenario::ErrorBanner, "driver_failed"),
    ] {
        let server = MockChromeServer::start(scenario, false);
        let req = WebGeminiAskRequest {
            prompt: "test".to_string(),
            files: Vec::new(),
            dir: None,
            model: WebGeminiModel::Carbon,
            think: None,
            mode: WebGeminiMode::Chat,
            temporary: true,
            conversation: None,
            out: None,
            timeout_secs: Some(15),
            stall_timeout_secs: Some(10),
            keep_tab: false,
            allow_secrets: false,
            chrome: ChromeTargetOptions {
                ws_endpoint: Some(server.ws_url.clone()),
                ..Default::default()
            },
        };
        let err = web_gemini_ask(&req, false).unwrap_err();
        assert_eq!(err.code(), expected_code);
    }

    // Bridge wire preservation: stream_stalled & generation_timeout must keep exact codes & click Stop!
    for (scenario, expected_code, timeout_s, stall_s) in [
        (MockScenario::StreamStall, "stream_stalled", 10, 2),
        (MockScenario::OverallTimeout, "generation_timeout", 2, 10),
    ] {
        let server = MockChromeServer::start(scenario, false);
        let temp_root = std::env::temp_dir().join(format!("aw-err-it-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&temp_root).unwrap();
        let bridge_file = temp_root.join("bridge.json");
        let ready_file = temp_root.join("ready.json");
        std::env::set_var("AGENTWATCHER_GEMINI_BRIDGE_FILE", &bridge_file);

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

        let req = WebGeminiAskRequest {
            prompt: "test watchdog".to_string(),
            files: Vec::new(),
            dir: None,
            model: WebGeminiModel::Carbon,
            think: None,
            mode: WebGeminiMode::Chat,
            temporary: true,
            conversation: None,
            out: None,
            timeout_secs: Some(timeout_s),
            stall_timeout_secs: Some(stall_s),
            keep_tab: false,
            allow_secrets: false,
            chrome: ChromeTargetOptions::default(),
        };
        let err = web_gemini_ask(&req, false).unwrap_err();
        assert_eq!(
            err.code(),
            expected_code,
            "bridge must preserve exact error code for {expected_code}, got {:?}",
            err
        );
        assert!(
            server.stop_clicked.load(Ordering::Relaxed),
            "watchdog must click Stop button on {expected_code}"
        );
        if expected_code == "generation_timeout" {
            assert!(matches!(err, WebGeminiError::Timeout { .. }));
        }

        let _ = disconnect_bridge();
        let _ = daemon.join();
        std::env::remove_var("AGENTWATCHER_GEMINI_BRIDGE_FILE");
        let _ = fs::remove_dir_all(&temp_root);
    }
    std::env::remove_var("AGENTWATCHER_WEB_STATE_FILE");
    std::env::remove_var("AGENTWATCHER_WEB_USAGE_DIR");
    let _ = fs::remove_dir_all(&iso_root);
}
