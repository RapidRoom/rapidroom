import { createElement } from 'react';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import ActionToast from '../../components/ui/ActionToast';
import { pathsViewId, useNavigatorStore } from '../../store/useNavigatorStore';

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
