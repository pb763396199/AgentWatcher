//! ChatGPT 桌面端的会话目录：`~/.codex/sqlite/codex.db` 里的 `local_thread_catalog`。
//!
//! 一行是一条云端对话，只存标题和时间，正文在 ChatGPT 那边（读取见 `chatgpt_browser`）。
//! 这里只读打开数据库，桌面端在写的时候照样能读。
//!
//! 表结构一个半月里装过 8 条迁移，所以按实际有的列拼查询：云端对话这一筛选取行上的
//! `source_kind`，没有这一列时退到 `local_thread_catalog_hosts.host_kind` 的关联查询，
//! 两样都没有就当没有数据。`host_id` 里带着账号和用户标识，一律不往外带。
//!
//! 卡片状态取自 `chatgpt_async_status`（取值含义来自调查记录，实测时全是空值）：
//! 3、5、6、7 算「跑着」，4 算「等回复」，其余算「闲着」。

use std::path::{Path, PathBuf};

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, Params};

use crate::{
    build_workspace_identity, clean_option, is_active_session, open_readonly_sqlite,
    sqlite_table_has_column, time_label, user_home, AgentSession, ResolvedScanOptions,
};

/// 所有云端对话共用的一个工作区分组键。云端对话没有本机目录，不给固定键的话
/// `fallback_workspace_key` 会把每条对话各分一组。
const CHATGPT_WORKSPACE_KEY: &str = "chatgpt-cloud";
/// 卡片工作区一栏显示的名字。
const CHATGPT_WORKSPACE_NAME: &str = "ChatGPT";
const CHATGPT_PROVIDER_LABEL: &str = "CG";
/// 桌面端正在写库时，读方最多等这么久。
const CATALOG_BUSY_TIMEOUT_MS: u64 = 2_000;

/// `~/.codex/sqlite/codex.db`，文件不存在时返回空。
pub fn chatgpt_catalog_db_path() -> Option<PathBuf> {
    let path = PathBuf::from(user_home()?)
        .join(".codex")
        .join("sqlite")
        .join("codex.db");
    path.is_file().then_some(path)
}

/// 列出活跃窗口内的云端对话，按更新时间从新到旧，最多 `max_sessions` 条。
pub(crate) fn scan_chatgpt_catalog(
    db_path: &Path,
    scan_time_ms: u64,
    options: &ResolvedScanOptions,
) -> Vec<AgentSession> {
    let Some(connection) = open_readonly_sqlite(db_path, CATALOG_BUSY_TIMEOUT_MS) else {
        return Vec::new();
    };
    chatgpt_catalog_rows(&connection, None)
        .into_iter()
        .map(|row| catalog_row_to_session(row, scan_time_ms))
        .filter(|session| is_active_session(session.updated_ms, scan_time_ms, options))
        .take(options.max_sessions)
        .collect()
}

/// 按对话编号直查一行，不看活跃窗口。
pub fn lookup_chatgpt_session_by_thread(
    db_path: &Path,
    scan_time_ms: u64,
    thread_id: &str,
) -> Option<AgentSession> {
    if thread_id.is_empty() {
        return None;
    }
    let connection = open_readonly_sqlite(db_path, CATALOG_BUSY_TIMEOUT_MS)?;
    chatgpt_catalog_rows(&connection, Some(thread_id))
        .into_iter()
        .next()
        .map(|row| catalog_row_to_session(row, scan_time_ms))
}

/// `chatgpt_async_status` 换算成三档状态。
fn chatgpt_status(async_status: Option<i64>) -> &'static str {
    match async_status {
        Some(3 | 5 | 6 | 7) => "running",
        Some(4) => "waiting",
        _ => "idle",
    }
}

struct CatalogRow {
    thread_id: String,
    display_title: Option<String>,
    source_updated_at: Option<f64>,
    async_status: Option<i64>,
}

