import { useClassicVariant } from '../../../hooks/rapidroom/useClassicLook';
import { SubMaskMode } from '../../../types/masks';

/**
 * Class names the Masks panel and its tools take under the Classic look. Every helper returns
 * `undefined` under the default look, so `clsx()` adds nothing and the default markup is
 * unchanged. The rules behind the classes live in src/rapidroom-classic.css.
 */
export type ClassicMaskPart = 'heading' | 'row' | 'name' | 'add' | 'children' | 'thumb' | 'hidden' | 'tool-tile';

export function useClassicMasks(): boolean {
  return useClassicVariant() !== null;
}

export function classicMask(classic: boolean, part: ClassicMaskPart): string | undefined {
  return classic ? `classic-mask-${part}` : undefined;
}

/** `data-classic-state` for a list row: `selected` while it is the active mask or component. */
export function classicMaskState(classic: boolean, selected: boolean): 'selected' | undefined {
  return classic && selected ? 'selected' : undefined;
}

/** `data-classic-mode` for a component thumbnail: white tile adds, black tile subtracts, grey intersects. */
export function classicMaskMode(classic: boolean, mode: SubMaskMode): SubMaskMode | undefined {
  return classic ? mode : undefined;
}
