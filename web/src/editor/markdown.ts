// Live Markdown styling: syntax classes, line decorations for block structure, and task checkboxes.

import { markdownKeymap, markdownLanguage, pasteURLAsLink } from '@codemirror/lang-markdown';
import {
  HighlightStyle,
  Language,
  LanguageDescription,
  LanguageSupport,
  ParseContext,
  defineLanguageFacet,
  syntaxHighlighting,
  syntaxTree,
} from '@codemirror/language';
import { Prec, type EditorState, type Extension } from '@codemirror/state';
import { parseCode, type MarkdownParser } from '@lezer/markdown';
import {
  Decoration,
  EditorView,
  ViewPlugin,
  WidgetType,
  type DecorationSet,
  type ViewUpdate,
  keymap,
} from '@codemirror/view';
import { tags as t } from '@lezer/highlight';
import { codeLanguages } from './languages';

const highlight = HighlightStyle.define([
  { tag: t.heading, class: 'cm-md-heading' },
  { tag: t.emphasis, class: 'cm-md-em' },
  { tag: t.strong, class: 'cm-md-strong' },
  { tag: t.strikethrough, class: 'cm-md-strike' },
  { tag: t.link, class: 'cm-md-link' },
  { tag: t.url, class: 'cm-md-url' },
  { tag: t.processingInstruction, class: 'cm-md-mark' },
  { tag: t.contentSeparator, class: 'cm-md-mark' },
  { tag: t.labelName, class: 'cm-md-label' },
  // Code inside fenced blocks (nested languages).
  { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword, t.definitionKeyword], class: 'tok-keyword' },
  { tag: [t.string, t.special(t.string), t.regexp], class: 'tok-string' },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], class: 'tok-comment' },
  { tag: [t.number, t.integer, t.float], class: 'tok-number' },
  { tag: [t.bool, t.null, t.atom], class: 'tok-atom' },
  { tag: [t.function(t.variableName), t.function(t.propertyName)], class: 'tok-fn' },
  { tag: [t.typeName, t.className, t.namespace], class: 'tok-type' },
]);

// ---------- Task checkboxes ----------

class TaskWidget extends WidgetType {
  constructor(readonly checked: boolean) {
    super();
  }
  eq(other: TaskWidget) {
    return other.checked === this.checked;
  }
  toDOM() {
    const box = document.createElement('input');
    box.type = 'checkbox';
    box.className = 'cm-md-task';
    box.checked = this.checked;
    box.tabIndex = -1;
    box.setAttribute('aria-label', this.checked ? 'Mark task as not done' : 'Mark task as done');
    return box;
  }
  ignoreEvent() {
    return false;
  }
}

function toggleTaskAt(view: EditorView, markerFrom: number): boolean {
  if (view.state.readOnly) return false;
  const marker = view.state.sliceDoc(markerFrom, markerFrom + 3);
  if (!/^\[[ xX]\]$/.test(marker)) return false;
  const done = marker[1] !== ' ';
  view.dispatch({
    changes: { from: markerFrom + 1, to: markerFrom + 2, insert: done ? ' ' : 'x' },
    userEvent: 'input.toggle-task',
  });
  return true;
}

/** Mod-Enter toggles the task on the cursor's line. */
function toggleTaskCommand(view: EditorView): boolean {
  const line = view.state.doc.lineAt(view.state.selection.main.head);
  const m = /^(\s*(?:[-*+]|\d+[.)])\s+)\[[ xX]\]/.exec(line.text);
  if (!m) return false;
  return toggleTaskAt(view, line.from + m[1].length);
}

// ---------- Decorations ----------

const lineDeco = (cls: string) => Decoration.line({ class: cls });
const markDeco = (cls: string) => Decoration.mark({ class: cls });
const headingLine = [1, 2, 3, 4, 5, 6].map((n) => lineDeco(`cm-md-h${n}`));
const quoteLine = lineDeco('cm-md-quote');
const codeLine = lineDeco('cm-md-codeblock');
const codeFirst = lineDeco('cm-md-codeblock cm-md-codeblock-first');
const codeLast = lineDeco('cm-md-codeblock cm-md-codeblock-last');
const codeOnly = lineDeco('cm-md-codeblock cm-md-codeblock-first cm-md-codeblock-last');
const hrLine = lineDeco('cm-md-hr');
const inlineCode = markDeco('cm-md-inline-code');
const listMark = markDeco('cm-md-list-mark');
const imageSrc = markDeco('cm-md-image-src');
const imageHidden = Decoration.replace({});
const imageLine = lineDeco('cm-md-image-line');
const taskDone = markDeco('cm-md-task-done');
const taskBox = [false, true].map((checked) => Decoration.replace({ widget: new TaskWidget(checked) }));
const hideMark = Decoration.replace({});

