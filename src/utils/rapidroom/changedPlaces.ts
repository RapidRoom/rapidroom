import { createElement } from 'react';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import ActionToast from '../../components/ui/ActionToast';
import { useEditorStore } from '../../store/useEditorStore';
import { pathsViewId, useNavigatorStore } from '../../store/useNavigatorStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditorImage } from '../../store/videoIntegration';
import { debouncedSave, markEditorDraftPersisted } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import { forgetLibraryChanges } from '../libraryUndo';
import { moveWithEdits } from './moveWithEdits';

export interface ChangedPlaces {
  /** Old path → new path. */
  renamed: Record<string, string>;
  /** Places of deleted photos that other photos have now. */
  gone: Array<string>;
}

const withoutCopy = (path: string) => path.split('?vc=')[0];

/**
 * Right after an import moved the edits of renumbered photos. The open photo has another name now, and what has its old
 * name is another photo: the next change of a slider would replace that one's edit.
 */
export const followChangedPlaces = async ({ renamed, gone }: ChangedPlaces) => {
  const open = photoEditorImage();
  const place = open && withoutCopy(open.path);
  if (open && (place! in renamed || gone.includes(place!))) {
    // A change of the last moment is not saved: its file is the other photo's already.
    debouncedSave.cancel();
    markEditorDraftPersisted(open.path, useEditorStore.getState().adjustments);
  }
  await moveWithEdits(
    Object.keys(renamed),
    async () => {},
    () => renamed,
  );
  // The steps before name photos that are elsewhere now.
  forgetLibraryChanges();
  // Nothing else may bring back what was read under these names before.
  const isTaken = new Set([...Object.values(renamed), ...gone]);
  globalImageCache.deleteWhere((path) => isTaken.has(withoutCopy(path)) && path !== photoEditorImage()?.path);
  if (!open || !gone.includes(place!)) return;
  const { activeView, imageSelectHandler } = useUIStore.getState();
  useEditorStore.getState().setEditor({ selectedImage: null });
  globalImageCache.delete(open.path);
  if (activeView === 'editor') await imageSelectHandler?.(open.path, true);
};

/** What an import did with the edits of photos that were renumbered in another program (#1347). */
export const announceChangedPlaces = (followed = 0, unclear: Array<string> = []) => {
  if (followed + unclear.length === 0) return;
  const message = i18n.t('library.importCatalog.changedPlaces', { followed, unclear: unclear.length });
  if (unclear.length === 0) {
    toast.info(message, { autoClose: 10000 });
    return;
  }
  const show = () =>
    useNavigatorStore
      .getState()
      .actions?.openPaths(pathsViewId('unclearEdits'), i18n.t('library.importCatalog.unclearEdits'), unclear);
  // Stays until it is closed: nothing else names these photos later.
  toast.warn(
    createElement(ActionToast, {
      message,
      action: i18n.t('library.importCatalog.showPhotos'),
      onAction: show,
    }),
    { autoClose: false },
  );
};