/// 按实际列集拼出查询语句；必需的列不全时返回空。
fn chatgpt_catalog_select(connection: &Connection) -> Option<String> {
    let has = |column: &str| sqlite_table_has_column(connection, "local_thread_catalog", column);
    if !(has("thread_id") && has("display_title") && has("source_updated_at")) {
        return None;
    }
    let (from, filter) = if has("source_kind") {
        ("local_thread_catalog c", "c.source_kind = 'chatgpt'")
    } else if has("host_id")
        && sqlite_table_has_column(connection, "local_thread_catalog_hosts", "host_kind")
    {
        (
            "local_thread_catalog c join local_thread_catalog_hosts h on h.host_id = c.host_id",
            "h.host_kind = 'chatgpt'",
        )
    } else {
        return None;
    };
    let status_column = if has("chatgpt_async_status") {
        "c.chatgpt_async_status"
    } else {
        "null"
    };
    Some(format!(
        "select c.thread_id, c.display_title, c.source_updated_at, {status_column} from {from} where {filter}"
    ))
}

fn chatgpt_catalog_rows(connection: &Connection, thread_id: Option<&str>) -> Vec<CatalogRow> {
    let Some(base) = chatgpt_catalog_select(connection) else {
        return Vec::new();
    };
    match thread_id {
        Some(thread_id) => query_catalog(
            connection,
            &format!("{base} and c.thread_id = ?1 order by c.source_updated_at desc"),
            rusqlite::params![thread_id],
        ),
        None => query_catalog(
            connection,
            &format!("{base} order by c.source_updated_at desc"),
            rusqlite::params![],
        ),
    }
}

