// 分类学测试：只验命令解析层，不起二进制、不碰数据源。
// cli.rs 经 #[path] 直接引入，保持定义层零依赖。

#[path = "../src/bin/agentwatcher-cli/cli.rs"]
mod cli;

use clap::{CommandFactory, Parser};
use cli::{
    Cli, Commands, FlowAction, GeminiAction, HandoffAction, ImagegenAction, OutputFormat,
    SessionAction, SkillAction, SuggestAction,
};

fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("agentwatcher-cli").chain(args.iter().copied()))
}

#[test]
fn install_cli_parses_with_optional_dir() {
    // 裸动词：走默认候选链（AGENTWATCHER_CLI_BIN → ~/.local/bin → …）。
    let parsed = parse(&["install-cli"]).expect("bare install-cli parses");
    let Commands::InstallCli { dir } = parsed.command else {
        panic!("expected install-cli");
    };
    assert!(dir.is_none());

    let parsed = parse(&["install-cli", "--dir", "/tmp/aw-bin"]).expect("--dir parses");
    let Commands::InstallCli { dir } = parsed.command else {
        panic!("expected install-cli");
    };
    assert_eq!(dir.as_deref(), Some("/tmp/aw-bin"));

    // 技能文档里的动词必须全部在命令树上（skills_doc_commands_resolve_in_clap
    // 校验 SKILL.md 的引用，这里反向锁帮助文本包含新动词）。
    let help = Cli::command().render_help().to_string();
    assert!(help.contains("install-cli"), "帮助文本应包含 install-cli：\n{help}");
}

#[test]
fn workflow_service_commands_and_isolated_home_parse() {
    assert!(parse(&["--workflow-home", "F:/isolated", "service", "status"]).is_ok());
    assert!(parse(&["workflow", "apply", "--file", "-"]).is_ok());
    assert!(parse(&["workflow", "snapshot", "--project", "p"]).is_ok());
    assert!(parse(&[
        "workflow",
        "watch",
        "--project",
        "p",
        "--after",
        "4",
        "--wait-ms",
        "100"
    ])
    .is_ok());
    assert!(parse(&["workflow", "next", "--project", "p"]).is_ok());
    assert!(parse(&["workflow", "guide"]).is_ok());
    assert!(parse(&["workflow", "restore", "--file", "backup.zip", "--confirm"]).is_ok());
    assert!(parse(&["workflow", "apply"]).is_err());
    assert!(parse(&["workflow", "apply", "--program", "cmd.exe"]).is_err());
}

#[test]
fn session_list_parses_filters() {
    let parsed = parse(&[
        "session",
        "list",
        "--status",
        "waiting",
        "--provider",
        "zcode",
        "--provider",
        "opencode",
        "--limit",
        "5",
        "--active-days",
        "3",
        "--workspace",
        "F:\\demo",
    ])
    .expect("filters should parse");
    let Commands::Session {
        action:
            SessionAction::List {
                provider,
                status,
                workspace,
                limit,
                active_days,
                include_archived,
                exclude_playground,
                no_cache,
            },
    } = parsed.command
    else {
        panic!("expected session list");
    };
    assert_eq!(provider, vec!["zcode".to_string(), "opencode".to_string()]);
    assert_eq!(status.as_deref(), Some("waiting"));
    assert_eq!(workspace.as_deref(), Some("F:\\demo"));
    assert_eq!(limit, Some(5));
    assert_eq!(active_days, Some(3));
    assert!(!include_archived);
    assert!(!exclude_playground);
    assert!(!no_cache, "不带 --no-cache 时默认走缓存");
}

#[test]
fn session_list_parses_full_history_flags() {
    let parsed = parse(&[
        "session",
        "list",
        "--active-days",
        "0",
        "--include-archived",
        "--limit",
        "20000",
    ])
    .expect("full-history flags should parse");
    let Commands::Session {
        action:
            SessionAction::List {
                active_days,
                include_archived,
                limit,
                ..
            },
    } = parsed.command
    else {
        panic!("expected session list");
    };
    assert_eq!(active_days, Some(0));
    assert!(include_archived);
    assert_eq!(limit, Some(20000));
}