interface Pending {
  from: number;
  to: number;
  deco: Decoration;
  line: boolean;
}

function build(view: EditorView): DecorationSet {
  const { state } = view;
  const pending: Pending[] = [];
  const lines = (from: number, to: number, pick: (i: number, n: number) => Decoration) => {
    const first = state.doc.lineAt(from).number;
    const last = state.doc.lineAt(to).number;
    for (let i = first; i <= last; i++) {
      const l = state.doc.line(i);
      pending.push({ from: l.from, to: l.from, deco: pick(i - first, last - first + 1), line: true });
    }
  };

  // Markup (#, **, _, ~~, `) is hidden except on the lines being edited, so a note reads as formatted text.
  const editing = view.hasFocus
    ? state.selection.ranges.map((r) => ({ from: state.doc.lineAt(r.from).from, to: state.doc.lineAt(r.to).to }))
    : [];
  const isEditing = (pos: number) => editing.some((r) => pos >= r.from && pos <= r.to);
  const hide = (from: number, to: number) => {
    if (from < to && !isEditing(from)) pending.push({ from, to, deco: hideMark, line: false });
  };

  for (const { from, to } of view.visibleRanges) {
    syntaxTree(state).iterate({
      from,
      to,
      enter: (node) => {
        const name = node.name;
        const h = /^(?:ATX|Setext)Heading(\d)$/.exec(name);
        if (h) {
          lines(node.from, node.to, () => headingLine[Number(h[1]) - 1]);
          return;
        }
        switch (name) {
          case 'Blockquote':
            lines(node.from, node.to, () => quoteLine);
            break;
          case 'FencedCode':
          case 'CodeBlock':
            lines(node.from, node.to, (i, n) => (n === 1 ? codeOnly : i === 0 ? codeFirst : i === n - 1 ? codeLast : codeLine));
            break;
          case 'HorizontalRule':
            lines(node.from, node.to, () => hrLine);
            break;
          case 'HeaderMark': {
            // "### Title": hide the marks and the space after them. A heading with no text yet keeps its marks.
            const heading = node.node.parent;
            if (!heading?.name.startsWith('ATX')) break;
            const text = state.sliceDoc(heading.from, heading.to);
            if (!/[^#\s]/.test(text)) break;
            if (node.from === heading.from) {
              const after = /^\s*/.exec(state.sliceDoc(node.to, heading.to))![0].length;
              hide(node.from, node.to + after);
            } else {
              const before = /\s*$/.exec(state.sliceDoc(heading.from, node.from))![0].length;
              hide(node.from - before, node.to);
            }
            break;
          }
          case 'EmphasisMark':
          case 'StrikethroughMark':
            hide(node.from, node.to);
            break;
          case 'InlineCode':
            pending.push({ from: node.from, to: node.to, deco: inlineCode, line: false });
            for (const mark of node.node.getChildren('CodeMark')) hide(mark.from, mark.to);
            return false;
          case 'Image': {
            // Our uploads show as a picture below the line; keep their long source quiet.
            const url = node.node.getChild('URL');
            if (url && state.sliceDoc(url.from, url.from + 11) === '/api/files/') {
              // Away from the cursor, the picture below stands in for its source; on the cursor's line it shows (to edit or delete).
              const line = state.doc.lineAt(node.from);
              const head = state.selection.main.head;
              const onLine = head >= line.from && head <= line.to && view.hasFocus;
              if (onLine) pending.push({ from: node.from, to: node.to, deco: imageSrc, line: false });
              else {
                pending.push({ from: node.from, to: node.to, deco: imageHidden, line: false });
                if (line.text.trim() === state.sliceDoc(node.from, node.to)) pending.push({ from: line.from, to: line.from, deco: imageLine, line: true });
              }
            }
            break;
          }
          case 'ListMark':
            pending.push({ from: node.from, to: node.to, deco: listMark, line: false });
            break;
          case 'TaskMarker': {
            const checked = /x/i.test(state.sliceDoc(node.from + 1, node.from + 2));
            pending.push({ from: node.from, to: node.to, deco: taskBox[checked ? 1 : 0], line: false });
            if (checked) {
              const task = node.node.parent;
              if (task && task.to > node.to + 1) {
                pending.push({ from: node.to + 1, to: task.to, deco: taskDone, line: false });
              }
            }
            break;
          }
        }
      },
    });
  }

  pending.sort((a, b) => a.from - b.from || a.to - b.to);
  const ranges = [];
  let prev: Pending | null = null;
  for (const p of pending) {
    // Overlapping visible ranges can report the same node twice; skip exact duplicates.
    if (prev && prev.from === p.from && prev.to === p.to && prev.deco === p.deco) continue;
    ranges.push(p.deco.range(p.from, p.to));
    prev = p;
  }
  // Decoration.set orders by startSide too (line decorations, marks and replacements can share a position).
  return Decoration.set(ranges, true);
}

const livePreview = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = build(view);
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged || u.selectionSet || u.focusChanged || syntaxTree(u.startState) !== syntaxTree(u.state)) {
        this.decorations = build(u.view);
      }
    }
  },
  {
    decorations: (v) => v.decorations,
    eventHandlers: {
      click(e) {
        // The doc is the source of truth for checkboxes: never let the browser flip one by itself.
        const target = e.target as HTMLElement;
        if (target instanceof HTMLInputElement && target.classList.contains('cm-md-task')) {
          e.preventDefault();
          return true;
        }
        return false;
      },
      mousedown(e, view) {
        const target = e.target as HTMLElement;
        if (target instanceof HTMLInputElement && target.classList.contains('cm-md-task')) {
          e.preventDefault();
          return toggleTaskAt(view, view.posAtDOM(target));
        }
        // Cmd/Ctrl-click opens links.
        if ((e.metaKey || e.ctrlKey) && e.button === 0) {
          const pos = view.posAtCoords({ x: e.clientX, y: e.clientY });
          if (pos === null) return false;
          const link = linkAt(view.state, pos);
          if (link) {
            e.preventDefault();
            openUrl(link.url);
            return true;
          }
        }
        return false;
      },
    },
  },
);

