import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';

// The export panel and the jobs menu can both cancel while the editor is still saving.
let stopWaiting: (() => void) | undefined;

export async function waitForExportSave<T>(save: Promise<T>) {
  const cancelled = new Promise<undefined>((resolve) => {
    stopWaiting = () => resolve(undefined);
  });
  try {
    return await Promise.race([save, cancelled]);
  } finally {
    stopWaiting = undefined;
  }
}

export async function cancelExport() {
  if (stopWaiting) stopWaiting();
  else await invoke(Invokes.CancelExport);
}
