// 输出契约测试：起真实 agentwatcher-cli 二进制，按信封契约逐字段断言。
// 断言只看结构，不依赖本机有没有真实会话数据。

use std::process::Command;

fn run_cli(args: &[&str]) -> (serde_json::Value, String, Option<i32>) {
    let output = Command::new(env!("CARGO_BIN_EXE_agentwatcher-cli"))
        .args(args)
        .output()
        .expect("spawn agentwatcher-cli");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code();
    let parsed = serde_json::from_str(stdout.trim())
        .unwrap_or(serde_json::Value::String(stdout.clone()));
    (parsed, stderr, code)
}

#[test]
fn json_session_list_emits_single_envelope() {
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "session", "list"]);
    assert_eq!(code, Some(0), "list must exit 0");
    let object = envelope
        .as_object()
        .unwrap_or_else(|| panic!("stdout must be a single JSON object, got: {envelope}"));
    for key in ["command", "ok", "data", "error", "messages"] {
        assert!(object.contains_key(key), "envelope must have {key}");
    }
    assert_eq!(object["command"], "session list");
    assert_eq!(object["ok"], true);
    assert!(object["error"].is_null());
    let sessions = object["data"]["sessions"]
        .as_array()
        .expect("data.sessions must be an array");
    assert_eq!(
        sessions.len(),
        object["data"]["total"].as_u64().unwrap_or(u64::MAX) as usize
    );
    for session in sessions {
        assert!(
            session.get("lastUserMessage").is_none(),
            "list must not leak last user message"
        );
        assert!(
            session.get("lastAiMessage").is_none(),
            "list must not leak last AI message"
        );
        assert!(session.get("id").is_some(), "list item must keep id");
        assert!(session.get("status").is_some(), "list item must keep status");
    }
}

#[test]
fn json_session_show_unknown_id_fails_in_envelope() {
    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "session",
        "show",
        "nosuch:000000000000",
    ]);
    assert_eq!(code, Some(1), "not found must exit 1");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["command"], "session show");
    assert_eq!(envelope["error"]["code"], "session_not_found");
    assert!(envelope["data"].is_null());
}

#[test]
fn json_session_usage_unknown_id_fails_in_envelope() {
    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "session",
        "usage",
        "nosuch:000000000000",
    ]);
    assert_eq!(code, Some(1), "not found must exit 1");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "session_not_found");
}

#[test]
fn json_handoff_export_unknown_id_fails_in_envelope() {
    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "handoff",
        "export",
        "nosuch:000000000000",
    ]);
    assert_eq!(code, Some(1), "not found must exit 1");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "session_not_found");
}

#[test]
fn not_found_deep_link_and_bare_uuid_still_fail_cleanly() {
    // 深链与裸 UUID 形态被归一化成 codex:<uuid> 后仍找不到：照样走信封报
    // session_not_found、退出码 1，不因形态可解析而误判成功。全零 UUID 形状合法
    // 但不会是真实会话，断言不依赖本机数据。
    for id in [
        "codex://threads/00000000-0000-4000-8000-000000000000",
        "00000000-0000-4000-8000-000000000000",
    ] {
        let (envelope, _stderr, code) = run_cli(&["--format", "json", "session", "show", id]);
        assert_eq!(code, Some(1), "not found must exit 1 for {id}");
        let object = envelope
            .as_object()
            .unwrap_or_else(|| panic!("stdout must be a single JSON object, got: {envelope}"));
        for key in ["command", "ok", "data", "error", "messages"] {
            assert!(object.contains_key(key), "envelope must have {key}");
        }
        assert_eq!(envelope["command"], "session show");
        assert_eq!(envelope["ok"], false);
        assert_eq!(envelope["error"]["code"], "session_not_found");
        assert!(envelope["data"].is_null());
    }
}

#[test]
fn json_imagegen_empty_prompt_fails_in_envelope() {
    // 失败路径也走信封（AC-004 可自动化的稳定子集：参数错误）。
    // codex 缺失 / 未登录 / 超时依赖本机环境，归人工验收清单。
    let (envelope, stderr, code) = run_cli(&["--format", "json", "imagegen", "generate", "   "]);
    assert_eq!(code, Some(1), "invalid prompt must exit 1");
    let object = envelope
        .as_object()
        .unwrap_or_else(|| panic!("stdout must be a single JSON object, got: {envelope}"));
    for key in ["command", "ok", "data", "error", "messages"] {
        assert!(object.contains_key(key), "envelope must have {key}");
    }
    assert_eq!(object["command"], "imagegen generate");
    assert_eq!(object["ok"], false);
    assert_eq!(object["error"]["code"], "invalid_argument");
    assert!(object["data"].is_null());
    assert!(stderr.is_empty(), "json 模式分类日志不落 stderr：{stderr}");
}