// ---------- Links ----------

interface LinkRange {
  from: number;
  to: number;
  url: string;
}

/** The link (Markdown link, autolink or bare URL) around `pos`, if it points somewhere we may open. */
export function linkAt(state: EditorState, pos: number): LinkRange | null {
  for (let n: ReturnType<typeof syntaxTree>['topNode'] | null = syntaxTree(state).resolveInner(pos, 1); n; n = n.parent) {
    if (n.name === 'Image') return null;
    if (n.name === 'Link' || n.name === 'Autolink') {
      const url = n.getChild('URL');
      const safe = url ? safeUrl(state.sliceDoc(url.from, url.to)) : null;
      return safe ? { from: n.from, to: n.to, url: safe } : null;
    }
    if (n.name === 'URL' && n.parent?.name !== 'Link' && n.parent?.name !== 'Autolink' && n.parent?.name !== 'Image') {
      const safe = safeUrl(state.sliceDoc(n.from, n.to));
      return safe ? { from: n.from, to: n.to, url: safe } : null;
    }
  }
  return null;
}

/** Only web and mail links open from a note; `www.` gets https. Everything else (javascript:, data:, file:…) is refused. */
export function safeUrl(raw: string): string | null {
  const u = raw.trim().replace(/^<|>$/g, '');
  const withScheme = /^www\./i.test(u) ? `https://${u}` : u;
  try {
    const parsed = new URL(withScheme);
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:' || parsed.protocol === 'mailto:') return parsed.href;
  } catch {
    /* not a URL */
  }
  return null;
}

function openUrl(url: string): void {
  window.open(url, '_blank', 'noopener,noreferrer');
}

