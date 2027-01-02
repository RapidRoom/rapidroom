import { getCurrentWindow } from '@tauri-apps/api/window';
import { showWindow } from './rapidroom/closeQuestion';

export type CloseGuard = () => Promise<boolean>;

const guards = new Set<CloseGuard>();

export const guardWindowClose = (guard: CloseGuard) => {
  guards.add(guard);
  return () => {
    guards.delete(guard);
  };
};

let isChecking = false;

/** Writes what is waiting and asks about what is running. Also for a restart, which sends no close request. */
export const allowWindowClose = async () => {
  // Alt+F4 or the task bar while a guard is asking: it stays the one question, and answers for both.
  if (isChecking) {
    showWindow();
    return false;
  }
  isChecking = true;
  try {
    for (const guard of [...guards]) {
      if (!(await guard().catch(() => true))) return false;
    }
    return true;
  } finally {
    isChecking = false;
  }
};

export const watchWindowClose = () =>
  getCurrentWindow().onCloseRequested(async (event) => {
    if (!(await allowWindowClose())) event.preventDefault();
  });
