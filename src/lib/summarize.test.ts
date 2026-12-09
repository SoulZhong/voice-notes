import { describe, expect, it } from "vitest";
import { clockToMs, tidyDigestMarkdown, versionLabel } from "./summarize";

describe("clockToMs", () => {
  it("parses mm:ss and h:mm:ss like the backend's fmt_clock", () => {
    expect(clockToMs("00:01")).toBe(1000);
    expect(clockToMs("01:05")).toBe(65000);
    expect(clockToMs("1:02:05")).toBe(3725000);
  });
  it("rejects malformed clocks", () => {
    for (const bad of ["1", "00:60", "1:60:00", "a:bc", "1:2:3:4", "-1:00"]) expect(clockToMs(bad)).toBeNull();
  });
});

describe("tidyDigestMarkdown", () => {
  it("unescapes timestamps that remark escaped and normalises the trailing newline", () => {
    expect(tidyDigestMarkdown("- 周五上线 \\[00:01\\]\\[1:02:05] 结束\n\n\n")).toBe("- 周五上线 [00:01][1:02:05] 结束\n");
  });
  it("leaves other brackets alone", () => {
    expect(tidyDigestMarkdown("\\[注意\\] [99:99]")).toBe("\\[注意\\] [99:99]\n");
  });
});

describe("versionLabel", () => {
  it("formats history file names", () => {
    expect(versionLabel("20261209-152400123.md")).toBe("2026-12-09 15:24:00");
    expect(versionLabel("weird.md")).toBe("weird.md");
  });
});
