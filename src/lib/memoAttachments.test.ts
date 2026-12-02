import { describe, expect, it } from "vitest";
import { Schema } from "@milkdown/kit/prose/model";
import { attachmentName, extOf, filesToAttach, pastedName, previewKind } from "./memoAttachments";
import { isBlank } from "./editor/memoDocSchema";

describe("attachmentName", () => {
  it("只认 attachments/ 下的单层文件名", () => {
    expect(attachmentName("attachments/白板.png")).toBe("白板.png");
    expect(attachmentName("./attachments/a.pdf")).toBe("a.pdf");
    expect(attachmentName("attachments/%E5%9B%BE.png")).toBe("图.png");
    for (const bad of ["", null, "https://x.com/a.png", "attachments/", "attachments/../meta.json", "attachments/%2E%2E/x", "attachments/a/b.png", "attachments/.x", "attachmentsX/a.png", "/attachments/a.png"]) {
      expect(attachmentName(bad), String(bad)).toBeNull();
    }
  });
});

describe("previewKind", () => {
  it("按扩展名分预览方式", () => {
    expect(previewKind("a.PNG")).toBe("image");
    expect(previewKind("报价.pdf")).toBe("pdf");
    expect(previewKind("r.m4a")).toBe("audio");
    expect(previewKind("v.mov")).toBe("video");
    expect(previewKind("n.md")).toBe("text");
    expect(previewKind("方案.docx")).toBe("other");
    expect(previewKind("无扩展名")).toBe("other");
    expect(extOf(".hidden")).toBe("");
  });
});

describe("pastedName", () => {
  const now = new Date(2026, 11, 2, 15, 30, 12);
  it("截图没有像样的名字:换成带时间的", () => {
    expect(pastedName({ name: "image.png", type: "image/png" }, now, "截图")).toBe("截图-20261202-153012.png");
    expect(pastedName({ name: "", type: "image/jpeg" }, now, "截图")).toBe("截图-20261202-153012.jpg");
  });
  it("真文件保留原名", () => {
    expect(pastedName({ name: "报价单.pdf", type: "application/pdf" }, now, "截图")).toBe("报价单.pdf");
    expect(pastedName({ name: "image-final.png", type: "image/png" }, now, "截图")).toBe("image-final.png");
  });
});

describe("filesToAttach", () => {
  const img = { name: "image.png", type: "image/png" } as File;
  const pdf = { name: "a.pdf", type: "application/pdf" } as File;
  const dt = (files: File[], data: Record<string, string>) => ({
    files,
    types: Object.keys(data),
    getData: (t: string) => data[t] ?? "",
  });
  it("没有文件不收", () => {
    expect(filesToAttach(null)).toEqual([]);
    expect(filesToAttach(dt([], { "text/plain": "x" }))).toEqual([]);
  });
  it("截图、复制的文件、网页上复制的图片:收", () => {
    expect(filesToAttach(dt([img], {}))).toEqual([img]);
    expect(filesToAttach(dt([pdf], { "text/plain": "a.pdf" }))).toEqual([pdf]);
    expect(filesToAttach(dt([img], { "text/html": "<img src=x>", "text/plain": "" }))).toEqual([img]);
  });
  it("表格/带格式文字附带的渲染图:不收,照常粘文字", () => {
    expect(filesToAttach(dt([img], { "text/html": "<table>…</table>", "text/plain": "A\tB" }))).toEqual([]);
  });
});

describe("isBlank", () => {
  const schema = new Schema({
    nodes: {
      doc: { content: "paragraph+" },
      paragraph: { content: "inline*", group: "block" },
      image: { inline: true, group: "inline", attrs: { src: { default: "" } } },
      text: { group: "inline" },
    },
  });
  const p = (...c: Parameters<typeof schema.nodes.paragraph.create>[1][]) => schema.nodes.paragraph.create(null, c as never);
  it("只放一张图的段落也算写了东西(要打时间点)", () => {
    expect(isBlank(p())).toBe(true);
    expect(isBlank(p(schema.text("  ")))).toBe(true);
    expect(isBlank(p(schema.text("字")))).toBe(false);
    expect(isBlank(p(schema.nodes.image.create({ src: "attachments/a.png" })))).toBe(false);
  });
});
