// 备注附件(图片/文件):拷进笔记目录的 attachments/,备注正文用普通 Markdown 引用
// (`![名字](attachments/a.png)` / `[名字](attachments/a.pdf)`)。存储规则见后端 store/memo_files.rs。
import { convertFileSrc, invoke } from "@tauri-apps/api/core";

export type MemoAttachment = {
  /** 盘上的文件名(已净化、已去重)。 */
  name: string;
  /** 写进备注的相对路径:attachments/<name>。 */
  rel: string;
  image: boolean;
  size: number;
};

export const ATTACH_DIR = "attachments";
/** 单个附件上限(与后端 MAX_ATTACH_BYTES 一致)。 */
export const MEMO_ATTACH_MAX_BYTES = 200 * 1024 * 1024;

export const memoAttachmentsDir = (noteId: string) => invoke<string>("memo_attachments_dir", { noteId });
export const memoAttachPath = (noteId: string, path: string) => invoke<MemoAttachment>("memo_attach_path", { noteId, path });
/** 粘贴进来的内容:原始字节直接当请求体(不走 JSON),笔记 id 与文件名放请求头。 */
export const memoAttachBytes = (noteId: string, name: string, bytes: Uint8Array) =>
  invoke<MemoAttachment>("memo_attach_bytes", bytes, {
    headers: { "x-note-id": encodeURIComponent(noteId), "x-file-name": encodeURIComponent(name) },
  });
/** 文本附件的开头一段(预览用;`truncated` = 文件比这更长)。 */
export const memoAttachmentText = (noteId: string, rel: string) =>
  invoke<{ text: string; truncated: boolean }>("memo_attachment_text", { noteId, rel });
export const memoAttachmentOpen = (noteId: string, rel: string, reveal = false) =>
  invoke<void>("memo_attachment_open", { noteId, rel, reveal });

// ───────────────────────── 纯函数(配单测) ─────────────────────────

function decode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** `attachments/<文件名>`(可带 `./`、可被 %XX 编码)→ 文件名;别的一律 null。与后端 attachment_name 一致。 */
export function attachmentName(src: string | null | undefined): string | null {
  let rel = (src ?? "").trim();
  if (rel.startsWith("./")) rel = rel.slice(2);
  if (!rel.startsWith(`${ATTACH_DIR}/`)) return null;
  const name = decode(rel.slice(ATTACH_DIR.length + 1));
  if (!name || name.startsWith(".") || /[\\/]/.test(name)) return null;
  return name;
}

/** 附件在本机的地址(asset 协议),给 <img>/<video>/<iframe> 用。`dir` 是后端给的附件目录。 */
export function attachmentUrl(dir: string, name: string): string {
  const sep = dir.includes("\\") && !dir.includes("/") ? "\\" : "/";
  return convertFileSrc(`${dir}${sep}${name}`);
}

export type PreviewKind = "image" | "pdf" | "audio" | "video" | "text" | "other";

const KIND_EXTS: Record<Exclude<PreviewKind, "other">, string[]> = {
  image: ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif", "heic"],
  pdf: ["pdf"],
  audio: ["mp3", "m4a", "wav", "aac", "flac", "ogg", "opus"],
  video: ["mp4", "mov", "m4v", "webm"],
  text: ["txt", "md", "markdown", "json", "csv", "tsv", "log", "xml", "yaml", "yml", "toml", "ini", "srt", "vtt", "html", "css", "js", "ts", "py", "rs", "go", "java", "sh", "sql"],
};

export function extOf(name: string): string {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

/** 这个文件在应用里怎么预览(看扩展名);other = 不能在应用里看,交给系统默认应用。 */
export function previewKind(name: string): PreviewKind {
  const ext = extOf(name);
  for (const k of Object.keys(KIND_EXTS) as (keyof typeof KIND_EXTS)[]) {
    if (KIND_EXTS[k].includes(ext)) return k;
  }
  return "other";
}

const MIME_EXT: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/svg+xml": "svg",
  "image/bmp": "bmp",
  "image/tiff": "tiff",
  "image/heic": "heic",
  "application/pdf": "pdf",
};

/**
 * 粘贴内容的文件名。截图在剪贴板里没有像样的名字(统一叫 image.png),换成带时间的名字
 * (`截图-20261202-153012.png`),免得全挤在 image-2、image-3 上认不出来;真文件保留原名。
 */
export function pastedName(file: { name: string; type: string }, now: Date, label: string): string {
  const generic = !file.name || /^image\.[a-z0-9]+$/i.test(file.name) || /^blob$/i.test(file.name);
  if (!generic) return file.name;
  const p = (n: number) => String(n).padStart(2, "0");
  const stamp = `${now.getFullYear()}${p(now.getMonth() + 1)}${p(now.getDate())}-${p(now.getHours())}${p(now.getMinutes())}${p(now.getSeconds())}`;
  const ext = MIME_EXT[file.type] ?? (extOf(file.name) || "bin");
  return `${label}-${stamp}.${ext}`;
}

type ClipboardLike = { files: ArrayLike<File>; types: readonly string[]; getData(t: string): string };

/**
 * 这次粘贴要不要当附件收:剪贴板里有文件才考虑。带格式的文字(从表格/网页复制的内容)往往
 * 同时附一张渲染图——有 HTML、有文字、文件又全是图片时,用户要的是文字,不当附件。
 */
export function filesToAttach(dt: ClipboardLike | null | undefined): File[] {
  if (!dt || !dt.files || dt.files.length === 0) return [];
  const files = Array.from(dt.files);
  const hasHtml = Array.from(dt.types ?? []).includes("text/html");
  const text = dt.getData("text/plain").trim();
  if (hasHtml && text !== "" && files.every((f) => f.type.startsWith("image/"))) return [];
  return files;
}
