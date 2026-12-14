//! ChatGPT 云端对话的解析和渲染。
//!
//! 把 `/backend-api/conversation/<编号>` 返回的消息树变成按当前分支排好序的显示块，
//! 再生成 Markdown（导出、接续来源）和悬浮预览用的摘要。纯函数，不碰网络和文件，
//! 界面和命令行共用。
//!
//! 字段形状依据任务记录《云端对话消息树的形状》（2026-12-14 实测一条 Dot 对话）：
//! 一轮里的思考摘要、推理概要、代码调用、工具结果、最终回复首尾相接，`current_node`
//! 沿 `parent` 回到根就是全部消息；被安全审核拦掉的回复 `parts` 只有一个空字符串，
//! 顶层 `moderation_results[].message_id` 指着它。接口没有文档，ChatGPT 改版后
//! 认不出的消息一律归到 `other` 显示块，只有连 `mapping` 都没有才算解析失败。

use std::collections::HashSet;

use serde::Serialize;
use serde_json::Value;

/// 悬浮预览里「最后一条回复」最多带多少字（与界面 `AI_PREVIEW_MAX_CHARS` 一致）。
const LAST_MESSAGE_MAX_CHARS: usize = 800;
/// 悬浮预览里「最后一份报告的开头」最多带多少字。
const LAST_REPORT_HEAD_MAX_CHARS: usize = 400;
/// 归到「其他内容」的消息最多带多少字正文。实测这类消息只有 2 个字符。
const OTHER_TEXT_MAX_CHARS: usize = 20_000;
/// 被安全审核拦掉的消息在记录里显示的这一句。
const BLOCKED_PLACEHOLDER: &str = "这条被 ChatGPT 的安全审核拦截，正文读不到。";

/// 当前分支上的一条消息，按显示方式分类。序列化时 `kind` 取值
/// `user`、`assistant_final`、`blocked`、`report`、`thought`、`code_call`、`other`。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptBlock {
    User {
        text: String,
        at_ms: Option<u64>,
    },
    AssistantFinal {
        text: String,
        at_ms: Option<u64>,
    },
    Blocked {
        at_ms: Option<u64>,
    },
    Report {
        title: String,
        plan_steps: Vec<String>,
        text: String,
        source_count: u32,
        sources: Vec<ReportSource>,
        at_ms: Option<u64>,
    },
    Thought {
        summary: String,
        at_ms: Option<u64>,
    },
    CodeCall {
        language: String,
        code: String,
        at_ms: Option<u64>,
    },
    Other {
        text: String,
        at_ms: Option<u64>,
    },
}

impl TranscriptBlock {
    fn at_ms(&self) -> Option<u64> {
        match self {
            TranscriptBlock::User { at_ms, .. }
            | TranscriptBlock::AssistantFinal { at_ms, .. }
            | TranscriptBlock::Blocked { at_ms }
            | TranscriptBlock::Report { at_ms, .. }
            | TranscriptBlock::Thought { at_ms, .. }
            | TranscriptBlock::CodeCall { at_ms, .. }
            | TranscriptBlock::Other { at_ms, .. } => *at_ms,
        }
    }
}

/// 报告里引用的一条来源。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReportSource {
    pub title: String,
    pub url: String,
}

/// 一条云端对话的完整记录。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    pub title: String,
    /// 对话编号，接口返回的顶层字段里有才带。
    pub conversation_id: Option<String>,
    pub model: Option<String>,
    /// 当前分支上显示块的个数。
    pub message_count: u32,
    /// `report` 块的个数。
    pub report_count: u32,
    /// 不在当前分支上、没有显示的带消息节点数。
    pub left_out_count: u32,
    pub blocks: Vec<TranscriptBlock>,
}

