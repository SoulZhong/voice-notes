// 备注文档编辑器(Milkdown)的时间点:段落/标题节点带 `at` 属性(毫秒,null = 没有时间点)。
//
// Markdown 里时间点写在行尾的 HTML 注释 `<!-- mm:ss -->`(见后端 store/memos.rs 文件格式)。
// 解析:remark 把它读成段落/标题的最后一个 inline html 子节点 → 摘下来放进 `at`;
// 序列化:内容之后补一个 html 节点写回去。编辑器里不显示注释,时间画在左侧槽里(装饰)。
//
// 打时间点的规则(appendTransaction):有字但还没 `at` 的段落/标题 → 取 `now()`;
// `now()` 给 null(会后笔记页没放过录音)就沿用文档里前一个有时间的块,再没有记 0。
// 变空的块清掉 `at`——列表回车拆出的新项会继承上一项的属性,不清就会全挂同一个时间。
import { headingSchema, paragraphSchema } from "@milkdown/kit/preset/commonmark";
import type { MarkdownNode, ParserState, SerializerState } from "@milkdown/kit/transformer";
import type { Ctx } from "@milkdown/kit/ctx";
import type { Node as PMNode } from "@milkdown/kit/prose/model";
import { Fragment, Slice } from "@milkdown/kit/prose/model";
import { Plugin, PluginKey, Selection, TextSelection, type EditorState, type Transaction } from "@milkdown/kit/prose/state";
import { Mapping } from "@milkdown/kit/prose/transform";
import { Decoration, DecorationSet, type EditorView } from "@milkdown/kit/prose/view";
import { fmtClock, parseClock } from "../memos";

/** 带这个 meta 的事务(载入/整篇替换)不打时间点。 */
export const SKIP_STAMP = "memoDocSkipStamp";

const STAMP_RE = /^<!--\s*(\d{1,3}(?::\d{1,3}){1,2})\s*-->$/;

export function parseStampHtml(value: string): number | null {
  const m = STAMP_RE.exec(value.trim());
  return m ? parseClock(m[1]) : null;
}

export function stampHtml(ms: number): string {
  return `<!-- ${fmtClock(ms)} -->`;
}

/** 摘掉 mdast 子节点末尾的时间注释(及其前面的空白)。 */
export function takeStamp(children: readonly MarkdownNode[]): { children: MarkdownNode[]; at: number | null } {
  const list = [...children];
  const last = list[list.length - 1];
  if (!last || last.type !== "html") return { children: list, at: null };
  const at = parseStampHtml(String(last.value ?? ""));
  if (at === null) return { children: list, at: null };
  list.pop();
  const prev = list[list.length - 1];
  if (prev && prev.type === "text") {
    const v = String(prev.value ?? "").replace(/\s+$/, "");
    if (v === "") list.pop();
    else list[list.length - 1] = { ...prev, value: v };
  }
  return { children: list, at };
}

/** 同 commonmark 内部 serializeText:末尾的硬换行不写出去。 */
function serializeInline(state: SerializerState, node: PMNode) {
  if (!(node.childCount >= 1 && node.lastChild?.type.name === "hardbreak")) {
    state.next(node.content);
    return;
  }
  const arr: PMNode[] = [];
  node.content.forEach((n, _, i) => {
    if (i < node.childCount - 1) arr.push(n);
  });
  state.next(Fragment.fromArray(arr));
}

function writeStamp(state: SerializerState, node: PMNode) {
  const at = node.attrs.at as number | null;
  if (at === null || at === undefined) return;
  // 前导空格放进 html 值里:html 原样输出,不会被当成行尾空白转义或吞掉。
  state.addNode("html", undefined, ` ${stampHtml(at)}`);
}

const atAttr = { at: { default: null as number | null } };

type SchemaFn = Parameters<Parameters<typeof paragraphSchema.extendSchema>[0]>[0];

// 注意:不能用 extendSchema 另注册同名节点——那会把 paragraph 挪到 schema 末尾,
// ProseMirror 填充 doc 的 block+ 时先选到 blockquote(内容又是 block+)→ 无限递归。
// 改为在 config 阶段覆盖 commonmark 自己的 schema 定义槽(见 stampSchemaConfig)。
const stampedParagraph = (prev: SchemaFn): SchemaFn => (ctx) => {
  const base = prev(ctx);
  return {
    ...base,
    attrs: { ...(base.attrs ?? {}), ...atAttr },
    parseMarkdown: {
      match: (node: MarkdownNode) => node.type === "paragraph",
      runner: (state: ParserState, node: MarkdownNode, type) => {
        const { children, at } = takeStamp(node.children ?? []);
        state.openNode(type, { at });
        if (node.children) state.next(children);
        else state.addText(String(node.value ?? ""));
        state.closeNode();
      },
    },
    toMarkdown: {
      match: (node: PMNode) => node.type.name === "paragraph",
      runner: (state: SerializerState, node: PMNode) => {
        state.openNode("paragraph");
        // 空段落不写 `<br />`(commonmark 默认会写):备注里的空行没有保存价值。
        serializeInline(state, node);
        writeStamp(state, node);
        state.closeNode();
      },
    },
  };
};

