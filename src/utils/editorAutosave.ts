import debounce from 'lodash.debounce';
import { toast } from 'react-toastify';
import i18n from 'i18next';
import type { SelectedImage } from '../types/editor';
import { useLibraryStore } from '../store/useLibraryStore';
import { debouncedSetHistory, isAwaitingRecipe, loadedRecipePath, useEditorStore } from '../store/useEditorStore';
import type { Adjustments } from './adjustments';
import { isPathInCardRoot } from './cardMode';
import { sameAdjustmentValue } from './editHistory';
import { editorDraftWrite, unsavedDraft } from './savedHistory';
import {
  followPhoto,
  heldName,
  holdPhotoWrites,
  pausePhotoWrites,
  pendingPhotoWriteDrafts,
  queuePhotoWrite,
  readAfterPhotoWrites,
  startPausedPhotoWrites,
  waitForPhotoWrites,
} from './photoWriteQueue';
import { reportUnsavedDraft } from './rapidroom/unsavedPhotos';
import {
  knownFileState,
  noteFileState,
  noteWaitingEdit,
  writtenForm,
  type WaitingEdit,
} from './rapidroom/writtenMeanwhile';

export interface XmpEditorDraft {
  path: string;
  adjustments: Adjustments;
  /** For an import: these edits are not in the photo's file yet. */
  unsaved?: ReturnType<typeof unsavedDraft>;
  /** Held back by an import. */
  waited?: WaitingEdit;
}

let cardEditNoticeShownFor: string | null = null;
const pendingEditorSaves = new Set<Promise<unknown>>();
let queuedEditorDraft: XmpEditorDraft | undefined;
let persistedEditorDraft: XmpEditorDraft | undefined;
let cleanEditorDraft: XmpEditorDraft | undefined;
/** `path` goes along with each rename and move, and is null once the photo is deleted. */
type FollowedDraft = Omit<XmpEditorDraft, 'path'> & { path: string | null };
let inFlightEditorDraft: FollowedDraft | undefined;
let importSavePause: Map<string, XmpEditorDraft> | undefined;
let importEnd = Promise.resolve();
/** The save that still waited for its delay when the import began. */
let queuedBeforeImport: XmpEditorDraft | undefined;
/** The names that renames and moves gave since the import began: it can have read either photo under them. */
const namedDuringImport = new Set<string>();
/** The photos of the batch commands given since the import began, with the edits that those have queued. */
const queuedForBatch = new Map<string, Adjustments | undefined>();

/** Edits made while an import runs are saved after it. */
export const importEnded = () => importEnd;

export function markEditorDraftLoaded(path: string, adjustments: Adjustments): void {
  cleanEditorDraft = { path, adjustments };
  noteFileState(path, adjustments);
}

export function markEditorDraftPersisted(path: string, adjustments: Adjustments): void {
  persistedEditorDraft = { path, adjustments };
  cleanEditorDraft = { path, adjustments };
  noteFileState(path, adjustments);
}

useEditorStore.subscribe((state, prev) => {
  const image = state.selectedImage;
  // Whoever loads a photo's recipe marks it as clean. By now, the editor can show an edit made while the photo decoded.
  if (!image?.isReady || loadedRecipePath() === image.path) return;
  if (image.path !== prev.selectedImage?.path || !prev.selectedImage?.isReady) {
    cleanEditorDraft = { path: image.path, adjustments: state.adjustments };
    noteFileState(image.path, state.adjustments);
  }
});

/** Whether the open photo's recipe is loaded and nothing in it is still to be saved. */
export const isEditorDraftSaved = (path: string) => {
  const { adjustments } = useEditorStore.getState();
  if (queuedEditorDraft?.path === path || inFlightEditorDraft?.path === path || importSavePause?.has(path))
    return false;
  return [cleanEditorDraft, persistedEditorDraft].some(
    (draft) => draft?.path === path && draft.adjustments === adjustments,
  );
};

/** Whether an import holds an edit of the photo back, which is no save yet. */
export const isHeldForImport = (path: string) => queuedBeforeImport?.path === path || !!importSavePause?.has(path);