/// 悬浮预览用的摘要：最后一条回复的末尾、最后一份报告的开头。没读到时都是空串。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSummary {
    pub last_message: String,
    pub last_report_head: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptError {
    /// 返回的数据里没有 `mapping`，或者 `current_node` 在 `mapping` 里找不到。
    UnexpectedShape,
}

impl std::fmt::Display for TranscriptError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ChatGPT 没有按预期返回数据")
    }
}

impl std::error::Error for TranscriptError {}

/// 解析 `/backend-api/conversation/<编号>` 的返回，只保留 `current_node` 到根这一条链上的消息。
pub fn parse_conversation(value: &Value) -> Result<Transcript, TranscriptError> {
    let mapping = value
        .get("mapping")
        .and_then(Value::as_object)
        .ok_or(TranscriptError::UnexpectedShape)?;
    let current_node = value
        .get("current_node")
        .and_then(Value::as_str)
        .filter(|current_node| !current_node.is_empty())
        .ok_or(TranscriptError::UnexpectedShape)?;
    let (chain, chain_keys) = current_branch(mapping, current_node)?;
    let blocked = blocked_message_ids(value);

    let mut left_out_count = 0u32;
    for (key, node) in mapping {
        if node.get("message").is_some_and(Value::is_object) && !chain_keys.contains(key.as_str()) {
            left_out_count += 1;
        }
    }

    let blocks: Vec<TranscriptBlock> = chain
        .iter()
        .filter_map(|node| node.get("message").filter(|message| message.is_object()))
        .map(|message| block_for_message(message, &blocked))
        .collect();
    let report_count = blocks
        .iter()
        .filter(|block| matches!(block, TranscriptBlock::Report { .. }))
        .count() as u32;

    Ok(Transcript {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("ChatGPT 对话")
            .to_string(),
        conversation_id: value
            .get("conversation_id")
            .or_else(|| value.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_string),
        model: value
            .get("default_model_slug")
            .and_then(Value::as_str)
            .filter(|model| !model.trim().is_empty())
            .map(str::to_string),
        message_count: blocks.len() as u32,
        report_count,
        left_out_count,
        blocks,
    })
}

/// 完整记录的 Markdown，导出和接续来源共用。时间一律 UTC。
pub fn transcript_markdown(transcript: &Transcript) -> String {
    let mut output = format!("# {}\n\n", transcript.title);
    let mut header = match transcript.conversation_id.as_deref() {
        Some(id) => format!("> ChatGPT 云端对话 {id}，"),
        None => "> ChatGPT 云端对话，".to_string(),
    };
    header.push_str(&format!(
        "共 {} 条消息、{} 份报告。时间一律 UTC。\n",
        transcript.message_count, transcript.report_count
    ));
    output.push_str(&header);
    if transcript.left_out_count > 0 {
        output.push_str(&format!(
            "> 另有 {} 条消息不在当前分支上，没有列出来。\n",
            transcript.left_out_count
        ));
    }

    for (index, block) in transcript.blocks.iter().enumerate() {
        let time = match block.at_ms() {
            Some(at_ms) => format!(" · {}", format_utc(at_ms as f64 / 1000.0)),
            None => String::new(),
        };
        let number = index + 1;
        output.push('\n');
        match block {
            TranscriptBlock::User { text, .. } => {
                output.push_str(&format!("## {number} 用户{time}\n\n{text}\n"));
            }
            TranscriptBlock::AssistantFinal { text, .. } => {
                output.push_str(&format!("## {number} 回复{time}\n\n{text}\n"));
            }
            TranscriptBlock::Blocked { .. } => {
                output.push_str(&format!("## {number} 回复{time}\n\n{BLOCKED_PLACEHOLDER}\n"));
            }
            TranscriptBlock::Thought { summary, .. } => {
                output.push_str(&format!("## {number} 思考过程{time}\n\n{summary}\n"));
            }
            TranscriptBlock::CodeCall { language, code, .. } => {
                output.push_str(&format!(
                    "## {number} 运行了一段 {}{time}\n\n```{language}\n{code}\n```\n",
                    capitalize(language)
                ));
            }
            TranscriptBlock::Report { title, plan_steps, text, sources, .. } => {
                output.push_str(&format!("## {number} {title}（报告）{time}\n\n"));
                if !plan_steps.is_empty() {
                    output.push_str("研究计划：\n");
                    for (step_index, step) in plan_steps.iter().enumerate() {
                        output.push_str(&format!("{}. {step}\n", step_index + 1));
                    }
                    output.push('\n');
                }
                output.push_str(text);
                output.push_str("\n\n");
                if !sources.is_empty() {
                    output.push_str(&format!("来源 {} 条：\n", sources.len()));
                    for (source_index, source) in sources.iter().enumerate() {
                        let label = if source.title.trim().is_empty() {
                            source.url.clone()
                        } else if source.url.trim().is_empty() {
                            source.title.clone()
                        } else {
                            format!("{} {}", source.title, source.url)
                        };
                        output.push_str(&format!("{}. {label}\n", source_index + 1));
                    }
                }
            }
            TranscriptBlock::Other { text, .. } => {
                output.push_str(&format!("## {number} 其他内容{time}\n\n{text}\n"));
            }
        }
    }
    output
}

