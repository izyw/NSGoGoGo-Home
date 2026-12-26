#!/usr/bin/env node
// 真实浏览器整页加载测速（可选配套工具；Node 22+，无需安装依赖）
//
// 用法（在把 DNS 指向 NSGoGoGo Home 的客户端电脑/手机上运行；脚本用系统 DNS）：
//   node scripts/experience-browser.mjs https://www.baidu.com/ https://www.cloudflare.com/
//   node scripts/experience-browser.mjs --chrome=/path/to/chrome --json https://example.com/
//
// 说明：启动无头 Chromium/Chrome，通过 DevTools 协议禁用 HTTP 缓存后导航；
// 用浏览器 Navigation Timing / Resource Timing 读取 DNS、TCP、TLS、TTFB、DOMContentLoaded、
// load 与资源数量。结果取决于运行脚本的客户端网络、系统代理与 DNS 设置，不是 Home 服务器自测。

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function usage(code = 0) {
  console.log(`用法: node ${new URL(import.meta.url).pathname} [选项] <url> [url...]
选项:
  --chrome=<path>   Chrome/Chromium/Edge 可执行文件（默认查环境变量 CHROME 和 PATH）
  --json            输出 JSON
  --timeout=<ms>    单页超时，默认 30000
  --help            显示帮助
注意: 脚本只测浏览器真实加载；要测“经过 NSGoGoGo Home”的效果，请先把被测客户端的系统 DNS 指向 Home。`);
  process.exit(code);
}

const args = process.argv.slice(2);
let chromeArg = process.env.CHROME || "";
let jsonOut = false;
let timeoutMs = 30000;
const urls = [];
for (const arg of args) {
  if (arg === "--help" || arg === "-h") usage(0);
  else if (arg === "--json") jsonOut = true;
  else if (arg.startsWith("--chrome=")) chromeArg = arg.slice("--chrome=".length);
  else if (arg.startsWith("--timeout=")) timeoutMs = Number(arg.slice("--timeout=".length)) || 30000;
  else if (arg.startsWith("-")) { console.error(`未知选项: ${arg}`); usage(2); }
  else urls.push(arg);
}
if (!urls.length) usage(2);

function findChrome() {
  if (chromeArg) {
    if (existsSync(chromeArg)) return chromeArg;
    console.error(`找不到 Chrome: ${chromeArg}`);
    process.exit(2);
  }
  const candidates = [
    "chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "microsoft-edge", "msedge",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  ];
  for (const c of candidates) {
    if (c.includes("/") || c.includes("\\")) {
      if (existsSync(c)) return c;
      continue;
    }
    const r = spawnSync(c, ["--version"], { encoding: "utf8" });
    if (r.status === 0) return c;
  }
  console.error("未找到 Chrome/Chromium/Edge；请用 --chrome=<path> 或环境变量 CHROME 指定。");
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function launchChrome(chrome, profileDir) {
  const extra = [];
  if (typeof process.getuid === "function" && process.getuid() === 0) extra.push("--no-sandbox");
  const proc = spawn(chrome, [
    "--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
    "--disable-background-networking", "--disable-component-update", "--disable-sync",
    "--remote-debugging-port=0", `--user-data-dir=${profileDir}`, "--window-size=1366,900",
    ...extra, "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  return new Promise((resolve, reject) => {
    let buf = "";
    const timer = setTimeout(() => { proc.kill("SIGKILL"); reject(new Error("Chrome 启动超时（未输出 DevTools 地址）")); }, 20000);
    const onData = (chunk) => {
      buf += chunk.toString();
      const m = buf.match(/DevTools listening on (ws:\/\/[^\s]+)/);
      if (m) {
        clearTimeout(timer);
        proc.stderr.off("data", onData);
        resolve({ proc, wsUrl: m[1] });
      }
    };
    proc.stderr.on("data", onData);
    proc.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`Chrome 提前退出 code=${code}: ${buf.slice(-300)}`));
    });
  });
}

function connectCdp(wsUrl) {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(wsUrl);
    let nextId = 1;
    const pending = new Map();
    const waiters = [];
    const events = [];
    ws.addEventListener("open", () => resolve({
      send(method, params = {}, sessionId) {
        const id = nextId++;
        return new Promise((res, rej) => {
          pending.set(id, { res, rej, method });
          ws.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
        });
      },
      onceEvent(method, sessionId, timeout = 20000) {
        return new Promise((res, rej) => {
          const waiter = { method, sessionId, res, rej };
          waiters.push(waiter);
          setTimeout(() => {
            const idx = waiters.indexOf(waiter);
            if (idx >= 0) { waiters.splice(idx, 1); rej(new Error(`等待事件超时: ${method}`)); }
          }, timeout);
        });
      },
      close() { try { ws.close(); } catch {} },
    }));
    ws.addEventListener("message", (ev) => {
      let msg;
      try { msg = JSON.parse(typeof ev.data === "string" ? ev.data : ev.data.toString()); } catch { return; }
      if (msg.id) {
        const p = pending.get(msg.id);
        if (!p) return;
        pending.delete(msg.id);
        if (msg.error) p.rej(new Error(`${p.method}: ${msg.error.message || JSON.stringify(msg.error)}`));
        else p.res(msg.result);
        return;
      }
      for (let i = waiters.length - 1; i >= 0; i--) {
        const w = waiters[i];
        if (w.method === msg.method && (!w.sessionId || w.sessionId === msg.sessionId)) {
          waiters.splice(i, 1);
          w.res(msg.params);
        }
      }
      events.push(msg);
      if (events.length > 50) events.shift();
    });
    ws.addEventListener("error", (ev) => reject(new Error(`WebSocket 连接失败: ${ev.message || "error"}`)));
  });
}

