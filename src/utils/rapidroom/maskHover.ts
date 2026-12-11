// Hovering a mask or shape row paints it on the picture, after Greycard's Masks tab
// (docs/guide/masks.md, panel/mask.slint at 787755d9a8). The overlays painted are kept until the
// edit changes, so moving over the list does not make a mask again.
import type { MaskContainer } from '../adjustments';
import { SubMaskMode, type SubMask } from '../../types/masks';

export interface MaskHoverTarget {
  containerId: string;
  subMaskId: string | null;
}

export const sameMaskHover = (a: MaskHoverTarget | null, b: MaskHoverTarget | null) =>
  a === b || (!!a && !!b && a.containerId === b.containerId && a.subMaskId === b.subMaskId);

// The mask definition the overlay paints for a hovered row: the whole mask for a mask row, the
// one shape alone for a shape row. Both are painted even while switched off, as Greycard does.
export function maskHoverOverlayDef(masks: MaskContainer[] | undefined, hover: MaskHoverTarget | null) {
  if (!hover) return null;
  const container = masks?.find((m) => m.id === hover.containerId);
  if (!container) return null;
  if (hover.subMaskId === null) return { ...container, visible: true, adjustments: {} };
  const shape = container.subMasks.find((sm) => sm.id === hover.subMaskId);
  if (!shape) return null;
  return {
    ...container,
    visible: true,
    invert: false,
    opacity: 100,
    adjustments: {},
    subMasks: [{ ...shape, visible: true, mode: SubMaskMode.Additive }],
  };
}

export type OverlayRegion = [number, number, number, number];

export interface OverlayView {
  region: OverlayRegion;
  scale: number;
}

const containsRegion = ([x, y, w, h]: OverlayRegion, [ix, iy, iw, ih]: OverlayRegion, tolerance = 1e-3) =>
  ix >= x - tolerance && iy >= y - tolerance && ix + iw <= x + w + tolerance && iy + ih <= y + h + tolerance;

// A row's hover def and the chosen mask's def can name the same ids and still paint differently
// (a shape switched off, a Subtract in front, the mask's Opacity), so the key names those too.
export const maskOverlayKey = (
  maskDef: { id?: string; invert?: boolean; opacity?: number; subMasks?: SubMask[] },
  frame: unknown,
) => {
  const shapes = (maskDef.subMasks ?? [])
    .map((sm) => `${sm.id}:${sm.visible === false ? 0 : 1}${sm.mode ?? ''}${sm.invert ? 'i' : ''}`)
    .join(',');
  return `${maskDef.id}|${maskDef.invert ? 1 : 0}|${maskDef.opacity ?? ''}|${shapes}|${JSON.stringify(frame ?? null)}`;
};

// The overlays painted since the edit last changed, so hovering back and forth over the list
// shows a mask again without making it again. Any change to the edit empties it. A dropped
// image is let go a second later, and not while it is on screen: the caller lets that one go
// when it is replaced.
export class MaskOverlayCache<V extends OverlayView> {
  private entries = new Map<string, { url: string; view: V }>();
  private edit: unknown = undefined;

  constructor(
    private readonly inUse: (url: string) => boolean = () => false,
    private readonly size = 12,
    private readonly revoke: (url: string) => void = (url) => setTimeout(() => URL.revokeObjectURL(url), 1000),
  ) {}

  has(url: string) {
    for (const entry of this.entries.values()) if (entry.url === url) return true;
    return false;
  }

  // Forget everything when the edit is another object: the masks or the geometry changed.
  sync(edit: unknown) {
    if (edit === this.edit) return;
    this.edit = edit;
    this.clear();
  }

  get(key: string, needed: OverlayView) {
    const entry = this.entries.get(key);
    if (!entry) return null;
    const { region, scale } = entry.view;
    if (!containsRegion(region, needed.region) || scale < needed.scale * 0.95) return null;
    this.entries.delete(key);
    this.entries.set(key, entry);
    return entry;
  }

  put(key: string, url: string, view: V) {
    const old = this.entries.get(key);
    this.entries.delete(key);
    if (old && old.url !== url) this.drop(old.url);
    this.entries.set(key, { url, view });
    while (this.entries.size > this.size) {
      const [oldest, evicted] = this.entries.entries().next().value as [string, { url: string; view: V }];
      this.entries.delete(oldest);
      this.drop(evicted.url);
    }
  }

  clear() {
    const urls = [...this.entries.values()].map((e) => e.url);
    this.entries.clear();
    urls.forEach((url) => this.drop(url));
  }

  private drop(url: string) {
    if (!this.inUse(url)) this.revoke(url);
  }
}
