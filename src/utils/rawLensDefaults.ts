import { invoke } from '@tauri-apps/api/core';
import { type SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { createResetAdjustmentsForImage, type Adjustments } from './adjustments';
import { getDefaultAdjustmentsFor } from './developDefaults';

export async function createResetAdjustmentsWithLensDefaults(
  image: (Pick<SelectedImage, 'path' | 'width' | 'height'> & Partial<Pick<SelectedImage, 'isRaw'>>) | null,
): Promise<Adjustments> {
  const adjustments = createResetAdjustmentsForImage(image);
  if (!image) return adjustments;
  // Upstream's develop defaults (default presets, per-camera rules) are the base.
  const defaults = { ...(await getDefaultAdjustmentsFor(image.path)), aiPatches: [] };
  if (image.isRaw === false) return defaults;
  const lens = await invoke<Partial<Adjustments>>(Invokes.GetDefaultRawLensAdjustments, { path: image.path });
  return { ...defaults, ...lens };
}