const saveDebounce = debounce((path: string, adjustmentsToSave: Adjustments, waited?: WaitingEdit) => {
  queuedEditorDraft = undefined;
  const cardRoot = useLibraryStore.getState().cardBrowseRoot;
  if (isPathInCardRoot(path, cardRoot)) {
    if (cardEditNoticeShownFor !== cardRoot) {
      cardEditNoticeShownFor = cardRoot;
      toast.info(i18n.t('library.cardMode.editNotSaved'));
    }
    return;
  }
  const save = queuePhotoWrite(path, editorDraftWrite(path, adjustmentsToSave, waited));
  const entry: FollowedDraft = { path, adjustments: adjustmentsToSave };
  const stopFollowing = followPhoto(entry);
  void save.then(stopFollowing, stopFollowing);
  inFlightEditorDraft = entry;
  pendingEditorSaves.add(save);
  void save.then(
    () => {
      pendingEditorSaves.delete(save);
      const saved = writtenForm(adjustmentsToSave);
      if (entry.path && (!cleanEditorDraft || cleanEditorDraft.path === entry.path)) {
        cleanEditorDraft = { path: entry.path, adjustments: saved };
      }
      if (entry.path && knownFileState(entry.path)) noteFileState(entry.path, saved);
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
      reportUnsavedDraft(adjustmentsToSave, err);
    },
  );
  return save;
}, 300);

