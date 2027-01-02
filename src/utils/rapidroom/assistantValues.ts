import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { goneFrom, readLibraryMetadata, restoreLibraryMetadata, type MetadataValues } from '../filterExitUndo';
import { recordLibraryChange } from '../libraryUndo';
import { trackCommand } from '../libraryMetadataWrites';
import { askedAt, inValueOrder, namesNow, namesSince, type ValueEdit } from './pendingValues';
import { changedValues, withValues, type GivenValues } from './valueSteps';

// #1329: the stars, flags and labels that an assistant sets are one undo step for each call.

const record = (before: MetadataValues, after: MetadataValues, at: number) => {
  const undo = changedValues(before, after);
  const redo = changedValues(after, before);
  if (undo.size === 0) return;
  recordLibraryChange(
    {
      label: i18n.t('library.navigator.undo.assistant', { count: undo.size }),
      passesOn: true,
      countGone: goneFrom(() => undo.keys()),
      undo: () => restoreLibraryMetadata(undo),
      redo: () => restoreLibraryMetadata(redo),
    },
    at,
  );
};

/** One call after the other: each notes what the photos have from the one before. */
let last: Promise<unknown> = Promise.resolve();
const inTurn = <T>(run: () => Promise<T>): Promise<T> => {
  const turn = last.then(run);
  last = turn.catch(() => {});
  return turn;
};

/**
 * Gives the names that the photos have by then. `check` throws if they must not change any more. If only some could
 * be saved, the step has those, and this throws what the command said.
 */
export const setAssistantValues = async (
  asked: string[],
  changes: GivenValues,
  check: (paths: string[]) => void,
): Promise<string[]> => {
  const now = namesSince();
  const run = async (edit: ValueEdit): Promise<{ paths: string[]; error: unknown }> => {
    const names = await namesNow(asked.map(now), edit);
    if (!names) return { paths: asked, error: new Error('The user took this change back before it was saved') };
    // The list can lack some of them. Without the old values there is no step, but the assistant gets its answer.
    const before = await readLibraryMetadata(names).catch((err): MetadataValues => {
      console.error('Failed to read the values before the assistant changes them:', err);
      return new Map();
    });
    try {
      check(names);
    } catch (error) {
      return { paths: names, error };
    }
    try {
      await invoke('set_mcp_image_metadata', { paths: names, changes });
      record(before, withValues(before, changes), edit.at);
      return { paths: names, error: null };
    } catch (error) {
      const after = await readLibraryMetadata([...before.keys()]).catch((): MetadataValues => new Map());
      record(before, after, edit.at);
      return { paths: names, error };
    }
  };
  const { paths, error } = await trackCommand(
    inValueOrder(askedAt(), (edit) => {
      // Not behind keywords for many photos: the assistant waits for the answer.
      edit.earlier = null;
      return inTurn(() => run(edit));
    }),
  );
  if (error !== null) throw error;
  return paths;
};
