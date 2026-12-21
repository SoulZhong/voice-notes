// 前端端到端测试(UI 改版 #730 / 会议备注 #729):起 vite dev,用本机 chrome-headless-shell
// 驱动真实页面;后端由 e2e/mock-tauri.js 模拟(命令打桩 + 事件推送)。
// 用法:npm run e2e   (可选 E2E_CHROME=<chrome 路径>、E2E_PORT=1431、E2E_ONLY=<场景名里的一段>)
// 产出:e2e/out/*.png 截图;任何场景失败 → 退出码 1。
import { spawn } from "node:child_process";
import { readFileSync, mkdirSync, readdirSync, existsSync } from "node:fs";
import { homedir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import puppeteer from "puppeteer-core";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..");
const out = join(here, "out");
mkdirSync(out, { recursive: true });
const PORT = Number(process.env.E2E_PORT || 1431);
const BASE = `http://localhost:${PORT}`;
const MOCK = readFileSync(join(here, "mock-tauri.js"), "utf8");
const NOTE = "20261104-100000";

function findChrome() {
  if (process.env.E2E_CHROME) return process.env.E2E_CHROME;
  const dir = join(homedir(), ".cache/puppeteer/chrome-headless-shell");
  const vers = existsSync(dir) ? readdirSync(dir).sort() : [];
  for (const v of vers.reverse()) {
    const p = join(dir, v, "chrome-headless-shell-mac-arm64/chrome-headless-shell");
    if (existsSync(p)) return p;
  }
  throw new Error("找不到 chrome-headless-shell;设置 E2E_CHROME");
}

async function startVite() {
  const p = spawn("npx", ["vite", "dev", "--port", String(PORT), "--strictPort"], { cwd: root, stdio: ["ignore", "pipe", "pipe"] });
  let log = "";
  p.stdout.on("data", (d) => (log += d));
  p.stderr.on("data", (d) => (log += d));
  for (let i = 0; i < 120; i++) {
    try {
      const r = await fetch(`${BASE}/`);
      if (r.ok) return p;
    } catch {}
    await new Promise((r) => setTimeout(r, 500));
  }
  p.kill();
  throw new Error("vite 没起来:\n" + log);
}

const results = [];
let browser;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function openPage(path, params = {}, { width = 1100, height = 760 } = {}) {
  const page = await browser.newPage();
  await page.setViewport({ width, height });
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => {
    if (m.type() === "error") errors.push(m.text());
  });
  await page.evaluateOnNewDocument(`window.__E2E_PARAMS__ = ${JSON.stringify(params)};`);
  await page.evaluateOnNewDocument(MOCK);
  if (params.cache) {
    await page.evaluateOnNewDocument(`try { localStorage.setItem("vn.appearance", ${JSON.stringify(JSON.stringify(params.cache))}); } catch {}`);
  }
  await page.evaluateOnNewDocument(`document.addEventListener("DOMContentLoaded", () => { window.__firstTheme = document.documentElement.dataset.vnTheme; });`);
  await page.goto(BASE + path, { waitUntil: "networkidle0", timeout: 60000 });
  await new Promise((r) => setTimeout(r, 400));
  return { page, errors };
}

const calls = (page, cmd) => page.evaluate((c) => window.__e2e.calls.filter((x) => x.cmd === c), cmd);
const waitFor = async (fn, ms = 5000) => {
  const t0 = Date.now();
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() - t0 > ms) return v;
    await new Promise((r) => setTimeout(r, 100));
  }
};
const hasText = (page, text) => page.evaluate((t) => document.body.innerText.includes(t), text);
// 已知可忽略的控制台噪音(与被测功能无关):资源 404、开发态 HMR 提示等。
const benign = (e) => /favicon|Failed to load resource|\[vite\]|posthog|\[TAURI\] Couldn't find callback/i.test(e);

async function scenario(name, fn) {
  // E2E_ONLY=<名字里的一段>:只跑名字对得上的场景(改一个功能时不必等全套)
  if (process.env.E2E_ONLY && !name.includes(process.env.E2E_ONLY)) return;
  const t0 = Date.now();
  try {
    await fn();
    results.push({ name, ok: true, ms: Date.now() - t0 });
    console.log(`✔ ${name}`);
  } catch (e) {
    results.push({ name, ok: false, err: String(e?.stack || e) });
    console.log(`✘ ${name}\n   ${String(e?.message || e)}`);
  }
}
function assert(c, msg) {
  if (!c) throw new Error(msg);
}

const ROUTES = ["/settings", `/notes/${NOTE}`, "/speakers", "/ai", "/graph", "/hooks", "/record", "/device"];