fn query_catalog<P: Params>(connection: &Connection, sql: &str, params: P) -> Vec<CatalogRow> {
    let Ok(mut statement) = connection.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = statement.query_map(params, catalog_row_from_sql) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

fn catalog_row_from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<CatalogRow> {
    Ok(CatalogRow {
        thread_id: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
        display_title: row.get(1)?,
        source_updated_at: match row.get::<_, Option<SqlValue>>(2)? {
            Some(SqlValue::Integer(value)) => Some(value as f64),
            Some(SqlValue::Real(value)) => Some(value),
            _ => None,
        },
        async_status: match row.get::<_, Option<SqlValue>>(3)? {
            Some(SqlValue::Integer(value)) => Some(value),
            Some(SqlValue::Real(value)) => Some(value as i64),
            _ => None,
        },
    })
}

fn catalog_row_to_session(row: CatalogRow, scan_time_ms: u64) -> AgentSession {
    let id = format!("chatgpt:{}", row.thread_id);
    let updated_ms = row
        .source_updated_at
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(|seconds| (seconds * 1000.0).floor() as u64)
        .unwrap_or(0);
    let title = clean_option(row.display_title.as_deref())
        .map(str::to_string)
        .unwrap_or_else(|| row.thread_id.chars().take(8).collect());
    // 云端对话没有本机目录：工作区一栏统一显示 ChatGPT，分组键统一成一个。
    let identity = build_workspace_identity(
        "chatgpt",
        &id,
        CHATGPT_WORKSPACE_NAME,
        None,
        None,
        None,
    );
    AgentSession {
        id,
        provider: "chatgpt".to_string(),
        provider_label: CHATGPT_PROVIDER_LABEL.to_string(),
        title,
        workspace: identity.name.clone(),
        workspace_path: None,
        workspace_key: CHATGPT_WORKSPACE_KEY.to_string(),
        workspace_name: identity.name,
        workspace_label: identity.label,
        workspace_group: identity.group,
        workspace_discriminator: identity.discriminator,
        session_path: None,
        session_resource: None,
        status: chatgpt_status(row.async_status).to_string(),
        time_label: time_label(updated_ms, scan_time_ms),
        updated_ms,
        // 正文在云端，清单这一步不读，消息数留 0。
        message_count: 0,
        last_user_message: None,
        last_user_message_truncated: false,
        last_ai_message: None,
        last_ai_message_truncated: false,
        last_ai_message_excerpt_kind: None,
        branch: None,
        todo_ids: Vec::new(),
        plugin_workflow: None,
        usage: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{resolve_scan_options, ScanOptions};
    use rusqlite::params;

    /// 固定的扫描时刻：2027-01-15 前后，和测试数据的时间差都从这里算。
    const SCAN_TIME_MS: u64 = 1_800_000_000_000;
    const HOUR_MS: u64 = 60 * 60 * 1000;
    const DAY_MS: u64 = 24 * HOUR_MS;
    /// 假的账号主机编号，用来断言它不会出现在会话数据里。
    const SECRET_HOST: &str = "chatgpt-account-secret-0001";

    /// 测完删掉临时目录。调用方按 `(guard, path, connection)` 的顺序解构，
    /// 连接先于守卫释放，目录删得掉。
    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_db(tag: &str) -> (TempDir, PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!(
            "agentwatcher-chatgpt-catalog-test-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("codex.db");
        let connection = Connection::open(&path).expect("open temp db");
        (TempDir(dir), path, connection)
    }

    /// 和本机一致的表结构：目录表 20 列，外加主机表。
    fn create_full_schema(connection: &Connection) {
        create_hosts(connection);
        connection
            .execute_batch(
                "create table local_thread_catalog (
                    host_id TEXT,
                    thread_id TEXT,
                    display_title TEXT,
                    source_created_at REAL,
                    source_updated_at REAL,
                    cwd TEXT,
                    source_kind TEXT,
                    source_detail TEXT,
                    model_provider TEXT,
                    git_branch TEXT,
                    observation_sequence INTEGER,
                    missing_candidate INTEGER,
                    thread_source TEXT,
                    source_recency_at REAL,
                    pending_observed_title INTEGER,
                    project_id TEXT,
                    conversation_origin TEXT,
                    trial_conversation_type TEXT,
                    chatgpt_async_status INTEGER,
                    originator TEXT,
                    primary key (host_id, thread_id)
                );",
            )
            .expect("create full schema");
    }

    fn create_hosts(connection: &Connection) {
        connection
            .execute_batch(
                "create table local_thread_catalog_hosts (host_id TEXT primary key, host_kind TEXT);",
            )
            .expect("create hosts");
        connection
            .execute("insert into local_thread_catalog_hosts values (?1, 'chatgpt')", [SECRET_HOST])
            .expect("insert host");
    }

    /// 老一些的表结构：目录表没有 `source_kind`，只能靠主机表认。
    fn create_hosts_only_schema(connection: &Connection) {
        create_hosts(connection);
        connection
            .execute_batch(
                "create table local_thread_catalog (
                    host_id TEXT,
                    thread_id TEXT,
                    display_title TEXT,
                    source_created_at REAL,
                    source_updated_at REAL,
                    cwd TEXT,
                    model_provider TEXT,
                    chatgpt_async_status INTEGER,
                    primary key (host_id, thread_id)
                );",
            )
            .expect("create hosts-only schema");
    }

    fn seconds_ago(ms_ago: u64) -> f64 {
        ((SCAN_TIME_MS - ms_ago) as f64) / 1000.0
    }

    fn insert_row(
        connection: &Connection,
        thread_id: &str,
        title: &str,
        ms_ago: u64,
        async_status: Option<i64>,
        host_id: &str,
        source_kind: Option<&str>,
    ) {
        let has_kind = sqlite_table_has_column(connection, "local_thread_catalog", "source_kind");
        let kind = if has_kind {
            source_kind.expect("caller decides source_kind when the column exists")
        } else {
            ""
        };
        // 没有 source_kind 列的老表结构，插入语句里就不列这一列。
        let (kind_column, kind_value) = if has_kind { (", source_kind", ", ?6") } else { ("", "") };
        let insert = format!(
            "insert into local_thread_catalog (host_id, thread_id, display_title, source_created_at, source_updated_at, cwd, chatgpt_async_status{kind_column})
             values (?1, ?2, ?3, ?4, ?4, null, ?5{kind_value})"
        );
        if has_kind {
            connection
                .execute(
                    &insert,
                    params![host_id, thread_id, title, seconds_ago(ms_ago), async_status, kind],
                )
                .expect("insert row");
        } else {
            connection
                .execute(
                    &insert,
                    params![host_id, thread_id, title, seconds_ago(ms_ago), async_status],
                )
                .expect("insert row");
        }
    }

    /// 五行：云端对话 3 行在 7 天内（状态列分别是 3、4、空），1 行在 30 天前，
    /// 本机对话 1 行在 1 分钟前。
    fn seed_rows(connection: &Connection) {
        let kind = if sqlite_table_has_column(connection, "local_thread_catalog", "source_kind") {
            Some("chatgpt")
        } else {
            None
        };
        insert_row(connection, "thr-new-run", "在跑的对话", HOUR_MS, Some(3), SECRET_HOST, kind);
        insert_row(connection, "thr-new-wait", "等回复的对话", 2 * HOUR_MS, Some(4), SECRET_HOST, kind);
        insert_row(connection, "thr-new-idle", "闲着的对话", 3 * HOUR_MS, None, SECRET_HOST, kind);
        insert_row(connection, "thr-old", "一个月前的对话", 30 * DAY_MS, None, SECRET_HOST, kind);
        insert_row(connection, "loc-new", "本机的对话", 60_000, None, "local", kind.map(|_| "local"));
    }

    fn seven_day_options() -> ResolvedScanOptions {
        resolve_scan_options(None)
    }

    fn options_with(max_sessions: Option<usize>, include_chatgpt: Option<bool>) -> ScanOptions {
        ScanOptions {
            max_sessions,
            active_window_days: None,
            hide_archived: None,
            include_copilot: None,
            include_copilot_cli: None,
            include_claude: None,
            include_codex: None,
            include_open_code: None,
            include_zcode: None,
            include_workbuddy: None,
            include_playground: None,
            include_antigravity: None,
            include_chatgpt,
            workspace_path_blacklist: None,
        }
    }

    #[test]
    fn scan_lists_only_chatgpt_rows_in_window() {
        let (_guard, path, connection) = temp_db("full");
        create_full_schema(&connection);
        seed_rows(&connection);

        let sessions = scan_chatgpt_catalog(&path, SCAN_TIME_MS, &seven_day_options());

        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(
            ids,
            ["chatgpt:thr-new-run", "chatgpt:thr-new-wait", "chatgpt:thr-new-idle"]
        );
        let statuses: Vec<&str> = sessions.iter().map(|session| session.status.as_str()).collect();
        assert_eq!(statuses, ["running", "waiting", "idle"]);
        for session in &sessions {
            assert_eq!(session.provider, "chatgpt");
            assert_eq!(session.provider_label, CHATGPT_PROVIDER_LABEL);
            assert_eq!(session.message_count, 0);
            assert!(session.usage.is_none());
            assert!(session.workspace_path.is_none());
            assert!(session.session_path.is_none());
            assert!(session.last_user_message.is_none());
            assert!(session.last_ai_message.is_none());
            assert_eq!(session.workspace_key, CHATGPT_WORKSPACE_KEY);
            assert_eq!(session.workspace_label, CHATGPT_WORKSPACE_NAME);
            assert_eq!(session.workspace, CHATGPT_WORKSPACE_NAME);
            assert!(!session.time_label.is_empty());
        }
        // 标题取目录里的，时间按更新时刻换算。
        assert_eq!(sessions[0].title, "在跑的对话");
        assert_eq!(sessions[0].updated_ms, SCAN_TIME_MS - HOUR_MS);
        // 账号和用户标识在 host_id 里，不许出现在会话数据里。
        let serialized = serde_json::to_string(&sessions).expect("sessions serialize");
        assert!(!serialized.contains(SECRET_HOST));
        assert!(!serialized.contains("account-secret"));
    }

    #[test]
    fn scan_without_source_kind_column_joins_hosts_table() {
        let (_guard, path, connection) = temp_db("hosts-only");
        create_hosts_only_schema(&connection);
        seed_rows(&connection);

        let sessions = scan_chatgpt_catalog(&path, SCAN_TIME_MS, &seven_day_options());

        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(
            ids,
            ["chatgpt:thr-new-run", "chatgpt:thr-new-wait", "chatgpt:thr-new-idle"]
        );
        assert_eq!(sessions[1].status, "waiting");
    }

    #[test]
    fn scan_with_missing_table_returns_empty() {
        // 空库。
        let (_empty_guard, empty_path, _empty_connection) = temp_db("empty");
        assert!(scan_chatgpt_catalog(&empty_path, SCAN_TIME_MS, &seven_day_options()).is_empty());
        assert!(lookup_chatgpt_session_by_thread(&empty_path, SCAN_TIME_MS, "thr-new-run").is_none());

        // 有表但缺必需的列（没有 source_updated_at），也当没有数据。
        let (_partial_guard, partial_path, partial_connection) = temp_db("partial");
        partial_connection
            .execute_batch(
                "create table local_thread_catalog (host_id TEXT, thread_id TEXT, display_title TEXT, source_kind TEXT);",
            )
            .expect("create partial schema");
        assert!(scan_chatgpt_catalog(&partial_path, SCAN_TIME_MS, &seven_day_options()).is_empty());
    }

    #[test]
    fn lookup_finds_row_outside_active_window() {
        let (_guard, path, connection) = temp_db("lookup");
        create_full_schema(&connection);
        seed_rows(&connection);

        let found = lookup_chatgpt_session_by_thread(&path, SCAN_TIME_MS, "thr-old")
            .expect("old row is found by id");
        assert_eq!(found.id, "chatgpt:thr-old");
        assert_eq!(found.title, "一个月前的对话");
        assert_eq!(found.status, "idle");
        // 查不到的不崩，返回空。
        assert!(lookup_chatgpt_session_by_thread(&path, SCAN_TIME_MS, "no-such-thread").is_none());
        // 本机对话不在这个数据源里。
        assert!(lookup_chatgpt_session_by_thread(&path, SCAN_TIME_MS, "loc-new").is_none());
    }

    #[test]
    fn async_status_maps_to_three_states() {
        for running in [3, 5, 6, 7] {
            assert_eq!(chatgpt_status(Some(running)), "running", "status {running}");
        }
        assert_eq!(chatgpt_status(Some(4)), "waiting");
        for idle in [1, 2, 99, -1] {
            assert_eq!(chatgpt_status(Some(idle)), "idle", "status {idle}");
        }
        assert_eq!(chatgpt_status(None), "idle");
    }

    #[test]
    fn resolved_options_enable_chatgpt_by_default() {
        assert!(resolve_scan_options(None).include_chatgpt);
        assert!(resolve_scan_options(Some(options_with(None, None))).include_chatgpt);
        assert!(!resolve_scan_options(Some(options_with(None, Some(false)))).include_chatgpt);
        assert!(resolve_scan_options(Some(options_with(None, Some(true)))).include_chatgpt);
    }

    #[test]
    fn scan_applies_session_limit() {
        let (_guard, path, connection) = temp_db("limit");
        create_full_schema(&connection);
        seed_rows(&connection);

        let limited = resolve_scan_options(Some(options_with(Some(2), None)));
        let sessions = scan_chatgpt_catalog(&path, SCAN_TIME_MS, &limited);

        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        assert_eq!(ids, ["chatgpt:thr-new-run", "chatgpt:thr-new-wait"]);
    }
}
