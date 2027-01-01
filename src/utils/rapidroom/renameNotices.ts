import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { RapidRoomInvokes } from '../../types/rapidroomInvokes';

interface RenameNotice {
  reason: 'folderMissing' | 'filesLeft' | 'albums' | 'unreadable';
  folder: string;
}

/** Says once what an interrupted rename left behind. Each notice is handed out only once. */
export async function showRenameNotices() {
  const notices = await invoke<RenameNotice[]>(RapidRoomInvokes.TakeRenameNotices).catch((error: unknown) => {
    console.error('Could not ask for interrupted renames:', error);
    return [];
  });
  for (const { reason, folder } of notices) {
    toast.warning(i18n.t(`library.renameUnfinished.${reason}`, { folder }), { autoClose: false });
  }
}
