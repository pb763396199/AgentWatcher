// 小组件数据检查：早报的正文在不在工具结果的数据里。只看字段名和大小，不打印正文。
// 用法：node inspect-chatgpt-widget-data.mjs <对话编号>
import { chromium } from "file:///F:/AiProject/AgentWatcher/node_modules/playwright-core/index.mjs";

const PROFILE = "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const conversationId = process.argv[2];
if (!conversationId) {
  console.log("用法：node inspect-chatgpt-widget-data.mjs <对话编号>");
  process.exit(2);
}
const log = (label, value) => console.log(label.padEnd(20, "　"), value);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const size = (value) => {
  try {
    return JSON.stringify(value)?.length ?? 0;
  } catch {
    return -1;
  }
};
const keysOf = (value) => (value && typeof value === "object" && !Array.isArray(value) ? Object.keys(value).sort() : typeof value);

const context = await chromium.launchPersistentContext(PROFILE, { executablePath: CHROME, headless: false, viewport: null });
const page = context.pages()[0] || (await context.newPage());
try {
  await page.goto("https://chatgpt.com/", { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(4000);
  const out = await page.evaluate(async (id) => {
    const size = (value) => {
      try {
        return JSON.stringify(value)?.length ?? 0;
      } catch {
        return -1;
      }
    };
    const keysOf = (value) => (value && typeof value === "object" && !Array.isArray(value) ? Object.keys(value).sort() : typeof value);
    const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
    const data = await (await fetch(`/backend-api/conversation/${id}`, { credentials: "include", headers: { Authorization: `Bearer ${session.accessToken}` } })).json();
    const res = { 工具结果: [], 模型结构化输出: [] };
    // 找出所有字符串叶子，记下「字段路径 → 总字数」，看长文藏在哪
    const leaves = {};
    const walk = (value, path) => {
      if (typeof value === "string") {
        if (value.length >= 200) leaves[path] = (leaves[path] || 0) + value.length;
        return;
      }
      if (Array.isArray(value)) {
        value.forEach((item) => walk(item, path + "[]"));
        return;
      }
      if (value && typeof value === "object") {
        for (const [key, item] of Object.entries(value)) walk(item, path ? `${path}.${key}` : key);
      }
    };
    walk(data, "");
    res.长字符串在哪些字段 = Object.entries(leaves).sort((a, b) => b[1] - a[1]).slice(0, 12).map(([path, total]) => [path.replace(/mapping\.[0-9a-f-]{36}\./, "mapping.<节点>."), total]);
    const toolSdk = Object.values(data.mapping || {}).map((node) => node.message).find((message) => message?.metadata?.chatgpt_sdk?.html_asset_pointer);
    if (toolSdk) {
      const sdk = toolSdk.metadata.chatgpt_sdk;
      res.工具结果.push({
        工具结果元数据大小: size(sdk.tool_response_metadata),
        工具结果元数据字段: keysOf(sdk.tool_response_metadata),
        结构化内容字段: keysOf(sdk.tool_response_metadata?.structuredContent),
        小组件状态大小: size(sdk.widget_state),
        小组件状态字段: keysOf(sdk.widget_state),
        资源名: typeof sdk.resource_name === "string" ? sdk.resource_name.slice(0, 40) : sdk.resource_name,
        被调用工具: sdk.tool_invoked_message,
        小组件状态是不是JSON: (() => { try { JSON.parse(sdk.widget_state); return true; } catch { return false; } })(),
        小组件状态顶层字段: keysOf((() => { try { return JSON.parse(sdk.widget_state); } catch { return null; } })()),
      });
    }
    // 小组件状态里面：长文本叶子在各字段的分布（只列字段路径和字数）
    const first = Object.values(data.mapping || {}).map((node) => node.message).find((message) => message?.metadata?.chatgpt_sdk?.html_asset_pointer && typeof message.metadata.chatgpt_sdk.widget_state === "string");
    if (first) {
      let state = null;
      try {
        state = JSON.parse(first.metadata.chatgpt_sdk.widget_state);
      } catch {
        state = null;
      }
      const leaves = {};
      const count = {};
      const walkState = (value, path) => {
        if (typeof value === "string") {
          count[path] = (count[path] || 0) + 1;
          if (value.length >= 80) leaves[path] = (leaves[path] || 0) + value.length;
          return;
        }
        if (Array.isArray(value)) {
          value.forEach((item) => walkState(item, path + "[]"));
          return;
        }
        if (value && typeof value === "object") {
          for (const [key, item] of Object.entries(value)) walkState(item, path ? `${path}.${key}` : key);
        }
      };
      walkState(state, "");
      res["小组件状态里的长文本"] = Object.entries(leaves).sort((a, b) => b[1] - a[1]).slice(0, 10).map(([path, total]) => [path, total, count[path] + " 条"]);
      res["小组件状态里的字符串字段"] = Object.keys(count).sort().slice(0, 30);
    }
    // 20 份小组件状态逐个量：日期、状态长度、报告正文字数、来源条数、计划步骤数、研究状态
    res["每份早报"] = Object.values(data.mapping || {})
      .map((node) => node.message)
      .filter((message) => typeof message?.metadata?.chatgpt_sdk?.widget_state === "string")
      .map((message) => {
        let state = null;
        try {
          state = JSON.parse(message.metadata.chatgpt_sdk.widget_state);
        } catch {
          state = null;
        }
        const text = (state?.report_message?.content?.parts || []).reduce((sum, part) => sum + (typeof part === "string" ? part.length : typeof part?.text === "string" ? part.text.length : 0), 0);
        const sources = (state?.report_message?.metadata?.search_result_groups || []).reduce((sum, group) => sum + (group.entries || []).length, 0);
        return {
          日期: message.create_time ? new Date(message.create_time * 1000).toISOString().slice(5, 10) : "",
          状态字符数: message.metadata.chatgpt_sdk.widget_state.length,
          报告正文字数: text,
          来源条数: sources,
          计划步骤数: state?.plan?.steps?.length ?? 0,
          研究状态: state?.status,
        };
      });
    const codeMessage = Object.values(data.mapping || {}).map((node) => node.message).find((message) => message?.author?.role === "assistant" && message?.content?.content_type === "code");
    if (codeMessage) {
      let parsed = null;
      try {
        parsed = JSON.parse(codeMessage.content.text);
      } catch {
        parsed = null;
      }
      res.模型结构化输出.push({ 语言: codeMessage.content.language, 格式名: codeMessage.content.response_format_name, 文本长度: codeMessage.content.text.length, 是JSON: Boolean(parsed), 顶层字段: keysOf(parsed) });
    }
    return res;
  }, conversationId);
  for (const [key, value] of Object.entries(out)) log(key, JSON.stringify(value));
} catch (error) {
  log("出错", String(error).slice(0, 220));
} finally {
  await context.close();
}
