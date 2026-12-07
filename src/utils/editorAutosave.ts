import debounce from 'lodash.debounce';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import type { SelectedImage } from '../types/editor';
import { useLibraryStore } from '../store/useLibraryStore';
import { debouncedSetHistory, loadedRecipePath, useEditorStore } from '../store/useEditorStore';
import type { Adjustments } from './adjustments';
import { isPathInCardRoot } from './cardMode';
import { editorDraftWrite } from './savedHistory';
import { pausePhotoWrites, pendingPhotoWriteDrafts, queuePhotoWrite, waitForPhotoWrites } from './photoWriteQueue';

export interface XmpEditorDraft {
  path: string;
  adjustments: Adjustments;
}

let cardEditNoticeShownFor: string | null = null;
const pendingEditorSaves = new Set<Promise<unknown>>();
let queuedEditorDraft: XmpEditorDraft | undefined;
let persistedEditorDraft: XmpEditorDraft | undefined;
let cleanEditorDraft: XmpEditorDraft | undefined;
let inFlightEditorDraft: (XmpEditorDraft & { save: Promise<unknown> }) | undefined;
let importSavePause: Map<string, XmpEditorDraft> | undefined;

export function markEditorDraftLoaded(path: string, adjustments: Adjustments): void {
  cleanEditorDraft = { path, adjustments };
}

export function markEditorDraftPersisted(path: string, adjustments: Adjustments): void {
  persistedEditorDraft = { path, adjustments };
  cleanEditorDraft = { path, adjustments };
}

useEditorStore.subscribe((state, prev) => {
  const image = state.selectedImage;
  if (!image?.isReady) return;
  if (image.path !== prev.selectedImage?.path || !prev.selectedImage?.isReady) {
    cleanEditorDraft = { path: image.path, adjustments: state.adjustments };
  }
});

const saveDebounce = debounce((path: string, adjustmentsToSave: Adjustments) => {
  queuedEditorDraft = undefined;
  const cardRoot = useLibraryStore.getState().cardBrowseRoot;
  if (isPathInCardRoot(path, cardRoot)) {
    if (cardEditNoticeShownFor !== cardRoot) {
      cardEditNoticeShownFor = cardRoot;
      toast.info(i18n.t('library.cardMode.editNotSaved'));
    }
    return;
  }
  const draft: XmpEditorDraft = { path, adjustments: adjustmentsToSave };
  const save = queuePhotoWrite(path, editorDraftWrite(path, adjustmentsToSave));
  const entry = { ...draft, save };
  inFlightEditorDraft = entry;
  pendingEditorSaves.add(save);
  void save.then(
    () => {
      pendingEditorSaves.delete(save);
      if (!cleanEditorDraft || cleanEditorDraft.path === path) {
        cleanEditorDraft = draft;
      }
      if (inFlightEditorDraft === entry) {
        inFlightEditorDraft = undefined;
      }
    },
    (err) => {
      pendingEditorSaves.delete(save);
      if (inFlightEditorDraft === entry) {
        inFlightEditorDraft = undefined;
      }
      if (persistedEditorDraft?.path === path && persistedEditorDraft.adjustments === adjustmentsToSave) {
        persistedEditorDraft = undefined;
      }
      console.error('Auto-save failed:', err);
      toast.error(`Failed to save changes: ${err}`);
    },
  );
  return save;
}, 300);

export const debouncedSave = Object.assign(
  (path: string, adjustments: Adjustments) => {
    const draft = { path, adjustments };
    if (persistedEditorDraft?.path === path) {
      if (persistedEditorDraft.adjustments === adjustments) return;
      persistedEditorDraft = undefined;
    }
    if (importSavePause) {
      importSavePause.set(path, draft);
      return;
    }
    queuedEditorDraft = draft;
    return saveDebounce(path, adjustments);
  },
  {
    cancel: () => {
      queuedEditorDraft = undefined;
      persistedEditorDraft = undefined;
      if (pendingEditorSaves.size === 0) inFlightEditorDraft = undefined;
      saveDebounce.cancel();
    },
    flush: () => saveDebounce.flush(),
  },
);

export function bufferEditorDraftDuringImport(path: string, adjustments: Adjustments): void {
  importSavePause?.set(path, { path, adjustments });
}

