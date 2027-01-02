import { goneFrom, readLibraryMetadata, restoreLibraryMetadata, type MetadataValues } from '../filterExitUndo';
import { forgetLibraryChange, recordLibraryChange, type LibraryChange } from '../libraryUndo';
import { changedValues, withValues, type GivenValues } from './valueSteps';

// #1329: stars, flags and labels given in the media list of a video project.

/**
 * Records the step before the values are shown and saved. `known` is what the app knows of the photos; `save` reads
 * the rest right before the write. `onRestored` is for what the grid does not show.
 */
export const recordMediaValues = (
  project: string | undefined,
  label: (count: number) => string,
  paths: string[],
  given: GivenValues,
  known: MetadataValues,
  onRestored: (paths: string[]) => void,
) => {
  const undo = changedValues(known, withValues(known, given));
  const redo = changedValues(withValues(known, given), known);
  const unknown = paths.filter((path) => !known.has(path));
  let settle = () => {};
  const complete = new Promise<void>((resolve) => (settle = resolve));
  let left = paths;
  const restore = async (values: typeof undo) => {
    const outcome = await restoreLibraryMetadata(values, complete);
    onRestored([...values.keys()]);
    return outcome;
  };
  const change: LibraryChange = {
    get label() {
      return label(Math.max(1, left.length));
    },
    project,
    passesOn: true,
    countGone: goneFrom(() => undo.keys()),
    undo: () => restore(undo),
    redo: () => restore(redo),
  };
  const forgetEmpty = () => {
    if (undo.size === 0) forgetLibraryChange(change);
  };
  if (undo.size > 0 || unknown.length > 0) recordLibraryChange(change);
  const leaveOut = (failed: string[]) => {
    const unsaved = new Set(failed);
    left = left.filter((path) => !unsaved.has(path));
    failed.forEach((path) => [undo, redo].forEach((side) => side.delete(path)));
    forgetEmpty();
  };
  return {
    save: async <T>(write: () => Promise<T>) => {
      try {
        if (unknown.length > 0) {
          const before = await readLibraryMetadata(unknown);
          changedValues(before, withValues(before, given)).forEach((value, path) => undo.set(path, value));
          changedValues(withValues(before, given), before).forEach((value, path) => redo.set(path, value));
        }
      } catch (err) {
        console.error('Failed to read the values before they change:', err);
      }
      forgetEmpty();
      settle();
      return write();
    },
    leaveOut,
  };
};
