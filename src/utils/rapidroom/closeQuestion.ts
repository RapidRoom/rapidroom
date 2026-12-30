import { getCurrentWindow } from '@tauri-apps/api/window';
import * as dialog from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { useUIStore } from '../../store/useUIStore';

export interface CloseConfirmOptions {
  okLabel: string;
  cancelLabel: string;
  /** "Unsaved edits" unless given. */
  title?: string;
  /** Becomes true once everything is written: the question goes, and the window closes as was asked. */
  saved?: Promise<boolean>;
  /** Resolves once there is nothing left to ask: the question goes, with this as the answer. */
  settled?: Promise<boolean>;
}

const titleOf = ({ title }: CloseConfirmOptions) => title ?? i18n.t('modals.unsavedClose.title');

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

const isDrawn = () => document.getElementById('confirm-modal-title') !== null;

/** A question that still fades out would be reused, with the focus on the button that was just pressed. */
const lastQuestionGone = async () => {
  for (let waited = 0; waited < PAGE_DRAWS_WITHIN_MS; waited += 50) {
    if (!isDrawn() || useUIStore.getState().confirmModalState.isOpen) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
};

/** The system's dialog takes Enter as yes, so only for a page that cannot show its own question. */
const askSystem = (message: string, options: CloseConfirmOptions) => {
  const { okLabel, cancelLabel } = options;
  return dialog.ask(message, { title: titleOf(options), kind: 'warning', okLabel, cancelLabel });
};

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
        title: titleOf(options),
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
      if (isDrawn()) return;
      // Nothing to click on the page: without this, the window could not be closed.
      finish(askSystem(message, options));
      withdraw();
    }, PAGE_DRAWS_WITHIN_MS);
    const settle = (answer: boolean) => {
      if (!isUp()) return;
      finish(answer);
      withdraw();
    };
    void options.saved?.then((saved) => saved && settle(true));
    void options.settled?.then(settle);
  });

/**
 * Asks whether the window may close although edits or other files are not on disk. Enter and Escape keep it open.
 * While one question is up, a further close request adds none and counts as no: the one that is up
 * decides, and its "close anyway" button keeps the window from being trapped.
 */
export async function askBeforeClose(message: string, options: CloseConfirmOptions): Promise<boolean> {
  if (asking) return false;
  asking = true;
  showWindow();
  try {
    await lastQuestionGone();
    return await askPage(message, options);
  } finally {
    asking = false;
  }
}
