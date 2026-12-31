// The pictures of the files on a memory card, while the import dialog is open (issue #1091).
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';

type Show = (url: string | null) => void;

/** Reads a few at a time, only for files that are still shown, and keeps the last ones shown. */
export class CardPreviews {
  private urls = new Map<string, string | null>();
  private waiting = new Map<string, Show>();
  private reading = 0;
  private closed = false;

  constructor(
    private readonly atOnce = 3,
    private readonly kept = 300,
  ) {}

  /** `undefined`: not read yet, `null`: the file has none. */
  get(path: string) {
    return this.urls.get(path);
  }

  /** Returns what takes the request back, for a file that has scrolled away. */
  request(path: string, show: Show): () => void {
    const known = this.urls.get(path);
    if (known !== undefined) {
      this.keep(path, known);
      show(known);
      return () => undefined;
    }
    this.waiting.set(path, show);
    this.next();
    return () => {
      if (this.waiting.get(path) === show) this.waiting.delete(path);
    };
  }

  close() {
    this.closed = true;
    this.waiting.clear();
    this.urls.forEach((url) => url && URL.revokeObjectURL(url));
    this.urls.clear();
  }

  private next() {
    for (const path of this.waiting.keys()) {
      if (this.reading >= this.atOnce) return;
      if (!this.busy.has(path)) void this.read(path);
    }
  }

  private busy = new Set<string>();

  private async read(path: string) {
    this.reading += 1;
    this.busy.add(path);
    const bytes = await invoke<ArrayBuffer>(Invokes.GetCardPreview, { path }).catch(() => null);
    this.reading -= 1;
    this.busy.delete(path);
    if (this.closed) return;
    const url = bytes ? URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' })) : null;
    this.keep(path, url);
    const show = this.waiting.get(path);
    this.waiting.delete(path);
    show?.(url);
    this.next();
  }

  private keep(path: string, url: string | null) {
    this.urls.delete(path);
    this.urls.set(path, url);
    if (this.urls.size <= this.kept) return;
    const [oldest, old] = this.urls.entries().next().value!;
    this.urls.delete(oldest);
    if (old) URL.revokeObjectURL(old);
  }
}
