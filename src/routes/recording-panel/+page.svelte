<script lang="ts">
  import { onMount } from "svelte";
  import { ChevronDown, Pause, Play } from "@lucide/svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { emitTo, listen } from "@tauri-apps/api/event";
  import { t } from "$lib/i18n/index.svelte";
  import { fmtClock } from "$lib/memos";
  import type { Panel, PanelAction, PanelRequest } from "$lib/recordingPresence";

  let panel = $state<Panel | null>(null);
  let elapsedMs = $state(0);
  let failed = $state(false);
  let busy = $state(false);
  let release: ReturnType<typeof setTimeout> | undefined;
  const pauseLabel = $derived(t(panel?.paused ? "record.panel.resume" : "record.btn.pause"));

  const expanded = $derived(panel?.lines != null);
  const foldLabel = $derived(t(expanded ? "record.panel.collapse" : "record.panel.expand"));
  const hours = $derived(Math.floor((panel?.elapsedMs ?? 0) / 3_600_000));
  const compactWidth = $derived(168 + (hours ? 22 + 10 * (String(hours).length - 1) : 0));

  onMount(() => {
    let received = false;
    let disposed = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    function update(next: Panel | null) {
      if (disposed) return;
      clearInterval(timer);
      clearTimeout(release);
      panel = next;
      busy = failed = false;
      if (!next) return;
      elapsedMs = next.elapsedMs;
      if (!next.paused) {
        const from = Date.now();
        timer = setInterval(() => { elapsedMs = next.elapsedMs + Date.now() - from; }, 1000);
      }
    }
    const subscription = listen<Panel | null>("recording-panel-update", ({ payload }) => {
      received = true;
      update(payload);
    }, { target: "recording-panel" });
    void subscription.then(async () => {
      const initial = await invoke<Panel | null>("recording_panel_state");
      if (!received) update(initial);
    });
    return () => {
      disposed = true;
      clearInterval(timer);
      clearTimeout(release);
      void subscription.then((unlisten) => unlisten());
    };
  });

  async function send(event: MouseEvent, action: PanelAction) {
    if (!panel || busy || event.detail > 1) return;
    const request: PanelRequest = { token: panel.token, action };
    busy = true;
    // 等主窗口的状态快照确认。若操作已过期或事件未送达，允许用户重试。
    release = setTimeout(() => {
      busy = false;
      failed = true;
    }, 3000);
    try {
      await emitTo("main", "recording-panel-action", request);
    } catch {
      if (request.token !== panel?.token) return;
      clearTimeout(release);
      failed = true;
      busy = false;
    }
  }
</script>

