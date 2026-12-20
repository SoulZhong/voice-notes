<script lang="ts">
  import { onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import { emitTo, listen } from "@tauri-apps/api/event";
  import { t } from "$lib/i18n/index.svelte";
  import { fmtClock } from "$lib/memos";
  import type { Panel } from "$lib/recordingPresence";

  let panel = $state<Panel | null>(null);
  let elapsedMs = $state(0);
  let failed = $state(false);
  let busy = $state(false);

  onMount(() => {
    let received = false;
    let disposed = false;
    let timer: ReturnType<typeof setInterval> | undefined;
    function update(next: Panel | null) {
      if (disposed) return;
      clearInterval(timer);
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
      void subscription.then((unlisten) => unlisten());
    };
  });

  async function end() {
    if (!panel || busy) return;
    busy = true;
    try {
      await emitTo("main", "recording-panel-stop", panel.token);
    } catch {
      failed = true;
    } finally {
      busy = false;
    }
  }
</script>

{#if panel}
  <div class="bar" class:paused={panel.paused}>
    <div class="grip" data-tauri-drag-region title={t("record.panel.move")}>
      <span class="dots" aria-hidden="true"></span>
      <span class="indicator" aria-hidden="true"></span>
      {#if failed && panel.display === "compact"}
        <span class="label" role="status">{t("record.panel.retry")}</span>
      {:else}
        <span class="label">{t(panel.paused ? "record.status.paused" : "record.panel.live")}</span>
        <span class="time">{fmtClock(elapsedMs)}</span>
      {/if}
    </div>
    <button type="button" disabled={busy} onclick={end}
      title={t("record.panel.stopLabel")} aria-label={t("record.panel.stopLabel")}>
      <span class="square" aria-hidden="true"></span>
      {t("record.panel.stop")}
    </button>
  </div>
  {#if panel.display !== "compact"}
    <div class="hint" role="status" data-tauri-drag-region>
      {#if failed || panel.display === "failed"}
        {t("record.panel.failed")}
      {:else if panel.display === "unlocked"}
        {t("record.panel.unlocked")}
      {:else}
        {t("record.panel.quiet")}
      {/if}
    </div>
  {/if}
{/if}

<style>
  :global(body) { margin: 0; overflow: hidden; background: var(--canvas); }
  .bar, .grip, button, .hint {
    display: flex;
    align-items: center;
    box-sizing: border-box;
    user-select: none;
    white-space: nowrap;
  }
  .bar {
    height: 52px;
    padding: 0 10px;
    color: var(--ink);
    font-size: 13px;
    gap: 8px;
  }
  .grip { cursor: grab; height: 100%; flex: 1; gap: 7px; min-width: 0; }
  .grip:active { cursor: grabbing; }
  .grip > * { pointer-events: none; }
  .dots {
    width: 10px;
    height: 15px;
    background: radial-gradient(circle, var(--ink-faint) 1px, transparent 1.25px) 0 0 / 5px 5px;
  }
  .indicator { width: 8px; height: 8px; border-radius: 50%; background: var(--record); }
  .paused .indicator {
    border-radius: 0;
    background: linear-gradient(90deg, var(--warning-ink) 35%, transparent 35% 65%, var(--warning-ink) 65%);
  }
  .label { font-weight: 500; overflow: hidden; text-overflow: ellipsis; }
  .dots, .indicator, .time, button { flex-shrink: 0; }
  .time { font-variant-numeric: tabular-nums; font-size: 14px; font-weight: 600; }
  button {
    height: 32px;
    padding: 0 12px;
    gap: 6px;
    color: var(--on-primary);
    background: var(--primary);
    border-radius: 999px;
    border: 0;
    font-size: 13px;
    font-weight: 500;
    cursor: pointer;
  }
  button:hover { background: var(--primary-pressed); }
  button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .square { width: 9px; height: 9px; border-radius: 2px; background: currentColor; }
  .hint {
    height: 32px;
    justify-content: center;
    border-top: 1px solid var(--hairline);
    background: var(--surface);
    color: var(--ink-secondary);
    font-size: 12px;
    cursor: grab;
  }
</style>
