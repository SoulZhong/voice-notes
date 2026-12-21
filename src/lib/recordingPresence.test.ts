import { describe, expect, it, vi } from "vitest";
import { Presence, requestPanelAction, type Observation, type PanelAction } from "./recordingPresence";

const background: Observation = { focused: false, locked: false, audio: "quiet", paused: false };
const sample = (p: Presence, seconds: number, changes: Partial<Observation> = {}) =>
  p.observe(seconds * 1000, { ...background, ...changes });

describe("recording presence", () => {
  it("shows a compact bar away from the main window, including while paused", () => {
    const p = new Presence();
    expect(sample(p, 0, { focused: true })).toBe(null);
    expect(sample(p, 1)).toBe("compact");
    expect(sample(p, 2, { paused: true })).toBe("compact");
    expect(sample(p, 3, { focused: true })).toBe(null);
  });

  it("reminds once after five quiet minutes, collapses at 10s and rearms on speech", () => {
    const p = new Presence();
    for (let t = 0; t < 300; t++) expect(sample(p, t)).toBe("compact");
    expect(sample(p, 300)).toBe("quiet");
    expect(sample(p, 309)).toBe("quiet");
    for (let t = 310; t < 650; t++) expect(sample(p, t)).toBe("compact");
    sample(p, 650, { audio: "speech" });
    for (let t = 651; t < 951; t++) expect(sample(p, t)).toBe("compact");
    expect(sample(p, 951)).toBe("quiet");
    expect(sample(p, 952, { audio: "speech" })).toBe("compact");
  });

  it.each([{ paused: true }, { audio: "missing" }, { audio: "speech" }] as const)(
    "does not count a pause, capture gap or speech as quiet (%o)", (change) => {
      const p = new Presence();
      for (let t = 0; t < 300; t++) sample(p, t);
      expect(sample(p, 300, change)).toBe("compact");
      expect(sample(p, 301)).toBe("compact");
      expect(sample(p, 700)).toBe("compact"); // sleep / suspended webview
    },
  );

  it("requires a real lock edge and gives unlock priority over quiet", () => {
    const p = new Presence();
    for (let t = 0; t < 300; t++) sample(p, t);
    expect(sample(p, 300, { locked: true })).toBe(null);
    expect(sample(p, 302, { locked: null })).toBe(null);
    expect(sample(p, 305, { focused: true })).toBe("unlocked");
    expect(sample(p, 314)).toBe("unlocked");
    expect(sample(p, 315, { focused: true })).toBe(null);
    sample(p, 316, { locked: true });
    expect(sample(p, 317)).toBe("compact"); // cooldown
    expect(sample(new Presence(), 318)).toBe("compact");
  });

  it("never asks to end a paused recording on unlock", () => {
    const p = new Presence();
    sample(p, 0, { locked: true });
    expect(sample(p, 120, { paused: true })).toBe("compact");
    expect(sample(p, 121)).toBe("compact");
  });

  it("remembers lock and unlock between ticks without replaying a previous session", () => {
    const p = new Presence();
    expect(sample(p, 0, { unlocks: 7 })).toBe("compact");
    expect(sample(p, 600, { unlocks: 8 })).toBe("unlocked");
    expect(sample(p, 610, { unlocks: 8 })).toBe("compact");
  });

  it("does not lose a quiet interval or incorrectly count a focus change as speech", () => {
    const p = new Presence();
    for (let t = 0; t < 300; t++) sample(p, t, { focused: t % 2 === 0 });
    expect(sample(p, 300, { focused: true })).toBe("quiet");
    expect(sample(p, 301, { paused: true, focused: true })).toBe(null);
  });
});

describe("panel controls", () => {
  function controls() {
    return {
      isLive: true, pending: false, paused: false,
      pause: vi.fn(), unpause: vi.fn(), stop: vi.fn(),
    };
  }

  it.each(["pause", "resume", "stop", "expand", "collapse", "showMain"] as PanelAction[])(
    "ignores stale, hidden, busy and inactive requests for %s", async (action) => {
      const rec = { ...controls(), paused: action === "resume" };
      const expand = vi.fn();
      const send = (token: string | null) => requestPanelAction(token, { token: "now", action }, rec, expand);
      await send("old");
      await send(null);
      rec.pending = true;
      await send("now");
      rec.pending = false;
      rec.isLive = false;
      await send("now");
      expect([rec.pause, rec.unpause, rec.stop, expand].every(fn => !fn.mock.calls.length)).toBe(true);
    },
  );

  it("uses explicit pause and resume, never toggles on duplicate requests", async () => {
    const rec = controls();
    const expand = vi.fn();
    const send = (action: PanelAction) => requestPanelAction("now", { token: "now", action }, rec, expand);
    await send("resume");
    await send("pause");
    rec.paused = true;
    await send("pause");
    await send("expand");
    expect(expand).toHaveBeenCalledOnce();
    expect(rec.unpause).not.toHaveBeenCalled();
    expect(rec.stop).not.toHaveBeenCalled();
    await send("resume");
    rec.paused = false;
    await send("resume");
    expect(rec.pause).toHaveBeenCalledOnce();
    expect(rec.unpause).toHaveBeenCalledOnce();
    rec.paused = true;
    await send("stop");
    expect(rec.stop).toHaveBeenCalledOnce();
  });

  it("keeps folding and returning to the main window separate from recording controls", async () => {
    const rec = controls();
    const changeView = vi.fn();
    for (const action of ["expand", "collapse", "showMain"] as const) {
      await requestPanelAction("now", { token: "now", action }, rec, changeView);
    }
    expect(changeView.mock.calls).toEqual([["expand"], ["collapse"], ["showMain"]]);
    expect([rec.pause, rec.unpause, rec.stop].every(fn => !fn.mock.calls.length)).toBe(true);
  });

  it("dismisses an unlock reminder on return to the main window without starting a new one", () => {
    const p = new Presence();
    sample(p, 0, { locked: true });
    expect(sample(p, 1)).toBe("unlocked");
    p.dismissHint();
    expect(sample(p, 2, { focused: true })).toBe(null);
    expect(sample(p, 3)).toBe("compact");
  });
});
