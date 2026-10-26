// Images in notes: inline previews under `![](/api/files/<hash>)` lines, and paste / drop / pick to upload.
// The Markdown source stays editable; the picture is a block widget below its line.
// Uploading is the caller's job (`upload` returns the file's URL, or null after telling the user why).

import { RangeSetBuilder, StateEffect, StateField, type EditorState, type Extension } from '@codemirror/state';
import { Decoration, EditorView, WidgetType, type DecorationSet } from '@codemirror/view';
import { setFileSrc } from '../api';

const IMAGE = /!\[([^\]]*)\]\((\/api\/files\/[0-9a-f]{64})\)/g;

// ---------- inline previews ----------

class ImageWidget extends WidgetType {
  constructor(readonly images: { alt: string; url: string }[]) {
    super();
  }

  eq(other: ImageWidget): boolean {
    return other.images.length === this.images.length && other.images.every((im, i) => im.url === this.images[i].url && im.alt === this.images[i].alt);
  }

  get estimatedHeight(): number {
    return 260 * this.images.length;
  }

  ignoreEvent(): boolean {
    return true;
  }

  toDOM(view: EditorView): HTMLElement {
    const wrap = document.createElement('div');
    wrap.className = 'cm-image';
    wrap.setAttribute('contenteditable', 'false');
    // Tap a picture to select its Markdown (shown on that line): then Backspace removes it.
    wrap.addEventListener('mousedown', (e) => {
      if (view.state.readOnly) return;
      e.preventDefault();
      const line = view.state.doc.lineAt(view.posAtDOM(wrap));
      view.dispatch({ selection: { anchor: line.from, head: line.to } });
      view.focus();
    });
    for (const { alt, url } of this.images) {
      const img = document.createElement('img');
      img.alt = alt;
      img.decoding = 'async';
      img.loading = 'lazy';
      img.draggable = false;
      img.addEventListener('load', () => {
        img.classList.add('is-loaded');
        view.requestMeasure();
      });
      img.addEventListener('error', () => {
        img.replaceWith(Object.assign(document.createElement('div'), { className: 'cm-image__missing', textContent: navigator.onLine ? "This image couldn't be loaded" : 'Image unavailable offline' }));
        view.requestMeasure();
      });
      setFileSrc(img, url);
      wrap.append(img);
    }
    return wrap;
  }
}

function buildImages(state: EditorState): DecorationSet {
  const b = new RangeSetBuilder<Decoration>();
  let pos = 0;
  for (const iter = state.doc.iterLines(); !iter.next().done; ) {
    const text = iter.value;
    if (text.includes('/api/files/')) {
      const images: { alt: string; url: string }[] = [];
      IMAGE.lastIndex = 0;
      for (let m; (m = IMAGE.exec(text)); ) images.push({ alt: m[1], url: m[2] });
      if (images.length) {
        const end = pos + text.length;
        b.add(end, end, Decoration.widget({ widget: new ImageWidget(images), block: true, side: 1 }));
      }
    }
    pos += text.length + 1;
  }
  return b.finish();
}

/** Block widgets have to come from a state field, not a view plugin. */
export const inlineImages = StateField.define<DecorationSet>({
  create: buildImages,
  update: (deco, tr) => (tr.docChanged ? buildImages(tr.state) : deco),
  provide: (f) => EditorView.decorations.from(f),
});

// ---------- uploads ----------

/** Returns the uploaded file's URL, or null (after a toast) if it didn't work. */
export type Uploader = (file: File) => Promise<string | null>;

const addPending = StateEffect.define<{ id: number; pos: number }>();
const removePending = StateEffect.define<number>();

class PendingWidget extends WidgetType {
  constructor(readonly id: number) {
    super();
  }
  eq(other: PendingWidget): boolean {
    return other.id === this.id;
  }
  toDOM(): HTMLElement {
    const el = document.createElement('span');
    el.className = 'cm-image-pending';
    el.textContent = 'Adding image…';
    el.setAttribute('aria-live', 'polite');
    return el;
  }
}