#[test]
fn human_session_list_does_not_emit_envelope() {
    let output = Command::new(env!("CARGO_BIN_EXE_agentwatcher-cli"))
        .args(["--format", "human", "session", "list"])
        .output()
        .expect("spawn agentwatcher-cli");
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("\"command\""),
        "human mode must not emit the JSON envelope"
    );
    assert!(stdout.contains("STATUS"), "human list prints a table header");
}

#[test]
fn version_flag_exits_zero() {
    let output = Command::new(env!("CARGO_BIN_EXE_agentwatcher-cli"))
        .arg("--version")
        .output()
        .expect("spawn agentwatcher-cli");
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("agentwatcher-cli"), "version names the binary");
}

#[test]
fn skill_lifecycle_in_explicit_dir_is_idempotent() {
    let dir = std::env::temp_dir().join(format!("awc-skill-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dir_arg = dir.to_string_lossy().into_owned();
    let skill_file = dir.join("agentwatcher").join("SKILL.md");

    // 安装前：list 报 host-absent（目录还不存在）
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "list", "--dir", &dir_arg]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["command"], "skill list");
    assert_eq!(envelope["data"]["hosts"][0]["state"], "host-absent");

    // 安装：文件落盘、带 name 头
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "install", "--dir", &dir_arg]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["ok"], true);
    let installed_count = envelope["data"]["installed"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(installed_count, 1);
    let content = std::fs::read_to_string(&skill_file).expect("skill file written");
    assert!(content.contains("name: agentwatcher"), "skill doc has frontmatter");
    assert!(content.contains("session list"), "skill doc teaches the CLI");
    assert!(
        content.contains("--exclude-playground"),
        "skill doc teaches the playground switch"
    );

    // 状态：installed
    let (envelope, _stderr, _code) = run_cli(&["--format", "json", "skill", "list", "--dir", &dir_arg]);
    assert_eq!(envelope["data"]["hosts"][0]["state"], "installed");

    // 改写文件后：outdated；重装恢复 installed（覆盖升级通道）
    std::fs::write(&skill_file, "stale").expect("tamper skill file");
    let (envelope, _stderr, _code) = run_cli(&["--format", "json", "skill", "list", "--dir", &dir_arg]);
    assert_eq!(envelope["data"]["hosts"][0]["state"], "outdated");
    run_cli(&["--format", "json", "skill", "install", "--dir", &dir_arg]);
    let (envelope, _stderr, _code) = run_cli(&["--format", "json", "skill", "list", "--dir", &dir_arg]);
    assert_eq!(envelope["data"]["hosts"][0]["state"], "installed");

    // 移除：文件消失、目录清空；再移除幂等（missing 报告）
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "remove", "--dir", &dir_arg]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["data"]["removed"].as_array().map(Vec::len).unwrap_or(0), 1);
    assert!(!skill_file.exists());
    let (envelope, _stderr, _code) = run_cli(&["--format", "json", "skill", "remove", "--dir", &dir_arg]);
    assert_eq!(envelope["data"]["missing"].as_array().map(Vec::len).unwrap_or(0), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn install_cli_copies_binary_and_reports_path_hint() {
    let dir = std::env::temp_dir().join(format!("awc-install-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let dir_arg = dir.to_string_lossy().into_owned();
    let file_name = if cfg!(windows) {
        "agentwatcher-cli.exe"
    } else {
        "agentwatcher-cli"
    };
    let installed = dir.join(file_name);

    // 安装：信封 ok、文件落盘、体积与当前二进制一致、rcUpdated 如实报告。
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "install-cli", "--dir", &dir_arg]);
    assert_eq!(code, Some(0), "install-cli succeeds");
    assert_eq!(envelope["command"], "install-cli");
    assert_eq!(envelope["ok"], true);
    assert!(installed.is_file(), "binary copied to target dir");
    let source = std::path::PathBuf::from(envelope["data"]["source"].as_str().unwrap());
    assert!(
        std::fs::metadata(&installed).unwrap().len()
            >= std::fs::metadata(&source).unwrap().len().saturating_sub(1024),
        "copied binary is not truncated"
    );
    assert!(
        envelope["data"]["rcUpdated"].is_boolean(),
        "rcUpdated is a boolean either way"
    );

    // 幂等重装：目录已存在、目标可执行文件在位，重跑同样成功。
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "install-cli", "--dir", &dir_arg]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["ok"], true);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn skill_list_without_dir_reports_host_candidates() {
    // 只读命令，不打真实宿主目录：断言信封形状与状态词表
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "list"]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["command"], "skill list");
    let hosts = envelope["data"]["hosts"]
        .as_array()
        .expect("data.hosts is an array");
    let valid_states = ["installed", "outdated", "not-installed", "host-absent"];
    let names: Vec<&str> = hosts
        .iter()
        .filter_map(|host| host["host"].as_str())
        .collect();
    assert!(
        names.contains(&"workbuddy"),
        "workbuddy is a skill host candidate, got {names:?}"
    );
    assert!(
        names.contains(&"antigravity"),
        "antigravity is a skill host candidate, got {names:?}"
    );
    for host in hosts {
        assert!(host.get("host").is_some(), "entry has host");
        assert!(host.get("path").is_some(), "entry has path");
        let state = host["state"].as_str().unwrap_or_default();
        assert!(
            valid_states.contains(&state),
            "state {state} must be one of {valid_states:?}"
        );
    }
}

