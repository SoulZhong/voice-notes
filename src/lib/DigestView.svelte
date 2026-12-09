<script lang="ts">
  // 笔记页「AI 梳理」标签的正文:与「修订稿」「原始逐字稿」同一个正文区域、同样排版。
  // 一篇可以有多份梳理(不同 skill、不同思路):顶部一行切换,默认最新一份;新建走 SummaryDialog。
  // 正文直接可改(DigestEditor,同备注栏的所见即所得),停顿或离开后自动保存。
  import { t } from "$lib/i18n/index.svelte";
  import { Button } from "$lib/ui/components/button";
  import DigestEditor from "./DigestEditor.svelte";
  import { summaryGet, summarySave, summaryStatus, type SummaryRun } from "./summarize";

  let {
    noteId,
    refreshKey = 0,
    selectId = null,
    onJump,
    onNew,
  }: {
    noteId: string;
    /** 变化即重新加载(新生成、删除之后由页面加一)。 */
    refreshKey?: number;
    /** 指定显示哪一份(刚生成完的那份);null = 最新一份。 */
    selectId?: string | null;
    onJump: (ms: number) => void;
    onNew: () => void;
  } = $props();

  let runs = $state<SummaryRun[]>([]);
  let current = $state<{ meta: SummaryRun; markdown: string } | null>(null);
  let loading = $state(true);
  let error = $state("");
  let copied = $state(false);
  /** 自动保存状态:"" 无动作 / saving / saved。 */
  let saveState = $state<"" | "saving" | "saved">("");
  /** 保存串行执行,避免两次保存乱序落盘。 */
  let saveChain: Promise<unknown> = Promise.resolve();

  $effect(() => {
    void refreshKey;
    void load(noteId, selectId);
  });

  async function load(nid: string, want: string | null) {
    loading = true;
    error = "";
    try {
      runs = (await summaryStatus(nid)).runs;
      const pick = runs.find((r) => r.id === want) ?? runs.find((r) => r.id === current?.meta.id) ?? runs[0];
      current = pick ? await summaryGet(nid, pick.id) : null;
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  async function show(runId: string) {
    copied = false;
    saveState = "";
    try {
      current = await summaryGet(noteId, runId);
    } catch (e) {
      error = String(e);
    }
  }


  function save(runId: string, markdown: string) {
    saveState = "saving";
    error = "";
    saveChain = saveChain.then(async () => {
      try {
        const meta = await summarySave(noteId, runId, markdown);
        if (current?.meta.id === runId) current = { meta, markdown };
        runs = runs.map((r) => (r.id === meta.id ? meta : r));
        saveState = "saved";
      } catch (e) {
        error = String(e);
        saveState = "";
      }
    });
  }

  async function copy() {
    if (!current) return;
    await navigator.clipboard.writeText(current.markdown);
    copied = true;
  }

  const when = (iso: string) =>
    new Date(iso).toLocaleString(undefined, { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" });
</script>

{#if error}
  <div class="banner danger" role="alert">{error}</div>
{/if}

{#if loading && !current}
  <p class="muted">{t("summarize.tab.loading")}</p>
{:else if !current}
  <div class="empty">
    <p>{t("summarize.tab.empty")}</p>
    <Button size="sm" onclick={onNew}>{t("summarize.tab.new")}</Button>
  </div>
{:else}
  <div class="head">
    <select
      class="pick"
      aria-label={t("summarize.tab.switch")}
      value={current.meta.id}
      onchange={(e) => show((e.currentTarget as HTMLSelectElement).value)}
    >
      {#each runs as r (r.id)}
        <option value={r.id}>{r.skill_name} · {when(r.created_at)}</option>
      {/each}
    </select>
    <span class="grow"></span>
    <Button variant="ghost" size="sm" onclick={copy}>{copied ? t("summarize.copied") : t("summarize.copy")}</Button>
    <Button variant="outline" size="sm" onclick={onNew}>{t("summarize.tab.new")}</Button>
  </div>
  {#if current.meta.guidance}
    <div class="guidance"><strong>{t("summarize.guidanceShown")}</strong>{current.meta.guidance}</div>
  {/if}
  <p class="muted small">{t("summarize.edit.hint")}</p>
  {#key current.meta.id}
    <DigestEditor
      markdown={current.markdown}
      jumpTitle={t("summarize.jumpHint")}
      onChange={(md) => current && save(current.meta.id, md)}
      {onJump}
    />
  {/key}
  <p class="muted foot">
    {current.meta.executor_label || current.meta.model}
    {#if saveState === "saving"}
      · {t("summarize.edit.saving")}
    {:else if current.meta.edited_at}
      · {t("summarize.edit.edited", { time: when(current.meta.edited_at) })}
    {/if}
  </p>
{/if}

<style>
  /* 外框(底色、圆角、内边距、字号行距)沿用正文区域 .transcript,这里只排内部。 */
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
  }
  .grow {
    flex: 1;
  }
  .pick {
    max-width: 100%;
    padding: 4px 8px;
    border: 1px solid var(--hairline);
    border-radius: 8px;
    background: var(--canvas);
    color: var(--ink);
    font-size: 0.85rem;
  }
  .muted {
    margin: 0;
    color: var(--ink-secondary);
    font-size: 0.85rem;
  }
  .small {
    margin-bottom: 6px;
    font-size: 0.8rem;
  }
  .foot {
    margin-top: 16px;
    font-size: 0.8rem;
    color: var(--ink-faint);
  }
  .banner.danger {
    margin-bottom: 8px;
    padding: 8px 12px;
    border-radius: 8px;
    background: var(--danger-tint);
    border: 1px solid var(--danger-line);
    color: var(--danger-ink);
    font-size: 0.85rem;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    color: var(--ink-secondary);
  }
  .empty p {
    margin: 0;
  }
  .guidance {
    margin-bottom: 8px;
    padding: 8px 12px;
    border-radius: 8px;
    background: var(--canvas);
    font-size: 0.85rem;
    line-height: 1.6;
    white-space: pre-wrap;
  }

</style>
