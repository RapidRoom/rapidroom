import { invoke } from '@tauri-apps/api/core';
import { libraryMetadataWritesSaved } from './libraryMetadataWrites';

/** The delete dialog's choices; planned in Rust (`library::delete_choices`). */
export type DeleteChoice = 'selected' | 'wholeShot' | 'rawOnly' | 'derivativesOnly';

export interface DeleteChoicePlan {
  choice: DeleteChoice;
  available: boolean;
  /** Every file that goes to the trash. */
  files: Array<string>;
  /** The images of the selected shots that stay. */
  kept: Array<string>;
}

const PLAN_TIMEOUT_MS = 3000;

/**
 * The choices for these paths, or null when only "this file only" applies (or planning failed or
 * took too long, e.g. on a slow share): then the plain confirmation is shown, as before. Rejects
 * when a rating asked for before does not get saved; that wait has its own, longer limit.
 */
export const planDeleteChoices = async (paths: Array<string>): Promise<Array<DeleteChoicePlan> | null> => {
  if (paths.length === 0 || paths.some((path) => path.includes('?vc='))) return null;
  await libraryMetadataWritesSaved();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<null>((resolve) => {
    timer = setTimeout(() => resolve(null), PLAN_TIMEOUT_MS);
  });
  const plans = await Promise.race([
    invoke<Array<DeleteChoicePlan>>('plan_delete_choices', { paths }).catch(() => null),
    timeout,
  ]).finally(() => clearTimeout(timer));
  if (!Array.isArray(plans)) return null;
  return plans.some((plan) => plan.choice !== 'selected' && plan.available) ? plans : null;
};