/// 悬浮预览用的摘要。
pub fn transcript_summary(transcript: &Transcript) -> TranscriptSummary {
    let last_message = transcript
        .blocks
        .iter()
        .rev()
        .find_map(|block| match block {
            TranscriptBlock::AssistantFinal { text, .. } if !text.trim().is_empty() => {
                Some(tail_chars(text, LAST_MESSAGE_MAX_CHARS))
            }
            _ => None,
        })
        .unwrap_or_default();
    let last_report_head = transcript
        .blocks
        .iter()
        .rev()
        .find_map(|block| match block {
            TranscriptBlock::Report { text, .. } if !text.trim().is_empty() => {
                Some(head_chars(text, LAST_REPORT_HEAD_MAX_CHARS))
            }
            _ => None,
        })
        .unwrap_or_default();
    TranscriptSummary { last_message, last_report_head }
}

/// Unix 秒数转 `YYYY-MM-DD HH:MM:SS UTC`；不是有限非负数时返回空串。
pub fn format_utc(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return String::new();
    }
    let total = seconds.floor() as i64;
    let (year, month, day) = civil_from_days(total.div_euclid(86_400));
    let seconds_of_day = total.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds_of_day / 3_600,
        (seconds_of_day % 3_600) / 60,
        seconds_of_day % 60
    )
}

/// 天数（从 1970-01-01 起）转年月日。算法是 Howard Hinnant 的 `civil_from_days`。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = if month <= 2 { year_of_era + era * 400 + 1 } else { year_of_era + era * 400 };
    (year, month as u32, day as u32)
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_string()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

fn head_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => text[..index].to_string(),
        None => text.to_string(),
    }
}

/// 从 `current_node` 沿 `parent` 走到根，返回从早到晚的节点序列和这条链上的全部键。
/// `current_node` 在表里找不到，或者父指针成环，都算认不出。父节点不在表里就当走到了根。
fn current_branch<'a>(
    mapping: &'a serde_json::Map<String, Value>,
    current_node: &'a str,
) -> Result<(Vec<&'a Value>, HashSet<&'a str>), TranscriptError> {
    let mut key: Option<&str> = Some(current_node);
    let mut chain: Vec<&Value> = Vec::with_capacity(mapping.len());
    let mut chain_keys: HashSet<&str> = HashSet::with_capacity(mapping.len());
    while let Some(current) = key {
        if chain.len() > mapping.len() {
            return Err(TranscriptError::UnexpectedShape);
        }
        let node = mapping.get(current).ok_or(TranscriptError::UnexpectedShape)?;
        chain_keys.insert(current);
        chain.push(node);
        key = node.get("parent").and_then(Value::as_str).filter(|parent| !parent.is_empty());
    }
    chain.reverse();
    Ok((chain, chain_keys))
}