#[test]
fn skill_print_and_status_expose_doc_surface() {
    // print：把内嵌文档原样吐出来，宿主可自行写盘或 diff。
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "print"]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["command"], "skill print");
    let content = envelope["data"]["content"].as_str().expect("data.content is a string");
    assert!(content.contains("name: agentwatcher"), "doc has frontmatter");
    // 版本号唯一事实源在 frontmatter；测试只验形态，升版不再破这里。
    assert!(
        content.contains("version: ") && content.contains("install-cli"),
        "doc carries a version and the install-cli guidance"
    );
    assert!(content.contains("## 调技能开任务"), "skill teaches task kickoff");
    assert!(content.contains("### 调技能做验收"), "skill teaches isolated skill-led acceptance");
    assert!(content.contains("suggest generate"), "doc teaches the suggest command");
    assert!(
        envelope["data"]["docBytes"].as_u64().unwrap_or(0) > 0,
        "docBytes is reported"
    );

    // status：比 list 多一个可执行的动作建议与汇总计数。
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "skill", "status"]);
    assert_eq!(code, Some(0));
    assert_eq!(envelope["command"], "skill status");
    // docVersion 跟随 frontmatter，不在这里写死数字。
    assert!(
        envelope["data"]["docVersion"].as_str().is_some_and(|v| !v.is_empty() && v != "unknown"),
        "docVersion reported from frontmatter"
    );
    let hosts = envelope["data"]["hosts"].as_array().expect("data.hosts is an array");
    assert!(!hosts.is_empty(), "至少有一个宿主候选");
    let valid_actions = ["none", "skill install", "skip"];
    for host in hosts {
        let action = host["action"].as_str().unwrap_or_default();
        assert!(
            valid_actions.contains(&action),
            "action {action} must be one of {valid_actions:?}"
        );
        assert!(host.get("state").is_some(), "entry keeps state");
    }
    let summary = envelope["data"]["summary"].as_object().expect("summary object");
    for key in ["installed", "outdated", "notInstalled", "hostAbsent"] {
        assert!(summary.contains_key(key), "summary 缺 {key}");
    }
}

