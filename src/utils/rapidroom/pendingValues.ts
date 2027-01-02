import { invoke } from '@tauri-apps/api/core';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { create } from 'zustand';
import { debouncedSetHistory } from '../../store/useEditorStore';
import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { EditedStatus, FlagStatus, type FilterCriteria, type ImageFile, type SortCriteria } from '../../types/library';
import { LibraryViewMode } from '../../types/settings';
import { isImmichPath, readImmichValues } from '../immichApi';
import {
  keepLibraryMetadataWrites,
  noteLibraryWriteFailure,
  trackSentValues,
  valuesInLine,
} from '../libraryMetadataWrites';
import { nameList } from './nameList';
import { followPhotos, RENAMED } from '../photoWriteQueue';
import { startNewAction } from './waitingSteps';

// #632: a slow folder lists its photos first and marks those whose rating, flag, label and
// keywords were not read yet as `is_pending`. This module reads them, and holds back every action
// that starts from those values until they are there.

const CHUNK = 64;
// Each time the list gets values, it is filtered, sorted and drawn again. In a large folder that takes longer than
// reading a chunk, so it gets a fifth of the time, but is never older than `LONGEST_PAUSE`.
const SHORTEST_PAUSE = 500;
const LONGEST_PAUSE = 2000;
const ALBUM_PREFIX = 'Album: ';
const VALUES = ['flag', 'label', 'tags', 'keywords', 'from_ai', 'is_edited', 'stack', 'is_pending'] as const;

export const usePendingValues = create<{ reading: boolean }>(() => ({ reading: false }));

/** Keywords, texts, locations or a "Keep" that are being given to photos. */
export interface ValueEdit {
  at: number;
  isDropped: boolean;
  /** What it waits for. */
  earlier: Promise<unknown> | null;
  /** False when they could not be saved. */
  saved?: Promise<unknown>;
  /** The photos that it is written to, once it has their names. */
  names?: string[];
  ended: Promise<void>;
}

interface WaitingAction {
  at: number;
  /** The video project in whose media list it was asked. */
  project?: string;
  isDropped: boolean;
  edit?: ValueEdit;
}

interface Waiter {
  paths: string[];
  action: WaitingAction;
  done: (read: boolean) => void;
}

const waiters: Waiter[] = [];
/** What the user asked for and what still waits for values, oldest first. */
const waitingActions: WaitingAction[] = [];
// Photos that did not answer; asked again when the folder is opened again or an action needs them.
const unreadable = new Set<string>();
/** Actions that wait, with their photos; all photos without `paths`. */
const queued = new Set<{ paths?: string[]; now: (path: string) => string; ended: Promise<void> }>();
/** When the user asked for the waiting action that runs right now. */
let actingFor: number | null = null;

const pendingPaths = (paths?: string[]) => {
  const wanted = paths && new Set(paths);
  return useLibraryStore
    .getState()
    .imageList.filter((image) => image.is_pending && (!wanted || wanted.has(image.path)))
    .map((image) => image.path);
};

/** Immich photos whose values are those of the server. Until somebody asks, the list shows a photo without them. */
const fromServer = new Set<string>();
/** The server did not answer for these. Actions leave them out: an Undo would write values that nobody knew. */
const unanswered = new Set<string>();
// A virtual copy is a file on this computer.
const notAsked = (paths: string[] = []) =>
  paths.filter((path) => isImmichPath(path) && !path.includes('?vc=') && !fromServer.has(path));