/** A small ↗ after the link the cursor is in: one tap opens it, on phones and desktops alike. */
class OpenLinkWidget extends WidgetType {
  constructor(readonly url: string) {
    super();
  }
  eq(other: OpenLinkWidget) {
    return other.url === this.url;
  }
  toDOM() {
    const a = document.createElement('a');
    a.className = 'cm-link-open';
    a.href = this.url;
    a.target = '_blank';
    a.rel = 'noopener noreferrer';
    a.setAttribute('contenteditable', 'false');
    a.setAttribute('aria-label', `Open ${this.url}`);
    a.title = 'Open link';
    a.textContent = '↗';
    // Keep the caret where it is; open in a new tab ourselves (links inside contenteditable don't navigate).
    a.addEventListener('mousedown', (e) => e.preventDefault());
    a.addEventListener('click', (e) => {
      e.preventDefault();
      openUrl(this.url);
    });
    return a;
  }
  ignoreEvent() {
    return true;
  }
}

const linkAffordance = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet = Decoration.none;
    /** Where a touch began, and whether the editor was already focused (i.e. the keyboard was up). */
    private touch: { x: number; y: number; t: number; focused: boolean } | null = null;
    private readonly onTouchStart = (e: TouchEvent) => {
      const t = e.touches[0];
      this.touch = e.touches.length === 1 ? { x: t.clientX, y: t.clientY, t: Date.now(), focused: this.view.hasFocus } : null;
    };
    private readonly onTouchEnd = (e: TouchEvent) => {
      const start = this.touch;
      this.touch = null;
      const t = e.changedTouches[0];
      if (!start || start.focused || !t || Date.now() - start.t > 500 || Math.hypot(t.clientX - start.x, t.clientY - start.y) > 10) return;
      // Reading (keyboard down): a tap on a link opens it, like Notes. While editing, a tap places the caret.
      const pos = this.view.posAtCoords({ x: t.clientX, y: t.clientY });
      const link = pos === null ? null : linkAt(this.view.state, pos);
      if (!link) return;
      e.preventDefault();
      openUrl(link.url);
    };

    constructor(private view: EditorView) {
      view.contentDOM.addEventListener('touchstart', this.onTouchStart, { passive: true });
      view.contentDOM.addEventListener('touchend', this.onTouchEnd, { passive: false });
      this.decorations = this.build();
    }

    update(u: ViewUpdate) {
      if (u.docChanged || u.selectionSet || u.focusChanged || syntaxTree(u.startState) !== syntaxTree(u.state)) {
        this.decorations = this.build();
      }
    }

    build(): DecorationSet {
      const { state } = this.view;
      const sel = state.selection.main;
      if (!sel.empty || !this.view.hasFocus || state.readOnly) return Decoration.none;
      const link = linkAt(state, sel.head) ?? (sel.head > 0 ? linkAt(state, sel.head - 1) : null);
      if (!link || sel.head < link.from || sel.head > link.to) return Decoration.none;
      return Decoration.set([Decoration.widget({ widget: new OpenLinkWidget(link.url), side: 1 }).range(link.to)]);
    }

    destroy() {
      this.view.contentDOM.removeEventListener('touchstart', this.onTouchStart);
      this.view.contentDOM.removeEventListener('touchend', this.onTouchEnd);
    }
  },
  { decorations: (v) => v.decorations },
);

// GFM Markdown with lazily loaded code-block languages. This mirrors lang-markdown's `markdown()`
// minus its HTML-in-Markdown support, which would pull ~100 KB of HTML/CSS/JS grammars into the
// main bundle for something a notes editor rarely needs.
const codeParser = (info: string) => {
  const found = info ? LanguageDescription.matchLanguageName(codeLanguages, info, true) : null;
  if (!found) return null;
  return found.support ? found.support.language.parser : ParseContext.getSkippingParser(found.load());
};

let support: LanguageSupport | null = null;
function weftMarkdown(): LanguageSupport {
  if (!support) {
    const parser = (markdownLanguage.parser as MarkdownParser).configure([parseCode({ codeParser })]);
    const data = defineLanguageFacet({ commentTokens: { block: { open: '<!--', close: '-->' } } });
    support = new LanguageSupport(new Language(data, parser, [], 'markdown'), [
      pasteURLAsLink,
      Prec.high(keymap.of(markdownKeymap)),
    ]);
  }
  return support;
}

/** Markdown language + live styling. Shared by the main editor and the read-only history preview. */
export function markdownStyling(): Extension {
  return [weftMarkdown(), syntaxHighlighting(highlight), livePreview, linkAffordance];
}

export const taskKeymap = keymap.of([{ key: 'Mod-Enter', run: toggleTaskCommand }]);
