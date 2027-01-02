import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { goneFrom, readLibraryMetadata, restoreLibraryMetadata, type MetadataValues } from '../filterExitUndo';
import { recordLibraryChange } from '../libraryUndo';
import { trackCommand } from '../libraryMetadataWrites';
import { askedAt, inValueOrder, namesNow } from './pendingValues';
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

/**
 * Gives the names that the photos have by then. `check` throws if they must not change any more. If only some could
 * be saved, the step has those, and this throws what the command said.
 */
export const setAssistantValues = async (
  asked: string[],
  changes: GivenValues,
  check: (paths: string[]) => void,
): Promise<string[]> => {
  const { paths, error } = await trackCommand(
    inValueOrder(askedAt(), async (edit): Promise<{ paths: string[]; error: unknown }> => {
      // Not behind keywords for many photos: the assistant waits for the answer.
      edit.earlier = null;
      const names = await namesNow(asked, edit);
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
    }),
  );
  if (error !== null) throw error;
  return paths;
};
