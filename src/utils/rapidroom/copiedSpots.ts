import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';
import { readFollowed, waitForNewName } from '../photoWriteQueue';
import { isStampPatch, type Adjustments, type AiPatch } from '../adjustments';

// #1152: the clone and heal spots of a photo, pasted to others. The backend moves them to the same place
// of the sensor (retouch/rapidroom_copied_spots.rs).

/** The switch's name in the Copy & Paste settings. Off until the user turns it on. */
export const CLONE_HEAL_SPOTS = 'cloneHealSpots';

export interface CopiedSpots {
  size: [number, number];
  orientation: number;
  sensorMm: number | null;
  patches: AiPatch[];
}

/** Null without spots; the reason as text when they could not be copied. */
export async function copySpots(path: string, adjustments: Adjustments): Promise<CopiedSpots | string | null> {
  const aiPatches = (adjustments.aiPatches ?? []).filter((patch) => patch.visible && isStampPatch(patch));
  if (!aiPatches.length) return null;
  try {
    // While a rename runs, the name can be another photo's on the disk.
    return await readFollowed(path, (now) =>
      invoke<CopiedSpots>(Invokes.CopySpots, {
        path: now,
        adjustments: { ...adjustments, masks: [], aiPatches },
      }).finally(() => waitForNewName(now)),
    );
  } catch (error) {
    return String(error);
  }
}

/** `own` with the spots that only `pasted` has. */
export function withNewSpots(own: Adjustments, pasted: Adjustments): Adjustments {
  const known = new Set((own.aiPatches ?? []).map(({ id }) => id));
  const added = pasted.aiPatches.filter((patch) => isStampPatch(patch) && !known.has(patch.id));
  return added.length ? { ...own, aiPatches: [...(own.aiPatches ?? []), ...added] } : own;
}

/** Without the spots the file had: one that the user deletes in the Editor meanwhile must not come back. */
export function onlyNewSpots({
  before,
  pasted,
}: {
  before: { adjustments: Adjustments };
  pasted?: Partial<Adjustments> | null;
}) {
  const known = new Set((before.adjustments.aiPatches ?? []).map(({ id }) => id));
  return pasted && { ...pasted, aiPatches: (pasted.aiPatches ?? []).filter(({ id }) => !known.has(id)) };
}