#[test]
fn default_window_session_list_leaves_no_scan_cache() {
    // 默认活跃窗口是轻量扫描，不允许落全历史缓存文件（AC-004 前半）。
    let cache_dir = std::env::temp_dir()
        .join("AgentWatcher")
        .join("cli-scan-cache");
    let before: Vec<String> = std::fs::read_dir(&cache_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let (_envelope, _stderr, code) = run_cli(&["--format", "json", "session", "list"]);
    assert_eq!(code, Some(0), "default list must exit 0");
    let after: Vec<String> = std::fs::read_dir(&cache_dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        after.len() <= before.len(),
        "默认窗口扫描不得新增缓存文件：before={before:?} after={after:?}"
    );
}

#[test]
fn json_session_list_exclude_playground_keeps_envelope() {
    let (envelope, _stderr, code) = run_cli(&[
        "--format", "json", "session", "list", "--exclude-playground",
    ]);
    assert_eq!(code, Some(0), "list with exclude-playground must exit 0");
    assert_eq!(envelope["command"], "session list");
    assert_eq!(envelope["ok"], true);
    assert!(envelope["data"]["sessions"].is_array());
}

#[test]
fn json_gemini_ask_empty_prompt_fails_in_envelope() {
    let (envelope, stderr, code) = run_cli(&["--format", "json", "gemini", "ask", "   "]);
    assert_eq!(code, Some(1), "empty prompt must exit 1");
    assert_eq!(envelope["command"], "gemini ask");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert!(envelope["data"].is_null());
    assert!(stderr.is_empty(), "json mode keeps stderr clean: {stderr}");
}

#[test]
fn json_gemini_pack_blocks_secrets_and_allows_override() {
    let base = std::env::temp_dir().join(format!("awc-gemini-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let src_dir = base.join("src");
    let out_dir = base.join("out");
    std::fs::create_dir_all(&src_dir).expect("create fixture dir");
    std::fs::write(src_dir.join("lib.rs"), "pub fn ok() -> i32 { 42 }\n").expect("write rs");
    let fake_key = format!("KEY={}{}\n", "ghp_", "0123456789abcdef0123456789abcdef0123");
    std::fs::write(src_dir.join(".env"), fake_key).expect("write fake secret");

    let src_arg = src_dir.to_string_lossy().into_owned();
    let out_arg = out_dir.to_string_lossy().into_owned();

    // 默认拦截疑似凭据
    let (envelope, _stderr, code) = run_cli(&["--format", "json", "gemini", "pack", "--dir", &src_arg]);
    assert_eq!(code, Some(1), "secret hit must block by default");
    assert_eq!(envelope["command"], "gemini pack");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "secrets_detected");

    // 显式 --allow-secrets 后成功打包落盘
    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "gemini",
        "pack",
        "--dir",
        &src_arg,
        "--out-dir",
        &out_arg,
        "--allow-secrets",
    ]);
    assert_eq!(code, Some(0), "allow-secrets pack must succeed");
    assert_eq!(envelope["command"], "gemini pack");
    assert_eq!(envelope["ok"], true);
    assert_eq!(envelope["data"]["includedFiles"], 2);
    let bundles = envelope["data"]["bundlePaths"]
        .as_array()
        .expect("bundlePaths is an array");
    assert_eq!(bundles.len(), 1);
    let bundle_path = std::path::PathBuf::from(bundles[0].as_str().unwrap());
    assert!(bundle_path.is_file(), "bundle file exists on disk");

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn json_gemini_status_unreachable_browser_url_fails_in_envelope() {
    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "gemini",
        "status",
        "--browser-url",
        "http://127.0.0.1:1",
    ]);
    assert_eq!(code, Some(1), "unreachable port must exit 1");
    assert_eq!(envelope["command"], "gemini status");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "chrome_unavailable");
}

#[test]
fn json_flow_invalid_args_and_unreachable_chrome_fail_in_envelope() {
    let (envelope, stderr, code) = run_cli(&["--format", "json", "flow", "image", "   "]);
    assert_eq!(code, Some(1));
    assert_eq!(envelope["command"], "flow image");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "invalid_argument");
    assert!(stderr.is_empty());

    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "flow",
        "video",
        "orbit",
        "--first-frame",
        "a.png",
        "--ref",
        "b.png",
    ]);
    assert_eq!(code, Some(1));
    assert_eq!(envelope["command"], "flow video");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "invalid_argument");

    let (envelope, _stderr, code) = run_cli(&[
        "--format",
        "json",
        "flow",
        "status",
        "--browser-url",
        "http://127.0.0.1:1",
    ]);
    assert_eq!(code, Some(1));
    assert_eq!(envelope["command"], "flow status");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "chrome_unavailable");
}

