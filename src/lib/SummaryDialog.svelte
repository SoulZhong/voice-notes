<script lang="ts">
  // AI 梳理弹窗:选整理方式(skill)+ 写思路 → 生成。结果显示在笔记页的
  // 「AI 梳理」标签里(与修订稿、原始逐字稿并列),弹窗只负责新建和列出历次记录。
  import { goto } from "$app/navigation";
  import { t } from "$lib/i18n/index.svelte";
  import { Button } from "$lib/ui/components/button";
  import { Textarea } from "$lib/ui/components/textarea";
  import {
    skillList,
    summaryDelete,
    summaryRun,
    summaryStatus,
    type NoteSummaries,
    type SkillInfo,
  } from "./summarize";

  let {
    open,
    noteId,
    onClose,
    onShow,
  }: {
    open: boolean;
    noteId: string;
    onClose: () => void;
    /** 生成完成或点了某条记录:页面切到「AI 梳理」标签显示这一份。 */
    onShow: (runId: string) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let skills = $state<SkillInfo[]>([]);
  let status = $state<NoteSummaries | null>(null);
  let skillId = $state("");
  let guidance = $state("");
  let running = $state(false);
  let error = $state("");
  let confirmDelete = $state<string | null>(null);

  $effect(() => {
    if (open && dialog && !dialog.open) {
      dialog.showModal();
      void load();
    } else if (!open && dialog?.open) {
      dialog.close();
    }
  });

  async function load() {
    error = "";
    confirmDelete = null;
    try {
      const [list, st] = await Promise.all([skillList(), summaryStatus(noteId)]);
      skills = list;
      status = st;
      if (!list.some((s) => s.id === skillId)) skillId = list[0]?.id ?? "";
      if (!running) guidance = st.last_guidance;
    } catch (e) {
      error = String(e);
    }
  }

  async function run() {
    if (!skillId || running) return;
    running = true;
    error = "";
    try {
      const meta = await summaryRun(noteId, skillId, guidance);
      status = await summaryStatus(noteId);
      onShow(meta.id);
    } catch (e) {
      error = String(e);
    } finally {
      running = false;
    }
  }


  async function remove(runId: string) {
    if (confirmDelete !== runId) {
      confirmDelete = runId;
      return;
    }
    confirmDelete = null;
    try {
      await summaryDelete(noteId, runId);
      status = await summaryStatus(noteId);
    } catch (e) {
      error = String(e);
    }
  }

  function close() {
    if (dialog?.open) dialog.close();
    onClose();
  }

  // Esc 关闭:与按钮同一条路径(梳理中关闭也可以,结果照样落盘)。
  function handleCancel() {
    onClose();
  }



  const when = (iso: string) => new Date(iso).toLocaleString();
</script>

<dialog bind:this={dialog} oncancel={handleCancel} aria-labelledby="summary-dialog-title">
  <div class="shell">
    <header>
      <h2 id="summary-dialog-title">{t("summarize.dialogTitle")}</h2>
      <Button variant="ghost" size="sm" onclick={close}>{t("summarize.close")}</Button>
    </header>

    <div class="body">
      {#if error}
        <div class="banner danger" role="alert">{error}</div>
      {/if}

        <section>
          <div class="sec-head">
            <h3>{t("summarize.chooseSkill")}</h3>
            <button
              type="button"
              class="link"
              onclick={() => {
                close();
                void goto("/ai/skills");
              }}>{t("summarize.manageSkills")}</button
            >
          </div>
          {#if skills.length === 0}
            <p class="muted">{t("summarize.noSkills")}</p>
          {:else}
            <div class="skills" role="radiogroup">
              {#each skills as s (s.id)}
                <label class="skill" class:selected={skillId === s.id}>
                  <input type="radio" name="summary-skill" value={s.id} bind:group={skillId} disabled={running} />
                  <span class="name">{s.name}</span>
                  {#if s.description}<span class="desc">{s.description}</span>{/if}
                </label>
              {/each}
            </div>
          {/if}
        </section>

        <section>
          <h3>{t("summarize.guidance")}</h3>
          <Textarea rows={3} placeholder={t("summarize.guidancePlaceholder")} bind:value={guidance} disabled={running} />
        </section>

        <div class="runrow">
          <span class="muted grow">
            {#if status?.executor}
              {t("summarize.willSendTo", { model: status.executor })}
            {:else if status?.executor_error}
              <span class="warn">{status.executor_error}</span>
            {/if}
          </span>
          <Button disabled={running || !skillId || !status?.executor} onclick={run}>
            {running ? t("summarize.running") : t("summarize.run")}
          </Button>
        </div>
        {#if running}
          <p class="muted small">{t("summarize.runningHint")}</p>
        {/if}

        <section>
          <h3>{t("summarize.history")}</h3>
          {#if !status || status.runs.length === 0}
            <p class="muted">{t("summarize.noRuns")}</p>
          {:else}
            <ul class="runs">
              {#each status.runs as r (r.id)}
                <li>
                  <button type="button" class="link name" onclick={() => onShow(r.id)}>{r.skill_name}</button>
                  <span class="muted">{when(r.created_at)}</span>
                  <span class="muted guidance-snip" title={r.guidance}>{r.guidance}</span>
                  <button
                    type="button"
                    class="link danger"
                    onclick={() => remove(r.id)}
                    onblur={() => {
                      if (confirmDelete === r.id) confirmDelete = null;
                    }}>{confirmDelete === r.id ? t("summarize.deleteConfirm") : t("summarize.delete")}</button
                  >
                </li>
              {/each}
            </ul>
          {/if}
        </section>
    </div>
  </div>
</dialog>

<style>
  dialog {
    width: min(48rem, calc(100vw - 2rem));
    max-height: min(52rem, calc(100dvh - 2rem));
    padding: 0;
    border: 1px solid var(--hairline);
    border-radius: var(--radius-lg);
    background: var(--canvas);
    color: var(--ink);
    box-shadow: 0 24px 72px color-mix(in srgb, var(--ink) 20%, transparent);
  }
  dialog::backdrop {
    background: color-mix(in srgb, var(--ink) 32%, transparent);
  }
  .shell {
    display: grid;
    max-height: inherit;
    grid-template-rows: auto minmax(0, 1fr);
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0.9rem 1.25rem;
    border-bottom: 1px solid var(--hairline);
  }
  h2 {
    margin: 0;
    font-size: 1.1rem;
    font-weight: 500;
  }
  h3 {
    margin: 0 0 0.5rem;
    font-size: 0.85rem;
    font-weight: 500;
    color: var(--ink-secondary);
  }
  .body {
    overflow: auto;
    padding: 1rem 1.25rem 1.25rem;
    display: flex;
    flex-direction: column;
    gap: 1rem;
  }
  .muted {
    color: var(--ink-secondary);
    font-size: 0.85rem;
  }
  .small {
    font-size: 0.8rem;
    margin: 0;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .warn {
    color: var(--warning-ink);
  }
  .banner {
    padding: 8px 12px;
    border-radius: 8px;
    font-size: 0.85rem;
  }
  .banner.danger {
    background: var(--danger-tint);
    border: 1px solid var(--danger-line);
    color: var(--danger-ink);
  }
  .sec-head {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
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
  .skills {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(13rem, 1fr));
    gap: 8px;
  }
  .skill {
    display: grid;
    grid-template-columns: auto 1fr;
    column-gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--hairline);
    border-radius: 10px;
    cursor: pointer;
  }
  .skill.selected {
    border-color: var(--accent);
    background: var(--accent-tint-soft);
  }
  .skill input {
    margin-top: 3px;
  }
  .skill .name {
    font-weight: 500;
  }
  .skill .desc {
    grid-column: 2;
    color: var(--ink-secondary);
    font-size: 0.8rem;
    line-height: 1.45;
  }
  .runrow {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .runs {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .runs li {
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr) auto;
    align-items: baseline;
    gap: 10px;
    padding: 7px 0;
    border-bottom: 1px solid var(--hairline);
  }
  .runs .name {
    font-weight: 500;
  }
  .guidance-snip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

</style>
