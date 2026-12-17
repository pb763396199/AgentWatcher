// 结构检查：用 oracle 的登录档，在 ChatGPT 网页内部请求一条对话，只看数据的结构，不打印正文。
// 只发 GET 请求；令牌只在网页内部用，不回传、不打印、不落盘。
// 用法：node inspect-chatgpt-conversation.mjs <对话编号> [截图保存位置]
import { chromium } from "file:///F:/AiProject/AgentWatcher/node_modules/playwright-core/index.mjs";

const PROFILE = "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const [conversationId, shotPath = ""] = process.argv.slice(2);
if (!conversationId) {
  console.log("用法：node inspect-chatgpt-conversation.mjs <对话编号> [截图保存位置]");
  process.exit(2);
}
const log = (label, value) => console.log(label.padEnd(20, "　"), value);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;
const HEX32 = /\b[0-9a-f]{32}\b/g;
const mask = (text) => HEX32.replace(UUID.replace(String(text), "<uuid>"), "<32位>");

const context = await chromium.launchPersistentContext(PROFILE, { executablePath: CHROME, headless: process.env.PROBE_HEADLESS === "1", viewport: null });
const page = context.pages()[0] || (await context.newPage());
try {
  await page.goto("https://chatgpt.com/", { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(4000);

  // ① 这个登录下有哪些账号（只打印编号前四位）、当前用哪一个
  const accounts = await page.evaluate(async () => {
    try {
      const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
      if (!session.accessToken) return { 结果: "没登录" };
      const headers = { Authorization: `Bearer ${session.accessToken}` };
      const check = await (await fetch("/backend-api/accounts/check/v4-2023-04-27", { credentials: "include", headers })).json();
      const list = Object.values(check.accounts || {}).map((a) => ({ id: String(a.account_id || ""), active: a.is_default || a.is_active }));
      const me = await (await fetch("/backend-api/me", { credentials: "include", headers })).json();
      return {
        结果: "好了",
        账号前四位: list.map((a) => a.id.slice(0, 4) + "…"),
        标为默认的: list.filter((a) => a.active).map((a) => a.id.slice(0, 4) + "…"),
        "「我」接口里的编号前四位": String(me.account_id || "").slice(0, 4) + "…",
        登录方式: session.authProvider || "没有",
      };
    } catch (error) {
      return { 出错: String(error).slice(0, 80) };
    }
  });
  log("① 账号", JSON.stringify(accounts));

  // ② 对话数据的结构
  const shape = await page.evaluate(async (id) => {
    try {
      const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
      const started = performance.now();
      const response = await fetch(`/backend-api/conversation/${id}`, { credentials: "include", headers: { Authorization: `Bearer ${session.accessToken}` } });
      const text = await response.text();
      const elapsed = Math.round(performance.now() - started);
      if (response.status !== 200) return { 状态: response.status, 字节数: text.length };
      const data = JSON.parse(text);
      const out = { 状态: response.status, 字节数: text.length, 用时毫秒: elapsed, 顶层字段: Object.keys(data) };
      out.顶层短值 = {};
      for (const [key, value] of Object.entries(data)) {
        if (["title", "safe_urls", "mapping", "moderation_results", "response_asset_pointer_with_summary", "input_audio_asset_pointer"].includes(key)) continue;
        if (value === null || ["string", "number", "boolean"].includes(typeof value)) {
          if (typeof value !== "string" || value.length <= 60) out.顶层短值[key] = value;
        } else if (Array.isArray(value)) {
          out.顶层短值[key] = `数组[${value.length}]`;
        }
      }
      const nodes = Object.values(data.mapping || {});
      const roles = {};
      const metadataKeys = {};
      const contentTypes = {};
      const messageTypes = {};
      const channels = {};
      const partTypes = {};
      const authorExtras = {};
      let textChars = { user: 0, assistant: 0, tool: 0, system: 0 };
      let withToolCalls = 0;
      let withAttachments = 0;
      let withAggregations = 0;
      let leaf = 0;
      for (const node of nodes) {
        if (node.children?.length === 0) leaf += 1;
        const message = node.message;
        if (!message) continue;
        const role = message.author?.role || "?";
        roles[role] = (roles[role] || 0) + 1;
        for (const key of Object.keys(message.metadata || {})) metadataKeys[key] = (metadataKeys[key] || 0) + 1;
        const contentType = message.content?.content_type || "没有";
        contentTypes[`${role}:${contentType}`] = (contentTypes[`${role}:${contentType}`] || 0) + 1;
        messageTypes[`${role}:${message.metadata?.message_type || "没有"}`] = (messageTypes[`${role}:${message.metadata?.message_type || "没有"}`] || 0) + 1;
        channels[`${role}:${message.channel || "没有"}`] = (channels[`${role}:${message.channel || "没有"}`] || 0) + 1;
        if (message.metadata?.tool_calls) withToolCalls += 1;
        if (message.metadata?.attachments?.length) withAttachments += 1;
        if (message.metadata?.aggregations?.length) withAggregations += 1;
        for (const extra of Object.keys(message.author?.metadata || {})) authorExtras[extra] = (authorExtras[extra] || 0) + 1;
        for (const part of Array.isArray(message.content?.parts) ? message.content.parts : []) {
          const type = typeof part === "string" ? "string" : part?.content_type || typeof part;
          partTypes[`${role}:${type}`] = (partTypes[`${role}:${type}`] || 0) + 1;
          if (typeof part === "string" && textChars[role] !== undefined) textChars[role] += part.length;
        }
      }
      out.按角色 = roles;
      out.正文按角色字数 = textChars;
      out.内容类型 = contentTypes;
      out.消息类型 = messageTypes;
      out.频道 = channels;
      out.片段类型 = partTypes;
      out.带工具调用的消息 = withToolCalls;
      out.带附件的消息 = withAttachments;
      out.带聚合引用的消息 = withAggregations;
      out.叶子节点 = leaf;
      out.消息上的元数据字段 = Object.keys(metadataKeys).sort();
      out.作者元数据字段 = Object.keys(authorExtras).sort();
      out.正文里的关键字出现次数 = {
        "沙盒文件(sandbox:)": (text.match(/sandbox:/g) || []).length,
        "文件编号(file-)": (text.match(/file-[A-Za-z0-9-]{8,}/g) || []).length,
        "下载地址(estuary)": (text.match(/estuary\/content/g) || []).length,
        "飞书(feishu|lark)": (text.match(/feishu|larksuite|\/lark\//gi) || []).length,
        "网页地址(https://)": (text.match(/https?:\/\//g) || []).length,
      };
      // 附件、文件这类结构藏在哪些字段下：只列字段路径和条数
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
        if (typeof value === "string" && /\.(html|md|pdf|zip|png|docx|xlsx)\b/i.test(value) && value.length < 400) {
          const where = path.replace(/mapping\.[0-9a-f-]{36}/, "mapping.<节点>").replace(/\[\]/g, "");
          fileish[where] = (fileish[where] || 0) + 1;
        }
      };
      walk(data, "");
      out.带文件扩展名的字符串出现在 = Object.entries(fileish).sort((a, b) => b[1] - a[1]).slice(0, 12);
      return out;
    } catch (error) {
      return { 出错: String(error).slice(0, 100) };
    }
  }, conversationId);
  for (const [key, value] of Object.entries(shape)) log("② " + key, typeof value === "string" ? mask(value) : JSON.stringify(value));

  // ③ 网页怎么显示这条对话
  await page.goto(`https://chatgpt.com/c/${conversationId}`, { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(9000);
  const view = await page.evaluate(() => {
    const main = document.querySelector("main") || document.body;
    const text = (main.innerText || "").replace(/\s+/g, " ");
    return {
      网页地址: location.pathname.replace(/[0-9a-f-]{36}/, "<编号>"),
      标题长度: document.title.length,
      主区域文字字数: text.length,
      消息块数_按角色属性: document.querySelectorAll("[data-message-author-role]").length,
      消息块数_按article: document.querySelectorAll("article").length,
      主区域开头: text.slice(0, 150),
      像是报错页: /not found|找不到|不存在|无权|doesn't exist|error/i.test(text.slice(0, 600)),
    };
  });
  log("③ 网页", JSON.stringify(view));
  if (shotPath) {
    await page.screenshot({ path: shotPath, fullPage: false });
    log("③ 截图", shotPath);
  }

  // ④ 账号下的 Dot 清单和对话列表接口（只看条数和字段名）
  const lists = await page.evaluate(async () => {
    try {
      const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
      const headers = { Authorization: `Bearer ${session.accessToken}` };
      const dots = await (await fetch("/backend-api/tbo", { credentials: "include", headers })).json();
      const items = Array.isArray(dots.items) ? dots.items : [];
      const conv = await fetch("/backend-api/conversations?offset=0&limit=28&order=updated", { credentials: "include", headers });
      const convText = await conv.text();
      let convData = null;
      try {
        convData = JSON.parse(convText);
      } catch {
        convData = null;
      }
      return {
        Dot数: items.length,
        Dot字段: items[0] ? Object.keys(items[0]).sort() : [],
        Dot概况: items.slice(0, 6).map((d) => ({ 主: Boolean(d.is_primary), 暂停: Boolean(d.is_paused), 有房间编号: Boolean(d.messaging_room_id), 有根线程编号: Boolean(d.active_root_thread_id), 状态: d.status })),
        对话列表状态: conv.status,
        对话列表总数字段: convData?.total ?? "没有",
        对话列表条数: Array.isArray(convData?.items) ? convData.items.length : "不认识的结构",
        对话列表单条字段: convData?.items?.[0] ? Object.keys(convData.items[0]).sort() : [],
      };
    } catch (error) {
      return { 出错: String(error).slice(0, 100) };
    }
  });
  for (const [key, value] of Object.entries(lists)) log("④ " + key, JSON.stringify(value));
} catch (error) {
  log("出错", String(error).slice(0, 220));
} finally {
  await context.close();
}
