// 探针：借用 oracle 的浏览器登录档打开一条 ChatGPT 对话，看能读到什么。
// 只读：不发消息、不点任何发送按钮、只发 GET 请求；登录令牌只在网页内部用，不回传、不打印、不落盘。
//
// 用法：
//   node read-chatgpt-conversation.mjs --open-login
//       用 oracle 的登录档开一个普通 Chrome 窗口停在 ChatGPT 首页，给人登录用，开完就退出
//   node read-chatgpt-conversation.mjs [--wait=<分钟>] <对话编号> <账号编号前几位>
//       带上 --wait 时，先等那个登录档上的 Chrome 被人关掉，再做读取测试
import { spawn } from "node:child_process";
import fs from "node:fs";
import { chromium } from "file:///F:/AiProject/AgentWatcher/node_modules/playwright-core/index.mjs";

const PROFILE = "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const LOCK = PROFILE + "\\lockfile"; // Chrome 运行期间占着这个文件，退出时删掉
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const args = process.argv.slice(2);
const log = (label, value) => console.log(label.padEnd(22, "　"), value);
const stamp = (now) => new Date(now).toISOString().slice(11, 19);
const pathOnly = (url) => {
  try {
    return new URL(url).pathname;
  } catch {
    return String(url).slice(0, 60);
  }
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (args[0] === "--open-login") {
  const child = spawn(CHROME, [`--user-data-dir=${PROFILE}`, "--no-first-run", "--no-default-browser-check", "https://chatgpt.com/"], {
    detached: true,
    stdio: "ignore",
  });
  child.unref();
  log("开登录窗口", `已启动，进程号 ${child.pid}；登完请关掉这个 Chrome 窗口`);
  process.exit(0);
}

const waitArg = args.find((a) => a.startsWith("--wait="));
const positional = args.filter((a) => !a.startsWith("--"));
const [conversationId, accountHint = ""] = positional;
if (!conversationId) {
  console.log("用法：node read-chatgpt-conversation.mjs [--wait=<分钟>] <对话编号> <账号编号前几位>");
  process.exit(2);
}

if (waitArg) {
  const minutes = Number(waitArg.slice(7)) || 20;
  const deadline = Date.now() + minutes * 60000;
  let seen = fs.existsSync(LOCK);
  let heartbeat = Date.now();
  log("等人登录", `最多等 ${minutes} 分钟；登录档现在${seen ? "正被占用" : "空闲"}`);
  while (Date.now() < deadline) {
    const busy = fs.existsSync(LOCK);
    seen = seen || busy;
    if (seen && !busy) break;
    if (Date.now() - heartbeat > 60000) {
      heartbeat = Date.now();
      log("还在等", `${stamp(Date.now())} UTC，登录档${busy ? "仍被占用" : "空闲但还没见到窗口被打开"}`);
    }
    await sleep(3000);
  }
  if (fs.existsSync(LOCK)) {
    log("等人登录", "等超时了，Chrome 窗口还开着，这次不测");
    process.exit(3);
  }
  log("等人登录", "窗口已关，开始测");
}

const summarize = (data) => {
  const nodes = Object.values(data?.mapping || {});
  const byRole = {};
  const partTypes = {};
  let textChars = 0;
  let attachments = 0;
  let earliest = Infinity;
  let latest = 0;
  for (const node of nodes) {
    const message = node.message;
    if (!message) continue;
    const role = message.author?.role || "?";
    byRole[role] = (byRole[role] || 0) + 1;
    for (const part of Array.isArray(message.content?.parts) ? message.content.parts : []) {
      const type = typeof part === "string" ? "text" : part?.content_type || typeof part;
      partTypes[type] = (partTypes[type] || 0) + 1;
      if (typeof part === "string") textChars += part.length;
    }
    attachments += message.metadata?.attachments?.length || 0;
    const seconds = message.create_time || 0;
    if (seconds > 0) {
      earliest = Math.min(earliest, seconds);
      latest = Math.max(latest, seconds);
    }
  }
  const when = (seconds) => (Number.isFinite(seconds) && seconds > 0 ? new Date(seconds * 1000).toISOString() : "无");
  return {
    顶层字段: Object.keys(data || {}).length,
    标题含早报: (data?.title || "").includes("早报"),
    节点数: nodes.length,
    有正文的消息数: nodes.filter((node) => node.message).length,
    按角色: byRole,
    片段类型: partTypes,
    文字总字数: textChars,
    附件数: attachments,
    最早一条: when(earliest),
    最后一条: when(latest),
    创建: when(data?.create_time),
    更新: when(data?.update_time),
    JSON字节数: JSON.stringify(data || {}).length,
  };
};

// 在网页内部带着页面自己的登录请求一次。令牌不出网页，只把状态和正文带出来
const inPageGet = (path) =>
  page.evaluate(
    async ({ path }) => {
      try {
        const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
        if (!session.accessToken) return { 状态: 0, 说明: "会话里没有访问令牌" };
        const response = await fetch(path, { credentials: "include", headers: { Authorization: `Bearer ${session.accessToken}` } });
        const text = await response.text();
        let data = null;
        try {
          data = JSON.parse(text);
        } catch {
          data = null;
        }
        return { 状态: response.status, 字节数: text.length, 数据: data };
      } catch (error) {
        return { 状态: -1, 说明: String(error).slice(0, 80) };
      }
    },
    { path },
  );

let page;
try {
  const context = await chromium.launchPersistentContext(PROFILE, { executablePath: CHROME, headless: false, viewport: null });
  page = context.pages()[0] || (await context.newPage());
  const seen = [];
  let captured = null;
  page.on("response", async (response) => {
    const path = pathOnly(response.url());
    if (!path.startsWith("/backend-api/") && !path.startsWith("/api/auth")) return;
    seen.push(`${response.request().method()} ${response.status()} ${path}`);
    if (path.startsWith("/backend-api/conversation/") && response.status() === 200) {
      try {
        captured = await response.json();
      } catch {
        captured = null;
      }
    }
  });

  await page.goto("https://chatgpt.com/", { waitUntil: "domcontentloaded", timeout: 60000 });
  await sleep(5000);
  const session = await page.evaluate(async () => {
    try {
      const response = await fetch("/api/auth/session", { credentials: "include" });
      if (!response.ok) return { 接口状态: response.status };
      const data = await response.json();
      return { 接口状态: response.status, 有用户: Boolean(data.user), 有访问令牌: Boolean(data.accessToken), 过期时间: data.expires || "没有", 字段名: Object.keys(data) };
    } catch (error) {
      return { 出错: String(error).slice(0, 80) };
    }
  });
  log("① 登录态", JSON.stringify(session));
  log("① 首页地址", await page.evaluate(() => location.pathname));

  const me = await inPageGet("/backend-api/me");
  log("① 账号接口", me.状态 === 200 ? "200，已登录" : `状态 ${me.状态 || ""} ${me.说明 || ""}`);
  if (me.状态 !== 200) {
    await context.close();
    process.exit(4);
  }
  const accounts = await inPageGet("/backend-api/accounts/check/v4-2023-04-27");
  const accountInfo = await page.evaluate(async ({ raw, hint }) => {
    try {
      const data = JSON.parse(raw);
      const list = data.accounts ? Object.values(data.accounts).map((a) => String(a.account_id || "")) : [];
      return { 账号数: list.length, 含指定账号: hint ? list.some((id) => id.startsWith(hint)) : "没给前缀" };
    } catch {
      return { 解析: "失败" };
    }
  }, { raw: JSON.stringify(accounts.数据 || {}), hint: accountHint });
  log("① 这个登录下有哪些账号", JSON.stringify(accountInfo));

  captured = null;
  seen.length = 0;
  await page.goto(`https://chatgpt.com/c/${conversationId}`, { waitUntil: "domcontentloaded", timeout: 60000 });
  for (let i = 0; i < 30 && !captured && !(await page.url()).includes("/auth/"); i += 1) await sleep(1000);
  await sleep(5000);
  const dom = await page.evaluate(() => ({
    网页地址: location.pathname,
    对话轮数: document.querySelectorAll('[data-testid^="conversation-turn"]').length,
    用户消息数: document.querySelectorAll('[data-message-author-role="user"]').length,
    模型消息数: document.querySelectorAll('[data-message-author-role="assistant"]').length,
    可见文字字数: document.body.innerText.length,
  }));
  log("② 网页", JSON.stringify(dom));
  log("② 页面请求过的接口", JSON.stringify([...new Set(seen)].slice(0, 24)));
  log("② 页面自己取回的对话", captured ? JSON.stringify(summarize(captured)) : "没有抓到对话接口的响应");
  if (captured) log("② 对话数据的顶层字段", JSON.stringify(Object.keys(captured)));

  const fetched = await inPageGet(`/backend-api/conversation/${conversationId}`);
  log("③ 另外请求一次", fetched.状态 === 200 ? `200，${fetched.字节数} 字节` : `状态 ${fetched.状态 || ""} ${fetched.说明 || ""}`);
  if (fetched.状态 === 200) log("③ 内容统计", JSON.stringify(summarize(fetched.数据)));

  const owner = await inPageGet(`/backend-api/tbo/by-thread/${conversationId}`);
  log("④ 这条对话属于哪个 Dot", JSON.stringify({ 状态: owner.状态, 字节数: owner.字节数, 字段: owner.数据 && typeof owner.数据 === "object" ? Object.keys(owner.数据) : typeof owner.数据 }));
  const dots = await inPageGet("/backend-api/tbo");
  const dotsList = Array.isArray(dots.数据) ? dots.数据 : dots.数据?.dots || dots.数据?.tbos || null;
  log("④ 账号下的 Dot 清单", JSON.stringify({ 状态: dots.状态, 字段: dots.数据 && typeof dots.数据 === "object" && !Array.isArray(dots.数据) ? Object.keys(dots.数据) : typeof dots.数据, 条数: Array.isArray(dotsList) ? dotsList.length : "不认识的结构", 单条字段: Array.isArray(dotsList) && dotsList[0] ? Object.keys(dotsList[0]).slice(0, 20) : [] }));
  if (Array.isArray(dotsList) && dotsList[0]) {
    for (const [index, dot] of dotsList.slice(0, 5).entries()) {
      log(`④ Dot ${index + 1}`, JSON.stringify({ 有名字: Boolean(dot.display_name || dot.name), 主Dot: dot.is_primary, 暂停: dot.is_paused, 有房间编号: Boolean(dot.messaging_room_id), 有根线程编号: Boolean(dot.active_root_thread_id) }));
    }
  }
  await context.close();
} catch (error) {
  log("出错", String(error).slice(0, 220));
  try {
    await page?.context().close();
  } catch {
    /* 窗口已经不在了 */
  }
  process.exit(1);
}