/** Before an action replaces what `paths` have on the Immich server (#1348). Gives those without an answer. */
export const askImmich = async (paths: string[]): Promise<string[]> => {
  const open = notAsked(paths);
  if (open.length === 0) return [];
  const readAt = performance.now();
  const files = await readImmichValues(open).catch((err): ImageFile[] => {
    console.error('Failed to read ratings and keywords from Immich:', err);
    return [];
  });
  const read = new Map(keepLibraryMetadataWrites(files, readAt).map((file) => [file.path, file]));
  for (const path of open) {
    (read.has(path) ? fromServer : unanswered).add(path);
    if (read.has(path)) unanswered.delete(path);
  }
  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    const imageList = state.imageList.map((image) => {
      const values = read.get(image.path);
      if (!values) return image;
      if (values.rating) imageRatings[image.path] = values.rating;
      else delete imageRatings[image.path];
      const { rating, flag, label, tags, keywords, from_ai, is_edited, stack } = values;
      return { ...image, rating, flag, label, tags, keywords, from_ai, is_edited, stack };
    });
    return { imageList, imageRatings };
  });
  return open.filter((path) => !read.has(path));
};

const settleWaiters = (finished: boolean) => {
  if (waiters.length === 0) return;
  const images = new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));
  for (const waiter of [...waiters]) {
    const isOpen = waiter.paths.some((path) => images.get(path)?.is_pending && !unreadable.has(path));
    if (isOpen && !finished) continue;
    waiters.splice(waiters.indexOf(waiter), 1);
    waiter.done(
      waiter.paths.every((path) => {
        const image = images.get(path);
        return !!image && !image.is_pending;
      }),
    );
  }
};

interface Answer {
  asked: Map<string, ImageFile>;
  askedRatings: Record<string, number>;
  files: ImageFile[];
  readAt: number;
}

/** What was read and is not in the list yet. */
let answers: Answer[] = [];
/** Runs while the list gets no values, unless someone waits for them. */
let pause: ReturnType<typeof setTimeout> | undefined;

const store = () => {
  clearTimeout(pause);
  const started = performance.now();
  const read = new Map<string, Answer & { values: ImageFile }>();
  for (const answer of answers)
    for (const values of keepLibraryMetadataWrites(answer.files, answer.readAt))
      read.set(values.path, { ...answer, values });
  answers = [];
  useLibraryStore.getState().setLibrary((state) => {
    const imageRatings = { ...state.imageRatings };
    const imageList = state.imageList.map((image) => {
      const answer = read.get(image.path);
      const before = answer?.asked.get(image.path);
      // Changed while the files were read, for example by a paste: read again.
      if (!answer || !before || VALUES.some((key) => image[key] !== before[key])) return image;
      if (state.imageRatings[image.path] !== answer.askedRatings[image.path]) return image;
      const { is_pending: _, group_id: __, exif: ___, ...rest } = answer.values;
      if (rest.rating) imageRatings[image.path] = rest.rating;
      else delete imageRatings[image.path];
      return { ...image, ...rest, is_pending: undefined };
    });
    return { imageList, imageRatings };
  });
  // Once it is drawn.
  pause = setTimeout(() => {
    const length = Math.min(Math.max(4 * (performance.now() - started), SHORTEST_PAUSE), LONGEST_PAUSE);
    pause = setTimeout(() => {
      pause = undefined;
      if (answers.length > 0) store();
    }, length);
  });
};

const answeredPaths = () => new Set(answers.flatMap(({ files }) => files.map((file) => file.path)));

/** `pendingPaths` for an action: what was read already is in the list first. */
const unreadOf = (paths?: string[]) => {
  const answered = answeredPaths();
  if (paths ? paths.some((path) => answered.has(path)) : answered.size > 0) store();
  return pendingPaths(paths);
};

const readChunk = async (chunk: string[], isLast: boolean) => {
  const { imageList, imageRatings, currentFolderPath } = useLibraryStore.getState();
  const wanted = new Set(chunk);
  const asked = new Map(imageList.filter((image) => wanted.has(image.path)).map((image) => [image.path, image]));
  const complete =
    isLast && currentFolderPath && !currentFolderPath.startsWith(ALBUM_PREFIX)
      ? {
          path: currentFolderPath,
          recursive: useSettingsStore.getState().appSettings?.libraryViewMode === LibraryViewMode.Recursive,
        }
      : null;
  const readAt = performance.now();
  const files = await invoke<ImageFile[]>(Invokes.ReadPendingValues, { paths: chunk, complete }).catch((err) => {
    console.error('Failed to read ratings and keywords:', err);
    return [];
  });
  if (useLibraryStore.getState().currentFolderPath !== currentFolderPath) return;
  const read = new Set(files.map((file) => file.path));
  chunk.filter((path) => !read.has(path)).forEach((path) => unreadable.add(path));
  answers.push({ asked, askedRatings: imageRatings, files, readAt });
  if (pause === undefined) store();
};

