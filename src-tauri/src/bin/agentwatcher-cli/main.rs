mod cli;
mod commands;
mod install_cli;
mod output;
mod scan_cache;
mod skill;
mod workflow_commands;

use clap::Parser;
use cli::{
    Cli, Commands, FlowAction, GeminiAction, HandoffAction, ImagegenAction, SessionAction,
    SkillAction, SuggestAction,
};

fn main() {
    // headless 无副作用：不拉起常驻 Codex app-server（扫描走本地会话文件），
    // 并清掉自身 stdio 句柄的继承标志，保证任何子进程都攥不住我们的输出管道。
    agentwatcher_lib::set_codex_app_server_disabled(true);
    clear_stdio_inherit_flags();

    let parsed = Cli::parse();
    output::set_format(parsed.format);
    let workflow_home = parsed.workflow_home.map(std::path::PathBuf::from)
        .unwrap_or_else(agentwatcher_lib::workflow::default_home);
    let workflow_home = if workflow_home.is_absolute() { workflow_home } else {
        std::env::current_dir().expect("current directory").join(workflow_home)
    };
    match parsed.command {
        Commands::Service { action } => workflow_commands::service_command(&workflow_home, action),
        Commands::Workflow { action } => workflow_commands::workflow_command(&workflow_home, action),
        Commands::Session { action } => match action {
            SessionAction::List {
                provider,
                status,
                workspace,
                limit,
                active_days,
                include_archived,
                exclude_playground,
                no_cache,
            } => commands::session_list(
                &provider,
                status.as_deref(),
                workspace.as_deref(),
                limit,
                active_days,
                include_archived,
                exclude_playground,
                no_cache,
            ),
            SessionAction::Show { id, content } => commands::session_show(&id, content),
            SessionAction::Usage { id } => commands::session_usage(&id),
        },
        Commands::Handoff { action } => match action {
            HandoffAction::Export { id } => commands::handoff_export(&id),
        },
        Commands::Skill { action } => match action {
            SkillAction::Install { dir } => skill::skill_install(dir.as_deref()),
            SkillAction::List { dir } => skill::skill_list(dir.as_deref()),
            SkillAction::Status { dir } => skill::skill_status(dir.as_deref()),
            SkillAction::Print => skill::skill_print(),
            SkillAction::Remove { dir } => skill::skill_remove(dir.as_deref()),
        },
        Commands::InstallCli { dir } => install_cli::install_cli(dir.as_deref()),
        Commands::Suggest { action } => match action {
            SuggestAction::Generate {
                id,
                avoid,
                model,
                effort,
                timeout,
                engine,
                via,
                session_path,
            } => {
                // 采样首选复用常驻 app-server（省冷启动）。CLI 默认关着它，这里按需开、
                // 用完即收；即便进程被提前结束，job object 也会带走子进程。
                agentwatcher_lib::set_codex_app_server_disabled(false);
                commands::suggest_generate(
                    &id,
                    avoid.as_deref(),
                    model.as_deref(),
                    effort.as_deref(),
                    timeout,
                    engine.as_deref(),
                    via.as_deref(),
                    session_path.as_deref(),
                );
                agentwatcher_lib::shutdown_codex_app_server();
            }
            SuggestAction::Prompt { id } => commands::suggest_prompt(&id),
        },
        Commands::Imagegen { action } => match action {
            ImagegenAction::Generate { prompt, out, timeout } => {
                commands::imagegen_generate(&prompt, out.as_deref(), timeout)
            }
        },
        Commands::Gemini { action } => match action {
            GeminiAction::Connect { timeout, chrome } => commands::gemini_connect(timeout, &chrome),
            GeminiAction::Disconnect => commands::gemini_disconnect(),
            GeminiAction::Bridge {
                ready_file,
                timeout,
                chrome,
            } => commands::gemini_bridge_daemon(ready_file.as_deref(), timeout, &chrome),
            GeminiAction::Status { chrome } => commands::gemini_status(&chrome),
            GeminiAction::Usage { days } => commands::gemini_usage(days),
            GeminiAction::Pack {
                dir,
                out_dir,
                max_mb,
                allow_secrets,
            } => commands::gemini_pack(&dir, out_dir.as_deref(), max_mb, allow_secrets),
            GeminiAction::Ask {
                prompt,
                prompt_file,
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
                allow_secrets,
                chrome,
            } => commands::gemini_ask(commands::GeminiAskCliArgs {
                prompt,
                prompt_file,
                files: file,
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
                allow_secrets,
                chrome,
            }),
        },
        Commands::Flow { action } => match action {
            FlowAction::Connect { timeout, chrome } => commands::flow_connect(timeout, &chrome),
            FlowAction::Disconnect => commands::flow_disconnect(),
            FlowAction::Status { account, chrome } => commands::flow_status(account, &chrome),
            FlowAction::Usage { days } => commands::flow_usage(days),
            FlowAction::Image {
                prompt,
                prompt_file,
                ref_files,
                model,
                aspect,
                resolution,
                think,
                count,
                project,
                account,
                out,
                max_credits,
                dry_run,
                timeout,
                keep_tab,
                chrome,
            } => commands::flow_image(commands::FlowImageCliArgs {
                prompt,
                prompt_file,
                refs: ref_files,
                model,
                aspect,
                resolution,
                think,
                count,
                project,
                account,
                out,
                max_credits,
                dry_run,
                timeout,
                keep_tab,
                chrome,
            }),
            FlowAction::Video {
                prompt,
                prompt_file,
                first_frame,
                last_frame,
                ref_files,
                model,
                aspect,
                resolution,
                count,
                project,
                account,
                out,
                max_credits,
                dry_run,
                timeout,
                keep_tab,
                chrome,
            } => commands::flow_video(commands::FlowVideoCliArgs {
                prompt,
                prompt_file,
                first_frame,
                last_frame,
                refs: ref_files,
                model,
                aspect,
                resolution,
                count,
                project,
                account,
                out,
                max_credits,
                dry_run,
                timeout,
                keep_tab,
                chrome,
            }),
        },
    }
}

#[cfg(target_os = "windows")]
fn clear_stdio_inherit_flags() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};

    unsafe {
        let stdout = std::io::stdout();
        SetHandleInformation(stdout.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, 0);
        let stderr = std::io::stderr();
        SetHandleInformation(stderr.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, 0);
    }
}

#[cfg(not(target_os = "windows"))]
fn clear_stdio_inherit_flags() {}