#[test]
fn session_list_parses_no_cache_flag() {
    let parsed = parse(&["session", "list", "--include-archived", "--no-cache"])
        .expect("no-cache flag should parse");
    let Commands::Session {
        action:
            SessionAction::List {
                no_cache,
                include_archived,
                ..
            },
    } = parsed.command
    else {
        panic!("expected session list");
    };
    assert!(include_archived);
    assert!(no_cache, "--no-cache 必须解析为绕过缓存");
}

#[test]
fn session_show_requires_id_and_parses_content() {
    assert!(parse(&["session", "show"]).is_err());
    let parsed = parse(&["session", "show", "opencode:abc"]).expect("show with id parses");
    let Commands::Session {
        action: SessionAction::Show { id, content },
    } = parsed.command
    else {
        panic!("expected session show");
    };
    assert_eq!(id, "opencode:abc");
    assert!(!content);
    let parsed =
        parse(&["session", "show", "opencode:abc", "--content"]).expect("--content parses");
    let Commands::Session {
        action: SessionAction::Show { content, .. },
    } = parsed.command
    else {
        panic!("expected session show");
    };
    assert!(content);
}

#[test]
fn session_usage_requires_id() {
    assert!(parse(&["session", "usage"]).is_err());
    let parsed = parse(&["session", "usage", "zcode:abc"]).expect("usage with id parses");
    let Commands::Session {
        action: SessionAction::Usage { id },
    } = parsed.command
    else {
        panic!("expected session usage");
    };
    assert_eq!(id, "zcode:abc");
}

#[test]
fn handoff_export_requires_id() {
    assert!(parse(&["handoff", "export"]).is_err());
    let parsed = parse(&["handoff", "export", "zcode:abc"]).expect("export with id parses");
    let Commands::Handoff {
        action: HandoffAction::Export { id },
    } = parsed.command
    else {
        panic!("expected handoff export");
    };
    assert_eq!(id, "zcode:abc");
}

#[test]
fn unknown_verb_is_rejected() {
    assert!(parse(&["session", "fly"]).is_err());
    assert!(parse(&["telemetry", "list"]).is_err());
}

#[test]
fn format_is_global_and_defaults_to_json() {
    let parsed = parse(&["session", "list"]).expect("bare list parses");
    assert_eq!(parsed.format, OutputFormat::Json);
    let parsed = parse(&["session", "list", "--format", "human"]).expect("human parses");
    assert_eq!(parsed.format, OutputFormat::Human);
    let parsed =
        parse(&["--format", "human", "session", "list"]).expect("global before subcommand");
    assert_eq!(parsed.format, OutputFormat::Human);
    assert!(parse(&["session", "list", "--format", "yaml"]).is_err());
}

#[test]
fn skill_verbs_parse_with_optional_dir() {
    let parsed = parse(&["skill", "install"]).expect("bare install parses");
    let Commands::Skill {
        action: SkillAction::Install { dir },
    } = parsed.command
    else {
        panic!("expected skill install");
    };
    assert!(dir.is_none());

    let parsed = parse(&["skill", "install", "--dir", "C:/tmp/skills"]).expect("--dir parses");
    let Commands::Skill {
        action: SkillAction::Install { dir },
    } = parsed.command
    else {
        panic!("expected skill install");
    };
    assert_eq!(dir.as_deref(), Some("C:/tmp/skills"));

    assert!(parse(&["skill", "list"]).is_ok());
    assert!(parse(&["skill", "status"]).is_ok());
    assert!(parse(&["skill", "status", "--dir", "X"]).is_ok());
    assert!(parse(&["skill", "print"]).is_ok());
    assert!(parse(&["skill", "remove", "--dir", "X"]).is_ok());
    assert!(parse(&["skill", "fly"]).is_err());
}

#[test]
fn skill_doc_commands_resolve_in_clap() {
    // 防文档腐烂：技能文档里写到的每条命令都必须能在 CLI 里解析到。
    // 只抽 `agentwatcher-cli <动词> [<子命令>]` 的路径，参数写法（占位符、方括号）不参与断言。
    let paths = doc_command_paths();
    assert!(
        paths.len() >= 8,
        "技能文档里的命令数量异常（{}），抽取逻辑可能失效：{paths:?}",
        paths.len()
    );
    let root = Cli::command();
    for (verb, sub) in &paths {
        let Some(top) = root
            .get_subcommands()
            .find(|command| command.get_name() == verb)
        else {
            panic!("技能文档写了不存在的顶层命令 `{verb}`");
        };
        if let Some(sub) = sub {
            assert!(
                top.get_subcommands()
                    .any(|command| command.get_name() == sub),
                "技能文档写了不存在的子命令 `{verb} {sub}`"
            );
        }
    }
}

