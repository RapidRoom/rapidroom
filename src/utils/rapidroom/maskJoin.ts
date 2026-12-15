// How a shape joins its mask, written as Greycard's shape rows write it (docs/guide/masks.md
// "The shapes list" at 787755d9a8).
import { SubMaskMode } from '../../types/masks';

export function joinGlyph(mode: SubMaskMode | undefined): string {
  if (mode === SubMaskMode.Subtractive) return '−';
  if (mode === SubMaskMode.Intersect) return '∩';
  return '+';
}

export const nextJoinMode = (mode: SubMaskMode | undefined): SubMaskMode =>
  mode === SubMaskMode.Additive
    ? SubMaskMode.Subtractive
    : mode === SubMaskMode.Subtractive
      ? SubMaskMode.Intersect
      : SubMaskMode.Additive;