const vite = await startVite();
browser = await puppeteer.launch({ executablePath: findChrome(), headless: true, args: ["--no-sandbox", "--hide-scrollbars"] });
try {
  const pushStatus = (page, state) => page.evaluate((state) => {
    window.__e2e.emit("status", {
      state, note_id: window.__e2e.NOTE_ID, elapsed_ms: 0, system_audio: "on", diarization: "on", input_override: "",
    });
  }, state);
  const minimized = async (page) => (await calls(page, "plugin:window|minimize")).length;
  await scenario("录音浮窗：侧栏开录成功后才收起，返回和恢复录音不再收起", async () => {
    const { page, errors } = await openPage("/settings");
    const current = async () => (await calls(page, "sync_recording_panel")).at(-1)?.args.panel;
    await page.click('[data-vn-cta="record"]');
    assert(await waitFor(() => page.url().endsWith("/record")), "未进入录制页");
    assert(!await minimized(page) && await current() === null, "设备初始化期间就收起了窗口");
    await pushStatus(page, "recording");
    assert(await waitFor(() => minimized(page)), "录音成功后主窗口未收起");
    const compact = await current();
    assert(compact?.display === "compact" && compact.lines === null, "自动收起时应显示小浮窗");
    const send = (action) => page.evaluate((token, action) =>
      window.__e2e.emit("recording-panel-action", { token, action }), compact.token, action);
    await send("expand");
    assert(await waitFor(async () => Array.isArray((await current())?.lines)), "小浮窗无法展开");
    await send("showMain");
    assert(await waitFor(async () => await current() === null), "返回后浮窗仍可见");
    await pushStatus(page, "paused");
    await pushStatus(page, "recording");
    await sleep(1200);
    assert(await minimized(page) === 1 && await current() === null, "返回后主窗口再次收起");
    assert(!(await calls(page, "stop_recording")).length, "切换窗口打断录音");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：录制页开录，成功事件先于命令返回", async () => {
    // 首次创建原生浮窗有时比一次前台状态轮询还慢。
    const { page, errors } = await openPage("/record", { earlyStatus: true, panelDelay: 1400 });
    await page.click(".ctl-start");
    assert(await waitFor(() => minimized(page)), "未收起主窗口");
    const history = await page.evaluate(() => window.__e2e.calls);
    const show = history.findIndex(x => x.cmd === "sync_recording_panel" && x.args.panel?.display === "compact");
    assert(show >= 0 && show < history.findIndex(x => x.cmd === "plugin:window|minimize"), "应先显示浮窗再收起主窗口");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：建窗期间结束录音，不再收起主窗口", async () => {
    const { page, errors } = await openPage("/record", { earlyStatus: true, panelDelay: 1400 });
    const current = async () => (await calls(page, "sync_recording_panel")).at(-1)?.args.panel;
    await page.click(".ctl-start");
    assert(await waitFor(async () => (await current())?.display === "compact"), "未尝试创建小浮窗");
    await pushStatus(page, "stopping");
    assert(await waitFor(async () => await current() === null), "录音结束后没有隐藏浮窗");
    assert(!await minimized(page), "录音结束后仍收起主窗口");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：开录失败保留主窗口，后续外部开录不受影响", async () => {
    const { page, errors } = await openPage("/record", { rejectStart: true });
    await page.click(".ctl-start");
    assert(await waitFor(() => hasText(page, "start failed")), "未展示开录错误");
    await page.evaluate(() => { window.__E2E_PARAMS__.rejectStart = false; });
    await page.click(".ctl-start");
    assert(await waitFor(async () => (await calls(page, "start_recording")).length === 2), "再次开录失败");
    await pushStatus(page, "error: device unavailable");
    assert(await waitFor(() => hasText(page, "device unavailable")), "未展示设备错误");
    await pushStatus(page, "recording");
    await sleep(1200);
    assert(!await minimized(page), "启动失败或外部开录错误地收起主窗口");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：浮窗创建失败时仍可在主窗口操作", async () => {
    const { page, errors } = await openPage("/record", { rejectPanel: true, earlyStatus: true });
    await page.click(".ctl-start");
    assert(await waitFor(async () => (await calls(page, "sync_recording_panel")).some(x => x.args.panel)), "未尝试创建浮窗");
    await sleep(1200);
    assert(!await minimized(page) && !await page.$(".ctl-start"), "浮窗不可用时未保留主窗口录音控件");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：切后台、锁屏、解锁、重复结束", async () => {
    const { page, errors } = await openPage("/record", { recording: true, presence: { locked: false, audio: "quiet" } });
    const current = async () => (await calls(page, "sync_recording_panel")).at(-1)?.args.panel;
    assert((await current()) === null, "主窗口前台时仍显示浮窗");
    await page.evaluate(() => { document.hasFocus = () => false; });
    assert(await waitFor(async () => (await current())?.display === "compact"), "切出后浮窗未出现");
    await page.evaluate((token) => window.__e2e.emit("recording-panel-action", { token, action: "expand" }), (await current()).token);
    assert(await waitFor(async () => Array.isArray((await current())?.lines)), "未展开");
    await page.evaluate(() => { window.__E2E_PARAMS__.presence.locked = true; });
    assert(await waitFor(async () => (await current()) === null), "锁屏时浮窗未隐藏");
    await page.evaluate(() => { window.__E2E_PARAMS__.presence.locked = false; });
    assert(await waitFor(async () => (await current())?.display === "unlocked"), "解锁后缺少提醒");
    assert((await current()).lines === null, "解锁不应自动展开转写");
    await page.evaluate(() => window.__e2e.emit("recording-panel-action", { token: "stale", action: "stop" }));
    assert(!(await calls(page, "stop_recording")).length, "提醒或过期点击导致停录");
    await page.evaluate((token) => {
      window.__e2e.emit("recording-panel-action", { token, action: "stop" });
      window.__e2e.emit("recording-panel-action", { token, action: "stop" });
    }, (await current()).token);
    assert(await waitFor(async () => (await current()) === null), "结束后浮窗未消失");
    assert((await calls(page, "stop_recording")).length === 1, "结束命令次数异常");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：按需展开转写、暂停、继续、返回原录制页", async () => {
    const { page, errors } = await openPage("/settings", { recording: true, rejectPause: true });
    const current = async () => (await calls(page, "sync_recording_panel")).at(-1)?.args.panel;
    await page.evaluate(() => { document.hasFocus = () => false; });
    const token = await waitFor(async () => (await current())?.token);
    assert(token, "缺少录音会话");
    const send = (action) => page.evaluate((payload) => window.__e2e.emit("recording-panel-action", payload), { token, action });
    await page.evaluate(() => {
      for (const seq of [3, 4]) {
        window.__e2e.emit("final", { seq, source: "mic", text: "第" + seq + "句", speaker: null, start_ms: 12000 + seq * 1000 });
      }
      window.__e2e.emit("partial", { source: "mic", text: "正在说" });
    });
    assert((await current()).lines === null, "收起时不应传送转写");
    await send("expand");
    assert(await waitFor(async () => (await current())?.lines?.map(l => l.text).join() === "第4句,正在说"), "未展示最近两句");
    assert(page.url().endsWith("/settings") && !(await calls(page, "show_recording_main")).length, "展开误切主窗口");
    await send("pause");
    assert(await waitFor(async () => (await current())?.display === "controlFailed"), "暂停失败未提示");
    assert(!(await current()).paused, "失败时错误显示暂停");
    await page.evaluate(() => { window.__E2E_PARAMS__.rejectPause = false; });
    await send("pause");
    assert(await waitFor(async () => (await current())?.paused), "浮窗未收到暂停状态");
    assert((await current()).elapsedMs === 18000, "暂停未对齐后端时长");
    await send("resume");
    assert(await waitFor(async () => (await current())?.paused === false), "未继续录音");
    assert((await current()).elapsedMs >= 18000, "恢复瞬间时长倒退");
    await send("pause");
    assert(await waitFor(async () => (await current())?.paused), "再次暂停失败");
    await send("collapse");
    assert(await waitFor(async () => (await current())?.lines === null && (await current()).paused), "收起没有清除转写或恢复了录音");
    await send("expand");
    assert(await waitFor(async () => Array.isArray((await current())?.lines)), "未重新展开");
    await send("showMain");
    assert(await waitFor(async () => page.url().endsWith("/record") && await current() === null), "未回到录制页并隐藏浮窗");
    assert((await calls(page, "show_recording_main")).length === 1, "未恢复主窗口");
    assert(!(await calls(page, "stop_recording")).length && (await calls(page, "unpause_recording")).length === 1, "展开改变了录音状态");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  // 与 recording_panel/mod.rs 的原生窗口尺寸一致，包含透明的阴影留白。
  const compactPanel = { width: 192, height: 68 };
  const hintPanel = { width: 324, height: 108 };
  const expandedPanel = { width: 434, height: 246 };
  await scenario("录音浮窗：独立渲染、暂停计时、转发结束", async () => {
    const panel = { token: "active", paused: false, elapsedMs: 768000, display: "quiet", lines: null };
    const { page, errors } = await openPage("/recording-panel", { panel, mode: "light" }, hintPanel);
    assert(await hasText(page, "未识别到语音"), "缺少静音提示");
    assert(!(await calls(page, "recording_status")).length, "浮窗重复初始化录音");
    const measure = () => page.evaluate(() => {
      const bar = document.querySelector(".bar");
      const box = bar.getBoundingClientRect();
      const stop = document.querySelector(".stop").getBoundingClientRect();
      const hint = document.querySelector(".hint")?.getBoundingClientRect();
      const corners = ["TopLeft", "TopRight", "BottomLeft", "BottomRight"];
      return {
        pill: corners.every((corner) => parseFloat(getComputedStyle(bar)[`border${corner}Radius`]) >= box.height / 2),
        clear: [document.documentElement, document.body].every(el => getComputedStyle(el).backgroundColor === "rgba(0, 0, 0, 0)"),
        spaced: hint && hint.top > box.bottom && hint.bottom <= innerHeight,
        stop: [innerWidth - stop.right, stop.y].join(","),
        compact: box.width === 168 && box.height === 44 &&
          [...bar.querySelectorAll("button")].map(b => b.classList[0]).join() === "stop,fold",
      };
    });
    const expanded = await measure();
    assert(expanded.pill && expanded.clear && expanded.spaced, "提醒必须和全圆角录音条分开，四角透明");
    await page.screenshot({ path: join(out, "recording-panel.png"), omitBackground: true });
    const update = (next) => page.evaluate((p) => window.__e2e.emit("recording-panel-update", p), next);
    await update({ ...panel, display: "unlocked" });
    assert(await hasText(page, "屏幕已解锁"), "缺少解锁提示");
    await page.screenshot({ path: join(out, "recording-panel-unlocked.png"), omitBackground: true });
    await update({ ...panel, display: "compact" });
    await page.setViewport(compactPanel);
    const compact = await measure();
    assert(compact.compact, "小窗应只显示结束和展开按钮");
    assert(compact.pill && compact.clear && compact.stop === expanded.stop, "收起提醒后保持胶囊和结束按钮位置");
    await page.screenshot({ path: join(out, "recording-panel-compact.png"), omitBackground: true });
    const click = async (label, action) => {
      await page.click('button[aria-label="' + label + '"]');
      const { args } = (await calls(page, "plugin:event|emit_to")).at(-1);
      assert(args.target.label === "main" && args.event === "recording-panel-action" &&
        args.payload.token === panel.token && args.payload.action === action, "操作未正确转发 " + action);
    };
    await click("展开浮窗", "expand");
    await page.setViewport(expandedPanel);
    const large = { ...panel, display: "compact", lines: [
      { speaker: "说话人 1", startMs: 759000, text: "明天上午十点，大家时间方便吗？" },
      { speaker: "说话人 2", startMs: 765000, text: "我可以，我来把会议邀请发给大家。" },
    ] };
    await update(large);
    assert(await hasText(page, "会议邀请"), "大窗没有转写");
    await page.screenshot({ path: join(out, "recording-panel-expanded.png"), omitBackground: true });
    await click("暂停", "pause");
    await update({ ...large, paused: true });
    await sleep(1200);
    assert(await hasText(page, "12:48") && await hasText(page, "转写已暂停"), "暂停后计时异常");
    await click("收起浮窗", "collapse");
    await update({ ...panel, display: "compact", paused: true });
    await page.setViewport(compactPanel);
    assert((await measure()).compact && await hasText(page, "已暂停") && !await hasText(page, "会议邀请"), "暂停后收起异常");
    assert((await measure()).stop === compact.stop, "暂停时结束按钮移位");
    await page.screenshot({ path: join(out, "recording-panel-paused.png"), omitBackground: true });
    await click("展开浮窗", "expand");
    await page.setViewport(expandedPanel);
    await update({ ...large, paused: true });
    await click("继续录音", "resume");
    await update(large);
    assert(await waitFor(() => hasText(page, "12:49")), "继续后计时未恢复");
    await click("返回 Voice Notes 主窗口", "showMain");
    await update(null);
    await page.setViewport(compactPanel);
    await update({ ...panel, display: "compact", paused: true });
    await click("结束并保存录音", "stop");
    assert(errors.every(benign), errors.join("\n"));
    await page.close();
  });

  await scenario("录音浮窗：结束失败后允许重试", async () => {
    const { page } = await openPage("/record", { recording: true, rejectStop: true });
    const current = async () => (await calls(page, "sync_recording_panel")).at(-1)?.args.panel;
    await page.evaluate(() => { document.hasFocus = () => false; });
    const token = await waitFor(async () => (await current())?.token);
    assert(token, "未取得当前会话");
    await page.evaluate((token) => window.__e2e.emit("recording-panel-action", { token, action: "stop" }), token);
    assert(await waitFor(async () => (await current())?.display === "failed"), "录音结束失败后没有提示");
    await page.evaluate((id) => {
      window.__E2E_PARAMS__.rejectStop = false;
      window.__e2e.emit("recording-panel-action", { token: id, action: "stop" });
    }, (await current()).token);
    assert(await waitFor(async () => (await current()) === null), "重试结束后浮窗未收起");
    assert((await calls(page, "stop_recording")).length === 2, "重试命令次数异常");
    await page.close();
  });

  await scenario("录音浮窗：英文长时计时不挤掉结束按钮", async () => {
    const panel = { token: "active", paused: false, elapsedMs: 45671000, display: "quiet", lines: null };
    const { page } = await openPage("/recording-panel", { panel, lang: "en", mode: "dark" }, hintPanel);
    assert(await page.$('[role="timer"][aria-label="Recording"]') && await hasText(page, "12:41:"), "缺少英文录音状态或时长");
    await page.screenshot({ path: join(out, "recording-panel-en.png"), omitBackground: true });
    assert(await page.evaluate(() => [...document.querySelectorAll(".time, .hint, .bar")].every(
      (el) => el.scrollWidth <= el.clientWidth)), "录音浮窗溢出");
    await page.setViewport(expandedPanel);
    await page.evaluate((p) => window.__e2e.emit("recording-panel-update", { ...p, display: "compact",
      lines: [1, 2].map(i => ({ speaker: "Speaker " + i, startMs: 45610000, text: "A long sentence. ".repeat(30) + "End." })),
    }), panel);
    assert(await page.evaluate(() => {
      const stop = document.querySelector(".stop").getBoundingClientRect();
      return stop.bottom <= innerHeight && stop.right <= innerWidth &&
        document.querySelector(".current").getBoundingClientRect().bottom < stop.top;
    }), "长转写遮挡结束按钮");
    await page.screenshot({ path: join(out, "recording-panel-long.png"), omitBackground: true });
    await page.close();
  });

  await scenario("录音浮窗：结束请求发送失败时仍可见提示", async () => {
    const panel = { token: "active", paused: false, elapsedMs: 5000, display: "compact", lines: null };
    const { page } = await openPage("/recording-panel", { panel, rejectEmit: true }, compactPanel);
    await page.click(".stop");
    const visible = await page.evaluate(() => [...document.querySelectorAll('[role="status"]')]
      .some((el) => el.textContent.includes("重试") && el.getBoundingClientRect().bottom <= innerHeight));
    assert(visible, "发送失败提示被裁切");
    await page.close();
  });

  // 1. 冒烟:各页面在三套皮肤 × 亮暗下都能渲染,无脚本错误
  for (const family of ["classic", "paper", "nord"]) {
    for (const mode of ["light", "dark"]) {
      const routes = ROUTES;
      for (const r of routes) {
        await scenario(`渲染 ${r} · ${family}/${mode}`, async () => {
          const { page, errors } = await openPage(r, { family, mode });
          const theme = await page.evaluate(() => document.documentElement.dataset.vnTheme);
          const m = await page.evaluate(() => document.documentElement.dataset.vnMode);
          assert(theme === family, `data-vn-theme=${theme},期望 ${family}`);
          assert(m === mode, `data-vn-mode=${m},期望 ${mode}`);
          const sidebar = await page.$("aside, nav");
          assert(sidebar, "侧栏没渲染");
          const bad = errors.filter((e) => !benign(e));
          await page.screenshot({ path: join(out, `${r.replace(/\W+/g, "_")}-${family}-${mode}.png`) });
          assert(bad.length === 0, "控制台/页面错误:\n" + bad.join("\n"));
          await page.close();
        });
      }
    }
  }

  // 2. 首帧:缓存里的皮肤在应用脚本跑之前就生效(不闪默认色)
  await scenario("首帧外观:先用缓存皮肤,再按后端设置对账", async () => {
    const { page } = await openPage("/settings", { family: "classic", mode: "light", cache: { family: "nord", mode: "dark" } });
    const first = await page.evaluate(() => window.__firstTheme);
    const now = await page.evaluate(() => document.documentElement.dataset.vnTheme);
    assert(first === "nord", `首帧 data-vn-theme=${first},期望 nord(来自缓存)`);
    assert(now === "classic", `对账后 data-vn-theme=${now},期望 classic(来自后端设置)`);
    await page.close();
  });

  // 3. 设置页切皮肤:立即生效 + 落盘
  await scenario("设置页切换皮肤为纸张", async () => {
    const { page } = await openPage("/settings", { family: "classic", mode: "light" });
    const radios = await page.$$('[role="radio"]');
    let clicked = false;
    for (const r of radios) {
      const txt = await r.evaluate((el) => el.textContent || "");
      if (txt.includes("纸张")) {
        await r.click();
        clicked = true;
        break;
      }
    }
    assert(clicked, "没找到「纸张」皮肤卡");
    const ok = await waitFor(() => page.evaluate(() => document.documentElement.dataset.vnTheme === "paper"));
    assert(ok, "点了纸张,根元素皮肤没变");
    const saved = await calls(page, "set_settings");
    assert(saved.some((c) => JSON.stringify(c.args).includes('"theme_family":"paper"')), "没有以 theme_family=paper 落盘");
    await page.screenshot({ path: join(out, "flow-settings-paper.png") });
    await page.close();
  });

  // 4. 笔记页:备注是一篇 Markdown;按 M 在文末开一行写,自动保存整篇
  await scenario("笔记页备注:Markdown 文档+按 M 写一行+自动保存", async () => {
    const { page, errors } = await openPage(`/notes/${NOTE}`, { family: "classic", mode: "dark" });
    assert(await waitFor(() => page.evaluate(() => document.querySelector(".memo-doc .ProseMirror")?.textContent.includes("定了:周二上线"))), "备注文档没载入");
    assert(await waitFor(() => page.evaluate(() => document.querySelector(".memo-doc .memo-stamp")?.textContent === "00:06")), "时间点没显示在左侧槽");
    assert(!(await page.$(".transcript .memo-bm")), "原文里不该再有备注书签");
    await page.mouse.click(5, 700);
    await page.keyboard.press("m");
    await sleep(150);
    await page.keyboard.type("## 决议");
    await page.keyboard.press("Enter");
    await page.keyboard.type("- 周二上线");
    const saved = await waitFor(async () => (await calls(page, "save_memo_doc")).find((c) => c.args.text.includes("- 周二上线 <!--")), 4000);
    assert(saved, "停手后没整篇保存(或没带时间点)");
    const txt = saved.args.text;
    assert(/## 决议 <!-- \d\d:\d\d -->/.test(txt), `标题没带时间点:${txt}`);
    assert(txt.startsWith("定了:周二上线 <!-- 00:06 -->"), `原有内容被改动:${txt}`);
    await page.screenshot({ path: join(out, "flow-note-memo.png") });
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.close();
  });

  // 5. 录制页:右侧备注文档,写一行带录音时间;快捷键追加的行合并进来不丢本地输入
  await scenario("笔记页备注附件:粘贴截图内嵌显示、拖入文件成小签、点开预览", async () => {
    const { page, errors } = await openPage(`/notes/${NOTE}`, { family: "classic", mode: "light" });
    assert(await waitFor(() => page.evaluate(() => document.querySelector(".memo-doc .ProseMirror")?.textContent.includes("定了:周二上线"))), "备注文档没载入");
    assert(await page.$(".memo-doc .toggle.attach"), "标题旁没有「添加图片或文件」按钮");
    await page.mouse.click(5, 700);
    await page.keyboard.press("m");
    await sleep(150);
    // 粘贴一张截图(剪贴板里只有图片文件)
    await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array([1, 2, 3])], "image.png", { type: "image/png" }));
      document.querySelector(".memo-doc .ProseMirror").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    const up = await waitFor(async () => (await calls(page, "memo_attach_bytes"))[0], 3000);
    assert(up, "粘贴图片没有上传");
    assert(up.args.bytes === 3 && /^%E6%88%AA%E5%9B%BE-\d{8}-\d{6}\.png$/.test(up.args.headers["x-file-name"]), `上传参数不对:${JSON.stringify(up.args)}`);
    assert(await waitFor(() => page.evaluate(() => { const i = document.querySelector(".memo-doc img.memo-img"); return !!i && i.src.startsWith("data:image/") && i.dataset.src.startsWith("attachments/"); })), "图片没内嵌显示(或没换成本机地址)");
    const savedImg = await waitFor(async () => (await calls(page, "save_memo_doc")).find((c) => /!\[截图-\d{8}-\d{6}\]\(attachments\/截图-\d{8}-\d{6}\.png\) <!-- \d\d:\d\d -->/.test(c.args.text)), 4000);
    assert(savedImg, `只放一张图的段落没带时间点保存:${await page.evaluate(() => window.__e2e.memoText)}`);
    // 把文件拖进备注栏(Tauri 的拖放事件,位置是物理像素)
    await page.evaluate(() => {
      const r = document.querySelector(".memo-doc").getBoundingClientRect();
      const position = { x: (r.left + r.width / 2) * devicePixelRatio, y: (r.bottom - 40) * devicePixelRatio };
      window.__e2e.emit("tauri://drag-over", { position });
      window.__hint = !!document.querySelector(".memo-doc.dropping");
      window.__e2e.emit("tauri://drag-drop", { paths: ["/Users/me/报价 单.pdf"], position });
    });
    assert(await waitFor(() => page.evaluate(() => document.querySelector('.memo-doc .ProseMirror a[href="attachments/报价-单.pdf"]')?.textContent === "报价-单.pdf")), "拖入的文件没变成附件小签");
    assert((await calls(page, "memo_attach_path"))[0]?.args.path === "/Users/me/报价 单.pdf", "拖入没按原路径拷贝");
    const savedFile = await waitFor(async () => (await calls(page, "save_memo_doc")).find((c) => c.args.text.includes("[报价-单.pdf](attachments/报价-单.pdf)")), 4000);
    assert(savedFile, `文件链接没保存:${await page.evaluate(() => window.__e2e.memoText)}`);
    assert(savedFile.args.text.startsWith("定了:周二上线 <!-- 00:06 -->"), `原有内容被改动:${savedFile.args.text}`);
    // 栏外的拖放不收
    await page.evaluate(() => window.__e2e.emit("tauri://drag-drop", { paths: ["/Users/me/别处.pdf"], position: { x: 5, y: 5 } }));
    await sleep(200);
    assert((await calls(page, "memo_attach_path")).length === 1, "落在备注栏外的文件不该被收");
    await page.screenshot({ path: join(out, "flow-note-memo-attach.png") });
    // 点图片 → 预览;Esc 关
    await page.click(".memo-doc img.memo-img");
    assert(await waitFor(() => page.evaluate(() => !!document.querySelector('[data-slot="dialog-content"] .stage img'))), "点图片没打开预览");
    await sleep(350); // 等弹窗淡入完再截图
    await page.screenshot({ path: join(out, "flow-note-memo-attach-preview.png") });
    await page.keyboard.press("Escape");
    assert(await waitFor(() => page.evaluate(() => !document.querySelector('[data-slot="dialog-content"]'))), "Esc 没关掉预览");
    // 点文件小签 → PDF 预览;「用默认应用打开」走后端
    await page.click('.memo-doc .ProseMirror a[href="attachments/报价-单.pdf"]');
    assert(await waitFor(() => page.evaluate(() => document.querySelector('[data-slot="dialog-content"] .stage iframe')?.getAttribute("src")?.endsWith("/attachments/报价-单.pdf"))), "点文件没打开 PDF 预览");
    await page.evaluate(() => [...document.querySelectorAll('[data-slot="dialog-content"] button')].find((b) => b.textContent.includes("用默认应用打开")).click());
    assert(new URL(page.url()).pathname === `/notes/${NOTE}`, `点附件链接把页面带走了:${page.url()}`);
    const opened = await waitFor(async () => (await calls(page, "memo_attachment_open"))[0], 2000);
    assert(opened?.args.rel === "attachments/报价-单.pdf" && opened.args.reveal === false, `没按相对路径调用打开:${JSON.stringify(opened)}`);
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.close();
  });

  await scenario("录制页备注:写一行带录音时间,快捷键追加合并", async () => {
    const { page, errors } = await openPage("/record", { family: "paper", mode: "light", recording: true });
    const ed = await waitFor(() => page.$(".memo-doc .ProseMirror"));
    assert(ed, "录制中没有备注文档");
    assert(!(await page.$(".memo-composer, .live-body textarea")), "不该再有底部输入框");
    await waitFor(() => page.evaluate(() => document.querySelector(".memo-doc .ProseMirror")?.textContent.includes("定了")));
    // 窄窗口默认收起成细轨:先展开
    if (await page.$(".memo-doc.collapsed")) await page.click(".memo-doc .track .toggle");
    // 光标放到文末(点击位置在无头浏览器里不稳定,直接设选区)
    await page.evaluate(() => {
      const pm = document.querySelector(".memo-doc .ProseMirror");
      pm.focus();
      const r = document.createRange();
      r.selectNodeContents(pm.lastElementChild);
      r.collapse(false);
      getSelection().removeAllRanges();
      getSelection().addRange(r);
    });
    await sleep(150); // 等 PM 读到 selectionchange
    await page.keyboard.press("Enter");
    await page.keyboard.type("现场记一句");
    const saved = await waitFor(async () => (await calls(page, "save_memo_doc")).find((c) => c.args.text.includes("现场记一句 <!--")), 4000);
    assert(saved, `没有保存带时间点的新行:${JSON.stringify(await page.evaluate(() => [document.querySelector(".memo-doc .ProseMirror")?.innerText, window.__e2e.calls.filter((c) => c.cmd.includes("memo")).map((c) => c.cmd)]))}`);
    assert(/^定了:周二上线 <!-- 00:06 -->\n\n现场记一句 <!-- 00:1\d -->\n$/.test(saved.args.text), `新行应带录音时间(约 15 秒):${saved.args.text}`);
    // 改成标题(内置快捷键只传 level):时间点要沿用,不能被重打成「现在」
    const stampBefore = /现场记一句 <!-- (\d\d:\d\d) -->/.exec(saved.args.text)[1];
    await sleep(2200);
    await page.keyboard.down("Meta");
    await page.keyboard.down("Alt");
    await page.keyboard.press("Digit2");
    await page.keyboard.up("Alt");
    await page.keyboard.up("Meta");
    const asHeading = await waitFor(async () => (await calls(page, "save_memo_doc")).find((c) => c.args.text.includes("## 现场记一句")), 4000);
    assert(asHeading, "改成标题后没保存");
    assert(asHeading.args.text.includes(`## 现场记一句 <!-- ${stampBefore} -->`), `改成标题后时间点变了:${asHeading.args.text}`);
    // 模拟快捷键在别处追加了一行(盘上变了),此时本地又改了一处 → 合并后两边都在
    await page.keyboard.type("再补");
    await page.evaluate(async () => {
      const inv = window.__TAURI_INTERNALS__.invoke;
      await inv("edit_memo_line", { noteId: window.__e2e.NOTE_ID, atMs: 15000, oldText: "不存在", text: "快捷键那句" });
    });
    const merged = await waitFor(async () => {
      const t = await page.evaluate(() => window.__e2e.memoText);
      return t.includes("快捷键那句") && t.includes("现场记一句再补") ? t : null;
    }, 5000);
    assert(merged, `合并后应同时保留快捷键追加与本地输入:${await page.evaluate(() => window.__e2e.memoText)}`);
    const overlap = await page.evaluate(() => {
      const col = document.querySelector(".memo-doc header")?.getBoundingClientRect();
      const bar = document.querySelector(".topbar")?.getBoundingClientRect();
      return col && bar ? col.top < bar.bottom + 14 - 1 : "missing";
    });
    assert(overlap === false, `备注栏标题被吸顶操作栏(含渐隐)盖住或缺失:${overlap}`);
    await page.screenshot({ path: join(out, "flow-record-memo.png") });
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.close();
  });

  // 6. 侧栏搜索能搜到备注
  await scenario("侧栏搜索命中备注", async () => {
    const { page } = await openPage(`/notes/${NOTE}`, { family: "nord", mode: "dark" });
    const input = await page.$('aside input[type="search"], aside input');
    assert(input, "侧栏没有搜索框");
    await input.type("周二");
    const searched = await waitFor(async () => (await calls(page, "search_memos")).length > 0, 3000);
    assert(searched, "输入后没有调用 search_memos");
    assert(await waitFor(() => page.evaluate(() => !!document.querySelector(".memo-hit") || document.body.innerText.includes("定了:周二上线"))), "命中行没露出备注");
    await page.close();
  });

  // 7. 备注浮窗:显示钉住时间,回车保存并关闭
  await scenario("备注浮窗:补文字回车保存并关闭", async () => {
    const { page, errors } = await openPage("/memo-panel", { family: "classic", mode: "dark" }, { width: 440, height: 150 });
    assert(await waitFor(() => hasText(page, "00:06")), "浮窗没显示钉住时间 00:06");
    const ta = await page.$("textarea");
    await ta.type("浮窗补一句");
    await page.keyboard.press("Enter");
    const edited = await waitFor(async () => (await calls(page, "edit_memo_line")).find((c) => c.args.text === "浮窗补一句" && c.args.atMs === 6000));
    assert(edited, "回车没调用 edit_memo_line(时间点 6000)");
    assert(await waitFor(async () => (await calls(page, "memo_panel_hide")).length > 0), "保存后没关闭浮窗");
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.screenshot({ path: join(out, "flow-memo-panel.png") });
    await page.close();
  });
  // 8. Codex 复审回归:单选分段再点已选项,不能变成「无选中」(bits 先改内部值再回调)
  await scenario("单选分段:再点已选项仍保持选中", async () => {
    const { page, errors } = await openPage("/ai/logs", { family: "classic", mode: "light" });
    const on = () => page.$$eval('[data-slot="toggle-group-item"][data-state="on"]', (els) => els.length);
    assert((await on()) === 1, "初始应恰有一项选中");
    await page.click('[data-slot="toggle-group-item"][data-state="on"]');
    await new Promise((r) => setTimeout(r, 200));
    assert((await on()) === 1, "再点已选项后变成了无选中");
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.close();
  });

  // 9. Codex 复审回归:设置页开关切换一次只保存一次,且值正确
  await scenario("设置页开关:切一次只落盘一次", async () => {
    const { page } = await openPage("/settings", { family: "nord", mode: "dark" });
    const before = (await calls(page, "set_settings")).length;
    const sw = await page.$$('[data-slot="switch"]');
    assert(sw.length > 3, "设置页开关太少,疑似没渲染");
    // 「菜单栏常驻」走 set_settings 落盘(自启/统计等走各自命令,不在此断言范围)
    const handle = await page.evaluateHandle(() => {
      const row = [...document.querySelectorAll(".row")].find((r) => r.textContent?.includes("菜单栏常驻"));
      return row?.querySelector('[data-slot="switch"]') ?? null;
    });
    const target = handle.asElement();
    assert(target, "没找到「菜单栏常驻」开关");
    const was = await target.evaluate((el) => el.getAttribute("data-state"));
    await target.click();
    await new Promise((r) => setTimeout(r, 300));
    const after = await calls(page, "set_settings");
    assert(after.length - before === 1, `切一次开关落盘了 ${after.length - before} 次`);
    assert(JSON.stringify(after.at(-1).args).includes(`"tray_enabled":${was !== "checked"}`), "落盘的 tray_enabled 值不对");
    const now = await target.evaluate((el) => el.getAttribute("data-state"));
    assert(now !== was, "开关状态没变");
    await page.close();
  });

  // 10. 录制中说话人编辑:删除说话人后,条上的 chip 消失、已上屏段落清掉归属(cleared)
  await scenario("录制页说话人条:删除说话人并清掉已上屏段归属", async () => {
    const { page, errors } = await openPage("/record", { family: "classic", mode: "light", recording: true });
    assert(await waitFor(() => hasText(page, "李四")), "录制页没水合出说话人「李四」");
    const chip = await page.evaluateHandle(
      () => [...document.querySelectorAll(".chip button.name")].find((b) => b.textContent?.trim() === "李四") ?? null,
    );
    assert(chip.asElement(), "说话人条上没有「李四」chip");
    await chip.asElement().click();
    const clickRow = (text) =>
      page.evaluate((t) => {
        const b = [...document.querySelectorAll(".chip .panel button, .chip .panel a")].find((x) => x.textContent?.includes(t));
        b?.click();
        return !!b;
      }, text);
    assert(await waitFor(() => clickRow("删除这个说话人")), "编辑面板里没有「删除这个说话人」");
    assert(await waitFor(() => clickRow("确认删除")), "没出现删除二段确认");
    const del = await waitFor(async () => (await calls(page, "delete_note_speaker")).find((c) => c.args.speakerId === "S2"));
    assert(del, "确认后没调用 delete_note_speaker(S2)");
    assert(await waitFor(async () => !(await hasText(page, "李四"))), "删除后页面上仍有「李四」(chip 或段落徽章没清)");
    // 不靠 cleared 清归属的话,这段会显示成「新说话人 2」(表里没了该 id 的兜底名)
    const badge = await page.$eval("#seg-1 .badge", (el) => el.textContent?.trim() ?? "");
    assert(badge === "对方", `被删说话人的段落徽章应回到未标注「对方」,实际「${badge}」`);
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.screenshot({ path: join(out, "flow-record-speaker-delete.png") });
    await page.close();
  });

  // 11. 笔记页「更多」菜单:按下→停一会儿→松开(真人点击的节奏)后菜单仍开着。
  // 模态菜单按下即开并给 body 加 pointer-events:none,松手的 click 落到 <html>;
  // 若 window 的 click 关闭处理也管这个菜单,就会「点开就消失」。
  await scenario("笔记页更多菜单:慢点击后保持打开", async () => {
    const { page, errors } = await openPage(`/notes/${NOTE}`, { family: "classic", mode: "light" });
    const btn = await waitFor(() => page.$('button[aria-label="更多"]'));
    assert(btn, "笔记页没有「更多」按钮");
    const box = await btn.boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await sleep(150);
    await page.mouse.up();
    await sleep(400);
    const open = await page.evaluate(() => !!document.querySelector('[data-slot="dropdown-menu-content"][data-state="open"]'));
    assert(open, "松开鼠标后「更多」菜单自己关掉了");
    await page.keyboard.press("Escape");
    assert(
      await waitFor(() => page.evaluate(() => !document.querySelector('[data-slot="dropdown-menu-content"]'))),
      "Esc 没关掉「更多」菜单",
    );
    const bad = errors.filter((e) => !benign(e));
    assert(bad.length === 0, "页面错误:\n" + bad.join("\n"));
    await page.close();
  });
} finally {
  await browser.close();
  vite.kill();
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} 通过;截图在 e2e/out/`);
if (failed.length) {
  for (const f of failed) console.log(`\n--- ${f.name}\n${f.err}`);
  process.exit(1);
}
