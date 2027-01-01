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

export const reportUnsaved = (unsaved: UnsavedPhoto[], total: number) => {
  if (unsaved.length === 0) return;
  console.error('Photos that could not be saved:', unsaved);
  toast.error(i18n.t('library.photosUnsaved', { failed: unsaved.length, total, error: unsaved[0].reason }));
};
