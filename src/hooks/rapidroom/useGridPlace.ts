import { useCallback, useLayoutEffect, useMemo, useRef, type UIEvent } from 'react';

interface GridRow {
  type: string;
  images?: { path: string }[];
}

interface Anchor {
  path: string;
  /** The selection when the anchor was chosen: another selection chooses again. */
  activePath: string | null;
  /** Middle of the photo's row in the visible area: 0 is its top edge, 1 its bottom edge. */
  center: number;
  /** Scroll position it was last put at: any other position means that the user has scrolled since. */
  top: number;
}

interface Place {
  element: HTMLElement;
  rows: GridRow[];
  tops: number[];
  layout: string;
  ratios: number;
  viewHeight: number;
  top: number;
  anchor: Anchor | null;
}

interface GridPlaceOptions {
  element: HTMLElement | null;
  rows: GridRow[] | null;
  getRowHeight: (index: number) => number;
  /** Changes with the size of the photos: then the photo in view stays in view. */
  layout: string;
  /** Changes when photo proportions become known, which breaks the rows differently. */
  ratios: number;
  height: number;
  activePath: string | null;
}

const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));
const rowOf = (rows: GridRow[], path: string) =>
  rows.findIndex((row) => row.images?.some((image) => image.path === path));

/** The selected photo if at least half of it is in view, otherwise the one in the middle. */
function chooseAnchor({ rows, tops, top, viewHeight }: Place, activePath: string | null): Anchor | null {
  const anchorAt = (path: string, index: number): Anchor => ({
    path,
    activePath,
    center: ((tops[index] + tops[index + 1]) / 2 - top) / viewHeight,
    top,
  });

  const active = activePath ? rowOf(rows, activePath) : -1;
  if (active !== -1) {
    const inView = Math.min(tops[active + 1], top + viewHeight) - Math.max(tops[active], top);
    if (inView >= Math.min(tops[active + 1] - tops[active], viewHeight) / 2) return anchorAt(activePath!, active);
  }

  const middle = top + viewHeight / 2;
  let nearest = -1;
  let nearestDistance = Infinity;
  rows.forEach((row, index) => {
    if (!row.images?.length) return;
    const distance = Math.max(tops[index] - middle, middle - tops[index + 1], 0);
    if (distance < nearestDistance) {
      nearest = index;
      nearestDistance = distance;
    }
  });
  if (nearest === -1) return null;
  const images = rows[nearest].images!;
  return anchorAt(images[Math.floor((images.length - 1) / 2)].path, nearest);
}

/**
 * Keeps the place in the library grid when its rows change. A new thumbnail size or width keeps the
 * same photo in view, and nothing leaves the scroll position behind the end of the list: WebKitGTK
 * does not correct it while a wheel or touchpad gesture is running, and the grid is empty then.
 */
export function useGridPlace(options: GridPlaceOptions) {
  const { element, rows, getRowHeight, layout, ratios, height, activePath } = options;
  const placeRef = useRef<Place | null>(null);

  const tops = useMemo(() => {
    const result = [0];
    rows?.forEach((_, index) => result.push(result[index] + getRowHeight(index)));
    return result;
  }, [rows, getRowHeight]);
  const listHeight = tops[tops.length - 1];

  useLayoutEffect(() => {
    if (!element?.clientHeight || !rows) {
      placeRef.current = null;
      return;
    }
    const previous = placeRef.current?.element === element ? placeRef.current : null;
    const viewHeight = element.clientHeight;
    let anchor = previous?.anchor ?? null;
    let isAnchored = false;
    let top = element.scrollTop;

    if (previous && (previous.layout !== layout || previous.ratios !== ratios)) {
      const isHeld = !!anchor && anchor.activePath === activePath && Math.abs(anchor.top - previous.top) < 2;
      if (!isHeld) anchor = previous.layout !== layout ? chooseAnchor(previous, activePath) : null;
      const index = anchor ? rowOf(rows, anchor.path) : -1;
      if (anchor && index !== -1) {
        isAnchored = true;
        top = (tops[index] + tops[index + 1]) / 2 - anchor.center * viewHeight;
        if (anchor.path === activePath) {
          const atTop = tops[index];
          const atBottom = tops[index + 1] - viewHeight;
          top = clamp(top, Math.min(atTop, atBottom), Math.max(atTop, atBottom));
        }
      } else anchor = null;
    }

    top = clamp(Math.round(top), 0, Math.max(0, Math.floor(listHeight - viewHeight)));
    if (previous && Math.abs(top - element.scrollTop) > 1) {
      element.scrollTop = top;
      // The browser reports it only with the next frame. The list needs it now, or it shows the wrong rows first.
      element.dispatchEvent(new Event('scroll'));
    }
    if (anchor && isAnchored) anchor = { ...anchor, top: element.scrollTop };
    placeRef.current = { element, rows, tops, layout, ratios, viewHeight, top: element.scrollTop, anchor };
  }, [element, rows, tops, listHeight, layout, ratios, height, activePath]);

  const trackScroll = useCallback((event: UIEvent<HTMLElement>) => {
    if (placeRef.current) placeRef.current.top = event.currentTarget.scrollTop;
  }, []);

  return { listHeight, trackScroll };
}
