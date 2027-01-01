import i18n from 'i18next';
import { toast } from 'react-toastify';
import { errorText } from '../errors';
import { nameList } from './nameList';

/** A photo that could not be saved, while others of the same action were (#1194). */
export interface UnsavedPhoto {
  path: string;
  reason: string;
}

export const withoutUnsaved = (paths: string[], unsaved: UnsavedPhoto[]) => {
  const failed = new Set(unsaved.map(({ path }) => path));
  return paths.filter((path) => !failed.has(path));
};

/** For an action that failed as a whole. */
export const noneSaved = (paths: string[], error: unknown): UnsavedPhoto[] =>
  paths.map((path) => ({ path, reason: errorText(error) }));

/** The batch commands for edits call the reason `error`. */
export const unsavedEdits = (failed: { path: string; error: string }[]): UnsavedPhoto[] =>
  failed.map(({ path, error }) => ({ path, reason: error }));

/** The reason without folders, and without the photo's own name in front. */
const shortReason = ({ path, reason }: UnsavedPhoto) => {
  const file = path.split('?vc=')[0];
  const name = file.split(/[\\/]/).pop() || file;
  const folder = file.slice(0, file.length - name.length);
  const text = reason.replace(/^(Error: )+/, '');
  const short = folder.length > 1 ? text.replaceAll(folder, '') : text;
  return { name, reason, text: short.startsWith(`${name}: `) ? short.slice(name.length + 2) : short };
};

/** The reason with the photo's name once. "Permission denied" alone does not say which photo. */
const withName = (names: string[], { name, text }: Pick<ReturnType<typeof shortReason>, 'name' | 'text'>) =>
  names.length === 1 && text.includes(name) ? text : `${nameList(names)}: ${text}`;

/** For a message about one photo. */
export const namedReason = (photo: UnsavedPhoto) => {
  const short = shortReason(photo);
  return withName([short.name], short);
};

/**
 * The one way to say that photos of an action were not saved: how many, the first ones by name, and
 * their reason once (#1218). `total` is how many photos the action had.
 */
export const unsavedText = (unsaved: UnsavedPhoto[], total: number) => {
  const byPath = new Map(unsaved.map((photo) => [photo.path, photo]));
  const photos = [...byPath.values()].map(shortReason);
  const [first] = photos;
  // The reasons of two photos can differ in nothing but the photo's own name.
  const sameReason = photos.filter(
    ({ name, reason, text }) =>
      reason === first.reason || text.replaceAll(name, '') === first.text.replaceAll(first.name, ''),
  );
  const names = [...new Set(sameReason.map(({ name }) => name))];
  const error = withName(names, first);
  return total === 1
    ? i18n.t('library.photoUnsaved', { error })
    : i18n.t('library.photosUnsaved', { failed: byPath.size, total, error });
};

/**
 * `paths` are the photos of the action. A stack can have failed members that are not in the list.
 * `toastId` is for an action that repeats quickly: one message at a time. `others` is how many more
 * photos the action had, when only their number is known.
 */
export const reportUnsaved = (unsaved: UnsavedPhoto[], paths: string[], toastId?: string, others = 0) => {
  if (unsaved.length === 0) return;
  console.error('Photos that could not be saved:', unsaved);
  const text = unsavedText(unsaved, new Set([...paths, ...unsaved.map(({ path }) => path)]).size + others);
  if (toastId) toast.error(text, { toastId });
  else toast.error(text);
};

/**
 * Saves one group of photos after the other. A group that fails as a whole does not keep the next
 * ones from their values. Says what was not saved.
 */
export const saveGroups = async <G extends { paths: string[] }>(
  groups: G[],
  save: (group: G) => Promise<UnsavedPhoto[] | undefined>,
) => {
  const unsaved: UnsavedPhoto[] = [];
  for (const group of groups) {
    try {
      unsaved.push(...((await save(group)) ?? []));
    } catch (error) {
      unsaved.push(...noneSaved(group.paths, error));
    }
  }
  const paths = groups.flatMap((group) => group.paths);
  reportUnsaved(unsaved, paths);
  return { unsaved, isAnySaved: withoutUnsaved(paths, unsaved).length > 0 };
};

/**
 * Both directions of an undo step. Photos that the action could not save the first time have nothing
 * to take back: undo, redo and the step's count go on without them. `write` adds them to `unsaved`.
 */
export const savedPhotosStep = <G extends { paths: string[] }>(
  apply: G[],
  revert: G[],
  write: (groups: G[], unsaved: UnsavedPhoto[]) => Promise<unknown>,
) => {
  let leftOut: UnsavedPhoto[] | null = null;
  const kept = (groups: G[]) =>
    groups
      .map((group) => ({ ...group, paths: withoutUnsaved(group.paths, leftOut ?? []) }))
      .filter(({ paths }) => paths.length > 0);
  return {
    apply: async () => {
      const unsaved: UnsavedPhoto[] = [];
      const outcome = await write(kept(apply), unsaved);
      leftOut ??= unsaved;
      return outcome;
    },
    revert: () => write(kept(revert), []),
    paths: () => [...new Set(kept(apply).flatMap(({ paths }) => paths))],
  };
};
