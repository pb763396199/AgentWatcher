// 探针：量一条 ChatGPT 对话的消息树形状，给解析规则定依据。
// 只发 GET 请求；不打印任何正文、标题、编号，只打印条数、字段名和类型。
// 要回答的：从 current_node 沿 parent 走到根，链上有多少条消息；一轮里的思考、代码、工具结果
// 是首尾相接还是并列的兄弟节点；链外还有多少；早报（widget_state）在不在链上。
// 用法：node inspect-chatgpt-branch-chain.mjs <对话编号>
import { spawn } from "node:child_process";
import net from "node:net";
import fs from "node:fs";

const PROFILE = process.env.PROBE_PROFILE || "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const LANDING = "https://chatgpt.com/robots.txt";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const conversationId = process.argv[2];
if (!conversationId || !/^[A-Za-z0-9-]{8,64}$/.test(conversationId)) {
  console.log("用法：node inspect-chatgpt-branch-chain.mjs <对话编号>");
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

const port = await freePort();
const args = [`--remote-debugging-port=${port}`, `--user-data-dir=${PROFILE}`, "--headless=new", "--no-first-run", "--no-default-browser-check", "about:blank"];
const child = spawn(CHROME, args, { stdio: "ignore" });
let exited = false;
child.on("exit", () => {
  exited = true;
});
let socket = null;
let version = null;
try {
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
  await send("Page.navigate", { url: LANDING });
  for (let i = 0; i < 150; i += 1) {
    const state = await send("Runtime.evaluate", { expression: "document.readyState", returnByValue: true });
    if (state.result?.result?.value === "complete") break;
    await sleep(200);
  }
  const read = await send("Runtime.evaluate", {
    awaitPromise: true,
    returnByValue: true,
    expression: `(async () => {
      try {
        const session = await (await fetch("/api/auth/session", { credentials: "include" })).json();
        if (!session.accessToken) return { 登录: false };
        const response = await fetch("/backend-api/conversation/${conversationId}", { credentials: "include", headers: { Authorization: "Bearer " + session.accessToken } });
        if (response.status !== 200) return { 登录: true, 状态: response.status };
        const text = await response.text();
        const data = JSON.parse(text);
        const mapping = data.mapping || {};
        const nodes = Object.values(mapping);
        const chain = [];
        const chainIds = new Set();
        let cursor = mapping[data.current_node];
        let guard = 0;
        while (cursor && guard < nodes.length + 2) {
          guard += 1;
          chain.push(cursor);
          chainIds.add(cursor.id);
          cursor = cursor.parent ? mapping[cursor.parent] : undefined;
        }
        chain.reverse();
        const label = (m) => (m?.author?.role || "?") + ":" + (m?.content?.content_type || "没有");
        const inChain = {};
        const outChain = {};
        let messageNodes = 0;
        let inChainMessages = 0;
        let widgetsIn = 0;
        let widgetsOut = 0;
        let objectParts = 0;
        for (const node of nodes) {
          const m = node.message;
          if (!m) continue;
          messageNodes += 1;
          const on = chainIds.has(node.id);
          const bucket = on ? inChain : outChain;
          bucket[label(m)] = (bucket[label(m)] || 0) + 1;
          if ((m.content?.parts || []).some((part) => part && typeof part === "object")) objectParts += 1;
          if (m.metadata?.chatgpt_sdk?.widget_state) {
            if (on) widgetsIn += 1;
            else widgetsOut += 1;
          }
          if (on) inChainMessages += 1;
        }
        let branchPoints = 0;
        const branchDepths = [];
        chain.forEach((node, depth) => {
          if ((node.children || []).length > 1) {
            branchPoints += 1;
            branchDepths.push(depth);
          }
        });
        let outWithParentOnChain = 0;
        let outOrphans = 0;
        for (const node of nodes) {
          if (!node.message || chainIds.has(node.id)) continue;
          if (node.parent && chainIds.has(node.parent)) outWithParentOnChain += 1;
          else outOrphans += 1;
        }
        const keysOf = (value) => (value && typeof value === "object" && !Array.isArray(value) ? Object.keys(value).sort() : null);
        const itemShape = (value) => {
          if (!value || typeof value !== "object") return typeof value;
          if (Array.isArray(value)) return "数组" + value.length + (value.length && typeof value[0] === "object" ? ":" + Object.keys(value[0]).sort().join(",") : "");
          return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, Array.isArray(item) ? "数组" + item.length : typeof item]));
        };
        const firstWith = (predicate, pick) => {
          for (const node of nodes) {
            const m = node.message;
            if (m && predicate(m)) return pick(m);
          }
          return null;
        };
        const messageKeys = firstWith(() => true, (m) => keysOf(m));
        const thoughts = firstWith((m) => m.content?.content_type === "thoughts", (m) => ({ content: keysOf(m.content), item: itemShape(m.content.thoughts?.[0]) }));
        const recaps = firstWith((m) => m.content?.content_type === "reasoning_recap", (m) => ({ content: keysOf(m.content), item: itemShape(m.content.recaps?.[0]) }));
        const code = firstWith((m) => m.content?.content_type === "code" && m.author?.role === "assistant", (m) => {
          let parsedKeys = null;
          try {
            parsedKeys = keysOf(JSON.parse(m.content.text));
          } catch {
            /* 代码正文不是 JSON */
          }
          return { content: keysOf(m.content), textIsJsonWithKeys: parsedKeys };
        });
        const toolCode = firstWith((m) => m.content?.content_type === "code" && m.author?.role === "tool", (m) => ({ content: keysOf(m.content) }));
        const assistantText = firstWith((m) => m.content?.content_type === "text" && m.author?.role === "assistant", (m) => ({ message: keysOf(m), content: keysOf(m.content), channel: m.channel, partTypes: (m.content.parts || []).map((part) => typeof part) }));
        const channels = {};
        for (const node of nodes) {
          const m = node.message;
          if (!m || m.author?.role !== "assistant") continue;
          const key = (m.content?.content_type || "没有") + "/" + String(m.channel);
          channels[key] = (channels[key] || 0) + 1;
        }
        const userMessage = firstWith((m) => m.author?.role === "user", (m) => ({ message: keysOf(m), content: keysOf(m.content), partTypes: (m.content.parts || []).map((part) => typeof part) }));
        const widgetMessage = firstWith((m) => m.metadata?.chatgpt_sdk?.widget_state, (m) => ({ sdk: keysOf(m.metadata.chatgpt_sdk), content: keysOf(m.content), contentType: m.content?.content_type }));
        const moderation = (data.moderation_results || []).map((item) => keysOf(item));
        let widgetShape = null;
        for (const node of nodes) {
          const raw = node.message?.metadata?.chatgpt_sdk?.widget_state;
          if (typeof raw !== "string") continue;
          try {
            const widget = JSON.parse(raw);
            const groups = widget.report_message?.metadata?.search_result_groups;
            widgetShape = {
              top: keysOf(widget),
              plan: keysOf(widget.plan),
              step: itemShape(widget.plan?.steps?.[0]),
              report: keysOf(widget.report_message),
              reportContent: keysOf(widget.report_message?.content),
              reportMetadata: keysOf(widget.report_message?.metadata),
              group: keysOf(groups?.[0]),
              entry: keysOf(groups?.[0]?.entries?.[0]),
            };
            break;
          } catch {
            /* 状态不是 JSON */
          }
        }
        const roles = {};
        for (const node of nodes) {
          const role = node.message?.author?.role;
          roles[role || "（无消息）"] = (roles[role || "（无消息）"] || 0) + 1;
        }
        return {
          登录: true,
          字节数: text.length,
          节点数: nodes.length,
          有消息的节点: messageNodes,
          角色: roles,
          当前节点在表里: Boolean(mapping[data.current_node]),
          链上节点数: chain.length,
          链上消息数: inChainMessages,
          链外消息数: messageNodes - inChainMessages,
          链上分叉点: branchPoints,
          分叉所在深度: branchDepths.slice(0, 12),
          链外且父节点在链上: outWithParentOnChain,
          链外孤儿: outOrphans,
          链上按类型: inChain,
          链外按类型: outChain,
          早报在链上: widgetsIn,
          早报在链外: widgetsOut,
          正文片段是对象的消息数: objectParts,
          模型消息的频道: channels,
          字段: { messageKeys, thoughts, recaps, code, toolCode, assistantText, userMessage, widgetMessage, moderation, widgetShape },
        };
      } catch (error) {
        return { 出错: String(error).slice(0, 120) };
      }
    })()`,
  });
  console.log(JSON.stringify(read.result?.result?.value ?? read, null, 1));
} catch (error) {
  console.log("出错:", String(error).slice(0, 200));
} finally {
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
  for (let i = 0; i < 50 && !exited; i += 1) await sleep(200);
  if (!exited) child.kill();
  for (let i = 0; i < 25 && !exited; i += 1) await sleep(200);
  console.log("Chrome 已退出:", exited, "| 登录档已解锁:", !fs.existsSync(PROFILE + "\\lockfile"));
}
