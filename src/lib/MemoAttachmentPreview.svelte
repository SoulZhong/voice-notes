<script lang="ts">
  // 备注附件预览:图片放大看;PDF、音视频、文本直接在这里看;别的类型(Word、表格、压缩包…)
  // 应用里看不了,给「用默认应用打开」与「在文件夹中显示」两个出口——这两个按钮所有类型都有。
  import { t } from "$lib/i18n/index.svelte";
  import { previewKind } from "$lib/memoAttachments";
  import { Button } from "$lib/ui/components/button";
  import * as Dialog from "$lib/ui/components/dialog";

  let {
    item,
    onClose,
    loadText,
    onOpenExternal,
    onReveal,
  }: {
    /** 正在看的附件;null = 关着。`url` 是本机 asset 地址。 */
    item: { name: string; label: string; url: string } | null;
    onClose: () => void;
    /** 取当前附件的文本开头(文本类预览用)。 */
    loadText: () => Promise<{ text: string; truncated: boolean }>;
    onOpenExternal: () => void;
    onReveal: () => void;
  } = $props();

  const kind = $derived(item ? previewKind(item.name) : "other");
  let text = $state<string | null>(null);
  let truncated = $state(false);
  let failed = $state(false);

  // 文本由后端读开头一段给过来(不经 asset 地址 fetch:不受跨域限制,编码不对也不至于整篇读不出)
  $effect(() => {
    const cur = item;
    text = null;
    truncated = false;
    failed = false;
    if (!cur || previewKind(cur.name) !== "text") return;
    let stale = false;
    loadText()
      .then((r) => {
        if (stale) return;
        text = r.text;
        truncated = r.truncated;
      })
      .catch(() => {
        if (!stale) failed = true;
      });
    return () => {
      stale = true;
    };
  });
</script>

<Dialog.Root open={item !== null} onOpenChange={(o) => !o && onClose()}>
  <Dialog.Content
    class="flex max-h-[calc(100vh-3rem)] w-[min(960px,calc(100vw-3rem))] max-w-none flex-col gap-3 sm:max-w-none"
  >
    {#if item}
      <Dialog.Header class="pr-8">
        <Dialog.Title class="truncate text-sm font-semibold">{item.label || item.name}</Dialog.Title>
        <Dialog.Description class="truncate text-xs">{item.name}</Dialog.Description>
      </Dialog.Header>

      <div class="stage" class:plain={kind === "other" || failed}>
        {#if failed}
          <p class="msg">{t("memo.attach.missing")}</p>
        {:else if kind === "image"}
          <img src={item.url} alt={item.label} onerror={() => (failed = true)} />
        {:else if kind === "pdf"}
          <iframe src={item.url} title={item.name}></iframe>
        {:else if kind === "video"}
          <!-- svelte-ignore a11y_media_has_caption -->
          <video src={item.url} controls onerror={() => (failed = true)}></video>
        {:else if kind === "audio"}
          <audio src={item.url} controls onerror={() => (failed = true)}></audio>
        {:else if kind === "text"}
          {#if text === null}
            <p class="msg">…</p>
          {:else}
            <pre>{text}</pre>
            {#if truncated}<p class="msg">{t("memo.attach.truncated")}</p>{/if}
          {/if}
        {:else}
          <p class="msg">{t("memo.attach.noPreview")}</p>
        {/if}
      </div>

      <Dialog.Footer class="flex-row justify-end gap-2">
        <Button variant="outline" size="sm" onclick={onReveal}>{t("memo.attach.reveal")}</Button>
        <Button variant={kind === "other" || failed ? "default" : "outline"} size="sm" onclick={onOpenExternal}>
          {t("memo.attach.openExternal")}
        </Button>
      </Dialog.Footer>
    {/if}
  </Dialog.Content>
</Dialog.Root>

<style>
  .stage {
    flex: 1;
    min-height: 10rem;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    overflow: auto;
    border-radius: var(--radius-sm, 4px);
    background: var(--surface-soft);
  }
  .stage.plain { padding: 2.5rem 1rem; }
  img { max-width: 100%; max-height: calc(100vh - 12rem); object-fit: contain; }
  video { max-width: 100%; max-height: calc(100vh - 12rem); }
  audio { width: min(100%, 32rem); margin: 2rem 1rem; }
  iframe { width: 100%; height: calc(100vh - 12rem); border: 0; background: #fff; }
  pre {
    align-self: stretch;
    margin: 0;
    padding: 0.75rem 1rem;
    max-height: calc(100vh - 12rem);
    overflow: auto;
    font-size: 0.78rem;
    line-height: 1.5;
    white-space: pre-wrap;
    word-break: break-word;
    color: var(--ink);
  }
  .msg { margin: 0.5rem 1rem; font-size: 0.8rem; color: var(--ink-secondary); text-align: center; }
</style>
