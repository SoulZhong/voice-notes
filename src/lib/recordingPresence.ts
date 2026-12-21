export type Observation = {
  focused: boolean;
  locked: boolean | null;
  unlocks?: number;
  audio: "speech" | "quiet" | "missing";
  paused: boolean;
};
export type Display = "compact" | "quiet" | "unlocked";
export type PanelLine = { speaker: string; startMs: number | null; text: string };
export type Panel = {
  token: string;
  elapsedMs: number;
  paused: boolean;
  display: Display | "failed" | "controlFailed";
  // null 表示收起；展开但还没有转写时是空数组。
  lines: PanelLine[] | null;
};
export type ViewAction = "expand" | "collapse" | "showMain";
export type PanelAction = "pause" | "resume" | "stop" | ViewAction;
export type PanelRequest = { token: string; action: PanelAction };

const QUIET_MS = 5 * 60_000;
const EXPAND_MS = 10_000;
const COOLDOWN_MS = 60_000;

// 每次开录(含续录)独立一份。只决定展示内容,没有操作录音的能力。
export class Presence {
  private locked = false;
  private unlocks?: number;
  private lastSample = 0;
  private quietSince: number | null = null;
  private reminded = false;
  private hint: "quiet" | "unlocked" | null = null;
  private lastHint = -Infinity;

  dismissHint() {
    this.hint = null;
  }

  observe(now: number, { focused, locked, unlocks, audio, paused }: Observation): Display | null {
    const missedEdge = this.unlocks !== undefined && unlocks !== undefined && unlocks > this.unlocks;
    const unlocked = (this.locked || missedEdge) && locked === false;
    this.unlocks = unlocks ?? this.unlocks;
    this.locked = locked ?? this.locked;
    // 休眠、暂停、断流的时间都不能算进静音。断流也不能重新武装已提醒过的静音段。
    const gap = now - this.lastSample > 5000;
    this.lastSample = now;
    if (gap || paused || this.locked || unlocked || audio !== "quiet") this.quietSince = null;
    if (audio === "speech" || paused) this.reminded = false;
    if (paused || this.locked || now - this.lastHint >= EXPAND_MS ||
        (this.hint === "quiet" && audio !== "quiet")) this.hint = null;
    if (this.locked) return null;
    if (!paused && audio === "quiet") this.quietSince ??= now;
    const quiet = !this.reminded && this.quietSince !== null && now - this.quietSince >= QUIET_MS;
    if (!paused && now - this.lastHint >= COOLDOWN_MS && (unlocked || quiet)) {
      this.hint = unlocked ? "unlocked" : "quiet";
      this.lastHint = now;
      if (quiet) this.reminded = true;
    }
    return this.hint ?? (focused ? null : "compact");
  }
}

// 操作由主窗口执行。暂停和继续分别校验目标状态，避免重复或延迟的点击反转录音状态。
export async function requestPanelAction(
  visibleToken: string | null,
  request: PanelRequest,
  recording: {
    pending: boolean; isLive: boolean; paused: boolean;
    pause(): Promise<void>; unpause(): Promise<void>; stop(): Promise<void>;
  },
  changeView: (action: ViewAction) => Promise<void>,
) {
  if (!visibleToken || request?.token !== visibleToken || !recording.isLive || recording.pending) return false;
  switch (request.action) {
    case "pause":
      if (recording.paused) return false;
      await recording.pause();
      break;
    case "resume":
      if (!recording.paused) return false;
      await recording.unpause();
      break;
    case "stop":
      await recording.stop();
      break;
    case "expand":
    case "collapse":
    case "showMain":
      await changeView(request.action);
      break;
    default:
      return false;
  }
  return true;
}
