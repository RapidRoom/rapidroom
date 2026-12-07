export function cullingPreviewKey(url: string): string {
  // Small and medium files share one content/metadata hash; a size upgrade is not a new edit.
  return url.replace(/([a-f0-9]{64})_(?:small|medium)\.jpg$/, '$1');
}

export interface CullingPreviewRequest {
  path: string;
  thumbKey: string;
}

export interface PreparedCullingPreview {
  url: string;
  width: number;
  height: number;
}

interface PreviewServices {
  beginBatch(): Promise<number>;
  cached(request: CullingPreviewRequest): boolean;
  warm(path: string, generation: number): Promise<void>;
  loadAdjustments(path: string): Promise<unknown>;
  render(path: string, adjustments: unknown, generation: number): Promise<Uint8Array>;
  prepare(bytes: Uint8Array): Promise<PreparedCullingPreview>;
  commit(request: CullingPreviewRequest, preview: PreparedCullingPreview): boolean;
  release(url: string): void;
  failed(path: string, error: unknown): void;
}

export function cullingPreviewWindow(paths: string[], visible: string[], active: string | null): string[] {
  const selected = visible.slice(-6);
  const index = active ? paths.indexOf(active) : -1;
  const neighbours = index < 0 ? [] : [paths[index + 1], paths[index + 2], paths[index - 1]];
  const first = active && selected.includes(active) ? active : null;
  return [...new Set([first, ...selected, ...neighbours].filter((path): path is string => Boolean(path)))];
}

export class CullingPreviewQueue {
  private epoch = 0;
  private requests: CullingPreviewRequest[] = [];
  private attempted = new Set<string>();
  private current: { request: CullingPreviewRequest; warmOnly: boolean } | null = null;
  private selection: { request: CullingPreviewRequest; warmed: boolean } | null = null;
  private batch: Promise<number> = Promise.resolve(0);
  private running = false;
  private paused = false;

  constructor(private services: PreviewServices) {}

  update(requests: CullingPreviewRequest[], active: string | null = null): void {
    this.paused = false;
    this.requests = requests.slice(0, 9);
    this.attempted.clear();
    const selected = this.requests.find((request) => request.path === active);
    const prior = this.selection?.request;
    if (prior?.path !== selected?.path || prior?.thumbKey !== selected?.thumbKey) {
      this.selection = selected ? { request: selected, warmed: false } : null;
    }
    // Arrowing onto a useful in-flight neighbour adopts its decode instead of restarting it.
    if (
      !this.current ||
      !this.wanted(this.current.request) ||
      (this.current.warmOnly && this.current.request.path !== active)
    ) {
      this.beginBatch();
    }
    void this.pump();
  }

  pause(active: string | null): void {
    this.paused = true;
    // The editor can join an in-flight decode for the selected photo.
    if (this.current && this.current.request.path !== active) this.beginBatch();
  }

  stop(): void {
    this.update([]);
  }

  private beginBatch(): void {
    this.epoch++;
    this.batch = this.services.beginBatch();
    void this.batch.catch(() => undefined);
  }

  private wanted(request: CullingPreviewRequest): boolean {
    return this.requests.some((next) => next.path === request.path && next.thumbKey === request.thumbKey);
  }

  private async pump(): Promise<void> {
    if (this.running) return;
    this.running = true;
    try {
      while (!this.paused) {
        const epoch = this.epoch;
        let generation: number;
        try {
          generation = await this.batch;
        } catch (error) {
          if (this.paused) break;
          if (epoch !== this.epoch) continue;
          for (const request of this.requests) this.services.failed(request.path, error);
          break;
        }
        if (this.paused) break;
        if (epoch !== this.epoch) continue;
        const selection = this.selection;
        let warmOnly = false;
        const request = this.requests.find((next) => {
          const key = JSON.stringify(next);
          if (this.attempted.has(key)) return false;
          warmOnly = this.services.cached(next);
          return !warmOnly || (next.path === selection?.request.path && !selection.warmed);
        });
        if (!request) break;
        this.attempted.add(JSON.stringify(request));
        this.current = { request, warmOnly };
        const selectedAtStart = request.path === selection?.request.path ? selection : null;
        try {
          if (warmOnly) {
            // The JPEG is already available. Warm the selected source without re-rendering it.
            await this.services.warm(request.path, generation);
            if (selectedAtStart) selectedAtStart.warmed = true;
            continue;
          }
          const adjustments = await this.services.loadAdjustments(request.path).catch(() => ({}));
          if (this.paused || epoch !== this.epoch) continue;
          let bytes: Uint8Array;
          try {
            bytes = await this.services.render(request.path, adjustments, generation);
          } catch (error) {
            if (this.paused || epoch !== this.epoch || String(error).toLowerCase().includes('cancelled')) continue;
            bytes = await this.services.render(request.path, {}, generation);
          }
          if (epoch !== this.epoch) continue;
          if (selectedAtStart) selectedAtStart.warmed = true;
          const preview = await this.services.prepare(bytes);
          if (epoch !== this.epoch || !this.wanted(request) || !this.services.commit(request, preview)) {
            this.services.release(preview.url);
          } else if (request.path === this.selection?.request.path && !this.selection.warmed) {
            this.attempted.delete(JSON.stringify(request));
          }
        } catch (error) {
          if (!this.paused && epoch === this.epoch && !String(error).toLowerCase().includes('cancelled')) {
            if (warmOnly) {
              console.warn('Could not warm culling decode:', request.path, error);
            } else {
              this.services.failed(request.path, error);
            }
          }
        } finally {
          this.current = null;
        }
      }
    } finally {
      this.running = false;
    }
  }
}
