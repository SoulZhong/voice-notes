<script lang="ts">
  // AI 梳理结果的所见即所得编辑器:与备注栏同一套 Milkdown(commonmark + gfm),直接在文档上改,
  // 停顿 1.2 秒或离开编辑器后自动保存。[mm:ss] 以装饰显示成可点的时间点(不改正文),点击从该处播放。
  // 换一份梳理由父组件用 {#key} 重建本组件,这里只管一份文档。
  import { onDestroy, onMount } from "svelte";
  import {
    defaultValueCtx,
    Editor,
    editorViewCtx,
    remarkStringifyOptionsCtx,
    rootCtx,
    serializerCtx,
  } from "@milkdown/kit/core";
  import { commonmark } from "@milkdown/kit/preset/commonmark";
  import { gfm } from "@milkdown/kit/preset/gfm";
  import { history } from "@milkdown/kit/plugin/history";
  import { $prose as proseFactory } from "@milkdown/kit/utils";
  import { Plugin } from "@milkdown/kit/prose/state";
  import type { Node as PMNode } from "@milkdown/kit/prose/model";
  import { Decoration, DecorationSet } from "@milkdown/kit/prose/view";
  import { clockToMs, tidyDigestMarkdown } from "./summarize";

  let {
    markdown,
    jumpTitle,
    onChange,
    onJump,
  }: {
    markdown: string;
    /** 时间点的悬停提示。 */
    jumpTitle: string;
    /** 内容有变化时(防抖后)交出整篇 Markdown。 */
    onChange: (markdown: string) => void;
    onJump: (ms: number) => void;
  } = $props();

  const SAVE_IDLE_MS = 1200;
  let host: HTMLDivElement;
  let editor: Editor | null = null;
  let destroyed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastSaved = "";

  /** 给文本里的 [mm:ss] 加可点装饰。只读文档,不改内容。 */
  function timestampDecorations(doc: PMNode): DecorationSet {
    const decos: Decoration[] = [];
    doc.descendants((node, pos) => {
      if (!node.isText || !node.text) return;
      for (const m of node.text.matchAll(/\[(\d{1,2}:\d{2}(?::\d{2})?)\]/g)) {
        const ms = clockToMs(m[1]);
        if (ms === null || m.index === undefined) continue;
        const from = pos + m.index;
        decos.push(Decoration.inline(from, from + m[0].length, { class: "ts", "data-ms": String(ms), title: jumpTitle }));
      }
    });
    return DecorationSet.create(doc, decos);
  }

  const timestampPlugin = () =>
    new Plugin({
      props: {
        decorations: (state) => timestampDecorations(state.doc),
        handleClick(_view, _pos, event) {
          const el = (event.target as HTMLElement | null)?.closest?.<HTMLElement>(".ts");
          if (el?.dataset.ms) onJump(Number(el.dataset.ms));
          return false; // 照常放光标,不吞点击
        },
      },
    });

  function serialize(): string | null {
    if (!editor) return null;
    return tidyDigestMarkdown(editor.action((ctx) => ctx.get(serializerCtx)(ctx.get(editorViewCtx).state.doc)));
  }

  function flush() {
    clearTimeout(timer);
    const md = serialize();
    if (md === null || md === lastSaved) return;
    lastSaved = md;
    onChange(md);
  }

  function schedule() {
    clearTimeout(timer);
    timer = setTimeout(flush, SAVE_IDLE_MS);
  }

  onMount(async () => {
    const created = await Editor.make()
      .config((ctx) => {
        ctx.set(rootCtx, host);
        ctx.set(defaultValueCtx, markdown);
        // 列表记号写成 `-`(remark 默认 `*`),与模型输出、备注栏一致。
        ctx.update(remarkStringifyOptionsCtx, (prev) => ({ ...prev, bullet: "-" as const }));
      })
      .use(commonmark)
      .use(gfm)
      .use(history)
      .use(proseFactory(timestampPlugin))
      .create();
    if (destroyed) {
      void created.destroy();
      return;
    }
    editor = created;
    // 基线取「载入后再序列化一次」的结果:否则仅因序列化格式差异(记号、转义),
    // 第一次失焦就会被误判成修改而写盘。
    lastSaved = serialize() ?? markdown;
    const view = created.action((ctx) => ctx.get(editorViewCtx));
    view.setProps({
      dispatchTransaction(tr) {
        view.updateState(view.state.apply(tr));
        if (tr.docChanged) schedule();
      },
      handleDOMEvents: {
        blur: () => {
          flush();
          return false;
        },
      },
    });
  });

  onDestroy(() => {
    flush(); // 切走/关闭前把没来得及保存的修改交出去
    destroyed = true;
    clearTimeout(timer);
    void editor?.destroy();
    editor = null;
  });
</script>

<div class="digest-doc" bind:this={host}></div>

<style>
  .digest-doc :global(.ProseMirror) {
    outline: none;
    white-space: pre-wrap;
    word-break: break-word;
    min-height: 6rem;
  }
  .digest-doc :global(.ProseMirror > *:first-child) {
    margin-top: 0;
  }
  .digest-doc :global(.ProseMirror p) {
    margin: 0.35em 0;
  }
  .digest-doc :global(.ProseMirror h1),
  .digest-doc :global(.ProseMirror h2),
  .digest-doc :global(.ProseMirror h3),
  .digest-doc :global(.ProseMirror h4),
  .digest-doc :global(.ProseMirror h5),
  .digest-doc :global(.ProseMirror h6) {
    margin: 1.1em 0 0.4em;
    font-size: 1.05rem;
    font-weight: 600;
    line-height: 1.4;
  }
  .digest-doc :global(.ProseMirror h1),
  .digest-doc :global(.ProseMirror h2) {
    font-size: 1.15rem;
  }
  .digest-doc :global(.ProseMirror ul),
  .digest-doc :global(.ProseMirror ol) {
    margin: 0.2em 0 0.5em;
    padding-left: 1.3em;
  }
  .digest-doc :global(.ProseMirror li p) {
    margin: 0.1em 0;
  }
  .digest-doc :global(.ProseMirror li[data-item-type="task"]) {
    position: relative;
    list-style: none;
  }
  .digest-doc :global(.ProseMirror li[data-item-type="task"]::before) {
    content: "☐";
    position: absolute;
    margin-left: -1.2em;
    color: var(--ink-secondary);
  }
  .digest-doc :global(.ProseMirror li[data-item-type="task"][data-checked="true"]::before) {
    content: "☑";
  }
  .digest-doc :global(.ProseMirror blockquote) {
    margin: 0.3em 0;
    padding-left: 0.6rem;
    border-left: 2px solid var(--hairline-strong);
    color: var(--ink-secondary);
  }
  .digest-doc :global(.ProseMirror code) {
    padding: 0 0.25em;
    border-radius: 3px;
    background: var(--surface-soft);
    font-size: 0.85em;
  }
  .digest-doc :global(.ProseMirror .ts) {
    padding: 0 4px;
    border-radius: 999px;
    background: var(--accent-tint);
    color: var(--accent);
    font-size: 0.85em;
    font-variant-numeric: tabular-nums;
    cursor: pointer;
  }
  .digest-doc :global(.ProseMirror .ts:hover) {
    background: var(--accent);
    color: var(--on-accent);
  }
</style>