const pending = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(deco, tr) {
    deco = deco.map(tr.changes);
    for (const e of tr.effects) {
      if (e.is(addPending)) {
        deco = deco.update({ add: [Decoration.widget({ widget: new PendingWidget(e.value.id), side: 1 }).range(e.value.pos)] });
      } else if (e.is(removePending)) {
        const id = e.value;
        deco = deco.update({ filter: (_f, _t, d) => (d.spec.widget as PendingWidget).id !== id });
      }
    }
    return deco;
  },
  provide: (f) => EditorView.decorations.from(f),
});

function pendingPos(state: EditorState, id: number): number | null {
  let found: number | null = null;
  state.field(pending).between(0, state.doc.length, (from, _to, d) => {
    if ((d.spec.widget as PendingWidget).id === id) {
      found = from;
      return false;
    }
  });
  return found;
}

let nextId = 1;

export function imageFiles(list: FileList | File[] | null | undefined): File[] {
  return Array.from(list ?? []).filter((f) => f.type.startsWith('image/') || /\.(heic|heif|avif)$/i.test(f.name));
}

/** Upload `files` one by one and insert each as `![](url)` on its own line at `pos` (default: the cursor). */
export async function insertImages(view: EditorView, files: File[], upload: Uploader, pos?: number): Promise<void> {
  if (!files.length || view.state.readOnly) return;
  const at = pos ?? view.state.selection.main.head;
  const ids = files.map(() => nextId++);
  view.dispatch({ effects: ids.map((id) => addPending.of({ id, pos: at })) });
  for (let i = 0; i < files.length; i++) {
    const id = ids[i];
    let url: string | null = null;
    try {
      url = await upload(files[i]);
    } catch (e) {
      console.warn('[weft] image upload failed', e);
    }
    // The editor may have closed while we were uploading.
    if (!view.dom.isConnected) return;
    const p = pendingPos(view.state, id);
    if (url === null || p === null) {
      view.dispatch({ effects: removePending.of(id) });
      if (url === null) {
        // One failure (offline, too big…) already told the user; don't repeat it for every file.
        view.dispatch({ effects: ids.slice(i + 1).map((x) => removePending.of(x)) });
        return;
      }
      continue;
    }
    const line = view.state.doc.lineAt(p);
    const before = p > line.from ? '\n' : '';
    const after = p < line.to || line.number === view.state.doc.lines ? '\n' : '';
    const insert = `${before}![](${url})${after}`;
    const followCursor = view.state.selection.main.empty && view.state.selection.main.head === p;
    view.dispatch({
      changes: { from: p, insert },
      effects: removePending.of(id),
      // Leave the caret on the line after the picture, ready to keep writing.
      selection: followCursor ? { anchor: p + insert.length + (after ? 0 : 1) } : undefined,
      userEvent: 'input.paste',
      scrollIntoView: followCursor,
    });
  }
}

/** Paste or drop images into the editor. */
export function imageUploads(upload: Uploader): Extension {
  return [
    pending,
    EditorView.domEventHandlers({
      paste(e, view) {
        const dt = e.clipboardData;
        if (!dt) return false;
        const files = imageFiles(dt.files);
        // Copying a picture from a page gives files (+ HTML); copying text from an office app can carry
        // a rendered image too. Text wins when there is any.
        if (!files.length || dt.getData('text/plain').trim()) return false;
        e.preventDefault();
        void insertImages(view, files, upload);
        return true;
      },
      dragover(e) {
        if (e.dataTransfer && Array.from(e.dataTransfer.items).some((it) => it.kind === 'file')) {
          e.preventDefault();
          e.dataTransfer.dropEffect = 'copy';
        }
        return false;
      },
      drop(e, view) {
        const files = imageFiles(e.dataTransfer?.files);
        if (!files.length) return false;
        e.preventDefault();
        const pos = view.posAtCoords({ x: e.clientX, y: e.clientY }) ?? view.state.selection.main.head;
        void insertImages(view, files, upload, pos);
        return true;
      },
    }),
  ];
}
