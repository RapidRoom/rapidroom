import { ImageFlag, type ImageFile } from '../types/library';
import { reportUnsaved, withoutUnsaved, type UnsavedPhoto } from './rapidroom/unsavedPhotos';

interface WrittenValues {
  paths: string[];
  /** What the write sets for all `paths`. */
  values: { rating?: number; flag?: ImageFlag | null; color?: string | null };
}

interface MetadataWrite extends WrittenValues {
  /** Shows the values on `paths`: all of them, or those that could be saved. */
  apply(paths: string[]): () => void;
  /** Answers with the photos that could not be saved, if others were. */
  save(): Promise<UnsavedPhoto[] | void>;
  onError(error: unknown): void;
  /** Some photos were saved; `failed` are the others, which have their old values again. */
  onPartlySaved?(failed: string[]): void;
  /** Takes the photos that could not be saved instead of a message, for an action of several writes. */
  unsaved?: UnsavedPhoto[];
  onSaved?(): void;
  visibleOrder?: readonly ImageFile[];
  undo: () => void;
  askedAt: number;
}

const SAVE_WAIT_MS = 30_000;

const pending: MetadataWrite[] = [];
let failures = 0;
/** How many ratings, flags, labels and keywords could not be saved: the close question asks when it grows (#1195). */
export const libraryWriteFailures = () => failures;
export const noteLibraryWriteFailure = () => void failures++;
const SAVED_LIMIT = 1000;
const saved: Array<WrittenValues & { at: number; askedAt?: number }> = [];
const savedCallbacks: Array<() => void> = [];

/** Photos that a move took out of the list, with their values, while what the user gave them meanwhile is carried out. */
let movedAway: ImageFile[] = [];
export const photosMovedAway = () => movedAway;
export const setPhotosMovedAway = (images: ImageFile[]) => {
  movedAway = images;
};

export const getPendingLibraryVisibleOrder = () => pending[0]?.visibleOrder;

function runAfterSave(callback: () => void) {
  try {
    callback();
  } catch (error) {
    console.error('Failed to advance the library selection:', error);
  }
}

export function afterPendingLibraryMetadataWrites(callback: () => void) {
  if (pending.length) savedCallbacks.push(callback);
  else runAfterSave(callback);
}

/** For a write that does not go through `enqueueLibraryMetadataWrite`, once it is on the disk. */
export const noteLibraryMetadataSaved = ({ paths, values, askedAt }: WrittenValues & { askedAt?: number }) => {
  saved.push({ paths, values, at: performance.now(), askedAt });
  saved.splice(0, saved.length - SAVED_LIMIT);
};

/** A save that hangs on a share must not swallow the action that waits for it without a word. */
const inTime = (saved: Promise<unknown>) =>
  new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('Saving ratings and keywords is taking too long')), SAVE_WAIT_MS);
    void saved.then(() => {
      clearTimeout(timer);
      resolve();
    });
  });

/** With the photos that they write. */
type Photos = string[] | (() => string[]);
type Writes = Map<Promise<unknown>, Photos>;
const keywordWrites: Writes = new Map();
const sentValues: Writes = new Map();
const commands: Writes = new Map();
const trackIn =
  (writes: Writes) =>
  <T>(write: Promise<T>, paths: Photos = []): Promise<T> => {
    const ended = write.then(() => {}, noteLibraryWriteFailure);
    writes.set(ended, paths);
    void ended.then(() => writes.delete(ended));
    return write;
  };
export const trackKeywordWrite = trackIn(keywordWrites);
export const trackSentValues: <T>(write: Promise<T>, paths: Photos) => Promise<T> = trackIn(sentValues);
const isFor = (paths: Photos, covers: (path: string) => boolean) =>
  (typeof paths === 'function' ? paths() : paths).some(covers);
let lastSent: Promise<unknown> | null = null;
/** What the last of `sendValues` still writes. */
export const valuesInLine = () => lastSent;
/** Keywords and texts reach the files in the order they were sent: their commands would run side by side. */
export const sendValues = <T>(send: () => Promise<T>, paths: string[]): Promise<T> => {
  const sent = lastSent ? lastSent.then(send) : send();
  const ended = sent.then(
    () => {},
    () => {},
  );
  lastSent = ended;
  void ended.then(() => {
    if (lastSent === ended) lastSent = null;
  });
  return trackSentValues(sent, paths);
};
/**
 * For actions that rename, move, copy or delete photos: what the user already gave them is saved first. Not the
 * keywords that still wait for a rename or move: that waits for this. With `covers`, not those for other photos
 * either: they can take minutes.
 */
