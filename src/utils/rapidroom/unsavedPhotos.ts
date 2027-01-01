import i18n from 'i18next';
import { toast } from 'react-toastify';

/** A photo that could not be saved, while others of the same action were (#1194). */
export interface UnsavedPhoto {
  path: string;
  reason: string;
}

export const withoutUnsaved = (paths: string[], unsaved: UnsavedPhoto[]) => {
  const failed = new Set(unsaved.map(({ path }) => path));
  return paths.filter((path) => !failed.has(path));
};

/** `paths` are the photos of the action. A stack can have failed members that are not in the list. */
export const reportUnsaved = (unsaved: UnsavedPhoto[], paths: string[]) => {
  if (unsaved.length === 0) return;
  console.error('Photos that could not be saved:', unsaved);
  const total = new Set([...paths, ...unsaved.map(({ path }) => path)]).size;
  const [{ path, reason }] = unsaved;
  // "Permission denied" alone does not say which photo.
  const name = path.split('?vc=')[0].split(/[\\/]/).pop() ?? path;
  const error = reason.includes(name) ? reason : `${name}: ${reason}`;
  toast.error(i18n.t('library.photosUnsaved', { failed: unsaved.length, total, error }));
};

/**
 * Saves one group of photos after the other. A group that fails as a whole does not keep the next
 * ones from their values. Says what was not saved, and throws when nothing was.
 */
export const saveGroups = async <G extends { paths: string[] }>(
  groups: G[],
  save: (group: G) => Promise<UnsavedPhoto[] | undefined>,
) => {
  const paths = groups.flatMap((group) => group.paths);
  const unsaved: UnsavedPhoto[] = [];
  const errors: unknown[] = [];
  for (const group of groups) {
    try {
      unsaved.push(...((await save(group)) ?? []));
    } catch (error) {
      errors.push(error);
      unsaved.push(...group.paths.map((path) => ({ path, reason: String(error) })));
    }
  }
  if (errors.length > 0 && withoutUnsaved(paths, unsaved).length === 0) throw errors[0];
  reportUnsaved(unsaved, paths);
  return unsaved;
};
