import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { RapidRoomInvokes } from '../../types/rapidroomInvokes';
import { nameList } from './nameList';

const REASONS = ['damaged', 'importRecord', 'emptyEdits'] as const;

interface DamagedFile {
  reason: (typeof REASONS)[number];
  file: string;
  copy: string | null;
}

/** Names files of the app's own that could not be read and were set aside. Each is handed out only once. */
export async function showDamagedFiles() {
  const damaged = await invoke<DamagedFile[]>(RapidRoomInvokes.TakeDamagedFiles).catch((error: unknown) => {
    console.error('Could not ask for damaged files:', error);
    return [];
  });
  for (const reason of REASONS) {
    const files = damaged.filter((notice) => notice.reason === reason).map(({ file, copy }) => copy ?? file);
    if (files.length > 0)
      toast.warning(i18n.t(`library.damagedFiles.${reason}`, { files: nameList(files) }), { autoClose: false });
  }
}