export const debouncedSave = Object.assign(
  (path: string, adjustments: Adjustments, waited?: WaitingEdit) => {
    const draft = { path, adjustments };
    if (persistedEditorDraft?.path === path) {
      if (persistedEditorDraft.adjustments === adjustments) return;
      persistedEditorDraft = undefined;
    }
    if (importSavePause) {
      importSavePause.set(path, { ...draft, waited: noteWaitingEdit(path) });
      return;
    }
    queuedEditorDraft = draft;
    return saveDebounce(path, adjustments, waited);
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
  importSavePause?.set(path, { path, adjustments, waited: noteWaitingEdit(path) });
}

export function flushEditorDraftForImage(selectedImage: SelectedImage | null): void {
  let flushedDraft: XmpEditorDraft | undefined;
  // Once the photo's own recipe has loaded, an edit made while it still decodes is this photo's too.
  if (selectedImage && (selectedImage.isReady || loadedRecipePath() === selectedImage.path)) {
    const { adjustments } = useEditorStore.getState();
    const { path } = selectedImage;
    const matches = (draft: FollowedDraft | undefined) => draft?.path === path && draft.adjustments === adjustments;
    const committedOrInFlight = inFlightEditorDraft?.path === path ? inFlightEditorDraft : cleanEditorDraft;

    // An undo back to the loaded state also replaces an edit that an import holds back.
    if (importSavePause?.has(path)) bufferEditorDraftDuringImport(path, adjustments);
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
      } else flushedDraft = queuedEditorDraft;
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

/** Reads a photo's file once its edits are in it, also those that an import holds back. */
export const readSavedPhoto = <T>(path: string, read: () => Promise<T>): Promise<T> =>
  readAfterPhotoWrites(path, async () => {
    while (importSavePause?.has(path)) await importEnd;
    if (queuedEditorDraft?.path === path) debouncedSave.flush();
    return read();
  });

/**
 * For a paste that the open photo and its file both get: the file no longer matches the last save,
 * so an undo right after it is saved too. Not for commands that only the file gets.
 */
export function forgetCleanEditorDraft(): void {
  cleanEditorDraft = undefined;
  persistedEditorDraft = undefined;
}

/** Before a command that writes these photos: during an import, it comes after the edits held back. */
export function prepareEditorDraftsForBatch(paths: string[]): void {
  for (const path of paths) {
    const queued = queuedBeforeImport?.path === path ? queuedBeforeImport : undefined;
    const draft = importSavePause?.get(path) ?? queued;
    if (importSavePause) queuedForBatch.set(path, draft?.adjustments ?? queuedForBatch.get(path));
    if (!draft) continue;
    importSavePause?.delete(path);
    if (queued) queuedBeforeImport = undefined;
    void queuePhotoWrite(path, editorDraftWrite(path, draft.adjustments, draft.waited), draft.adjustments).catch(
      (err) => reportUnsavedDraft(draft.adjustments, err),
    );
  }
}

/** Also when only one of them has the values that a command wrote meanwhile. */
const isSameEdit = (one: Adjustments, other?: Adjustments) => !!other && writtenForm(one) === writtenForm(other);

const HOLD_WAIT_MS = 30_000;
const photoStem = (path: string) => path.split('?vc=')[0].replace(/\.[^./\\]*$/, '');
/** Whether `path` is `parent`, a virtual copy of it or a file in it. */
export const isAtOrIn = (path: string, parent: string) =>
  path.startsWith(parent) && /^($|[/\\]|\?vc=)/.test(path.slice(parent.length));

/** All that `isAtOrIn` accepts as the parent of `path`, without a look at each photo of a large move. */
export const placesOf = (path: string) => [...path.matchAll(/$|[/\\]|\?vc=/g)].map(({ index }) => path.slice(0, index));

/** The photos in `paths` with their RAW+JPEG pairs and virtual copies, and all in the folders of `paths`. */
export const coversPhotos = (paths: string[]) => {
  const stems = new Set(paths.map(photoStem));
  const places = new Set(paths);
  return (path: string) => stems.has(photoStem(path)) || placesOf(path).some((place) => places.has(place));
};

/**
 * Before a command renames, moves or deletes photos or folders: finishes their saves and holds new ones back. The
 * release saves them under the path that `follow` gives, or drops them for null. RAW+JPEG pairs
 * and virtual copies go along with their photo. Without `paths`, all photos are held. Rejects when
 * a save hangs, for example on a lost share, or an earlier command takes long, so that the command fails with a message.
 */
export async function holdEditorSaves(image: SelectedImage | null, paths?: string[]) {
  flushEditorDraftForImage(image);
  const { settled, isBehind, byPhoto, isReused, giveNames, release } = holdPhotoWrites(
    paths ? coversPhotos(paths) : () => true,
    paths,
  );
  let timer: ReturnType<typeof setTimeout> | undefined;
  const tooLong = new Promise<never>((_, reject) => {
    const message = () =>
      isBehind() ? i18n.t('library.renameSteps.stillRunning') : 'Saving the latest edits is taking too long';
    timer = setTimeout(() => reject(new Error(message())), HOLD_WAIT_MS);
  });
  try {
    await Promise.race([settled, tooLong]);
  } catch (err) {
    release((path) => path);
    throw err;
  } finally {
    clearTimeout(timer);
  }
  const carryDrafts = (...[wanted, named]: Parameters<typeof release>) => {
    const follow = byPhoto(wanted, named);
    const open = captureEditorDraft();
    if (open && follow(open.path) !== open.path) {
      // Saved below under the new name; leaving the photo must not save it under the old one again.
      flushEditorDraftForImage(useEditorStore.getState().selectedImage);
      persistedEditorDraft = open;
    }
    debouncedSave.flush();
    const move = (draft: XmpEditorDraft) => {
      const target = follow(draft.path);
      return target ? { ...draft, path: target } : undefined;
    };
    if (queuedBeforeImport) queuedBeforeImport = move(queuedBeforeImport);
    // All at once: a name can go from one of these photos to another.
    const buffered = [...(importSavePause?.values() ?? [])].map(move);
    importSavePause?.clear();
    if (importSavePause) named?.forEach((path) => namedDuringImport.add(path));
    for (const draft of buffered) if (draft) importSavePause?.set(draft.path, draft);
  };
  let isReleased = false;
  let given: string[] | undefined;
  let isGiven = (_path: string) => false;
  return Object.assign(
    (...[follow, named = given]: Parameters<typeof release>) => {
      if (isReleased) return;
      isReleased = true;
      // Only the Editor can still have an old name by now. Another photo can have got that name.
      const rest: typeof follow = (path) => (isGiven(path) ? path : follow(path));
      carryDrafts(rest, named);
      release(rest, named);
    },
    {
      isReused,
      /**
       * As soon as the list shows the new names: what was done by the old ones gets its name now, and what is done by
       * the new ones from here on keeps it. Nothing is saved before the release.
       */
      giveNames: (follow: (path: string) => string, named: string[]) => {
        carryDrafts(follow, named);
        giveNames(follow, named);
        given = named;
        const names = new Set(named);
        isGiven = (path) => names.has(path);
      },
    },
  );
}

function captureEditorDraft(): XmpEditorDraft | undefined {
  const state = useEditorStore.getState();
  // Until a photo's own recipe has loaded, `adjustments` holds the previous photo's.
  return state.selectedImage && !isAwaitingRecipe(state)
    ? { path: state.selectedImage.path, adjustments: state.adjustments }
    : undefined;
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
  queuedBeforeImport = queuedEditorDraft && { ...queuedEditorDraft, waited: noteWaitingEdit(queuedEditorDraft.path) };
  if (queuedBeforeImport) captured.set(queuedBeforeImport.path, queuedBeforeImport);
  for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
  const before = captureEditorDraft();
  if (before) captured.set(before.path, before);
  // Pause new requests synchronously, before waiting for existing writes. Never
  // flush a queued autosave into the incoming XMP packet.
  importSavePause = buffered;
  namedDuringImport.clear();
  let announceImportEnd = () => {};
  importEnd = new Promise((resolve) => (announceImportEnd = resolve));
  const resumePhotoWrites = pausePhotoWrites();
  debouncedSave.cancel();
  let finished = false;
  const finish = (importedPaths: string[]) => {
    if (finished) return;
    finished = true;
    // Under a name that a rename gives to another photo, the import can have read that one: the edit stays.
    const consumedPaths = importedPaths.filter((path) => !namedDuringImport.has(path));
    const replaced = new Map<string, XmpEditorDraft>();
    const current = captureEditorDraft();
    const writes = new Map<string, XmpEditorDraft>();
    if (queuedBeforeImport) {
      const { path } = queuedBeforeImport;
      if (consumedPaths.includes(path)) replaced.set(path, queuedBeforeImport);
      else writes.set(path, current?.path === path ? current : queuedBeforeImport);
    }
    queuedBeforeImport = undefined;
    for (const [path, draft] of buffered) {
      if (consumedPaths.includes(path) && isSameEdit(draft.adjustments, captured.get(path)?.adjustments)) {
        replaced.set(path, draft);
        continue;
      }
      replaced.delete(path);
      writes.set(path, current?.path === path ? current : draft);
    }
    importSavePause = undefined;
    // These are not in their files, whatever was noted: the import can have written there, so that an undo back to
    // the old values is saved too, and a rename that was undone brings a note's name back.
    if (cleanEditorDraft && writes.has(cleanEditorDraft.path)) cleanEditorDraft = undefined;
    if (persistedEditorDraft && writes.has(persistedEditorDraft.path)) persistedEditorDraft = undefined;
    // While a rename runs, only its end tells whether the import read this photo or the one that gets the name.
    resumePhotoWrites(
      (path, snapshot) =>
        !consumedPaths.includes(path) ||
        !snapshot ||
        (captured.has(path)
          ? snapshot !== captured.get(path)!.adjustments
          : buffered.get(path)?.adjustments === snapshot) ||
        (heldName(path) ?? false),
    );
    for (const [path, { adjustments, waited }] of replaced) {
      const isGiven = heldName(path);
      if (!isGiven) continue;
      const consumed = () => !isGiven();
      void queuePhotoWrite(path, editorDraftWrite(path, adjustments, waited), undefined, undefined, { consumed }).catch(
        (err) => reportUnsavedDraft(adjustments, err),
      );
    }
    const entries = [...writes.values()];
    entries.forEach((draft, index) => {
      debouncedSave(draft.path, draft.adjustments, draft.waited);
      // The ordinary debounce has one slot; retain buffered writes to other photos.
      if (index < entries.length - 1 || draft.path !== current?.path) debouncedSave.flush();
    });
    announceImportEnd();
  };
  try {
    do {
      await waitForPendingEditorSaves();
      await waitForPhotoWrites();
    } while (startPausedPhotoWrites());
    queuedForBatch.clear();
    debouncedSetHistory.flush();
    for (const draft of pendingPhotoWriteDrafts()) captured.set(draft.path, draft);
    for (const [path, bufferedDraft] of buffered) captured.set(path, bufferedDraft);
    const active = captureEditorDraft();
    if (active) captured.set(active.path, active);
    const shown = targetPath ? captured.get(targetPath) : active;
    const isSaved = shown && shown.adjustments === active?.adjustments && isEditorDraftSaved(shown.path);
    const draft = shown && (isSaved ? shown : { ...shown, unsaved: unsavedDraft(shown.path, shown.adjustments) });
    const hasNewerDraft = (path: string) => {
      const now = captureEditorDraft();
      const snapshot = captured.get(path);
      // What only came from the photo's file since then is no edit: a photo opened later, or an Auto result.
      if (
        now?.path === path &&
        snapshot &&
        !sameAdjustmentValue(now.adjustments, writtenForm(snapshot.adjustments)) &&
        !isEditorDraftSaved(path)
      )
        return true;
      // A command given meanwhile and undone: its file gets the command first.
      if (buffered.has(path) && queuedForBatch.has(path)) return true;
      return [buffered.get(path)?.adjustments, queuedForBatch.get(path)].some(
        (adjustments) => adjustments && !isSameEdit(adjustments, snapshot?.adjustments),
      );
    };
    return { draft, hasNewerDraft, finish };
  } catch (error) {
    finish([]);
    throw error;
  }
}
