// 探针：量一条 ChatGPT 对话里各类消息的字段形状和长度，给解析规则定依据。
// 只发 GET 请求；不打印任何正文、标题、编号，只打印字段名、类型、取值个数和长度。
// 用法：node inspect-chatgpt-field-shapes.mjs <对话编号>
import { spawn } from "node:child_process";
import net from "node:net";
import fs from "node:fs";

const PROFILE = process.env.PROBE_PROFILE || "C:\\Users\\YUMEI\\.oracle\\browser-profile";
const LANDING = "https://chatgpt.com/robots.txt";
const CHROME = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
const conversationId = process.argv[2];
if (!conversationId || !/^[A-Za-z0-9-]{8,64}$/.test(conversationId)) {
  console.log("用法：node inspect-chatgpt-field-shapes.mjs <对话编号>");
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
        const data = await response.json();
        const mapping = data.mapping || {};
        const nodes = Object.values(mapping);
        const messages = nodes.map((node) => node.message).filter(Boolean);
        const typeOf = (value) => (Array.isArray(value) ? "数组" : value === null ? "空" : typeof value);
        const shape = (value, depth) => {
          const level = depth || 0;
          if (value === null || value === undefined) return "空";
          if (Array.isArray(value)) {
            const inner = value.length && level < 2 ? "<" + shape(value[0], level + 1) + ">" : "";
            return "数组" + value.length + inner;
          }
          if (typeof value === "object") {
            if (level >= 2) return "{…}";
            return "{" + Object.entries(value).map(([key, item]) => key + ":" + shape(item, level + 1)).join(",") + "}";
          }
          return typeof value;
        };
        const stats = (values) => ({
          条数: values.length,
          最短: values.length ? Math.min.apply(null, values) : null,
          最长: values.length ? Math.max.apply(null, values) : null,
        });
        const unique = (values) => Array.from(new Set(values));
        const recaps = messages.filter((m) => m.content?.content_type === "reasoning_recap");
        const thoughts = messages.filter((m) => m.content?.content_type === "thoughts");
        const codeAssistant = messages.filter((m) => m.content?.content_type === "code" && m.author?.role === "assistant");
        const tools = messages.filter((m) => m.author?.role === "tool");
        const users = messages.filter((m) => m.author?.role === "user");
        const assistantText = messages.filter((m) => m.author?.role === "assistant" && m.content?.content_type === "text");
        const widgets = messages.filter((m) => typeof m.metadata?.chatgpt_sdk?.widget_state === "string");
        const parsed = widgets.map((m) => JSON.parse(m.metadata.chatgpt_sdk.widget_state));
        const partsCount = (list) => list.reduce((acc, m) => {
          const key = String((m || []).length);
          acc[key] = (acc[key] || 0) + 1;
          return acc;
        }, {});
        const moderation = (data.moderation_results || []).map((item) => {
          const node = mapping[item.message_id];
          const target = node?.message;
          return {
            blocked: item.blocked,
            flagged: item.flagged,
            should_disable_conversation: item.should_disable_conversation,
            找得到消息: Boolean(target),
            角色: target?.author?.role,
            类型: target?.content?.content_type,
            正文字数: (target?.content?.parts || []).reduce((sum, part) => sum + (typeof part === "string" ? part.length : 0), 0),
          };
        });
        const argsShapes = unique(codeAssistant.map((m) => {
          try {
            return shape(JSON.parse(m.content.text).args);
          } catch {
            return "解析不了";
          }
        }));
        const pathTypes = unique(codeAssistant.map((m) => {
          try {
            return typeOf(JSON.parse(m.content.text).path);
          } catch {
            return "解析不了";
          }
        }));
        const sourceCounts = parsed.map((widget) =>
          (widget.report_message?.metadata?.search_result_groups || []).reduce((inner, group) => inner + (group.entries || []).length, 0));
        return {
          登录: true,
          推理概要: {
            条数: recaps.length,
            content字段形状: unique(recaps.map((m) => shape(m.content.content))),
            长度: stats(recaps.map((m) => (typeof m.content.content === "string" ? m.content.content.length : JSON.stringify(m.content.content).length))),
          },
          思考摘要: {
            条数: thoughts.length,
            每条里有几个thoughts: unique(thoughts.map((m) => String((m.content.thoughts || []).length))),
            summary长度: stats(thoughts.flatMap((m) => (m.content.thoughts || []).map((item) => String(item.summary ?? "").length))),
            content长度: stats(thoughts.flatMap((m) => (m.content.thoughts || []).map((item) => String(item.content ?? "").length))),
            finished取值: unique(thoughts.flatMap((m) => (m.content.thoughts || []).map((item) => String(item.finished)))),
          },
          模型的代码消息: {
            条数: codeAssistant.length,
            language取值: unique(codeAssistant.map((m) => String(m.content.language))),
            response_format_name取值: unique(codeAssistant.map((m) => String(m.content.response_format_name))),
            args形状: argsShapes,
            path类型: pathTypes,
            text长度: stats(codeAssistant.map((m) => String(m.content.text ?? "").length)),
          },
          工具结果: {
            条数: tools.length,
            language取值: unique(tools.map((m) => String(m.content.language))),
            response_format_name取值: unique(tools.map((m) => String(m.content.response_format_name))),
            text长度: stats(tools.map((m) => String(m.content.text ?? "").length)),
            text和widget_state一样的条数: tools.filter((m) => m.content.text === m.metadata?.chatgpt_sdk?.widget_state).length,
            带widget_state的条数: widgets.length,
          },
          用户消息: {
            条数: users.length,
            channel取值: unique(users.map((m) => String(m.channel))),
            每条parts数: unique(users.map((m) => String((m.content.parts || []).length))),
            字数: stats(users.map((m) => (m.content.parts || []).join("").length)),
          },
          模型最终回复: {
            条数: assistantText.length,
            parts数分布: partsCount(assistantText.map((m) => m.content.parts || [])),
            空正文的条数: assistantText.filter((m) => (m.content.parts || []).join("").trim().length === 0).length,
          },
          时间字段: {
            create_time类型: unique(messages.map((m) => typeOf(m.create_time))),
            最小值量级: Math.min.apply(null, messages.map((m) => Number(m.create_time)).filter((value) => Number.isFinite(value))),
          },
          早报状态: {
            份数: parsed.length,
            status取值: unique(parsed.map((widget) => String(widget.status))),
            每份计划步数: unique(parsed.map((widget) => String((widget.plan?.steps || []).length))),
            计划有标题的份数: parsed.filter((widget) => typeof widget.plan?.title === "string" && widget.plan.title).length,
            正文parts数分布: partsCount(parsed.map((widget) => widget.report_message?.content?.parts || [])),
            正文parts类型: unique(parsed.flatMap((widget) => (widget.report_message?.content?.parts || []).map((part) => typeof part))),
            正文总字数: parsed.reduce((sum, widget) => sum + (widget.report_message?.content?.parts || []).join("").length, 0),
            来源条数: stats(sourceCounts),
          },
          审核: moderation,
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