const readPending = async () => {
  if (usePendingValues.getState().reading) return;
  usePendingValues.setState({ reading: true });
  let jobId: string | null = null;
  let done = 0;
  try {
    for (;;) {
      settleWaiters(false);
      const answered = answeredPaths();
      const open = pendingPaths().filter((path) => !unreadable.has(path) && !answered.has(path));
      if (answers.length > 0) {
        // Only for who waits: in a large folder this takes longer than the rest of the loop.
        const left = new Set(waiters.length > 0 ? open : []);
        if (open.length === 0 || waiters.some(({ paths }) => !paths.some((path) => left.has(path)))) {
          store();
          continue;
        }
      }
      if (open.length === 0) break;
      const urgent = new Set(waiters.flatMap((waiter) => waiter.paths));
      const first = open.filter((path) => urgent.has(path));
      const chunk = (first.length > 0 ? first : open).slice(0, CHUNK);
      const { startJob, updateJob } = useProcessStore.getState();
      const progress = { current: done, total: done + open.length };
      if (jobId) updateJob(jobId, { progress });
      else if (open.length > CHUNK) jobId = startJob(JobKind.LibraryScan, { stage: 'photos', progress });
      await readChunk(chunk, open.length === chunk.length);
      done += chunk.length;
    }
  } finally {
    if (jobId) useProcessStore.getState().removeJob(jobId);
    usePendingValues.setState({ reading: false });
    settleWaiters(true);
  }
};

/** The renames and moves that run. */
const renaming = new Set<{ covers: (path: string) => boolean; ended: Promise<unknown> }>();
const everyPhoto = (_path: string) => true;
/** Whether a rename runs. Until it ends, the names in the folder can belong to other photos than in the list. */
export const isRenaming = () => [...renaming].some(({ covers }) => covers === everyPhoto);
const renameOf = (paths?: string[]) => [...renaming].find(({ covers }) => !paths || paths.some(covers));
/** What each rename since the start called the photos, and all names that it gave. */
const renames: Array<{ follow: (path: string) => string; named: Set<string> }> = [];

/** Takes a name through every rename from now on. */
const fromNowOn = (rename: (name: string, by: (typeof renames)[number]) => string) => {
  const known = renames.length;
  return (path: string) => renames.slice(known).reduce(rename, path);
};

/** Gives the names that photos have later, for the names they have now. */
export const namesSince = () => fromNowOn((name, { follow }) => follow(name));

/**
 * `namesSince` for photos that are to be renamed or moved. Throws if one was deleted and another photo got its name.
 */
export const photosSince = () =>
  fromNowOn((name, { follow, named }) => {
    const next = follow(name);
    if (next === name && named.has(name)) throw new Error(RENAMED);
    return next;
  });

/**
 * The same for photos that are to be moved or deleted. Throws if another photo got one of the names: the list
 * can show new names before the rename ends, so the choice can mean either photo.
 */
export const chosenSince = () => {
  const now = fromNowOn((name, { follow, named }) => {
    if (named.has(name)) throw new Error(RENAMED);
    return follow(name);
  });
  return (paths: string[]) => paths.map(now);
};

/** For values that wait: refuses them, with a message, once a photo was deleted and another one has its name. */
const refuseTaken = (paths: string[]) => {
  const { photos, stop } = followPhotos(paths);
  return {
    isRefused: () => {
      if (!photos.some(({ path, isReplaced }) => !path && isReplaced)) return false;
      noteLibraryWriteFailure();
      toast.error(RENAMED);
      return true;
    },
    stop,
  };
};

