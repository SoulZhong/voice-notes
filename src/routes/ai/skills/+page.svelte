<script lang="ts">
  // 梳理 Skill 管理:新建、导入 SKILL.md、编辑、删除、退回历史版本。
  import { onMount } from "svelte";
  import { goto } from "$app/navigation";
  import { open as pickFile } from "@tauri-apps/plugin-dialog";
  import { t } from "$lib/i18n/index.svelte";
  import { Button } from "$lib/ui/components/button";
  import { Textarea } from "$lib/ui/components/textarea";
  import {
    skillCreate,
    skillDelete,
    skillGet,
    skillHistory,
    skillImport,
    skillList,
    skillRestore,
    skillSave,
    skillVersion,
    versionLabel,
    type SkillInfo,
  } from "$lib/summarize";

  let skills = $state<SkillInfo[]>([]);
  let selected = $state("");
  let raw = $state("");
  let saved = $state("");
  let history = $state<string[]>([]);
  let preview = $state<{ version: string; raw: string } | null>(null);
  let error = $state("");
  let notice = $state("");
  let busy = $state(false);
  /** 有未保存修改时,第一次点别的 skill 只提示;再点同一个才切换。 */
  let pendingSwitch = $state<string | null>(null);
  let confirmDelete = $state(false);

  const dirty = $derived(raw !== saved);
  const current = $derived(skills.find((s) => s.id === selected) ?? null);

  async function refresh() {
    skills = await skillList();
  }

  onMount(async () => {
    try {
      await refresh();
      if (skills[0]) await select(skills[0].id, true);
    } catch (e) {
      error = String(e);
    }
  });

  async function select(id: string, force = false) {
    if (!force && dirty && pendingSwitch !== id) {
      pendingSwitch = id;
      notice = t("summarize.skills.unsavedSwitch");
      return;
    }
    pendingSwitch = null;
    notice = "";
    error = "";
    confirmDelete = false;
    preview = null;
    try {
      const text = await skillGet(id);
      selected = id;
      raw = text;
      saved = text;
      history = await skillHistory(id);
    } catch (e) {
      error = String(e);
    }
  }

  async function create() {
    error = "";
    try {
      const id = await skillCreate();
      await refresh();
      await select(id, true);
    } catch (e) {
      error = String(e);
    }
  }

  async function importSkill() {
    error = "";
    const path = await pickFile({
      multiple: false,
      directory: false,
      title: t("summarize.skills.importTitle"),
      filters: [{ name: "Markdown", extensions: ["md", "markdown"] }],
    });
    if (typeof path !== "string") return;
    try {
      const id = await skillImport(path);
      await refresh();
      await select(id, true);
      notice = t("summarize.skills.imported", { name: current?.name ?? id });
    } catch (e) {
      error = String(e);
    }
  }

  async function save() {
    if (!selected) return;
    busy = true;
    error = "";
    try {
      await skillSave(selected, raw);
      saved = raw;
      history = await skillHistory(selected);
      await refresh();
      notice = t("summarize.skills.saved");
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function remove() {
    if (!selected) return;
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    confirmDelete = false;
    try {
      await skillDelete(selected);
      selected = "";
      raw = saved = "";
      history = [];
      await refresh();
      if (skills[0]) await select(skills[0].id, true);
    } catch (e) {
      error = String(e);
    }
  }

  async function openVersion(version: string) {
    try {
      preview = { version, raw: await skillVersion(selected, version) };
    } catch (e) {
      error = String(e);
    }
  }

  async function restore() {
    if (!preview) return;
    try {
      await skillRestore(selected, preview.version);
      await select(selected, true);
      await refresh();
      notice = t("summarize.skills.restored");
    } catch (e) {
      error = String(e);
    }
  }
</script>

<div class="page">
  <header class="topbar">
    <div class="title">
      <button type="button" class="link" onclick={() => goto("/ai")}>{t("summarize.skills.backToAi")}</button>
      <h1>{t("summarize.skills.title")}</h1>
    </div>
    <div class="actions">
      <Button variant="outline" size="sm" onclick={create}>{t("summarize.skills.new")}</Button>
      <Button variant="outline" size="sm" onclick={importSkill}>{t("summarize.skills.import")}</Button>
    </div>
  </header>
  <p class="muted">{t("summarize.skills.importHint")}</p>

  {#if error}
    <div class="banner danger" role="alert">{error}</div>
  {:else if notice}
    <div class="banner">{notice}</div>
  {/if}

  <div class="layout">
    <ul class="list">
      {#each skills as s (s.id)}
        <li>
          <button type="button" class="item" class:active={s.id === selected} onclick={() => select(s.id)}>
            <span class="name">{s.name}</span>
            <span class="meta">
              {#if s.builtin}<span class="chip">{t("summarize.skills.builtin")}</span>{/if}
              {#if s.versions > 0}{t("summarize.skills.versions", { n: s.versions })}{/if}
            </span>
            {#if s.description}<span class="desc">{s.description}</span>{/if}
          </button>
        </li>
      {/each}
    </ul>

    <section class="editor">
      {#if !selected}
        <p class="muted">{t("summarize.skills.empty")}</p>
      {:else}
        <p class="muted small">{t("summarize.skills.formatHint")}</p>
        <Textarea class="code" rows={22} bind:value={raw} spellcheck={false} />
        <div class="bar">
          <Button size="sm" disabled={!dirty || busy} onclick={save}>{t("summarize.skills.save")}</Button>
          <Button variant="outline" size="sm" disabled={!dirty} onclick={() => (raw = saved)}>
            {t("summarize.skills.revert")}
          </Button>
          <span class="grow"></span>
          <button
            type="button"
            class="link danger"
            onclick={remove}
            onblur={() => (confirmDelete = false)}
          >{confirmDelete ? t("summarize.skills.deleteConfirm") : t("summarize.skills.delete")}</button>
        </div>

        <h2>{t("summarize.skills.history")}</h2>
        {#if history.length === 0}
          <p class="muted small">{t("summarize.skills.noHistory")}</p>
        {:else}
          <div class="versions">
            {#each history as v (v)}
              <button type="button" class="link" class:on={preview?.version === v} onclick={() => openVersion(v)}>
                {versionLabel(v)}
              </button>
            {/each}
          </div>
        {/if}
        {#if preview}
          <div class="preview">
            <div class="bar">
              <strong class="grow">{t("summarize.skills.previewTitle", { version: versionLabel(preview.version) })}</strong>
              <Button size="sm" onclick={restore}>{t("summarize.skills.restore")}</Button>
              <Button variant="outline" size="sm" onclick={() => (preview = null)}>
                {t("summarize.skills.closePreview")}
              </Button>
            </div>
            <pre>{preview.raw}</pre>
          </div>
        {/if}
      {/if}
    </section>
  </div>
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 20px 24px;
    max-width: 1100px;
  }
  .topbar {
    display: flex;
    align-items: flex-end;
    justify-content: space-between;
  }
  .title {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  h1 {
    margin: 0;
    font-size: 1.25rem;
    font-weight: 600;
  }
  h2 {
    margin: 12px 0 4px;
    font-size: 0.9rem;
    font-weight: 600;
    color: var(--ink-secondary);
  }
  .actions,
  .bar {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .muted {
    margin: 0;
    color: var(--ink-secondary);
    font-size: 0.85rem;
  }
  .small {
    font-size: 0.8rem;
  }
  .banner {
    padding: 8px 12px;
    border-radius: 8px;
    background: var(--surface);
    border: 1px solid var(--hairline);
    font-size: 0.85rem;
  }
  .banner.danger {
    background: var(--danger-tint);
    border-color: var(--danger-line);
    color: var(--danger-ink);
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent);
    cursor: pointer;
    font-size: 0.85rem;
    text-align: left;
  }
  .link.danger {
    color: var(--danger);
  }
  .link.on {
    font-weight: 600;
  }
  .layout {
    display: grid;
    grid-template-columns: 16rem minmax(0, 1fr);
    gap: 16px;
    align-items: start;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .item {
    width: 100%;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    border: 1px solid var(--hairline);
    border-radius: 10px;
    background: none;
    color: var(--ink);
    text-align: left;
    cursor: pointer;
  }
  .item.active {
    border-color: var(--accent);
    background: var(--accent-tint-soft);
  }
  .item .name {
    font-weight: 500;
  }
  .item .meta {
    display: flex;
    gap: 6px;
    color: var(--ink-faint);
    font-size: 0.75rem;
  }
  .item .desc {
    color: var(--ink-secondary);
    font-size: 0.8rem;
    line-height: 1.45;
  }
  .chip {
    padding: 0 6px;
    border-radius: 999px;
    background: var(--surface-press);
  }
  .editor {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .editor :global(textarea.code) {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 0.82rem;
    line-height: 1.55;
  }
  .versions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 14px;
  }
  .preview {
    border: 1px solid var(--hairline);
    border-radius: 10px;
    padding: 10px 12px;
  }
  .preview pre {
    margin: 8px 0 0;
    max-height: 22rem;
    overflow: auto;
    white-space: pre-wrap;
    font-size: 0.8rem;
    line-height: 1.5;
  }
</style>
