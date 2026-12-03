import { toast } from 'react-toastify';

/** One keyword added to or removed from photos, in the stored form (`user:beach`). */
export interface TagChange {
  add?: string;
  remove?: string;
}

/** Applies the change to one photo's own keyword list, so photos keep the keywords they already had. */
export function applyTagChange(tags: string[] | null | undefined, change: TagChange): string[] | null {
  const next = new Set(tags ?? []);
  if (change.add) next.add(change.add);
  if (change.remove) next.delete(change.remove);
  return next.size > 0 ? [...next].sort() : null;
}

/** Reads the paths the backend could not write and tells the user about them. */
export function reportFailedTagWrites(result: unknown, total: number): string[] {
  const failed = Array.isArray(result) ? result.filter((path): path is string => typeof path === 'string') : [];
  if (failed.length > 0) {
    toast.error(
      failed.length === total
        ? 'Failed to save the keyword'
        : `Failed to save the keyword on ${failed.length} of ${total} photos`,
    );
  }
  return failed;
}

/**
 * Whether adding `tag` needs a write. The photo on screen already having it only settles the
 * question when it is the only photo that will be written; group members and other selected
 * photos may still lack it.
 */
export function keywordAddNeeded(pathsToUpdate: string[], shownTags: { tag: string }[], tag: string): boolean {
  return pathsToUpdate.length > 1 || !shownTags.some((t) => t.tag === tag);
}