async function measureUrl(cdp, url) {
  const created = await cdp.send("Target.createTarget", { url: "about:blank" });
  const targetId = created.targetId;
  const attached = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
  const sid = attached.sessionId;
  try {
    await cdp.send("Page.enable", {}, sid);
    await cdp.send("Network.enable", {}, sid);
    await cdp.send("Runtime.enable", {}, sid);
    await cdp.send("Network.setCacheDisabled", { cacheDisabled: true }, sid);
    await cdp.send("Network.clearBrowserCache", {}, sid).catch(() => {});
    const loadPromise = cdp.onceEvent("Page.loadEventFired", sid, timeoutMs);
    const started = Date.now();
    await cdp.send("Page.navigate", { url }, sid);
    await loadPromise;
    await sleep(800);
    const evalRes = await cdp.send("Runtime.evaluate", {
      expression: `(() => {
        const nav = performance.getEntriesByType("navigation")[0];
        const res = performance.getEntriesByType("resource");
        const num = (v) => (typeof v === "number" && Number.isFinite(v) ? Math.round(v * 10) / 10 : null);
        const n = nav ? {
          dns_ms: num(nav.domainLookupEnd - nav.domainLookupStart),
          tcp_ms: num(nav.connectEnd - nav.connectStart),
          tls_ms: nav.secureConnectionStart > 0 ? num(nav.connectEnd - nav.secureConnectionStart) : 0,
          ttfb_ms: num(nav.responseStart - nav.startTime),
          dcl_ms: num(nav.domContentLoadedEventEnd - nav.startTime),
          load_ms: num(nav.loadEventEnd - nav.startTime),
          transfer_bytes: nav.transferSize || 0,
          encoded_body_bytes: nav.encodedBodySize || 0,
        } : null;
        const durations = res.map((r) => ({ name: r.name, ms: Math.round(r.duration * 10) / 10, type: r.initiatorType })).sort((a, b) => b.ms - a.ms);
        return {
          nav: n,
          resources: {
            count: res.length,
            transfer_bytes: res.reduce((s, r) => s + (r.transferSize || 0), 0),
            slowest: durations.slice(0, 3),
          },
          title: document.title,
          final_url: location.href,
        };
      })()`,
      returnByValue: true,
    }, sid);
    const value = evalRes.result && evalRes.result.value ? evalRes.result.value : null;
    return {
      url,
      wall_ms: Date.now() - started,
      ...(value || {}),
      error: value ? null : "无法读取 PerformanceNavigationTiming",
    };
  } finally {
    await cdp.send("Target.closeTarget", { targetId }).catch(() => {});
  }
}

const chrome = findChrome();
const profileDir = mkdtempSync(join(tmpdir(), "nsgg-browser-probe-"));
let launched;
let results = [];
try {
  launched = await launchChrome(chrome, profileDir);
  const cdp = await connectCdp(launched.wsUrl);
  for (const url of urls) {
    let item;
    try {
      item = await measureUrl(cdp, url);
    } catch (err) {
      item = { url, error: String(err && err.message ? err.message : err) };
    }
    results.push(item);
    if (!jsonOut) {
      if (item.error) {
        console.log(`\n[失败] ${url}\n  ${item.error}`);
      } else {
        const n = item.nav || {};
        console.log(`\n${item.title ? item.title.slice(0, 48) + " · " : ""}${url}`);
        console.log(`  DNS ${n.dns_ms} ms · TCP ${n.tcp_ms} ms · TLS ${n.tls_ms} ms · TTFB ${n.ttfb_ms} ms`);
        console.log(`  DOMContentLoaded ${n.dcl_ms} ms · load ${n.load_ms} ms · 总墙钟 ${item.wall_ms} ms`);
        console.log(`  资源 ${item.resources.count} 个 · 传输 ${(item.resources.transfer_bytes / 1024).toFixed(1)} KB · 最终 ${item.final_url}`);
        if (item.resources.slowest.length) {
          console.log("  最慢资源: " + item.resources.slowest.map((r) => `${r.name.replace(/^https?:\/\//, "").slice(0, 58)} ${r.ms}ms`).join(" | "));
        }
      }
    }
  }
  cdp.close();
  if (jsonOut) console.log(JSON.stringify({ chrome, generated_at: new Date().toISOString(), results }, null, 2));
  process.exitCode = results.some((r) => r.error) ? 1 : 0;
} catch (err) {
  console.error("浏览器测速失败:", err.message || err);
  process.exitCode = 1;
} finally {
  try { launched && launched.proc.kill("SIGKILL"); } catch {}
  await sleep(150);
  try { rmSync(profileDir, { recursive: true, force: true }); } catch {}
}
