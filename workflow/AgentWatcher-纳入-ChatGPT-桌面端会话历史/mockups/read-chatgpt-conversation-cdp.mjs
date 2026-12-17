// 原型：不用任何自动化库，只用 Chrome 的调试协议读一条 ChatGPT 对话。产品里用 Rust 实现时走的就是这条路线。
// 只发 GET 请求；不打印正文，只打印各步耗时和读到的条数。
// 用法：node read-chatgpt-conversation-cdp.mjs <对话编号> [可见窗口]
import { spawn } from "node:child_process";
import net from "node:net";
import fs from "node:fs";

// 两个环境变量开关：PROBE_PROFILE 换一个登录档；PROBE_LANDING=robots 换一个更轻的落地页，用来量「检查登录」要多久
const PROFILE = process.env.PROBE_PROFILE || "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const LANDING = process.env.PROBE_LANDING === "robots" ? "https://chatgpt.com/robots.txt" : "https://chatgpt.com/";
fs.mkdirSync(PROFILE, { recursive: true });
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const [conversationId, visible = ""] = process.argv.slice(2);
if (!conversationId) {
  console.log("用法：node read-chatgpt-conversation-cdp.mjs <对话编号> [可见窗口]");
  process.exit(2);
}
if (fs.existsSync(PROFILE + "\\lockfile")) {
  console.log("登录档正被别的 Chrome 窗口占着，这次不读");
  process.exit(3);
}
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const freePort = () =>
  new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
const stamp = (label, since) => `${label.padEnd(14, "　")} ${String(Date.now() - since).padStart(6)} 毫秒`;

const t0 = Date.now();
const port = await freePort();
const headful = visible === "可见窗口";
const args = [`--remote-debugging-port=${port}`, `--user-data-dir=${PROFILE}`, "--no-first-run", "--no-default-browser-check", ...(headful ? [] : ["--headless=new"]), "about:blank"];
const child = spawn(CHROME, args, { stdio: "ignore" });
let exited = false;
child.on("exit", () => {
  exited = true;
});
const timeline = [];
const mark = (label) => timeline.push(stamp(label, t0));
let socket = null;
let version = null;
try {
  // ① 等调试端口就绪
  for (let i = 0; i < 100 && !version; i += 1) {
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (response.ok) version = await response.json();
    } catch {
      /* 端口还没开 */
    }
    if (!version) await sleep(200);
  }
  if (!version) throw new Error("调试端口 20 秒内没有就绪");
  mark("调试端口就绪");

  // ② 开一个标签页停在 ChatGPT 首页
  const created = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: "PUT" });
  const target = await created.json();
  socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve, { once: true });
    socket.addEventListener("error", reject, { once: true });
  });
  let sequence = 0;
  const pending = new Map();
  socket.addEventListener("message", (event) => {
    const data = JSON.parse(event.data);
    if (data.id && pending.has(data.id)) {
      pending.get(data.id)(data);
      pending.delete(data.id);
    }
  });
  const send = (method, params = {}) =>
    new Promise((resolve) => {
      const id = (sequence += 1);
      pending.set(id, resolve);
      socket.send(JSON.stringify({ id, method, params }));
    });
  mark("标签页已开");

  // ③ 让网页自己带着登录去取对话；令牌不出网页，只把统计带出来
  await send("Page.navigate", { url: LANDING });
  for (let i = 0; i < 150; i += 1) {
    const state = await send("Runtime.evaluate", { expression: "document.readyState", returnByValue: true });
    if (state.result?.result?.value === "complete") break;
    await sleep(200);
  }
  mark("首页加载完");
  const read = await send("Runtime.evaluate", {
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      try {
        const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
        if (!session.accessToken) return { 登录: false };
        const started = performance.now();
        const response = await fetch("/backend-api/conversation/${conversationId}", { credentials: "include", headers: { Authorization: "Bearer " + session.accessToken } });
        const text = await response.text();
        if (response.status !== 200) return { 登录: true, 状态: response.status };
        const data = JSON.parse(text);
        const nodes = Object.values(data.mapping || {});
        const roles = {};
        let reports = 0;
        let reportChars = 0;
        for (const node of nodes) {
          const message = node.message;
          if (!message) continue;
          const role = message.author?.role || "?";
          roles[role] = (roles[role] || 0) + 1;
          const state = message.metadata?.chatgpt_sdk?.widget_state;
          if (typeof state === "string") {
            reports += 1;
            try {
              const parsed = JSON.parse(state);
              reportChars += (parsed.report_message?.content?.parts || []).reduce((sum, part) => sum + (typeof part === "string" ? part.length : 0), 0);
            } catch {
              /* 状态不是 JSON 就不计数 */
            }
          }
        }
        return { 登录: true, 状态: response.status, 字节数: text.length, 接口用时毫秒: Math.round(performance.now() - started), 有效期: session.expires, 按角色: roles, 早报份数: reports, 早报正文字数: reportChars };
      } catch (error) {
        return { 出错: String(error).slice(0, 80) };
      }
    })()`,
  });
  mark("对话读完");
  console.log(JSON.stringify(read.result?.result?.value ?? read, null, 1));
} catch (error) {
  console.log("出错:", String(error).slice(0, 200));
} finally {
  // ④ 收尾：先向浏览器本身发关闭命令，再确认进程退出、登录档解锁
  try {
    socket?.close();
  } catch {
    /* 连接已经不在了 */
  }
  if (version?.webSocketDebuggerUrl && !exited) {
    try {
      const browserSocket = new WebSocket(version.webSocketDebuggerUrl);
      await new Promise((resolve, reject) => {
        browserSocket.addEventListener("open", resolve, { once: true });
        browserSocket.addEventListener("error", reject, { once: true });
      });
      browserSocket.send(JSON.stringify({ id: 1, method: "Browser.close" }));
      await sleep(300);
      browserSocket.close();
    } catch {
      /* 浏览器已经自己退了 */
    }
  }
  mark("已发关闭命令");
  for (let i = 0; i < 50 && !exited; i += 1) {
    await sleep(200);
  }
  if (!exited) {
    child.kill();
    for (let i = 0; i < 25 && !exited; i += 1) await sleep(200);
  }
  mark("Chrome 已退出");
  for (const line of timeline) console.log(line);
  console.log("登录档已解锁:", !fs.existsSync(PROFILE + "\\lockfile"));
}