/** What a waiting action gives its photos; `isRejected` is left out if it keeps that. */
export interface GivenStars {
  paths: string[];
  rating?: number;
  isRejected?: boolean;
}
/**
 * Stars given while their photos are renamed or moved. They show at once; the rating is written once that is over.
 * `rejected` is only for the next star: it tells whether the same one again takes the stars away.
 */
export const useWaitingStars = create<{ stars: Record<string, number>; rejected: Record<string, boolean> }>(() => ({
  stars: {},
  rejected: {},
}));
const givenStars = new Set<GivenStars & { now: (path: string) => string; action: WaitingAction }>();
const showStars = () => {
  const given = [...givenStars].filter(({ action }) => !action.isDropped);
  const before = useWaitingStars.getState();
  if (given.length === 0 && Object.keys({ ...before.stars, ...before.rejected }).length === 0) return;
  const stars: Record<string, number> = {};
  const rejected: Record<string, boolean> = {};
  for (const { paths, rating, isRejected, now } of given)
    for (const path of paths.map(now)) {
      if (rating !== undefined) stars[path] = rating;
      if (isRejected !== undefined) rejected[path] = isRejected;
    }
  useWaitingStars.setState({ stars, rejected });
};

/** What `holdRatings` holds back from now on is meant for the new names. */
export const noteNewNames = (follow: (path: string) => string, named: string[]) => {
  renames.push({ follow, named: new Set(named) });
  showStars();
};

/** Ratings, flags and labels given while `rename` runs wait for it, and go to the photos under their new names. */
export const holdRatings = <T>(rename: Promise<T>, covers = everyPhoto): Promise<T> => {
  const entry = { covers, ended: Promise.allSettled([rename]) };
  renaming.add(entry);
  void entry.ended.then(() => renaming.delete(entry));
  return rename;
};

const refuse = () => {
  noteLibraryWriteFailure();
  toast.warning(i18n.t('library.pendingValues.notRead'));
};

/**
 * The listed photos whose values are not known. The grid can still show the stars and the flag that they had
 * the last time, so an action that goes on without them has to take them out by itself.
 */
export const unreadPaths = () => new Set([...pendingPaths(), ...unanswered]);

/** One photo that can't be read does not hold back the others: it is left out, and named (#1193). */
export const reportUnread = (paths: string[]) => {
  const unread = [...pendingPaths(paths), ...paths.filter((path) => unanswered.has(path))];
  const names = [...new Set(unread)].map((path) => path.split(/[\\/]/).pop()!);
  if (names.length === 0) return;
  noteLibraryWriteFailure();
  toast.warning(i18n.t('library.pendingValues.leftOut', { names: nameList(names) }));
};

let lastTime = 0;
/** `Date.now()`, and later than the one before it: also what happens in the same millisecond has an order. */
export const nextTime = () => {
  const now = Date.now();
  // Unless the clock was set back.
  return (lastTime = now > lastTime || now < lastTime - 1000 ? now : lastTime + 1 / 1024);
};

const startWaiting = (edit?: ValueEdit): WaitingAction => {
  // It is not an undo step yet, and an undo pressed earlier must not drop it.
  startNewAction();
  const action = { at: edit?.at ?? nextTime(), isDropped: false, edit };
  const next = waitingActions.findIndex(({ at }) => at > action.at);
  waitingActions.splice(next < 0 ? waitingActions.length : next, 0, action);
  return action;
};

const stopWaiting = (action: WaitingAction) => {
  if (waitingActions.includes(action)) waitingActions.splice(waitingActions.indexOf(action), 1);
};

/** Waits for the keywords and texts given before this edit. */
const waitForTurn = async (edit: ValueEdit) => {
  const action = startWaiting(edit);
  await edit.earlier;
  for (let sent; (sent = valuesInLine());) await sent;
  stopWaiting(action);
};

/** Keywords and texts that are being given, oldest first. */
const valueEdits: ValueEdit[] = [];
/** They are no undo step yet. */
export const newestValueEdit = () => valueEdits.filter(({ isDropped }) => !isDropped).at(-1) ?? null;