export function flushEditorDraftForImage(selectedImage: SelectedImage | null): void {
  let flushedDraft: XmpEditorDraft | undefined;
  // Once the photo's own recipe has loaded, an edit made while it still decodes is this photo's too.
  if (selectedImage && (selectedImage.isReady || loadedRecipePath() === selectedImage.path)) {
    const { adjustments } = useEditorStore.getState();
    const { path } = selectedImage;
    const matches = (draft: XmpEditorDraft | undefined) => draft?.path === path && draft.adjustments === adjustments;
    const committedOrInFlight = inFlightEditorDraft?.path === path ? inFlightEditorDraft : cleanEditorDraft;

    if (queuedEditorDraft?.path === path) {
      if (!matches(queuedEditorDraft)) {
        if (matches(committedOrInFlight) || matches(persistedEditorDraft)) {
          // The user undid back to what is already on disk / in flight: drop the stale queued edit.
          queuedEditorDraft = undefined;
          saveDebounce.cancel();
        } else {
          debouncedSave(path, adjustments);
          if (!importSavePause) flushedDraft = { path, adjustments };
        }
      }
    } else if (!matches(committedOrInFlight) && !matches(persistedEditorDraft)) {
      debouncedSave(path, adjustments);
      if (!importSavePause) flushedDraft = { path, adjustments };
    }
  }
  debouncedSave.flush();
  if (flushedDraft) {
    persistedEditorDraft = flushedDraft;
  }
}

export async function waitForPendingEditorSaves(): Promise<void> {
  let failure: PromiseRejectedResult | undefined;
  while (pendingEditorSaves.size) {
    const results = await Promise.allSettled([...pendingEditorSaves]);
    for (const result of results) {
      if (result.status === 'rejected') failure ??= result;
    }
  }
  if (failure) throw failure.reason;
}

function captureEditorDraft(): XmpEditorDraft | undefined {
  const state = useEditorStore.getState();
  return state.selectedImage ? { path: state.selectedImage.path, adjustments: state.adjustments } : undefined;
}

export interface XmpImportSavePause {
  draft?: XmpEditorDraft;
  hasNewerDraft(path: string): boolean;
  finish(consumedPaths: string[]): void;
}

export async function prepareEditorDraftForXmpImport(targetPath?: string): Promise<XmpImportSavePause> {
  if (importSavePause) throw new Error('An XMP import is already in progress');
  const buffered = new Map<string, XmpEditorDraft>();
  const captured = new Map<string, XmpEditorDraft>();
  // Active snapshots supply import data; only pending edits need resuming.
  const queuedBeforePause = queuedEditorDraft;
  if (queuedBeforePause) captured.set(queuedBeforePause.path, queuedBeforePause);
  for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
  const before = captureEditorDraft();
  if (before) captured.set(before.path, before);
  // Pause new requests synchronously, before waiting for existing writes. Never
  // flush a queued autosave into the incoming XMP packet.
  importSavePause = buffered;
  const resumePhotoWrites = pausePhotoWrites();
  debouncedSave.cancel();
  let finished = false;
  const finish = (consumedPaths: string[]) => {
    if (finished) return;
    finished = true;
    const current = captureEditorDraft();
    const writes = new Map<string, XmpEditorDraft>();
    if (queuedBeforePause && !consumedPaths.includes(queuedBeforePause.path)) {
      writes.set(queuedBeforePause.path, current?.path === queuedBeforePause.path ? current : queuedBeforePause);
    }
    for (const [path, draft] of buffered) {
      if (consumedPaths.includes(path) && draft.adjustments === captured.get(path)?.adjustments) continue;
      writes.set(path, current?.path === path ? current : draft);
    }
    importSavePause = undefined;
    resumePhotoWrites(
      (path, snapshot) =>
        !consumedPaths.includes(path) ||
        !snapshot ||
        (captured.has(path)
          ? snapshot !== captured.get(path)!.adjustments
          : buffered.get(path)?.adjustments === snapshot),
    );
    const entries = [...writes.values()];
    entries.forEach((draft, index) => {
      debouncedSave(draft.path, draft.adjustments);
      // The ordinary debounce has one slot; retain buffered writes to other photos.
      if (index < entries.length - 1) debouncedSave.flush();
    });
  };
  try {
    await waitForPendingEditorSaves();
    await waitForPhotoWrites();
    debouncedSetHistory.flush();
    for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
    for (const [path, bufferedDraft] of buffered) captured.set(path, bufferedDraft);
    const active = captureEditorDraft();
    if (active) captured.set(active.path, active);
    const draft = targetPath ? captured.get(targetPath) : active;
    const hasNewerDraft = (path: string) => {
      const active = captureEditorDraft();
      const snapshot = captured.get(path);
      if (active?.path === path && snapshot && active.adjustments !== snapshot.adjustments) return true;
      return buffered.has(path) && buffered.get(path)?.adjustments !== snapshot?.adjustments;
    };
    return { draft, hasNewerDraft, finish };
  } catch (error) {
    finish([]);
    throw error;
  }
}
