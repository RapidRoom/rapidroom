import { photoEditorImage } from '../../store/videoIntegration';
import { waitForAppliedPresetWrites } from '../appliedPreset';
import { flushEditorDraftForImage, readSavedPhoto } from '../editorAutosave';
import { followPhoto } from '../photoWriteQueue';

/** Runs a command that copies a photo's file once its latest edits are in it, with the name that it has by then. */
export const copySaved = async <T>(path: string, copy: (path: string) => Promise<T>): Promise<T> => {
  const photo: { path: string | null } = { path };
  const stop = followPhoto(photo);
  try {
    flushEditorDraftForImage(photoEditorImage());
    // The list of Styles is written a moment after the edit.
    await waitForAppliedPresetWrites(path);
    // The copy itself comes after it, because a read is repeated when another edit comes in.
    await readSavedPhoto(path, () => Promise.resolve());
  } finally {
    stop();
  }
  return copy(photo.path ?? path);
};
