// Which slider's value field Tab and Shift+Tab move to while typing in one: the next or
// previous slider in the panel, top to bottom as drawn (the panel can reorder its tools
// with CSS, so the DOM order is only the tie-break). Sliders in folded or switched-off
// sections and disabled sliders are skipped. (Greycard's value field does the same.)

export const SLIDER_ROW_ATTRIBUTE = 'data-slider-row';
export const SLIDER_VALUE_ATTRIBUTE = 'data-slider-value';
export const SLIDER_PANEL_ATTRIBUTE = 'data-slider-panel';

export interface PlacedItem<T> {
  item: T;
  top: number;
}

/** The item after (1) or before (-1) `current`, top to bottom; null past either end. */
export const adjacentInReadingOrder = <T>(placed: Array<PlacedItem<T>>, current: T, direction: 1 | -1): T | null => {
  const ordered = placed
    .map((entry, index) => ({ ...entry, index }))
    .sort((a, b) => a.top - b.top || a.index - b.index);
  const at = ordered.findIndex((entry) => entry.item === current);
  if (at < 0) return null;
  return ordered[at + direction]?.item ?? null;
};

const isInFoldedSection = (element: HTMLElement, boundary: HTMLElement): boolean => {
  for (let node: HTMLElement | null = element; node && node !== boundary; node = node.parentElement) {
    if (node.hidden || node.style.display === 'none' || node.style.height === '0px') return true;
    // A closed <details> (Classic's "Extra") keeps its rows' computed style; skip them too.
    if (node instanceof HTMLDetailsElement && !node.open) return true;
  }
  return false;
};

const isUsableRow = (row: HTMLElement, boundary: HTMLElement): boolean => {
  if (!row.querySelector(`[${SLIDER_VALUE_ATTRIBUTE}]`)) return false;
  if (isInFoldedSection(row, boundary)) return false;
  const style = getComputedStyle(row);
  return style.display !== 'none' && style.visibility !== 'hidden' && style.pointerEvents !== 'none';
};

/**
 * The value field to open when Tab (1) or Shift+Tab (-1) is pressed in the slider row's own
 * field. The field is returned unopened; clicking it opens it.
 */
export const adjacentSliderValue = (currentRow: HTMLElement, direction: 1 | -1): HTMLElement | null => {
  const panel = currentRow.closest<HTMLElement>(`[${SLIDER_PANEL_ATTRIBUTE}]`) ?? document.body;
  const placed = [...panel.querySelectorAll<HTMLElement>(`[${SLIDER_ROW_ATTRIBUTE}]`)]
    .filter((row) => row === currentRow || isUsableRow(row, panel))
    .map((row) => ({ item: row, top: row.getBoundingClientRect().top }));
  const next = adjacentInReadingOrder(placed, currentRow, direction);
  return next?.querySelector<HTMLElement>(`[${SLIDER_VALUE_ATTRIBUTE}]`) ?? null;
};
