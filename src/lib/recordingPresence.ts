export type Observation = {
  focused: boolean;
  locked: boolean | null;
  unlocks?: number;
  audio: "speech" | "quiet" | "missing";
  paused: boolean;
};
export type Display = "compact" | "quiet" | "unlocked";
export type Panel = {
  token: string;
  elapsedMs: number;
  paused: boolean;
  display: Display | "failed";
};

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

// 只接受仍可见的这次录音。stop() 同步置 pending,与主窗口共用同一道防重入闸。
export async function requestPanelStop(
  visibleToken: string | null,
  clicked: string,
  recording: { pending: boolean; isLive: boolean; stop(): Promise<void> },
) {
  if (visibleToken === clicked && recording.isLive && !recording.pending) await recording.stop();
}
