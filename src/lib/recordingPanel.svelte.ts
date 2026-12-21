import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { goto } from "$app/navigation";
import { recording } from "./recording.svelte";
import { speakerLabel } from "./notes";
import { Presence, requestPanelAction, type Observation, type Panel, type PanelLine, type PanelRequest, type ViewAction } from "./recordingPresence";

type Sample = Pick<Observation, "audio" | "locked" | "unlocks">;

// 和录制页使用同一份数据。临时字幕没有起始时间，定稿后再补时间和说话人。
function recentLines(): PanelLine[] {
  const lines: PanelLine[] = [];
  for (const source of ["mic", "system"] as const) {
    const text = (source === "mic" ? recording.partialMic : recording.partialSystem).trim();
    if (text) lines.push({ speaker: speakerLabel(null, source, recording.speakers), startMs: null, text });
  }
  const finals = recording.finals;
  for (let i = finals.length - 1; lines.length < 2 && i >= 0; i--) {
    const line = finals[i];
    if (!line.text.trim()) continue;
    lines.unshift({
      speaker: speakerLabel(line.speaker, line.source, recording.speakers),
      startMs: line.start_ms,
      text: line.text.trim(),
    });
  }
  return lines;
}

// 只在主窗口安装。开录入口包括托盘、快捷键和 MCP,全部走已有的录音状态。
export function setupRecordingPanel() {
  const session = $derived(recording.isLive ? recording.statusVersion : null);
  let failure: { session: number; until: number; display: "failed" | "controlFailed" } | null = null;
  let queue = Promise.resolve();
  let last = "";

  // 串行化建窗/显隐,让慢速首次建窗之后的隐藏请求始终排在最后。
  function publish(panel: Panel | null, minimizeMain = false) {
    // 浮窗自己走表。跨小时要给长计时留空间，平时只发送内容变化。
    const key = panel ? JSON.stringify([panel.token, panel.paused, panel.display,
      Math.floor(panel.elapsedMs / 3_600_000), panel.lines]) : "hidden";
    if (key === last && !minimizeMain) return;
    last = key;
    queue = queue.then(async () => {
      await invoke<void>("sync_recording_panel", { panel });
      // 建窗失败、已结束或已切换视图时，保留主窗口的录音控件。
      if (minimizeMain && last === key && recording.isRecording) {
        await getCurrentWindow().minimize();
      }
    }).catch((err) => {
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
    let token: string | null = null;
    const presence = new Presence();
    let current: Sample = { locked: null, audio: "missing" };
    let expanded = false;
    let disposed = false;
    let sampling = false;
    let minimizing = false;
    let display: Panel["display"] | null = null;

    function render(minimizeMain = false) {
      if (disposed || session !== version) return;
      const mode = failure?.session === version && Date.now() < failure.until && current.locked === false
        ? failure.display : display;
      if (mode === null) {
        expanded = false;
        token = null;
        publish(null);
        return;
      }
      token ??= crypto.getRandomValues(new Uint32Array(4)).join("-");
      publish({
        token, display: mode, paused: recording.paused,
        elapsedMs: Math.max(0, Math.round(recording.elapsedMs)),
        lines: expanded ? recentLines() : null,
      }, minimizeMain);
    }

    async function sample() {
      if (sampling) return;
      sampling = true;
      try {
        const next = await invoke<Sample>("sample_recording_presence");
        // 休眠期间可能完全错过锁屏采样。解锁时也必须回到无字幕的胶囊。
        if ((next.unlocks ?? 0) > (current.unlocks ?? 0)) expanded = false;
        current = next;
      } catch {
        current = { locked: null, audio: "missing" };
      } finally {
        sampling = false;
      }
      if (disposed || session !== version) return;
      const minimizeMain = recording.takeMinimizeOnStart() && !current.locked && !expanded;
      // 首次建窗可能跨过下一轮采样。期间主窗口仍有焦点，不能因此撤销浮窗。
      if (minimizeMain) minimizing = true;
      display = presence.observe(Date.now(), {
        ...current,
        focused: !minimizing && document.hasFocus() && !document.hidden,
        paused: recording.paused,
      });
      render(minimizeMain);
      if (minimizeMain) {
        await queue;
        minimizing = false;
      }
    }

    async function changeView(action: ViewAction) {
      if (action !== "showMain") {
        expanded = action === "expand";
        return;
      }
      await invoke("show_recording_main");
      if (disposed || session !== version) return;
      if (window.location.pathname !== "/record") await goto("/record");
      presence.dismissHint();
      display = null;
    }

    let sending = false;
    const actions = listen<PanelRequest>("recording-panel-action", async ({ payload }) => {
      if (disposed || sending || session !== version || !payload) return;
      if (!expanded && payload.action !== "expand" && payload.action !== "stop") return;
      sending = true;
      try {
        const accepted = await requestPanelAction(token, payload, recording, changeView);
        if (!accepted || disposed || session !== version) return;
        failure = null;
        if (payload.action === "pause" || payload.action === "resume") await sample();
        else render();
      } catch {
        // stop() 会先切到 stopping,失败时恢复原状态,新挂载的 effect 也能看到失败提示。
        failure = {
          session: version, until: Date.now() + 10_000,
          display: payload.action === "stop" ? "failed" : "controlFailed",
        };
        render();
      } finally {
        sending = false;
      }
    }, { target: "main" });

    void sample();
    const interval = setInterval(sample, 1000);
    return () => {
      disposed = true;
      clearInterval(interval);
      void actions.then((unlisten) => unlisten());
      publish(null);
    };
  });
}