fn blocked_message_ids(value: &Value) -> HashSet<String> {
    let mut blocked = HashSet::new();
    let Some(results) = value.get("moderation_results").and_then(Value::as_array) else {
        return blocked;
    };
    for result in results {
        let is_blocked = result.get("blocked").and_then(Value::as_bool).unwrap_or(false);
        if !is_blocked {
            continue;
        }
        if let Some(message_id) = result.get("message_id").and_then(Value::as_str) {
            blocked.insert(message_id.to_string());
        }
    }
    blocked
}

fn block_for_message(message: &Value, blocked: &HashSet<String>) -> TranscriptBlock {
    let at_ms = message_time_ms(message);
    let role = message.pointer("/author/role").and_then(Value::as_str).unwrap_or("");
    let content_type = message
        .pointer("/content/content_type")
        .and_then(Value::as_str)
        .unwrap_or("");
    match (role, content_type) {
        ("user", _) => TranscriptBlock::User { text: parts_text(message), at_ms },
        ("assistant", "text") => {
            let message_id = message.get("id").and_then(Value::as_str).unwrap_or("");
            if blocked.contains(message_id) {
                TranscriptBlock::Blocked { at_ms }
            } else {
                TranscriptBlock::AssistantFinal { text: parts_text(message), at_ms }
            }
        }
        ("assistant", "thoughts") => TranscriptBlock::Thought { summary: thoughts_summary(message), at_ms },
        ("assistant", "reasoning_recap") => TranscriptBlock::Thought { summary: recap_text(message), at_ms },
        ("assistant", "code") => TranscriptBlock::CodeCall {
            language: normalize_language(message.pointer("/content/language").and_then(Value::as_str)),
            code: message
                .pointer("/content/text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            at_ms,
        },
        ("tool", _) => {
            let widget_state = message
                .pointer("/metadata/chatgpt_sdk/widget_state")
                .and_then(Value::as_str);
            match widget_state.and_then(|raw| report_from_widget(raw, at_ms)) {
                Some(report) => report,
                None => TranscriptBlock::Other { text: other_text(message), at_ms },
            }
        }
        _ => TranscriptBlock::Other { text: other_text(message), at_ms },
    }
}

fn message_time_ms(message: &Value) -> Option<u64> {
    let seconds = message.get("create_time").and_then(Value::as_f64)?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some((seconds * 1000.0).floor() as u64)
}

/// `content.parts` 里的字符串用空行拼接。对象形式的片段（图片之类）这里不取。
fn parts_text(message: &Value) -> String {
    string_parts(message.pointer("/content/parts"))
}

fn string_parts(parts: Option<&Value>) -> String {
    let Some(parts) = parts.and_then(Value::as_array) else {
        return String::new();
    };
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(Value::as_str)
        .filter(|text| !text.is_empty())
        .collect();
    texts.join("\n\n")
}

/// 思考摘要：每一项取 `summary`，那一项没有就取 `content`，各项换行拼接。
fn thoughts_summary(message: &Value) -> String {
    let Some(thoughts) = message.pointer("/content/thoughts").and_then(Value::as_array) else {
        return String::new();
    };
    let lines: Vec<&str> = thoughts
        .iter()
        .filter_map(|thought| {
            thought
                .get("summary")
                .and_then(Value::as_str)
                .filter(|summary| !summary.trim().is_empty())
                .or_else(|| thought.get("content").and_then(Value::as_str))
        })
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines.join("\n")
}

/// 推理概要：`content.content` 是字符串就用它，是数组就把里面的字符串换行拼接。
fn recap_text(message: &Value) -> String {
    match message.pointer("/content/content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn normalize_language(raw: Option<&str>) -> String {
    let trimmed = raw.map(str::trim).unwrap_or("");
    let letters: String = trimmed
        .chars()
        .take_while(|character| character.is_alphabetic())
        .collect::<String>()
        .to_ascii_lowercase();
    if letters.is_empty() { "python".to_string() } else { letters }
}

/// 归到「其他内容」的消息带一点正文，方便展开看一眼。超过上限截断并注明。
fn other_text(message: &Value) -> String {
    let text = message
        .pointer("/content/text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| parts_text(message));
    let total = text.chars().count();
    if total <= OTHER_TEXT_MAX_CHARS {
        text
    } else {
        format!(
            "{}\n\n（共 {total} 字，这里只留前 {OTHER_TEXT_MAX_CHARS} 字）",
            head_chars(&text, OTHER_TEXT_MAX_CHARS)
        )
    }
}

/// 工具消息上的小组件状态里带着一份报告：研究计划、报告正文、来源清单。
/// 状态解析不出 JSON，或者里面没有 `report_message`，就返回空，由调用方归到「其他内容」。
fn report_from_widget(raw: &str, at_ms: Option<u64>) -> Option<TranscriptBlock> {
    let widget: Value = serde_json::from_str(raw).ok()?;
    let report = widget.get("report_message")?;
    let title = widget
        .pointer("/plan/title")
        .and_then(Value::as_str)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("报告")
        .to_string();
    let plan_steps: Vec<String> = widget
        .pointer("/plan/steps")
        .and_then(Value::as_array)
        .map(|steps| {
            steps
                .iter()
                .filter_map(|step| step.get("text").and_then(Value::as_str))
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut sources: Vec<ReportSource> = Vec::new();
    if let Some(groups) = report
        .pointer("/metadata/search_result_groups")
        .and_then(Value::as_array)
    {
        for group in groups {
            let Some(entries) = group.get("entries").and_then(Value::as_array) else {
                continue;
            };
            for entry in entries {
                sources.push(ReportSource {
                    title: entry.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
                    url: entry.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
                });
            }
        }
    }
    let source_count = sources.len() as u32;
    Some(TranscriptBlock::Report {
        title,
        plan_steps,
        text: string_parts(report.pointer("/content/parts")),
        source_count,
        sources,
        at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 造一条消息。模型最终回复带 `channel: final`，其余没有。
    fn message(id: &str, role: &str, content_type: &str, create_time: f64, content: Value) -> Value {
        let mut content = content;
        content["content_type"] = json!(content_type);
        let channel = if role == "assistant" && content_type == "text" {
            json!("final")
        } else {
            Value::Null
        };
        json!({
            "id": id,
            "author": { "role": role },
            "channel": channel,
            "content": content,
            "create_time": create_time,
        })
    }

    fn node(id: &str, parent: Option<&str>, message: Option<Value>) -> Value {
        json!({
            "id": id,
            "parent": parent,
            "children": [],
            "message": message,
        })
    }

    fn widget_state() -> String {
        json!({
            "status": "completed",
            "plan": {
                "plan_id": "p1",
                "title": "早报计划",
                "steps": [
                    { "id": "s1", "text": "查资料", "status": "done", "reason": "" },
                    { "id": "s2", "text": "写早报", "status": "done", "reason": "" }
                ]
            },
            "report_message": {
                "content": { "content_type": "text", "parts": ["早报第一段", "早报第二段"] },
                "metadata": {
                    "search_result_groups": [
                        {
                            "domain": "example.com",
                            "type": "search",
                            "entries": [
                                { "title": "来源一", "url": "https://example.com/1", "snippet": "一" },
                                { "title": "来源二", "url": "https://example.com/2", "snippet": "二" },
                                { "title": "来源三", "url": "https://example.com/3", "snippet": "三" }
                            ]
                        }
                    ]
                }
            }
        })
        .to_string()
    }

    /// 一条 7 条消息的链，外加一个挂在链外的节点；链尾那条回复被安全审核拦掉。
    fn conversation() -> Value {
        let mut tool = message(
            "r1",
            "tool",
            "code",
            1003.0,
            json!({ "language": "json", "text": "{}" }),
        );
        tool["metadata"] = json!({ "chatgpt_sdk": { "widget_state": widget_state() } });
        let mut nodes = serde_json::Map::new();
        for item in [
            node("root", None, None),
            node(
                "u1",
                Some("root"),
                Some(message("u1", "user", "text", 1000.0, json!({ "parts": ["第一问"] }))),
            ),
            node(
                "t1",
                Some("u1"),
                Some(message(
                    "t1",
                    "assistant",
                    "thoughts",
                    1001.0,
                    json!({ "thoughts": [{ "summary": "想一想", "content": "", "finished": true }] }),
                )),
            ),
            node(
                "c1",
                Some("t1"),
                Some(message(
                    "c1",
                    "assistant",
                    "code",
                    1002.0,
                    json!({ "language": "python3", "text": "{\"args\":{},\"path\":\"x.py\"}" }),
                )),
            ),
            node("r1", Some("c1"), Some(tool)),
            node(
                "a1",
                Some("r1"),
                Some(message("a1", "assistant", "text", 1004.0, json!({ "parts": ["早报好了"] }))),
            ),
            node(
                "u2",
                Some("a1"),
                Some(message("u2", "user", "text", 2000.0, json!({ "parts": ["第二问"] }))),
            ),
            node(
                "a2",
                Some("u2"),
                Some(message("a2", "assistant", "text", 2001.0, json!({ "parts": [""] }))),
            ),
            // 链外：和 u2 同一个父节点，是上一轮被换掉的一版回复。
            node(
                "x1",
                Some("a1"),
                Some(message("x1", "assistant", "text", 1999.0, json!({ "parts": ["被换掉的一版"] }))),
            ),
        ] {
            let id = item["id"].as_str().unwrap().to_string();
            nodes.insert(id, item);
        }
        json!({
            "title": "深度研究示例",
            "conversation_id": "11111111-2222-3333-4444-555555555555",
            "default_model_slug": "gpt-example",
            "current_node": "a2",
            "mapping": Value::Object(nodes),
            "moderation_results": [
                { "message_id": "a2", "blocked": true, "flagged": false, "should_disable_conversation": false }
            ],
        })
    }

    fn kind(block: &TranscriptBlock) -> &'static str {
        match block {
            TranscriptBlock::User { .. } => "user",
            TranscriptBlock::AssistantFinal { .. } => "assistant_final",
            TranscriptBlock::Blocked { .. } => "blocked",
            TranscriptBlock::Report { .. } => "report",
            TranscriptBlock::Thought { .. } => "thought",
            TranscriptBlock::CodeCall { .. } => "code_call",
            TranscriptBlock::Other { .. } => "other",
        }
    }

    #[test]
    fn parse_keeps_only_current_branch() {
        let transcript = parse_conversation(&conversation()).expect("fixture parses");

        let kinds: Vec<&str> = transcript.blocks.iter().map(kind).collect();
        assert_eq!(
            kinds,
            ["user", "thought", "code_call", "report", "assistant_final", "user", "blocked"]
        );
        assert_eq!(transcript.message_count, 7);
        assert_eq!(transcript.report_count, 1);
        assert_eq!(transcript.left_out_count, 1);
        assert_eq!(transcript.title, "深度研究示例");
        assert_eq!(transcript.conversation_id.as_deref(), Some("11111111-2222-3333-4444-555555555555"));
        assert_eq!(transcript.model.as_deref(), Some("gpt-example"));
        // 被换掉的那一版不在显示块里。
        assert!(!format!("{:?}", transcript.blocks).contains("被换掉的一版"));
        // 时间是毫秒；代码消息的语言去掉了版本数字。
        match &transcript.blocks[0] {
            TranscriptBlock::User { at_ms, .. } => assert_eq!(*at_ms, Some(1_000_000)),
            other => panic!("first block must be user, got {other:?}"),
        }
        assert_eq!(
            transcript.blocks[2],
            TranscriptBlock::CodeCall {
                language: "python".to_string(),
                code: "{\"args\":{},\"path\":\"x.py\"}".to_string(),
                at_ms: Some(1_002_000),
            }
        );
    }

    #[test]
    fn parse_turns_widget_state_into_report() {
        let transcript = parse_conversation(&conversation()).expect("fixture parses");
        let TranscriptBlock::Report {
            title,
            plan_steps,
            text,
            source_count,
            sources,
            ..
        } = &transcript.blocks[3]
        else {
            panic!("fourth block must be a report, got {:?}", transcript.blocks[3]);
        };
        assert_eq!(title, "早报计划");
        let steps: Vec<&str> = plan_steps.iter().map(String::as_str).collect();
        assert_eq!(steps, ["查资料", "写早报"]);
        assert_eq!(text, "早报第一段\n\n早报第二段");
        assert_eq!(*source_count, 3);
        assert_eq!(
            sources.as_slice(),
            &[
                ReportSource { title: "来源一".to_string(), url: "https://example.com/1".to_string() },
                ReportSource { title: "来源二".to_string(), url: "https://example.com/2".to_string() },
                ReportSource { title: "来源三".to_string(), url: "https://example.com/3".to_string() },
            ]
        );
    }

    #[test]
    fn parse_marks_blocked_reply() {
        let transcript = parse_conversation(&conversation()).expect("fixture parses");
        assert_eq!(transcript.blocks[6], TranscriptBlock::Blocked { at_ms: Some(2_001_000) });
    }

    #[test]
    fn parse_folds_plain_tool_results_and_recaps() {
        let mut nodes = serde_json::Map::new();
        for item in [
            node("root", None, None),
            node(
                "r1",
                Some("root"),
                Some(message("r1", "tool", "code", 10.0, json!({ "language": "json", "text": "{\"ok\":true}" }))),
            ),
            node(
                "p1",
                Some("r1"),
                Some(message("p1", "assistant", "reasoning_recap", 11.0, json!({ "content": "查了三处" }))),
            ),
            node(
                "t1",
                Some("p1"),
                Some(message(
                    "t1",
                    "assistant",
                    "thoughts",
                    12.0,
                    json!({ "thoughts": [
                        { "summary": "先看天气", "content": "", "finished": true },
                        { "summary": "", "content": "备用的那一句", "finished": true }
                    ] }),
                )),
            ),
        ] {
            let id = item["id"].as_str().unwrap().to_string();
            nodes.insert(id, item);
        }
        let transcript = parse_conversation(&json!({
            "title": "别的对话",
            "current_node": "t1",
            "mapping": Value::Object(nodes),
        }))
        .expect("fixture parses");

        assert_eq!(
            transcript.blocks[0],
            TranscriptBlock::Other { text: "{\"ok\":true}".to_string(), at_ms: Some(10_000) }
        );
        assert_eq!(
            transcript.blocks[1],
            TranscriptBlock::Thought { summary: "查了三处".to_string(), at_ms: Some(11_000) }
        );
        // 第二项没有 summary 时取 content。
        assert_eq!(
            transcript.blocks[2],
            TranscriptBlock::Thought { summary: "先看天气\n备用的那一句".to_string(), at_ms: Some(12_000) }
        );
        assert_eq!(transcript.report_count, 0);
    }

    #[test]
    fn parse_rejects_tree_without_mapping() {
        assert_eq!(
            parse_conversation(&json!({ "title": "空的" })),
            Err(TranscriptError::UnexpectedShape)
        );
        // 有 mapping 但 current_node 指不到节点，同样算认不出。
        let mut nodes = serde_json::Map::new();
        nodes.insert("root".to_string(), node("root", None, None));
        assert_eq!(
            parse_conversation(&json!({ "current_node": "missing", "mapping": Value::Object(nodes) })),
            Err(TranscriptError::UnexpectedShape)
        );
    }

    #[test]
    fn markdown_lists_every_block_in_order() {
        let markdown = transcript_markdown(&parse_conversation(&conversation()).expect("fixture parses"));
        let headings: Vec<&str> = markdown
            .lines()
            .filter(|line| line.starts_with("## "))
            .map(|line| line.split(" · ").next().unwrap_or(line))
            .collect();
        assert_eq!(
            headings,
            [
                "## 1 用户",
                "## 2 思考过程",
                "## 3 运行了一段 Python",
                "## 4 早报计划（报告）",
                "## 5 回复",
                "## 6 用户",
                "## 7 回复",
            ]
        );
        assert!(markdown.starts_with("# 深度研究示例\n\n> ChatGPT 云端对话 11111111-2222-3333-4444-555555555555，"));
        assert!(markdown.contains("共 7 条消息、1 份报告。时间一律 UTC"));
        assert!(markdown.contains("> 另有 1 条消息不在当前分支上，没有列出来。"));
        assert!(markdown.contains("这条被 ChatGPT 的安全审核拦截，正文读不到。"));
        assert!(markdown.contains("研究计划：\n1. 查资料\n2. 写早报"));
        assert!(markdown.contains("来源 3 条：\n1. 来源一 https://example.com/1"));
        assert!(markdown.contains("```python\n{\"args\":{},\"path\":\"x.py\"}\n```"));
        assert!(!markdown.contains("被换掉的一版"), "链外消息不进导出");
    }

    #[test]
    fn summary_takes_last_message_and_report_head() {
        let transcript = parse_conversation(&conversation()).expect("fixture parses");
        let summary = transcript_summary(&transcript);
        // 链尾那条被拦了，取它前面一条有字的回复。
        assert_eq!(summary.last_message, "早报好了");
        assert_eq!(summary.last_report_head, "早报第一段\n\n早报第二段");

        let long = Transcript {
            title: "长文".to_string(),
            conversation_id: None,
            model: None,
            message_count: 2,
            report_count: 1,
            left_out_count: 0,
            blocks: vec![
                TranscriptBlock::AssistantFinal { text: "甲".repeat(900), at_ms: None },
                TranscriptBlock::Report {
                    title: "报告".to_string(),
                    plan_steps: Vec::new(),
                    text: "乙".repeat(900),
                    source_count: 0,
                    sources: Vec::new(),
                    at_ms: None,
                },
            ],
        };
        let bounded = transcript_summary(&long);
        // 回复取末尾 800 字，报告取开头 400 字。
        assert_eq!(bounded.last_message.chars().count(), LAST_MESSAGE_MAX_CHARS);
        assert_eq!(bounded.last_report_head.chars().count(), LAST_REPORT_HEAD_MAX_CHARS);

        let empty = Transcript {
            title: String::new(),
            conversation_id: None,
            model: None,
            message_count: 0,
            report_count: 0,
            left_out_count: 0,
            blocks: Vec::new(),
        };
        assert_eq!(
            transcript_summary(&empty),
            TranscriptSummary { last_message: String::new(), last_report_head: String::new() }
        );
    }

    #[test]
    fn format_utc_renders_epoch_seconds() {
        assert_eq!(format_utc(1_792_988_163.0), "2026-10-26 04:16:03 UTC");
        // 小数秒向下取整；闰日按日历走。
        assert_eq!(format_utc(1_000.9), "1970-01-01 00:16:40 UTC");
        assert_eq!(format_utc(1_709_164_800.0), "2024-02-29 00:00:00 UTC");
        assert_eq!(format_utc(f64::NAN), "");
        assert_eq!(format_utc(-5.0), "");
    }
}
