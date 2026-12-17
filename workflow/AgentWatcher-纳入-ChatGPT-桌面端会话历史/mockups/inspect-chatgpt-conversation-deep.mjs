// 深一层的结构检查：各类消息里正文放在哪个字段、有多长；HTML 早报和附件在数据里怎么表示。
// 只发 GET 请求；不打印正文，只打印字段名、条数、长度和日期。
// 用法：node inspect-chatgpt-conversation-deep.mjs <对话编号>
import { chromium } from "file:///F:/AiProject/AgentWatcher/node_modules/playwright-core/index.mjs";

const PROFILE = "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const conversationId = process.argv[2];
if (!conversationId) {
  console.log("用法：node inspect-chatgpt-conversation-deep.mjs <对话编号>");
  process.exit(2);
}
const log = (label, value) => console.log(label.padEnd(20, "　"), value);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const context = await chromium.launchPersistentContext(PROFILE, { executablePath: CHROME, headless: false, viewport: null });
const page = context.pages()[0] || (await context.newPage());
try {
  await page.goto("https://chatgpt.com/", { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(4000);
  const result = await page.evaluate(async (id) => {
    const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
    const headers = { Authorization: `Bearer ${session.accessToken}` };
    const out = {};
    // ① 账号条目的字段名；编号类的值只留前四位
    const check = await (await fetch("/backend-api/accounts/check/v4-2023-04-27", { credentials: "include", headers })).json();
    const entries = Object.values(check.accounts || {});
    out.账号条目字段 = entries[0] ? Object.keys(entries[0]).sort() : [];
    out.账号编号前四位 = entries.map((a) => [a.account_id, a.workspace_id, a.account_user_id].filter(Boolean).map((v) => String(v).slice(0, 4)).join("/"));
    out.账号排序 = Array.isArray(check.account_ordering) ? check.account_ordering.map((v) => String(v).slice(0, 4)) : "没有这个字段";

    const data = await (await fetch(`/backend-api/conversation/${id}`, { credentials: "include", headers })).json();
    const nodes = Object.values(data.mapping || {});
    // ② 每种「角色:内容类型」的 content 下有哪些字段、正文有多长
    const shapes = {};
    const add = (key, field, length) => {
      shapes[key] = shapes[key] || { 条数: 0, 字段: new Set(), 长度: {} };
      shapes[key].条数 += 1;
      shapes[key].字段.add(field);
      if (typeof length === "number") {
        const bucket = shapes[key].长度;
        bucket.条数 = (bucket.条数 || 0) + 1;
        bucket.总长 = (bucket.总长 || 0) + length;
        bucket.最长 = Math.max(bucket.最长 || 0, length);
        bucket.最短 = Math.min(bucket.最短 ?? Infinity, length);
      }
    };
    const codeDates = [];
    const finalDates = [];
    let userStartsWithResearch = 0;
    let htmlMessages = 0;
    let htmlTotal = 0;
    for (const node of nodes) {
      const message = node.message;
      if (!message) continue;
      const role = message.author?.role || "?";
      const content = message.content || {};
      const key = `${role}:${content.content_type || "没有"}`;
      for (const field of Object.keys(content)) add(key, field);
      const day = message.create_time ? new Date(message.create_time * 1000).toISOString().slice(5, 10) : "";
      if (content.content_type === "code" && role === "assistant") {
        const text = typeof content.text === "string" ? content.text : "";
        add(key, "text长度", text.length);
        codeDates.push(day);
        if (/<html|<!doctype/i.test(text)) {
          htmlMessages += 1;
          htmlTotal += text.length;
        }
      }
      if (content.content_type === "text" && role === "assistant") {
        add(key, "parts长度", (content.parts || []).reduce((sum, part) => sum + (typeof part === "string" ? part.length : 0), 0));
        finalDates.push(day);
      }
      if (content.content_type === "code" && role === "tool") add(key, "text长度", typeof content.text === "string" ? content.text.length : 0);
      if (content.content_type === "thoughts") {
        add(key, "thoughts条数", (content.thoughts || []).length);
        add(key, "thoughts总长", (content.thoughts || []).reduce((sum, t) => sum + Object.values(t).filter((v) => typeof v === "string").reduce((a, b) => a + b.length, 0), 0));
      }
      if (content.content_type === "reasoning_recap") add(key, "recaps条数", (content.recaps || []).length);
      if (role === "user") {
        const text = (content.parts || []).find((part) => typeof part === "string") || "";
        if (/^\s*深度研究/.test(text)) userStartsWithResearch += 1;
      }
    }
    out.各类型的结构 = Object.fromEntries(Object.entries(shapes).map(([key, value]) => [key, { 条数: value.条数, 字段: [...value.字段].sort(), 长度: value.长度 }]));
    out.代码消息的日期 = codeDates;
    out.最终回复的日期 = finalDates;
    out.是HTML的代码消息 = { 条数: htmlMessages, 总字数: htmlTotal };
    out["用户消息以「深度研究」开头的"] = userStartsWithResearch;

    // ③ 元数据里几个结构的形状
    const firstWith = (field) => nodes.map((node) => node.message?.metadata?.[field]).find((value) => value !== undefined);
    const describe = (value) => (Array.isArray(value) ? `数组[${value.length}]` + (value[0] && typeof value[0] === "object" ? " 单条字段:" + Object.keys(value[0]).sort().join(",") : "") : value && typeof value === "object" ? "对象 字段:" + Object.keys(value).sort().join(",") : typeof value);
    const pick = {};
    for (const field of ["tool_icons", "content_references", "serialization_metadata", "citations", "search_result_groups", "invoked_plugin", "invoked_resource", "tool_invoked_message", "tool_invoking_message", "finish_details", "message_source", "model_slug", "resolved_model_slug"]) pick[field] = describe(firstWith(field));
    out.元数据结构 = pick;
    const icons = firstWith("tool_icons");
    if (Array.isArray(icons)) {
      const names = icons.map((icon) => (typeof icon === "string" ? icon : icon?.name || icon?.display_name || icon?.label || JSON.stringify(icon).slice(0, 60)));
      out.tool_icons样例 = names.slice(0, 6).map((name) => name.replace(/[^\x00-\x7F]/g, "文").slice(0, 50));
    }
    out.safe_urls = { 条数: (data.safe_urls || []).length, 域名数: new Set((data.safe_urls || []).map((u) => { try { return new URL(u).host; } catch { return "?"; } })).size, 末尾扩展名: (data.safe_urls || []).reduce((acc, u) => { const m = u.split("?")[0].match(/\.([a-z]{2,5})$/i); if (m) acc[m[1]] = (acc[m[1]] || 0) + 1; return acc; }, {}) };
    out.顶层moderation = describe(data.moderation_results);
    // ④ 文件类字段都藏在哪些路径下（只列路径和条数）
    const fileish = {};
    const walk = (value, path) => {
      if (Array.isArray(value)) {
        value.forEach((item) => walk(item, path + "[]"));
        return;
      }
      if (value && typeof value === "object") {
        for (const [key, item] of Object.entries(value)) walk(item, path ? `${path}.${key}` : key);
        return;
      }
      if (/file|asset|attachment|download|artifact|library|sandbox|estuary/i.test(path)) fileish[path] = (fileish[path] || 0) + 1;
    };
    walk(data, "");
    out.名字像文件的字段 = Object.entries(fileish).sort((a, b) => b[1] - a[1]).slice(0, 20);
    return out;
  }, conversationId);
  for (const [key, value] of Object.entries(result)) log(key, JSON.stringify(value));
} catch (error) {
  log("出错", String(error).slice(0, 220));
} finally {
  await context.close();
}
