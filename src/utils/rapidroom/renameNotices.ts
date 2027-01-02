import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { RapidRoomInvokes } from '../../types/rapidroomInvokes';
import { nameList } from './nameList';

interface RenameNotice {
  reason: 'folderMissing' | 'filesLeft' | 'albums' | 'unreadable';
  folder: string;
  /** Which photo each hidden file is. */
  files: string[];
}

/** Says what an interrupted rename left behind. Each notice is handed out only once. */
export async function showRenameNotices() {
  const notices = await invoke<RenameNotice[]>(RapidRoomInvokes.TakeRenameNotices).catch((error: unknown) => {
    console.error('Could not ask for interrupted renames:', error);
    return [];
  });
  for (const { reason, folder, files } of notices) {
    const text = i18n.t(`library.renameUnfinished.${reason}`, { folder });
    toast.warning(files.length > 0 ? `${text} (${nameList(files)})` : text, { autoClose: false });
  }
}
