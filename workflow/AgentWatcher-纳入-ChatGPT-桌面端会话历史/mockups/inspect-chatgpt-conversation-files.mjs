// 附件检查：HTML 小组件的指针长什么样、网页实际从哪个地址把它取回来；被安全审核标记的那条消息正文还在不在。
// 只发 GET 请求；不打印正文，只打印地址形状、状态码、字节数。
// 用法：node inspect-chatgpt-conversation-files.mjs <对话编号>
import { chromium } from "file:///F:/AiProject/AgentWatcher/node_modules/playwright-core/index.mjs";

const PROFILE = "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const conversationId = process.argv[2];
if (!conversationId) {
  console.log("用法：node inspect-chatgpt-conversation-files.mjs <对话编号>");
  process.exit(2);
}
const log = (label, value) => console.log(label.padEnd(20, "　"), value);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const shape = (text) => String(text)
  .replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<uuid>")
  .replace(/[0-9a-f]{32,}/g, "<hex>")
  .replace(/[A-Za-z0-9_-]{40,}/g, "<长串>")
  .replace(/\d{6,}/g, "<数字>");

const context = await chromium.launchPersistentContext(PROFILE, { executablePath: CHROME, headless: false, viewport: null });
const page = context.pages()[0] || (await context.newPage());
const requests = new Set();
page.on("request", (request) => {
  const url = request.url();
  if (!/estuary|\/apps\/|widget|template|\.html|aip\/|files\//i.test(url)) return;
  let path = url;
  try {
    const parsed = new URL(url);
    path = parsed.host + parsed.pathname + ([...parsed.searchParams.keys()].length ? "?" + [...parsed.searchParams.keys()].join("&") : "");
  } catch {
    path = url.slice(0, 80);
  }
  requests.add(shape(path));
});
try {
  await page.goto("https://chatgpt.com/", { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(4000);
  const result = await page.evaluate(async (id) => {
    const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
    const headers = { Authorization: `Bearer ${session.accessToken}` };
    const data = await (await fetch(`/backend-api/conversation/${id}`, { credentials: "include", headers })).json();
    const out = {};
    const nodes = Object.values(data.mapping || {});
    // ① 指针的样子和它挂在哪类消息上
    const pointers = [];
    const sdkKeys = new Set();
    const byType = {};
    for (const node of nodes) {
      const sdk = node.message?.metadata?.chatgpt_sdk;
      if (!sdk) continue;
      Object.keys(sdk).forEach((key) => sdkKeys.add(key));
      if (sdk.html_asset_pointer) {
        pointers.push(sdk.html_asset_pointer);
        const role = node.message.author?.role;
        const type = node.message.content?.content_type;
        byType[`${role}:${type}`] = (byType[`${role}:${type}`] || 0) + 1;
      }
    }
    out.带指针的消息数 = pointers.length;
    out.挂在哪类消息上 = byType;
    out.chatgpt_sdk字段 = [...sdkKeys].sort();
    out.指针形状 = [...new Set(pointers.map((p) => p.replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<uuid>").replace(/[0-9a-f]{32,}/g, "<hex>").replace(/[A-Za-z0-9_-]{40,}/g, "<长串>").replace(/\d{6,}/g, "<数字>")))];
    // ② 被审核标记的消息
    const flagged = [];
    for (const item of data.moderation_results || []) {
      const node = data.mapping?.[item.message_id];
      const message = node?.message;
      flagged.push({
        拦截: item.blocked,
        标记: item.flagged,
        停用整条对话: item.should_disable_conversation,
        找得到这条消息: Boolean(message),
        角色: message?.author?.role,
        内容类型: message?.content?.content_type,
        日期: message?.create_time ? new Date(message.create_time * 1000).toISOString().slice(0, 10) : "",
        文字字数: (message?.content?.parts || []).reduce((sum, part) => sum + (typeof part === "string" ? part.length : 0), 0),
        带HTML指针: Boolean(message?.metadata?.chatgpt_sdk?.html_asset_pointer),
      });
    }
    out.审核结果 = flagged;
    // ③ 按两种常见的写法去取一次 HTML
    const pointer = pointers[pointers.length - 1];
    out.取HTML = [];
    if (pointer) {
      const tries = [];
      if (/^https?:\/\//.test(pointer)) tries.push({ 写法: "指针本身就是网址", url: pointer });
      tries.push({ 写法: "estuary/content?id=去掉协议头的指针", url: "/backend-api/estuary/content?id=" + encodeURIComponent(pointer.replace(/^[a-z-]+:\/\//, "")) });
      tries.push({ 写法: "把指针当相对地址", url: pointer.startsWith("/") ? pointer : "/backend-api/" + pointer.replace(/^[a-z-]+:\/\//, "") });
      for (const attempt of tries) {
        try {
          const response = await fetch(attempt.url, { credentials: "include", headers });
          const text = await response.text();
          out.取HTML.push({ 写法: attempt.写法, 状态: response.status, 字节数: text.length, 类型: (response.headers.get("content-type") || "").slice(0, 40), 像HTML: /<html|<!doctype/i.test(text.slice(0, 300)), 像JSON: /^\s*[{[]/.test(text) });
        } catch (error) {
          out.取HTML.push({ 写法: attempt.写法, 出错: String(error).slice(0, 60) });
        }
      }
    }
    return out;
  }, conversationId);
  for (const [key, value] of Object.entries(result)) log(key, JSON.stringify(value));

  // ④ 网页渲染这条对话时，实际去哪些地址取了小组件或文件
  await page.goto(`https://chatgpt.com/c/${conversationId}`, { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(8000);
  await page.mouse.move(900, 400);
  for (let i = 0; i <14; i += 1) {
    await page.mouse.wheel(0, -2400);
    await sleep(700);
  }
  await sleep(3000);
  log("④ 页面取文件类地址", JSON.stringify([...requests].slice(0, 20)));
} catch (error) {
  log("出错", String(error).slice(0, 220));
} finally {
  await context.close();
}