<div class="recording-window">
  {#if panel}
    <div class="bar" class:expanded class:paused={panel.paused}
      style:width={expanded ? "410px" : compactWidth + "px"}>
      {#if panel.lines}
        <header>
          <div class="title" data-tauri-drag-region title={t("record.panel.move")}>
            {t(panel.paused ? "record.panel.paused" : "record.title")}
          </div>
          <button class="main" type="button" disabled={busy} onclick={(e) => send(e, "showMain")}
            title={t("record.panel.showMain")} aria-label={t("record.panel.showMain")}>
            <svg width="18" height="18" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true">
              <rect x="1.8" y="3" width="16.4" height="14" rx="3.1"/>
              <path d="M2 7.4H18"/><path d="M5.2 5.2h.1m2.3 0h.1" stroke-width="1.25" stroke-linecap="round"/>
            </svg>
          </button>
        </header>
        <div class="snippet">
          {#each panel.lines as line, i}
            <div class="line">
              <div class="meta">
                <span>{line.speaker}</span>
                {#if line.startMs !== null}<time>{fmtClock(line.startMs)}</time>{/if}
              </div>
              <div class="text" class:current={i === panel.lines.length - 1}>
                <bdi>{line.text}</bdi>
              </div>
            </div>
          {:else}
            <div class="empty">{t("record.panel.empty")}</div>
          {/each}
        </div>
      {/if}
      <div class="controls">
        <div class="grip" data-tauri-drag-region title={t("record.panel.move")}>
          {#if failed && panel.display === "compact"}
            <span role="status">{t("record.panel.retry")}</span>
          {:else}
            {#if !panel.paused || expanded}
              <span class="wave" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i></span>
            {/if}
            <span class="time" role="timer" aria-label={t(panel.paused ? "record.status.paused" : "record.panel.live")}>
              {fmtClock(elapsedMs)}
            </span>
            {#if panel.paused && !expanded}
              <span class="held">{t("record.status.paused")}</span>
            {/if}
          {/if}
        </div>
        {#if expanded}
          <button class="toggle" type="button" disabled={busy}
            onclick={(e) => send(e, panel?.paused ? "resume" : "pause")}
            title={pauseLabel} aria-label={pauseLabel}>
            {#if panel.paused}
              <Play size={14} fill="currentColor" aria-hidden="true" />
              {t("record.panel.continue")}
            {:else}
              <Pause size={14} fill="currentColor" aria-hidden="true" />
              {t("record.btn.pause")}
            {/if}
          </button>
        {/if}
        <button class="stop" type="button" disabled={busy} onclick={(e) => send(e, "stop")}
          title={t("record.panel.stopLabel")} aria-label={t("record.panel.stopLabel")}>
          <span class="square" aria-hidden="true"></span>
          {#if expanded}{t("record.panel.stop")}{/if}
        </button>
        {#if !expanded}<span class="divider" aria-hidden="true"></span>{/if}
      </div>
      <button class="fold" type="button" disabled={busy} aria-expanded={expanded}
        onclick={(e) => send(e, expanded ? "collapse" : "expand")}
        title={!expanded && panel.paused ? t("record.panel.expandPaused") : foldLabel} aria-label={foldLabel}>
        <ChevronDown size={17} strokeWidth={2.4} aria-hidden="true" />
      </button>
    </div>
    {#if panel.display !== "compact"}
      <div class="hint" role="status" data-tauri-drag-region>
        {#if failed || panel.display === "controlFailed"}
          {t("record.panel.controlFailed")}
        {:else if panel.display === "failed"}
          {t("record.panel.failed")}
        {:else if panel.display === "unlocked"}
          {t("record.panel.unlocked")}
        {:else}
          {t("record.panel.quiet")}
        {/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  :global(body:has(.recording-window)) { margin: 0; overflow: hidden; background: transparent; }
  .recording-window {
    --paper: light-dark(white, #101010);
    --edge: light-dark(#0000001b, #ffffff2b);
    --wash: light-dark(#f4f4f4, #2a2a2a);
    --held: light-dark(#92620e, #efbf66);
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 8px;
    padding: 12px;
    font: 400 13px/1.45 -apple-system, BlinkMacSystemFont, "PingFang SC", system-ui, sans-serif;
    color: var(--ink);
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  .recording-window * { box-sizing: border-box; }
  .bar, .hint {
    max-width: 100%;
    background: var(--paper);
    border: 1px solid var(--edge);
    border-radius: 22px;
    box-shadow: 0 1px 2px var(--edge), 0 4px 11px -3px light-dark(#0d0d0d30, #0009);
  }
  .bar, header, .controls, .grip, button, .hint, .meta, .wave { display: flex; align-items: center; }
  .bar { position: relative; height: 44px; padding: 0 4px 0 12px; }
  .controls, .grip { height: 100%; flex: 1; }
  .grip { gap: 7px; }
  [data-tauri-drag-region] { cursor: grab; }
  [data-tauri-drag-region]:active { cursor: grabbing; }
  .grip * { pointer-events: none; }
  .time { font-size: 15px; line-height: 1; font-weight: 600; letter-spacing: -.3px; font-variant-numeric: tabular-nums; }
  .paused:not(.expanded) .grip { flex-direction: column; justify-content: center; gap: 1px; padding-right: 8px; }
  .paused:not(.expanded) .time { font-size: 14px; line-height: 16px; }
  .held { color: var(--held); font-size: 11px; line-height: 13px; font-weight: 500; }
  .wave { width: 18px; height: 18px; gap: 2px; }
  .wave i {
    width: 2px;
    height: 16px;
    background: var(--record);
    border-radius: 3px;
    transform: scaleY(var(--rest));
    animation: wave 1.5s ease-in-out var(--delay) infinite;
  }
  .wave i:nth-child(1) { --rest: .33; --peak: .48; --delay: -.25s; }
  .wave i:nth-child(2) { --rest: .68; --peak: .87; --delay: -.11s; }
  .wave i:nth-child(3) { --rest: 1; --peak: .75; --delay: 0s; }
  .wave i:nth-child(4) { --rest: .54; --peak: .92; --delay: -.38s; }
  .wave i:nth-child(5) { --rest: .27; --peak: .4; --delay: -.56s; }
  @keyframes wave {
    23% { transform: scaleY(calc(var(--peak) * .57)); }
    46% { transform: scaleY(var(--peak)); }
    70% { transform: scaleY(calc(var(--rest) * .48)); }
    85% { transform: scaleY(calc(var(--peak) * .88)); }
  }
  .paused .wave { justify-content: center; gap: 4px; }
  .paused .wave i { animation: none; transform: scaleY(.72); background: var(--held); }
  .paused .wave i:nth-child(odd) { display: none; }
  .expanded.paused .time { color: var(--ink-secondary); }
  button {
    flex: none;
    justify-content: center;
    gap: 6px;
    width: 30px;
    height: 30px;
    border: 0;
    border-radius: 999px;
    padding: 0;
    background: transparent;
    color: var(--ink-secondary);
    font: inherit;
    font-weight: 500;
    cursor: pointer;
    transition: background-color .15s, transform .14s;
  }
  button:hover, .toggle { background: var(--wash); color: var(--ink); }
  button:active { transform: scale(.93); }
  button:disabled { cursor: default; }
  button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .toggle:hover { background: var(--surface-press); }
  .stop { width: 32px; height: 32px; color: var(--on-primary); background: var(--primary); }
  .stop:hover { color: var(--on-primary); background: var(--primary-pressed); }
  .square { width: 10px; height: 10px; border-radius: 2.25px; background: currentColor; }
  .divider { height: 15px; width: 1px; background: var(--edge); margin: 0 3px 0 8px; }
  .expanded { height: 222px; flex-direction: column; align-items: stretch; border-radius: 20px; padding: 0; }
  .expanded .fold { position: absolute; top: 6px; right: 4px; }
  .expanded .fold :global(svg) { transform: rotate(180deg); }
  header { height: 42px; padding: 0 34px 0 18px; }
  .title { flex: 1; font-size: 14px; font-weight: 600; line-height: 42px; }
  .snippet { height: 120px; padding: 7px 18px 15px; font-size: 15px; line-height: 22px; }
  .line + .line { margin-top: 12px; }
  .meta { gap: 9px; margin-bottom: 3px; font-size: 12px; line-height: 18px; color: var(--ink-secondary); font-weight: 500; }
  .meta time { font-variant-numeric: tabular-nums; font-weight: 400; }
  .meta span, .text { overflow: hidden; text-overflow: ellipsis; }
  /* 新句只露出尾部，长句也不会把控制条向下挤。 */
  .current { direction: rtl; text-align: left; }
  .current bdi { display: inline-block; }
  .expanded:not(.paused) .current bdi::after {
    content: "";
    display: inline-block;
    vertical-align: -2px;
    width: 2px;
    height: 15px;
    margin-left: 3px;
    border-radius: 1px;
    background: var(--record);
    animation: caret 1.2s ease-in-out infinite;
  }
  @keyframes caret { 50% { opacity: .25; } }
  .empty { display: grid; place-items: center; height: 100%; color: var(--ink-secondary); font-size: 13px; }
  .expanded .controls { height: 58px; flex: none; padding: 0 14px 0 18px; border-top: 1px solid var(--edge); gap: 8px; }
  .expanded .controls button { width: 78px; height: 34px; }
  .hint { height: 32px; padding: 0 13px; color: var(--ink-secondary); font-size: 12px; }
  @media (prefers-reduced-motion: reduce) {
    .wave i, .expanded:not(.paused) .current bdi::after { animation: none; }
    button { transition: none; }
  }
</style>