const stampedHeading = (prev: SchemaFn): SchemaFn => (ctx) => {
  const base = prev(ctx);
  return {
    ...base,
    attrs: { ...(base.attrs ?? {}), ...atAttr },
    parseMarkdown: {
      match: (node: MarkdownNode) => node.type === "heading",
      runner: (state: ParserState, node: MarkdownNode, type) => {
        const { children, at } = takeStamp(node.children ?? []);
        state.openNode(type, { level: node.depth as number, at });
        state.next(children);
        state.closeNode();
      },
    },
    toMarkdown: {
      match: (node: PMNode) => node.type.name === "heading",
      runner: (state: SerializerState, node: PMNode) => {
        state.openNode("heading", undefined, { depth: node.attrs.level });
        serializeInline(state, node);
        writeStamp(state, node);
        state.closeNode();
      },
    },
  };
};

/** 在 Editor.make().config(...) 里调用:给 commonmark 的 paragraph/heading 加上时间点读写。 */
export function stampSchemaConfig(ctx: Ctx) {
  ctx.update(paragraphSchema.key, (prev) => stampedParagraph(prev as SchemaFn));
  ctx.update(headingSchema.key, (prev) => stampedHeading(prev as SchemaFn));
}

const isStampable = (n: PMNode) => n.type.name === "paragraph" || n.type.name === "heading";

/** 块里有没有东西:有字,或有图片(只放一张图的段落也算写了东西,要打时间点)。 */
export function isBlank(n: PMNode): boolean {
  if (n.textContent.trim() !== "") return false;
  let img = false;
  n.descendants((c) => {
    if (c.type.name === "image") img = true;
    return !img;
  });
  return !img;
}

/** 文档里所有带时间点的块(文档顺序)。 */
export function collectStamps(doc: PMNode): number[] {
  const out: number[] = [];
  doc.descendants((n) => {
    if (isStampable(n)) {
      if (n.attrs.at !== null && n.attrs.at !== undefined) out.push(n.attrs.at as number);
      return false;
    }
    return true;
  });
  return out;
}

/**
 * 给该打时间点的块打上、给变空的块清掉;不需要改动返回 null。
 * `inherit(pos, node)`:这个块在改动前是不是同一段文字(只是换了块类型,如段落 → 标题、
 * 套进列表/引用)——是就沿用原来的时间点,不当新写的打上当前时间(Codex 审出:内置的
 * 标题快捷键只传 level,`at` 会被重置成 null)。
 */
export function stampTransaction(
  state: EditorState,
  now: () => number | null,
  inherit: (pos: number, node: PMNode) => number | null = () => null,
): Transaction | null {
  let tr: Transaction | null = null;
  let prevAt: number | null = null;
  let cached: number | null | undefined;
  const nowOnce = () => (cached === undefined ? (cached = now()) : cached);
  state.doc.descendants((node, pos) => {
    if (!isStampable(node)) return true;
    const at = node.attrs.at as number | null;
    const empty = isBlank(node);
    if (empty && at !== null) {
      tr = (tr ?? state.tr).setNodeMarkup(pos, undefined, { ...node.attrs, at: null });
    } else if (!empty && at === null) {
      const kept = inherit(pos, node);
      const v = kept ?? Math.max(0, Math.round(nowOnce() ?? prevAt ?? 0));
      tr = (tr ?? state.tr).setNodeMarkup(pos, undefined, { ...node.attrs, at: v });
      prevAt = v;
    } else if (at !== null) {
      prevAt = at;
    }
    return false;
  });
  if (tr) (tr as Transaction).setMeta("addToHistory", false);
  return tr;
}

export const memoDocKey = new PluginKey("memo-doc");

export type MemoDocPluginOpts = {
  now: () => number | null;
  onPick: (ms: number) => void;
  onStamps: (stamps: number[]) => void;
  placeholder: () => string;
  jumpTitle: () => string;
  /** 图片节点的 `src`(备注里写的相对路径或外链)→ 浏览器能加载的地址。 */
  imageSrc?: (src: string) => string;
  /** 点了图片或附件链接(`src` 是备注里写的路径)。返回 true = 已处理。 */
  onOpen?: (src: string, label: string) => boolean;
};

export type AttachmentRef = { rel: string; name: string; image: boolean };

/**
 * 在光标处插入附件:图片是图片节点(说明文字默认取文件名),别的文件是一段带链接的文件名。
 * 光标所在的块放不下(代码块等)就另起一段放到文末。
 */
