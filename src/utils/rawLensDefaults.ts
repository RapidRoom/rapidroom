import { invoke } from '@tauri-apps/api/core';
import { type SelectedImage } from '../types/editor';
import { Invokes } from '../types/invokes';
import { createResetAdjustmentsForImage, INITIAL_ADJUSTMENTS, type Adjustments } from './adjustments';
import { getDefaultAdjustmentsFor } from './developDefaults';

/** Every setting at its neutral value; a raw starts again with today's way to fit strong colours. */
export async function createNeutralAdjustments(path: string): Promise<Adjustments> {
  const { colorFitVersion } = await getDefaultAdjustmentsFor(path);
  return { ...structuredClone(INITIAL_ADJUSTMENTS), aiPatches: [], ...(colorFitVersion && { colorFitVersion }) };
}

export async function createResetAdjustmentsWithLensDefaults(
  image: (Pick<SelectedImage, 'path' | 'width' | 'height'> & Partial<Pick<SelectedImage, 'isRaw'>>) | null,
): Promise<Adjustments> {
  const adjustments = createResetAdjustmentsForImage(image);
  if (!image) return adjustments;
  // Upstream's develop defaults (default presets, per-camera rules) are the base.
  const [developDefaults, lens] = await Promise.all([
    getDefaultAdjustmentsFor(image.path),
    image.isRaw === false
      ? Promise.resolve({})
      : invoke<Partial<Adjustments>>(Invokes.GetDefaultRawLensAdjustments, { path: image.path }),
  ]);
  return { ...developDefaults, aiPatches: [], ...lens };
}
