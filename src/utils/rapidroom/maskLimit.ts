import type { MaskContainer } from '../adjustments';

/** `MAX_MASKS` in `src-tauri/src/render/uniforms.rs`. Each mask is a full-size picture on the graphics card. */
export const MASK_LIMIT = 32;

/** The masks that take a place in the picture, in their order. */
const working = (masks: MaskContainer[] = []) => masks.filter((mask) => mask.visible && mask.subMasks.length > 0);

export const isMaskLimitReached = (masks?: MaskContainer[]) => working(masks).length >= MASK_LIMIT;

/** The masks after the last one that the picture and the export show (#1350). */
export const masksOverLimit = (masks?: MaskContainer[]) =>
  new Set(
    working(masks)
      .slice(MASK_LIMIT)
      .map((mask) => mask.id),
  );