#[test]
fn json_gemini_usage_and_flow_usage_emit_envelopes() {
    let usage_dir = std::env::temp_dir().join(format!("awc-web-usage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&usage_dir);

    for (cmd_args, expected_cmd) in [
        (vec!["--format", "json", "gemini", "usage", "--days", "7"], "gemini usage"),
        (vec!["--format", "json", "flow", "usage", "--days", "30"], "flow usage"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_agentwatcher-cli"))
            .env("AGENTWATCHER_WEB_USAGE_DIR", &usage_dir)
            .args(&cmd_args)
            .output()
            .expect("spawn agentwatcher-cli");
        assert_eq!(output.status.code(), Some(0), "{expected_cmd} must exit 0");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let envelope: serde_json::Value =
            serde_json::from_str(stdout.trim()).expect("valid JSON envelope");
        assert_eq!(envelope["command"], expected_cmd);
        assert_eq!(envelope["ok"], true);
        assert!(envelope["error"].is_null());
        assert!(envelope["data"]["gemini"].is_object());
        assert!(envelope["data"]["flow"].is_object());
        assert!(envelope["data"]["quota"].is_object());
    }

    let _ = std::fs::remove_dir_all(&usage_dir);
}

#[test]
fn json_gemini_status_auto_starts_cli_bridge_and_reuses_across_different_temp_dirs() {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tungstenite::{accept, Message};

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock chrome ws");
    let port = listener.local_addr().unwrap().port();
    let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/auto-bridge-test");
    let stop = Arc::new(AtomicBool::new(false));
    let handshakes = Arc::new(AtomicUsize::new(0));
    let _ = listener.set_nonblocking(true);

    let stop_srv = stop.clone();
    let hs_srv = handshakes.clone();
    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let stop_c = stop_srv.clone();
                    let hs_c = hs_srv.clone();
                    std::thread::spawn(move || {
                        let Ok(mut ws) = accept(stream) else { return };
                        hs_c.fetch_add(1, Ordering::Relaxed);
                        let _ = ws
                            .get_ref()
                            .set_read_timeout(Some(Duration::from_millis(200)));
                        while !stop_c.load(Ordering::Relaxed) {
                            let msg = match ws.read() {
                                Ok(m) => m,
                                Err(tungstenite::Error::Io(e))
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            };
                            let Message::Text(text) = msg else { continue };
                            let Ok(req) = serde_json::from_str::<serde_json::Value>(text.as_str())
                            else {
                                continue;
                            };
                            let id = req.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                            let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
                            let result = match method {
                                "Browser.getVersion" => {
                                    serde_json::json!({ "product": "Chrome/159.0.auto-bridge" })
                                }
                                "Target.getTargets" => serde_json::json!({ "targetInfos": [] }),
                                _ => serde_json::json!({}),
                            };
                            let resp = serde_json::json!({ "id": id, "result": result });
                            if ws.send(Message::text(resp.to_string())).is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });

    let root = std::env::temp_dir().join(format!("awc-auto-bridge-{}", uuid::Uuid::new_v4()));
    let appdata = root.join("localappdata");
    let home = root.join("home");
    let temp_a = root.join("temp-host-a");
    let temp_b = root.join("temp-orca-b");
    std::fs::create_dir_all(&appdata).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&temp_a).unwrap();
    std::fs::create_dir_all(&temp_b).unwrap();

    let run_with_temp = |args: &[&str], temp_dir: &std::path::Path| -> (serde_json::Value, Option<i32>) {
        let output = Command::new(env!("CARGO_BIN_EXE_agentwatcher-cli"))
            .env_remove("AGENTWATCHER_CHROME_BRIDGE_FILE")
            .env_remove("AGENTWATCHER_GEMINI_BRIDGE_FILE")
            .env_remove("AGENTWATCHER_NO_AUTO_BRIDGE")
            .env("LOCALAPPDATA", &appdata)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("TEMP", temp_dir)
            .env("TMP", temp_dir)
            .env("AGENTWATCHER_CHROME_WS", &ws_url)
            .args(args)
            .output()
            .expect("spawn agentwatcher-cli");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let parsed = serde_json::from_str(stdout.trim())
            .unwrap_or(serde_json::Value::String(stdout));
        (parsed, output.status.code())
    };

    // 1. First call with NO desktop app & NO bridge running auto-starts persistent CLI relay!
    let (env1, code1) = run_with_temp(&["--format", "json", "gemini", "status"], &temp_a);
    assert_eq!(code1, Some(0), "first gemini status must succeed: {env1}");
    assert_eq!(env1["ok"], true);
    assert_eq!(
        env1["data"]["endpointSource"],
        "bridge(ws-endpoint)",
        "CLI must auto-start persistent relay instead of ephemeral direct connect"
    );
    assert_eq!(
        handshakes.load(Ordering::Relaxed),
        1,
        "exactly one Chrome WebSocket handshake on initial auto-start"
    );

    // 2. Second call from a different host with an isolated TEMP dir (simulating Orca) reuses the
    //    EXACT SAME relay via shared LOCALAPPDATA bridge.json with ZERO extra Chrome handshakes!
    let (env2, code2) = run_with_temp(&["--format", "json", "gemini", "status"], &temp_b);
    assert_eq!(code2, Some(0), "second gemini status must succeed: {env2}");
    assert_eq!(env2["ok"], true);
    assert_eq!(env2["data"]["endpointSource"], "bridge(ws-endpoint)");
    assert_eq!(
        handshakes.load(Ordering::Relaxed),
        1,
        "second host with different TEMP must reuse existing relay (0 extra Chrome handshakes!)"
    );

    // 3. Clean disconnect shuts down the auto-started relay daemon cleanly.
    let (disc, disc_code) = run_with_temp(&["--format", "json", "gemini", "disconnect"], &temp_b);
    assert_eq!(disc_code, Some(0), "disconnect succeeds: {disc}");
    assert_eq!(disc["data"]["wasRunning"], true);

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = std::fs::remove_dir_all(&root);
}
