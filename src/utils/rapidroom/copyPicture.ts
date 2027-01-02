import { invoke } from '@tauri-apps/api/core';
import { t } from 'i18next';
import { toast } from 'react-toastify';
import {
  captureClickedEditorEdit,
  flushAndResolveCurrentEdit,
} from '../../components/rapidroom/export/useRapidRoomExportPanel';
import { isPhotoFile } from '../../store/videoIntegration';
import { Invokes } from '../../types/invokes';
import { errorText } from '../errors';
import { guardOfflineCommand } from '../offlinePolicy';

const TOAST = 'copy-picture';
let latest = 0;

export const canCopyPicture = (path: string, osPlatform: string) => osPlatform === 'linux' && isPhotoFile(path);

// The finished picture, as the last export settings would write it. A second copy wins: the backend
// drops the first one, and only the newest request may change the message.
export async function copyPicture(path: string): Promise<void> {
  if (!guardOfflineCommand(Invokes.CopyPictureToClipboard)) return;
  const request = ++latest;
  const edit = captureClickedEditorEdit();
  const message = { isLoading: false, autoClose: 3000, closeButton: true, closeOnClick: true };
  if (!toast.isActive(TOAST)) toast.loading(t('copyPicture.working'), { toastId: TOAST });
  else toast.update(TOAST, { render: t('copyPicture.working'), type: 'default', isLoading: true, autoClose: false });
  try {
    // The open photo is copied with the edits on screen, saved or not.
    const currentEditAdjustments =
      edit.path === path && edit.adjustments ? await flushAndResolveCurrentEdit(edit) : null;
    // A newer copy began while this one waited: starting now would cancel that one.
    if (request !== latest) return;
    const outcome = await invoke<'copied' | 'superseded' | 'notActive'>(Invokes.CopyPictureToClipboard, {
      path,
      currentEditAdjustments,
    });
    if (request !== latest || outcome === 'superseded') return;
    if (outcome === 'notActive') {
      // Stays until closed: the user is in another window right now.
      toast.update(TOAST, { ...message, render: t('copyPicture.notActive'), type: 'warning', autoClose: false });
      return;
    }
    toast.update(TOAST, { ...message, render: t('copyPicture.done'), type: 'success' });
  } catch (error) {
    if (request !== latest) return;
    toast.update(TOAST, {
      ...message,
      render: t('copyPicture.failed', { error: errorText(error) }),
      type: 'error',
      autoClose: 8000,
    });
  }
}
