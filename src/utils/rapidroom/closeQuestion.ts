import { getCurrentWindow } from '@tauri-apps/api/window';
import * as dialog from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { useUIStore } from '../../store/useUIStore';

export interface CloseConfirmOptions {
  okLabel: string;
  cancelLabel: string;
  /** Becomes true once everything is written: the question goes, and the window closes as was asked. */
  saved?: Promise<boolean>;
}

/** By then the page has drawn its question, or it cannot. */
const PAGE_DRAWS_WITHIN_MS = 2000;

let asking = false;

export const isAskingBeforeClose = () => asking;

/** A question in a minimised or covered window is not seen. */
export const showWindow = () => {
  try {
    const appWindow = getCurrentWindow();
    void appWindow
      .unminimize()
      .then(() => appWindow.setFocus())
      .catch(() => {});
  } catch {
    // There is no window to raise.
  }
};

/** The system's dialog takes Enter as yes, so only for a page that cannot show its own question. */
const askSystem = (message: string, { okLabel, cancelLabel }: CloseConfirmOptions) =>
  dialog.ask(message, { title: i18n.t('modals.unsavedClose.title'), kind: 'warning', okLabel, cancelLabel });

const askPage = (message: string, options: CloseConfirmOptions) =>
  new Promise<boolean>((resolve) => {
    useUIStore.getState().setUI({
      confirmModalState: {
        cancelText: options.cancelLabel,
        confirmOnEnter: false,
        confirmText: options.okLabel,
        confirmVariant: 'destructive',
        isOpen: true,
        message,
        onConfirm: () => finish(true),
        title: i18n.t('modals.unsavedClose.title'),
        topLayer: true,
      },
    });
    const question = useUIStore.getState().confirmModalState;
    const isUp = () => useUIStore.getState().confirmModalState === question;
    const withdraw = () => useUIStore.getState().setUI({ confirmModalState: { ...question, isOpen: false } });
    const finish = (answer: boolean | Promise<boolean>) => {
      unsubscribe();
      clearTimeout(drawn);
      resolve(answer);
    };
    // Closed, or another question in its place: that is a no.
    const unsubscribe = useUIStore.subscribe(() => {
      if (!isUp()) finish(false);
    });
    const drawn = setTimeout(() => {
      if (document.getElementById('confirm-modal-title')) return;
      // Nothing to click on the page: without this, the window could not be closed.
      finish(askSystem(message, options));
      withdraw();
    }, PAGE_DRAWS_WITHIN_MS);
    void options.saved?.then((saved) => {
      if (!saved || !isUp()) return;
      finish(true);
      withdraw();
    });
  });

/**
 * Asks whether the window may close although edits are not on disk. Enter and Escape keep it open.
 * While one question is up, a further close request adds none and counts as no: the one that is up
 * decides, and its "close anyway" button keeps the window from being trapped.
 */
export async function askBeforeClose(message: string, options: CloseConfirmOptions): Promise<boolean> {
  if (asking) return false;
  asking = true;
  showWindow();
  try {
    return await askPage(message, options);
  } finally {
    asking = false;
  }
}
