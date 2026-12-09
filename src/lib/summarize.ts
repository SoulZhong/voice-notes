// AI 梳理:按选定的 skill 把笔记梳理成要点。后端见 src-tauri/src/summarize/。
import { invoke } from "@tauri-apps/api/core";

export type SkillInfo = {
  id: string;
  name: string;
  description: string;
  order: number;
  builtin: boolean;
  versions: number;
};

export type SummaryRun = {
  id: string;
  skill_id: string;
  skill_name: string;
  skill_sha256: string;
  model: string;
  executor_label: string;
  created_at: string;
  guidance: string;
  transcript_chars: number;
  duration_ms: number;
  /** 人工改过的时间;没有 = 仍是模型原文。 */
  edited_at?: string | null;
};

export type NoteSummaries = {
  executor: string | null;
  executor_error: string | null;
  runs: SummaryRun[];
  last_guidance: string;
};

export const skillList = () => invoke<SkillInfo[]>("summarize_skill_list");
export const skillGet = (id: string) => invoke<string>("summarize_skill_get", { id });
export const skillSave = (id: string, raw: string) => invoke<void>("summarize_skill_save", { id, raw });
export const skillCreate = (raw?: string) => invoke<string>("summarize_skill_create", { raw: raw ?? null });
export const skillImport = (path: string) => invoke<string>("summarize_skill_import", { path });
export const skillDelete = (id: string) => invoke<void>("summarize_skill_delete", { id });
export const skillHistory = (id: string) => invoke<string[]>("summarize_skill_history", { id });
export const skillVersion = (id: string, version: string) =>
  invoke<string>("summarize_skill_version", { id, version });
export const skillRestore = (id: string, version: string) =>
  invoke<void>("summarize_skill_restore", { id, version });

export const summaryStatus = (noteId: string) => invoke<NoteSummaries>("summarize_status", { noteId });
export const summaryRun = (noteId: string, skillId: string, guidance: string) =>
  invoke<SummaryRun>("summarize_run", { noteId, skillId, guidance });
export const summaryGet = (noteId: string, runId: string) =>
  invoke<{ meta: SummaryRun; markdown: string }>("summarize_get", { noteId, runId });
/** 保存人工修改;第一次修改前后端会保留一份模型原文。 */
export const summarySave = (noteId: string, runId: string, markdown: string) =>
  invoke<SummaryRun>("summarize_save", { noteId, runId, markdown });
export const summaryDelete = (noteId: string, runId: string) =>
  invoke<void>("summarize_delete", { noteId, runId });

/** 历史版本文件名 20261209-152400123.md → 2026-12-09 15:24:00。 */
export function versionLabel(name: string): string {
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})/.exec(name);
  return m ? `${m[1]}-${m[2]}-${m[3]} ${m[4]}:${m[5]}:${m[6]}` : name;
}

/** `mm:ss` / `h:mm:ss` → 毫秒;格式不对返回 null。 */
export function clockToMs(s: string): number | null {
  const parts = s.split(":").map((p) => Number(p));
  if (parts.length < 2 || parts.length > 3 || parts.some((n) => !Number.isInteger(n) || n < 0)) return null;
  const [h, m, sec] = parts.length === 3 ? parts : [0, parts[0], parts[1]];
  if (m >= 60 && parts.length === 3) return null;
  if (sec >= 60) return null;
  return ((h * 60 + m) * 60 + sec) * 1000;
}

/**
 * 编辑器序列化结果的清理:remark 会把正文里的 `[00:01]` 转义成 `\[00:01\]`(怕被当成链接),
 * 还原回去,让存盘的 Markdown 在别处(复制、导出、Agent 读取)也保持 `[mm:ss]` 原样。
 */
export function tidyDigestMarkdown(md: string): string {
  return md.replace(/\\\[(\d{1,2}:\d{2}(?::\d{2})?)\\?\]/g, "[$1]").trimEnd() + "\n";
}