const SKILL_DOC: &str = include_str!("../src/bin/agentwatcher-cli/skill/SKILL.md");

fn doc_command_paths() -> Vec<(String, Option<String>)> {
    let mut paths = Vec::new();
    for span in SKILL_DOC.split('`') {
        let Some(rest) = span.trim().strip_prefix("agentwatcher-cli ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let Some(verb) = parts.next() else { continue };
        if verb.starts_with('-') {
            continue;
        }
        let sub = parts
            .next()
            .filter(|token| {
                !token.starts_with('-') && !token.starts_with('[') && !token.starts_with('<')
            })
            .map(str::to_string);
        paths.push((verb.to_string(), sub));
    }
    paths
}

#[test]
fn clap_public_commands_are_documented_in_skill_doc() {
    // 防文档腐烂的反向覆盖：命令树里每个公开动词与子命令都必须写进技能文档。
    // imagegen 就这么漏过一次——命令 2026-11-10 上线，文档到 v7 都没有它，
    // 宿主 agent 按文档办事就永远发现不了这条命令。
    // 隐藏命令（service run / workflow worker）是内部进程入口，不要求写文档。
    let doc_paths = doc_command_paths();
    assert!(
        doc_paths.len() >= 20,
        "技能文档命令抽取异常（{} 条），先修抽取逻辑再谈覆盖：{doc_paths:?}",
        doc_paths.len()
    );
    let mut missing = Vec::new();
    for top in Cli::command().get_subcommands().filter(|command| !command.is_hide_set()) {
        let verb = top.get_name().to_string();
        for sub in top.get_subcommands().filter(|command| !command.is_hide_set()) {
            let sub_name = sub.get_name().to_string();
            if !doc_paths.iter().any(|(documented, documented_sub)| {
                documented == &verb && documented_sub.as_deref() == Some(sub_name.as_str())
            }) {
                missing.push(format!("{verb} {sub_name}"));
            }
        }
        let bare = top.get_subcommands().count() == 0;
        if bare && !doc_paths.iter().any(|(documented, _)| documented == &verb) {
            missing.push(verb);
        }
    }
    assert!(
        missing.is_empty(),
        "技能文档缺少以下公开命令的记载，补进 SKILL.md 命令表：{missing:?}"
    );
}

#[test]
fn imagegen_generate_parses_prompt_and_options() {
    // prompt 必填：不给就拒绝。
    assert!(parse(&["imagegen", "generate"]).is_err());
    let parsed = parse(&["imagegen", "generate", "a red circle on white background"])
        .expect("imagegen generate parses bare prompt");
    let Commands::Imagegen {
        action:
            ImagegenAction::Generate {
                prompt,
                out,
                timeout,
            },
    } = parsed.command
    else {
        panic!("expected imagegen generate");
    };
    assert_eq!(prompt, "a red circle on white background");
    assert!(out.is_none());
    assert!(timeout.is_none());

    let parsed = parse(&[
        "imagegen",
        "generate",
        "hero image",
        "--out",
        r"F:\assets\hero.png",
        "--timeout",
        "120",
    ])
    .expect("--out/--timeout parse");
    let Commands::Imagegen {
        action: ImagegenAction::Generate { out, timeout, .. },
    } = parsed.command
    else {
        panic!("expected imagegen generate");
    };
    assert_eq!(out.as_deref(), Some(r"F:\assets\hero.png"));
    assert_eq!(timeout, Some(120));
}

#[test]
fn imagegen_help_lists_command_without_model_flag() {
    // 帮助文本必须能发现 imagegen（供宿主 agent 自助发现命令面）；
    // 同时命令面不提供 --model（生图模型由 Codex 云端自动选择，版本不绑定）。
    let help = Cli::command().render_help().to_string();
    assert!(help.contains("imagegen"), "顶层帮助应列出 imagegen：{help}");
    let imagegen_help = Cli::command()
        .find_subcommand("imagegen")
        .expect("imagegen subcommand exists")
        .clone()
        .render_help()
        .to_string();
    assert!(imagegen_help.contains("generate"));
    assert!(
        !imagegen_help.contains("--model"),
        "生图命令面不得暴露 --model：{imagegen_help}"
    );
}

#[test]
fn suggest_generate_parses_id_and_avoid() {
    assert!(parse(&["suggest", "generate"]).is_err());
    let parsed = parse(&[
        "suggest",
        "generate",
        "codex://threads/01a1b08c-3b17-7d83-94be-a3ce08ab951a",
    ])
    .expect("suggest generate parses deep-link id");
    let Commands::Suggest {
        action: SuggestAction::Generate { id, avoid, .. },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert_eq!(id, "codex://threads/01a1b08c-3b17-7d83-94be-a3ce08ab951a");
    assert!(avoid.is_none());

    let parsed =
        parse(&["suggest", "generate", "zcode:abc", "--avoid", "跳过它"]).expect("--avoid parses");
    let Commands::Suggest {
        action: SuggestAction::Generate { avoid, .. },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert_eq!(avoid.as_deref(), Some("跳过它"));
}

#[test]
fn suggest_generate_parses_model_and_effort() {
    let parsed = parse(&[
        "suggest",
        "generate",
        "workbuddy:abc",
        "--model",
        "gpt-6.1-sol",
        "--effort",
        "high",
    ])
    .expect("--model/--effort parse");
    let Commands::Suggest {
        action: SuggestAction::Generate {
            id, model, effort, ..
        },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert_eq!(id, "workbuddy:abc");
    assert_eq!(model.as_deref(), Some("gpt-6.1-sol"));
    assert_eq!(effort.as_deref(), Some("high"));
}

#[test]
fn suggest_generate_parses_engine_flag() {
    let parsed = parse(&["suggest", "generate", "codex:abc", "--engine", "sample"])
        .expect("--engine parses");
    let Commands::Suggest {
        action: SuggestAction::Generate { engine, .. },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert_eq!(engine.as_deref(), Some("sample"));

    // 不传时留空，交给生成器按 auto 选路。
    let parsed = parse(&["suggest", "generate", "codex:abc"]).expect("defaults parse");
    let Commands::Suggest {
        action: SuggestAction::Generate { engine, .. },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert!(engine.is_none());
}

#[test]
fn suggest_generate_parses_via_and_session_path() {
    let parsed = parse(&[
        "suggest",
        "generate",
        "claude:01a2b3",
        "--via",
        "codex",
        "--session-path",
        r"C:\Users\me\.claude\projects\C--\01a2b3.jsonl",
    ])
    .expect("--via / --session-path parse");
    let Commands::Suggest {
        action:
            SuggestAction::Generate {
                id,
                via,
                session_path,
                ..
            },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert_eq!(id, "claude:01a2b3");
    assert_eq!(via.as_deref(), Some("codex"));
    assert_eq!(
        session_path.as_deref(),
        Some(r"C:\Users\me\.claude\projects\C--\01a2b3.jsonl")
    );

    // 默认跟随会话，不需要显式转写路径。
    let parsed = parse(&["suggest", "generate", "codex:abc"]).expect("defaults parse");
    let Commands::Suggest {
        action: SuggestAction::Generate {
            via, session_path, ..
        },
    } = parsed.command
    else {
        panic!("expected suggest generate");
    };
    assert!(via.is_none());
    assert!(session_path.is_none());
}

#[test]
fn suggest_prompt_requires_id() {
    assert!(parse(&["suggest", "prompt"]).is_err());
    let parsed = parse(&["suggest", "prompt", "codex:abc"]).expect("prompt parses");
    let Commands::Suggest {
        action: SuggestAction::Prompt { id },
    } = parsed.command
    else {
        panic!("expected suggest prompt");
    };
    assert_eq!(id, "codex:abc");
    assert!(parse(&["suggest", "fly"]).is_err());
}

#[test]
fn every_subcommand_has_about_text() {
    fn walk(command: &clap::Command) {
        for subcommand in command.get_subcommands() {
            let about = subcommand
                .get_about()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                !about.is_empty(),
                "subcommand {:?} must have about text",
                subcommand.get_name()
            );
            walk(subcommand);
        }
    }
    walk(&Cli::command());
}

#[test]
fn session_list_parses_exclude_playground_flag() {
    let parsed = parse(&["session", "list", "--exclude-playground"])
        .expect("exclude-playground flag should parse");
    let Commands::Session {
        action: SessionAction::List {
            exclude_playground, ..
        },
    } = parsed.command
    else {
        panic!("expected session list");
    };
    assert!(exclude_playground);

    let parsed = parse(&["session", "list"]).expect("bare list parses");
    let Commands::Session {
        action: SessionAction::List {
            exclude_playground, ..
        },
    } = parsed.command
    else {
        panic!("expected session list");
    };
    assert!(!exclude_playground);
}

#[test]
fn gemini_status_pack_and_ask_parse_all_options() {
    let parsed = parse(&["gemini", "connect", "--timeout", "90", "--channel", "stable"])
        .expect("gemini connect parses");
    let Commands::Gemini {
        action: GeminiAction::Connect { timeout, chrome },
    } = parsed.command
    else {
        panic!("expected gemini connect");
    };
    assert_eq!(timeout, Some(90));
    assert_eq!(chrome.channel.as_deref(), Some("stable"));

    assert!(parse(&["gemini", "disconnect"]).is_ok());

    let parsed = parse(&[
        "gemini",
        "status",
        "--channel",
        "canary",
        "--browser-url",
        "http://127.0.0.1:9222",
    ])
    .expect("gemini status parses");
    let Commands::Gemini {
        action: GeminiAction::Status { chrome },
    } = parsed.command
    else {
        panic!("expected gemini status");
    };
    assert_eq!(chrome.channel.as_deref(), Some("canary"));
    assert_eq!(chrome.browser_url.as_deref(), Some("http://127.0.0.1:9222"));

    let parsed = parse(&[
        "gemini",
        "pack",
        "--dir",
        "F:/demo",
        "--out-dir",
        "F:/out",
        "--max-mb",
        "8",
        "--allow-secrets",
    ])
    .expect("gemini pack parses");
    let Commands::Gemini {
        action:
            GeminiAction::Pack {
                dir,
                out_dir,
                max_mb,
                allow_secrets,
            },
    } = parsed.command
    else {
        panic!("expected gemini pack");
    };
    assert_eq!(dir, "F:/demo");
    assert_eq!(out_dir.as_deref(), Some("F:/out"));
    assert_eq!(max_mb, Some(8));
    assert!(allow_secrets);

    let parsed = parse(&[
        "gemini",
        "ask",
        "审查架构",
        "--dir",
        "F:/repo",
        "--file",
        "a.md",
        "--file",
        "b.rs",
        "--model",
        "neon",
        "--think",
        "medium",
        "--mode",
        "canvas",
        "--temporary",
        "--conversation",
        "9dcc2afd4e43a4a3",
        "--out",
        "F:/report.md",
        "--timeout",
        "300",
        "--stall-timeout",
        "60",
        "--keep-tab",
    ])
    .expect("gemini ask parses");
    let Commands::Gemini {
        action:
            GeminiAction::Ask {
                prompt,
                file,
                dir,
                model,
                think,
                mode,
                temporary,
                conversation,
                out,
                stdout_content,
                timeout,
                stall_timeout,
                keep_tab,
                ..
            },
    } = parsed.command
    else {
        panic!("expected gemini ask");
    };
    assert_eq!(prompt.as_deref(), Some("审查架构"));
    assert_eq!(file, vec!["a.md".to_string(), "b.rs".to_string()]);
    assert_eq!(dir.as_deref(), Some("F:/repo"));
    assert_eq!(model, "neon");
    assert_eq!(think.as_deref(), Some("medium"));
    assert_eq!(mode, "canvas");
    assert!(temporary);
    assert_eq!(conversation.as_deref(), Some("9dcc2afd4e43a4a3"));
    assert_eq!(out.as_deref(), Some("F:/report.md"));
    assert!(!stdout_content);
    assert_eq!(timeout, Some(300));
    assert_eq!(stall_timeout, Some(60));
    assert!(keep_tab);

    // Default model/mode for minimal ask
    let minimal = parse(&["gemini", "ask", "--prompt-file", "-"]).expect("stdin prompt parses");
    let Commands::Gemini {
        action:
            GeminiAction::Ask {
                prompt,
                prompt_file,
                model,
                mode,
                ..
            },
    } = minimal.command
    else {
        panic!("expected gemini ask");
    };
    assert!(prompt.is_none());
    assert_eq!(prompt_file.as_deref(), Some("-"));
    assert_eq!(model, "carbon");
    assert_eq!(mode, "chat");
}

#[test]
fn flow_subcommands_parse_and_defaults() {
    assert!(parse(&["flow", "connect", "--timeout", "90"]).is_ok());
    assert!(parse(&["flow", "disconnect"]).is_ok());

    let st = parse(&["flow", "status", "--account", "2"]).expect("flow status parses");
    let Commands::Flow {
        action: FlowAction::Status { account, .. },
    } = st.command
    else {
        panic!("expected flow status");
    };
    assert_eq!(account, Some(2));

    let img = parse(&[
        "flow",
        "image",
        "UI glass icon",
        "--ref",
        "a.png",
        "--ref",
        "b.png",
        "--model",
        "nano-banana-3",
        "--aspect",
        "1:1",
        "--resolution",
        "4k",
        "--think",
        "low",
        "--count",
        "2",
        "--account",
        "1",
        "--max-credits",
        "0",
        "--dry-run",
        "--out",
        "out/icon.png",
    ])
    .expect("flow image parses");
    let Commands::Flow {
        action:
            FlowAction::Image {
                prompt,
                ref_files,
                model,
                aspect,
                resolution,
                think,
                count,
                account,
                max_credits,
                dry_run,
                out,
                ..
            },
    } = img.command
    else {
        panic!("expected flow image");
    };
    assert_eq!(prompt.as_deref(), Some("UI glass icon"));
    assert_eq!(ref_files, vec!["a.png".to_string(), "b.png".to_string()]);
    assert_eq!(model, "nano-banana-3");
    assert_eq!(aspect, "1:1");
    assert_eq!(resolution, "4k");
    assert_eq!(think.as_deref(), Some("low"));
    assert_eq!(count, 2);
    assert_eq!(account, Some(1));
    assert_eq!(max_credits, Some(0));
    assert!(dry_run);
    assert_eq!(out.as_deref(), Some("out/icon.png"));

    let vid = parse(&[
        "flow",
        "video",
        "Camera orbit",
        "--first-frame",
        "start.png",
        "--last-frame",
        "end.png",
        "--model",
        "veo-lite",
        "--aspect",
        "9:16",
        "--resolution",
        "720p",
    ])
    .expect("flow video parses");
    let Commands::Flow {
        action:
            FlowAction::Video {
                prompt,
                first_frame,
                last_frame,
                model,
                aspect,
                resolution,
                count,
                ..
            },
    } = vid.command
    else {
        panic!("expected flow video");
    };
    assert_eq!(prompt.as_deref(), Some("Camera orbit"));
    assert_eq!(first_frame.as_deref(), Some("start.png"));
    assert_eq!(last_frame.as_deref(), Some("end.png"));
    assert_eq!(model, "veo-lite");
    assert_eq!(aspect, "9:16");
    assert_eq!(resolution, "720p");
    assert_eq!(count, 1, "flow video defaults to x1 to avoid double credit spend");

    let gu_default = parse(&["gemini", "usage"]).expect("gemini usage default parses");
    let Commands::Gemini {
        action: GeminiAction::Usage { days },
    } = gu_default.command
    else {
        panic!("expected gemini usage");
    };
    assert_eq!(days, 7);

    let gu_custom = parse(&["gemini", "usage", "--days", "30"]).expect("gemini usage --days parses");
    let Commands::Gemini {
        action: GeminiAction::Usage { days },
    } = gu_custom.command
    else {
        panic!("expected gemini usage");
    };
    assert_eq!(days, 30);

    let fu_default = parse(&["flow", "usage"]).expect("flow usage default parses");
    let Commands::Flow {
        action: FlowAction::Usage { days },
    } = fu_default.command
    else {
        panic!("expected flow usage");
    };
    assert_eq!(days, 7);

    let fu_all = parse(&["flow", "usage", "--days", "0"]).expect("flow usage --days 0 parses");
    let Commands::Flow {
        action: FlowAction::Usage { days },
    } = fu_all.command
    else {
        panic!("expected flow usage");
    };
    assert_eq!(days, 0);
}