/**
 * For an action that reads keywords or texts and then changes them: it starts from what the one before it wrote.
 * `run` hands `edit` to what reads them.
 */
export const inValueOrder = <T>(at: number, run: (edit: ValueEdit) => Promise<T>): Promise<T> => {
  startNewAction();
  let end = () => {};
  const ended = new Promise<void>((resolve) => (end = resolve));
  const edit: ValueEdit = { at, isDropped: false, earlier: valueEdits.at(-1)?.saved ?? valuesInLine(), ended };
  const result = run(edit);
  edit.saved = result.catch(() => false);
  valueEdits.push(edit);
  void edit.saved.then(() => {
    valueEdits.splice(valueEdits.indexOf(edit), 1);
    end();
  });
  return result;
};

/** The edit goes to the photos with these names: a rename or move of them that begins from here on waits for it. */
const takeNames = (edit: ValueEdit, names: string[]) => {
  edit.names = names;
  void trackSentValues(edit.ended, () => edit.names!);
};

/** Whether an edit has the names of these photos. What renames or moves them now waits for it, so it must go on. */
export const areNamesTaken = (paths: string[]) =>
  valueEdits.some((edit) => {
    const names = edit.names && new Set(edit.names);
    return !!names && paths.every((path) => names.has(path));
  });

/**
 * The place among the steps of a rename or move that begins now. What has the names of its photos by now is written
 * before it, and what still waits comes after it, whenever the user asked for it: an undo has to go through them in
 * the order in which the files changed, or it finds other photos under the names that it knows.
 */
export const placeOfMove = () => {
  const at = nextTime();
  const waiting = [...waitingActions, ...valueEdits.filter(({ names }) => !names)].sort((a, b) => a.at - b.at);
  for (const later of waiting) later.at = nextTime();
  return at;
};

const namesAfterRenames = async (paths: string[]): Promise<string[]> => {
  const now = namesSince();
  const names = () => paths.map(now);
  for (let rename; (rename = renameOf(names()));) {
    await rename.ended;
    // Until the rename is an undo step.
    await new Promise((resume) => setTimeout(resume));
  }
  return names();
};

/** With `isPartEnough`, one of them has to be read: the caller leaves the unread photos out. */
const readFor = async (action: WaitingAction, paths: string[], isPartEnough: boolean): Promise<boolean> => {
  const names = await namesAfterRenames(paths);
  const isUnknown = (await askImmich(names)).length > 0;
  if (isUnknown && !isPartEnough && !action.isDropped) {
    refuse();
    return false;
  }
  const open = unreadOf(names);
  if (action.isDropped || open.length === 0) return !action.isDropped;
  open.forEach((path) => unreadable.delete(path));
  const now = namesSince();
  const read = new Promise<boolean>((done) => waiters.push({ paths: open, action, done }));
  void readPending();
  const isRead = await read;
  if (action.isDropped) return false;
  // A rename that began meanwhile: what was read can be another photo's.
  const next = names.map(now);
  if (renameOf(next) || next.some((path, index) => path !== names[index])) return readFor(action, next, isPartEnough);
  if (isRead) return true;
  const listed = new Set(useLibraryStore.getState().imageList.map((image) => image.path));
  const unread = unreadPaths();
  if (
    isPartEnough &&
    open.every((path) => listed.has(path)) &&
    names.some((path) => listed.has(path) && !unread.has(path))
  )
    return true;
  refuse();
  return false;
};

/**
 * The names that the photos have once no rename or move of them runs. Null if an undo dropped the action that asks, or
 * with a message, if another photo has the name of a deleted one.
 */
export const namesNow = async (asked: string[], edit: ValueEdit): Promise<string[] | null> => {
  const now = namesSince();
  const taken = refuseTaken(asked);
  try {
    if (edit.earlier) await waitForTurn(edit);
    if (edit.isDropped) return null;
    let names = asked.map(now);
    if (renameOf(names)) {
      const action = startWaiting(edit);
      try {
        // Another one can begin in the moment after the last.
        while (renameOf(names)) names = await namesAfterRenames(names);
        if (action.isDropped) return null;
      } finally {
        stopWaiting(action);
      }
    }
    if (taken.isRefused()) return null;
    takeNames(edit, names);
    return names;
  } finally {
    taken.stop();
  }
};

