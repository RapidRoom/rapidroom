import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';

// The export panel and the jobs menu can both cancel while the editor is still saving.
const waiting = new Set<() => void>();

/** Nothing (undefined) when the export was cancelled before the edit was saved. */
export async function waitForExportSave<T>(save: Promise<T>) {
  let stop = () => {};
  const cancelled = new Promise<undefined>((resolve) => {
    stop = () => resolve(undefined);
  });
  waiting.add(stop);
  try {
    return await Promise.race([save, cancelled]);
  } finally {
    waiting.delete(stop);
  }
}

export async function cancelExport() {
  if (waiting.size > 0) waiting.forEach((stop) => stop());
  else await invoke(Invokes.CancelExport);
}