export function insertAttachments(view: EditorView, list: readonly AttachmentRef[], at?: number) {
  if (list.length === 0) return;
  const { schema } = view.state;
  const nodes: PMNode[] = [];
  list.forEach((a, i) => {
    if (a.image) {
      nodes.push(schema.nodes.image.create({ src: a.rel, alt: a.name.replace(/\.[^.]+$/, ""), title: "" }));
    } else {
      // 两个文件链接之间留个空格,免得粘成一串
      if (i > 0 && !list[i - 1].image) nodes.push(schema.text(" "));
      nodes.push(schema.text(a.name, [schema.marks.link.create({ href: a.rel, title: null })]));
    }
  });
  const frag = Fragment.fromArray(nodes);
  let tr = view.state.tr;
  if (at !== undefined) {
    try {
      tr = tr.setSelection(TextSelection.near(tr.doc.resolve(Math.min(at, tr.doc.content.size))));
    } catch {
      /* 落点不合法就用当前光标 */
    }
  }
  const $from = tr.selection.$from;
  const inline = $from.parent.inlineContent && $from.parent.type.spec.code !== true;
  if (inline) {
    tr = tr.replaceSelection(new Slice(frag, 0, 0));
  } else {
    const end = tr.doc.content.size;
    tr = tr.insert(end, schema.nodes.paragraph.create(null, frag));
    tr = tr.setSelection(Selection.atEnd(tr.doc));
  }
  // 链接标记不带到后面接着打的字上
  tr = tr.setStoredMarks([]);
  view.dispatch(tr.scrollIntoView());
  view.focus();
}

export function memoDocPlugin(o: MemoDocPluginOpts): Plugin {
  return new Plugin({
    key: memoDocKey,
    appendTransaction(trs, old, state) {
      if (!trs.some((t) => t.docChanged) || trs.some((t) => t.getMeta(SKIP_STAMP))) return null;
      const mapping = new Mapping();
      for (const t of trs) mapping.appendMapping(t.mapping);
      const back = mapping.invert();
      const inherit = (pos: number, node: PMNode): number | null => {
        // 块起点映射回改动前:同一位置附近若是文字相同、带时间点的块,就是「换了块类型」
        for (const p of [back.map(pos, -1), back.map(pos, 1), back.map(pos + 1, -1) - 1]) {
          if (p < 0 || p > old.doc.content.size) continue;
          const prev = old.doc.nodeAt(p);
          if (prev && isStampable(prev) && prev.attrs.at !== null && prev.textContent === node.textContent) {
            return prev.attrs.at as number;
          }
        }
        return null;
      };
      return stampTransaction(state, o.now, inherit);
    },
    props: {
      nodeViews: {
        // 图片:备注里写的是相对路径(attachments/a.png),换成本机地址才加载得出来。
        // 不写 update:属性一变 ProseMirror 自己重建这个节点视图。
        image: (node) => {
          const img = document.createElement("img");
          const src = String(node.attrs.src ?? "");
          img.className = "memo-img";
          img.alt = String(node.attrs.alt ?? "");
          if (node.attrs.title) img.title = String(node.attrs.title);
          img.dataset.src = src;
          img.src = o.imageSrc ? o.imageSrc(src) : src;
          img.loading = "lazy";
          img.addEventListener("error", () => img.classList.add("broken"), { once: true });
          return { dom: img };
        },
      },
      handleClickOn(_view, _pos, node, _nodePos, event, direct) {
        if (!direct || node.type.name !== "image" || event.button !== 0) return false;
        // 不拦截:照常选中图片(之后按删除键能删),同时打开预览
        o.onOpen?.(String(node.attrs.src ?? ""), String(node.attrs.alt ?? ""));
        return false;
      },
      handleDOMEvents: {
        // 链接的默认跳转一律拦掉:应用的页面路由会把相对地址(attachments/…)当成站内跳转,
        // 整页被带走;只读状态下浏览器自己也会跟着链接走。打开预览由下面的 handleClick 负责。
        click(_view, event) {
          if ((event.target as HTMLElement | null)?.closest?.("a")) event.preventDefault();
          return false;
        },
      },
      handleClick(_view, _pos, event) {
        const a = (event.target as HTMLElement | null)?.closest?.("a[href]");
        if (!a || event.button !== 0) return false;
        return o.onOpen?.(a.getAttribute("href") ?? "", a.textContent ?? "") ?? false;
      },
      decorations(state) {
        const decos: Decoration[] = [];
        state.doc.descendants((node, pos) => {
          if (!isStampable(node)) return true;
          const at = node.attrs.at as number | null;
          if (at !== null && at !== undefined) {
            decos.push(
              Decoration.widget(
                pos + 1,
                () => {
                  const el = document.createElement("span");
                  el.className = "memo-stamp";
                  el.contentEditable = "false";
                  el.textContent = fmtClock(at);
                  el.title = o.jumpTitle();
                  el.addEventListener("mousedown", (e) => {
                    e.preventDefault();
                    o.onPick(at);
                  });
                  return el;
                },
                { side: -1, key: `st-${at}`, ignoreSelection: true },
              ),
            );
          }
          return false;
        });
        const d = state.doc;
        const first = d.firstChild;
        if (d.childCount === 1 && first && first.isTextblock && first.content.size === 0) {
          decos.push(Decoration.node(0, first.nodeSize, { class: "is-empty", "data-placeholder": o.placeholder() }));
        }
        return DecorationSet.create(state.doc, decos);
      },
    },
    view: (view) => {
      o.onStamps(collectStamps(view.state.doc));
      return {
        update(v, prev) {
          if (v.state.doc !== prev.doc) o.onStamps(collectStamps(v.state.doc));
        },
      };
    },
  });
}