/**
 * `paths` under the names they have once no rename runs and their values were read. Null, with a
 * message, if they can't be read or another photo has the name of a deleted one. With `isPartEnough` the caller
 * leaves out `unreadPaths` has.
 */
export const valuesRead = async (asked: string[], isPartEnough = false, edit?: ValueEdit): Promise<string[] | null> => {
  const now = namesSince();
  const taken = refuseTaken(asked);
  try {
    if (edit?.earlier) await waitForTurn(edit);
    if (edit?.isDropped) return null;
    let names = asked.map(now);
    if (renameOf(names) || unreadOf(names).length > 0 || notAsked(names).length > 0) {
      const action = startWaiting(edit);
      try {
        do {
          if (!(await readFor(action, names, isPartEnough))) return null;
          names = asked.map(now);
          // Another one can begin in the moment after the last.
        } while (renameOf(names));
        reportUnread(names);
      } finally {
        stopWaiting(action);
      }
    }
    if (taken.isRefused()) return null;
    if (edit) takeNames(edit, names);
    return names;
  } finally {
    taken.stop();
  }
};

const listedByPath = () => new Map(useLibraryStore.getState().imageList.map((image) => [image.path, image]));

/**
 * Like `valuesRead`, with the photos by their new names. A photo that is not listed any more, because
 * another folder is open, is as it was when the user asked. `paths` and `images` have no photo that can't be
 * read; `names` has all, in the order of the question.
 */
export const readAfterRenames = async (paths: string[], edit: ValueEdit) => {
  const asked = listedByPath();
  const names = await valuesRead(paths, true, edit);
  if (!names) return null;
  const unread = unreadPaths();
  const images = listedByPath();
  for (const [index, path] of paths.entries()) {
    const image = asked.get(path);
    if (!image || images.has(names[index])) continue;
    if (image.is_pending) {
      refuse();
      return null;
    }
    images.set(names[index], { ...image, path: names[index] });
  }
  unread.forEach((path) => images.delete(path));
  return { paths: names.filter((path) => !unread.has(path)), names, images };
};

/**
 * Runs `action` after the values of `paths` (all photos without it) were read and no rename runs, in
 * the order the user asked. It leaves out the photos that could not be read. `now` gives the name that a photo has by then. False if there is nothing to wait for: the caller goes on right away.
 * `stars` is what the photos get, to show it until then. `project` is for an action in the media list of a project.
 */
export const runWhenRead = (
  paths: string[] | undefined,
  action: (now: (path: string) => string) => void,
  stars?: () => GivenStars | undefined,
  project?: string,
): boolean => {
  const own = new Set(paths);
  const earlier = [...queued].filter(
    (other) => !paths || !other.paths || other.paths.some((path) => own.has(other.now(path))),
  );
  const isKnown = unreadOf(paths).length === 0 && notAsked(paths).length === 0;
  if (actingFor !== null || (earlier.length === 0 && !renameOf(paths) && isKnown)) return false;
  const waiting = startWaiting();
  waiting.project = project;
  const now = namesSince();
  const taken = refuseTaken(paths ?? []);
  const shown = stars?.();
  const given = shown && { ...shown, now, action: waiting };
  if (given) givenStars.add(given);
  showStars();
  const next = Promise.all(earlier.map(({ ended }) => ended)).then(async () => {
    let isRead: boolean;
    try {
      do {
        for (let rename; (rename = renameOf(paths?.map(now)));) {
          await rename.ended;
          // Until the rename is an undo step.
          await new Promise((resume) => setTimeout(resume));
        }
        const wanted = paths?.map(now) ?? useLibraryStore.getState().imageList.map((image) => image.path);
        isRead = await readFor(waiting, wanted, true);
        // Another one can begin in the moment after the last.
      } while (isRead && renameOf(paths?.map(now)));
    } finally {
      stopWaiting(waiting);
    }
    if (!isRead || taken.isRefused()) return;
    actingFor = waiting.at;
    try {
      action(now);
    } finally {
      actingFor = null;
    }
  });
  const entry = {
    paths,
    now,
    ended: next
      .catch((err) => console.error('Failed to run a waiting library action:', err))
      .finally(() => {
        taken.stop();
        queued.delete(entry);
        if (given) givenStars.delete(given);
        showStars();
      }),
  };
  queued.add(entry);
  return true;
};