export const libraryMetadataWritesSaved = (covers = (_path: string) => true) =>
  inTime(
    Promise.all([
      new Promise<void>(afterPendingLibraryMetadataWrites),
      ...[...sentValues].filter(([, paths]) => isFor(paths, covers)).map(([write]) => write),
    ]),
  );
/**
 * Stacks, denoise marks, Clear History, a Style on many photos: they can wait outside the queue.
 * Apart from the keywords: the undo of a virtual copy waits for those, and these wait for it.
 */
export const trackCommand = trackIn(commands);
export const commandsWritten = () => Promise.all(commands.keys());
/** A write that fails has its own message. */
export const keywordsWritten = () => Promise.all(keywordWrites.keys());
export const keywordsWrittenInTime = () => inTime(keywordsWritten());

/** Takes the values back from the photos that could not be saved, below the writes that still wait. */
function keepSaved(write: MetadataWrite, unsaved: UnsavedPhoto[]) {
  noteLibraryWriteFailure();
  const all = write.paths;
  for (const item of [...pending].reverse()) item.undo();
  write.paths = withoutUnsaved(write.paths, unsaved);
  for (const item of pending) item.undo = item.apply(item.paths);
  write.onPartlySaved?.(unsaved.map(({ path }) => path));
  if (write.unsaved) write.unsaved.push(...unsaved);
  else reportUnsaved(unsaved, all);
}

// Save ratings and flags in action order. On failure, rebuild later optimistic
// changes from the last saved state instead of restoring an outdated snapshot.
async function savePending() {
  while (pending.length > 0) {
    const write = pending[0];
    try {
      const unsaved = (await write.save()) ?? [];
      if (unsaved.length > 0) keepSaved(write, unsaved);
      pending.shift();
      noteLibraryMetadataSaved(write);
      if (write.onSaved) savedCallbacks.push(write.onSaved);
    } catch (error) {
      noteLibraryWriteFailure();
      for (const item of [...pending].reverse()) item.undo();
      pending.shift();
      for (const item of pending) item.undo = item.apply(item.paths);
      write.onError(error);
    }
  }
  for (const callback of savedCallbacks.splice(0)) runAfterSave(callback);
}

const withWrite = (images: ImageFile[], { paths, values: { rating, flag, color } }: WrittenValues) => {
  const written = new Set(paths);
  return images.map((image) => {
    if (!written.has(image.path)) return image;
    const next = { ...image };
    if (rating !== undefined) next.rating = rating;
    if (flag !== undefined) next.flag = flag;
    else if (rating && image.flag === ImageFlag.Reject) next.flag = null;
    if (color !== undefined) {
      next.label = color;
      next.tags = (image.tags ?? []).filter((tag) => !tag.startsWith('color:'));
      if (color) next.tags.push(`color:${color}`);
    }
    return next;
  });
};

export const writeMovedAway = (write: WrittenValues) => {
  movedAway = withWrite(movedAway, write);
};

/**
 * Photos read from the disk since `since` (`performance.now()`) can still have the values from
 * before a write that was running meanwhile. This puts the written ones on them.
 */
export const keepLibraryMetadataWrites = (images: ImageFile[], since: number): ImageFile[] =>
  [...saved.filter(({ at }) => at >= since), ...pending].reduce(withWrite, images);

/** The photos that got a value of `field` since `since` (`performance.now()`), for an undo that had to wait. */
export const givenSince = (field: keyof WrittenValues['values'], since: number) =>
  new Set(
    [...saved, ...pending]
      .filter(({ askedAt = 0, values }) => askedAt >= since && values[field] !== undefined)
      .flatMap(({ paths }) => paths),
  );

export function enqueueLibraryMetadataWrite(write: Omit<MetadataWrite, 'undo' | 'askedAt'>) {
  const first = pending.length === 0;
  pending.push({ ...write, askedAt: performance.now(), undo: write.apply(write.paths) });
  if (first) void savePending();
}
