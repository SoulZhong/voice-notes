import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { recording } from "./recording.svelte";
import { Presence, requestPanelStop, type Observation, type Panel } from "./recordingPresence";

type Sample = Pick<Observation, "audio" | "locked" | "unlocks">;

// 只在主窗口安装。开录入口包括托盘、快捷键和 MCP,全部走已有的录音状态。
export function setupRecordingPanel() {
  const session = $derived(recording.isLive ? recording.statusVersion : null);
  let failure: { session: number; until: number } | null = null;
  let queue = Promise.resolve();
  let last = "";

  // 串行化建窗/显隐,让慢速首次建窗之后的隐藏请求始终排在最后。
  function publish(panel: Panel | null) {
    const key = panel ? [panel.token, panel.paused, panel.display].join("/") : "hidden";
    if (key === last) return;
    last = key;
    queue = queue.then(() => invoke<void>("sync_recording_panel", { panel })).catch((err) => {
      if (last === key) last = "";
      console.warn("recording panel unavailable", err);
    });
  }

  $effect(() => {
    const version = session;
    if (version === null) {
      publish(null);
      return;
    }
    const token = crypto.getRandomValues(new Uint32Array(4)).join("-");
    const presence = new Presence();
    let current: Sample = { locked: null, audio: "missing" };
    let visible = false;
    let disposed = false;
    let sampling = false;
    let display: Panel["display"] | null = null;

    function render() {
      if (disposed || session !== version) return;
      const failed = failure?.session === version && Date.now() < failure.until;
      const mode = failed && current.locked === false ? "failed" : display;
      visible = mode !== null;
      publish(mode && {
        token, display: mode, paused: recording.paused,
        elapsedMs: Math.max(0, Math.round(recording.elapsedMs)),
      });
    }

    async function sample() {
      if (sampling) return;
      sampling = true;
      try {
        current = await invoke<Sample>("sample_recording_presence");
      } catch {
        current = { locked: null, audio: "missing" };
      } finally {
        sampling = false;
      }
      if (disposed || session !== version) return;
      display = presence.observe(Date.now(), {
        ...current,
        focused: document.hasFocus() && !document.hidden,
        paused: recording.paused,
      });
      render();
    }

    const stop = listen<string>("recording-panel-stop", async ({ payload }) => {
      if (disposed || session !== version) return;
      try {
        await requestPanelStop(visible ? token : null, payload, recording);
      } catch {
        // stop() 会先切到 stopping,失败时恢复原状态,新挂载的 effect 也能看到失败提示。
        failure = { session: version, until: Date.now() + 10_000 };
      }
    }, { target: "main" });

    void sample();
    const interval = setInterval(sample, 1000);
    return () => {
      disposed = true;
      clearInterval(interval);
      void stop.then((unlisten) => unlisten());
      publish(null);
    };
  });
}