/** When the user asked for the change that is made right now. */
export const askedAt = () => actingFor ?? nextTime();

/** Resolves once every action that waits for a rename, a move or values, or changes them, was carried out or dropped. */
export const waitingActionsDone = async () => {
  while (waitingActions.length > 0 || queued.size > 0 || valueEdits.length > 0)
    await new Promise((resume) => setTimeout(resume, 50));
};

/** When the user asked for the newest action that still waits. It is not in the undo history yet. */
export const newestWaitingAt = (project?: string) => {
  const newest = waitingActions.at(-1);
  return newest && (!project || newest.project === project) ? newest.at : null;
};

/** Undo of an action that still waits: it is not carried out at all. */
export const dropNewestWaiting = () => {
  const action = waitingActions.pop();
  if (!action) return;
  action.isDropped = true;
  if (action.edit) action.edit.isDropped = true;
  showStars();
  const waiter = waiters.findIndex((entry) => entry.action === action);
  if (waiter >= 0) waiters.splice(waiter, 1)[0].done(false);
};

/**
 * For an action that waits for something else than values. `end` tells whether to carry it out: false if an
 * undo dropped it. `now` gives the names that its photos have by then.
 */
export const holdAction = () => {
  // An edit made just before it comes before it in the undo order too.
  debouncedSetHistory.flush();
  const action = startWaiting();
  return {
    now: namesSince(),
    isDropped: () => action.isDropped,
    end: () => {
      stopWaiting(action);
      return !action.isDropped;
    },
  };
};

/** For actions on the whole folder, such as deleting rejected photos. They leave out `unreadPaths`. */
export const guardPendingValues = () => {
  const open = pendingPaths();
  if (open.length === 0) return true;
  // These did not answer.
  const isPartRead = open.every((path) => unreadable.has(path)) && open.length < listedByPath().size;
  const isSettled = isPartRead && !usePendingValues.getState().reading;
  unreadable.clear();
  void readPending();
  if (isSettled) {
    reportUnread(open);
    return true;
  }
  refuse();
  return false;
};

/** Whether the shown photos depend on values; a pending photo is then left out until it is read. */
export const filtersByValues = (filter: FilterCriteria | undefined, pills: string[]) =>
  pills.length > 0 ||
  (!!filter &&
    (filter.rating !== 0 ||
      filter.colors.length > 0 ||
      (filter.editedStatus ?? EditedStatus.All) !== EditedStatus.All ||
      (filter.flagStatus ?? FlagStatus.All) !== FlagStatus.All));

/** Sorting by values that still arrive would move the grid with every chunk. */
export const settledSort = (sort: SortCriteria, reading: boolean): SortCriteria =>
  reading && (sort.key === 'rating' || sort.key === 'edited') ? { ...sort, key: 'name' } : sort;

useLibraryStore.subscribe((state, previous) => {
  // Also when the same folder is loaded again.
  if (state.currentFolderPath !== previous.currentFolderPath || (state.isViewLoading && !previous.isViewLoading)) {
    unreadable.clear();
    answers = [];
    clearTimeout(pause);
    pause = undefined;
  }
  // A share that hangs must not hold back what is done in the next folder.
  if (state.currentFolderPath !== previous.currentFolderPath) settleWaiters(true);
  if (state.imageList === previous.imageList || usePendingValues.getState().reading) return;
  if (state.imageList.some((image) => image.is_pending && !unreadable.has(image.path))) void readPending();
});
