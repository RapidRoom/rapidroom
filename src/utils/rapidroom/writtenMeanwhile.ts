import { normalizeLoadedAdjustments, type Adjustments } from '../adjustments';
import { sameAdjustmentValue } from '../editHistory';
import { followPhoto, heldName, waitForNewName, type FollowedPhoto } from '../photoWriteQueue';
import { FRAME_KEYS } from './frame';

// #1328: a command outside the photo's queue, such as Auto, wrote the file while the Editor has the photo open.
// Every save of the Editor holds all values. One that was made before the Editor knew the new ones takes them in,
// except those that the user changed.

/** Gives an Editor state, also one from the History or from a waiting save, the values written meanwhile. */
export type Take = (adjustments: Adjustments) => Adjustments;

/** An edit that is not in the file yet, as it was when it began to wait. */
export interface WaitingEdit {
  madeAt: number;
  /** What the Editor knew of the photo's file. */
  known?: Adjustments;
  /** The photo's save before it, which was still on its way. */
  earlier?: Save;
}
interface Kept {
  photo: FollowedPhoto;
  drop?: () => void;
}
interface Save extends WaitingEdit, Kept {
  adjustments: Adjustments;
  /** What it has written, and when. */
  written?: Adjustments;
  endedAt: number;
}

interface Written extends Kept, Asked {
  /** Saves made later know what was written. */
  until: number;
  /** For a save at its turn: then no rename is moving the file. */
  read: () => Promise<Adjustments>;
  take?: Take;
}

const MAX_KEPT = 200;
let clock = 0;
const notes = new Set<Written>();
const saves = new Set<Save>();

const keep = <T extends Kept>(list: Set<T>, item: T) => {
  const unfollow = followPhoto(item.photo);
  item.drop = () => {
    list.delete(item);
    unfollow();
  };
  list.add(item);
  if (list.size > MAX_KEPT) [...list][0].drop?.();
};
const of = <T extends Kept>(list: Set<T>, path: string | null) => [...list].filter(({ photo }) => photo.path === path);

let known: { photo: FollowedPhoto; adjustments: Adjustments } | undefined;
let forgetKnown = () => {};
/** What the Editor has read from the open photo's file or saved there. */
export const noteFileState = (path: string, adjustments: Adjustments) => {
  forgetKnown();
  known = { photo: { path }, adjustments };
  forgetKnown = followPhoto(known.photo);
};
export const knownFileState = (path: string) => (known?.photo.path === path ? known.adjustments : undefined);

/** The values of the photo's saves that are still on their way. */
export const valuesOnTheWay = (path: string) => of(saves, path).map(({ adjustments }) => adjustments);

export const noteWaitingEdit = (path: string): WaitingEdit => ({
  madeAt: ++clock,
  known: knownFileState(path),
  earlier: of(saves, path).at(-1),
});

type Values = Record<string, unknown>;

/** What was changed together stays together: the crop fits the rotation, and the numbers of a lens its name. */
const LENS = /^(lens(?!Blur)|cameraLens)/;
const FRAME = (FRAME_KEYS as string[]).filter((key) => !LENS.test(key));
const partnersOf = (key: string, keys: string[]) =>
  LENS.test(key) ? keys.filter((other) => LENS.test(other)) : FRAME.includes(key) ? FRAME : [key];

const forms = new WeakMap<Adjustments, Adjustments>();
/** The form in which a state went into the file: the Editor and its waiting saves get the same object. */
export const writtenForm = (adjustments: Adjustments): Adjustments => {
  const next = forms.get(adjustments);
  return next ? writtenForm(next) : adjustments;
};

type Had = (key: string, value: unknown) => boolean;

/** Whether one of the states has the value, in the form in which it comes back from the file. */
export const holds = (states: Adjustments[]): Had => {
  let loaded: Values[] | undefined;
  return (key, value) =>
    (loaded ??= states.map((state) => normalizeLoadedAdjustments(state) as Values)).some((state) =>
      sameAdjustmentValue(state[key], value),
    );
};

export const timeNow = () => ++clock;

interface Reset {
  at: number;
  savedAt: number;
}
const resets = new WeakMap<Adjustments, Reset>();
/** A Reset or a snapshot also sets the values that it leaves as they were. */
export const noteReset = (adjustments: Adjustments) => void resets.set(adjustments, { at: ++clock, savedAt: Infinity });
/** The steps after a Reset go with it. Gives the one that the last step has. */
export const followResets = (steps: (Adjustments | null)[]) => {
  let reset: Reset | undefined;
  for (const step of steps) {
    if (!step) continue;
    reset = resets.get(step) ?? reset;
    if (reset) resets.set(step, reset);
  }
  return reset;
};
/** The newest action wins: this state takes nothing in from a command that was asked for before its Reset. */
const isNewer = (adjustments: Adjustments, { askedAt, notedAt }: Asked) => {
  const reset = resets.get(adjustments);
  // One that was in the file by then was there when the command read it, or has replaced what it wrote.
  return !!reset && reset.at > askedAt && reset.savedAt > notedAt;
};
/** When the user asked for the command, and when the Editor heard that it has written the photo. */
export interface Asked {
  askedAt: number;
  notedAt: number;
}

/**
 * `before`: what the Editor knew of the file. `had`: whether the Editor itself has shown this value since then.
 */
export const takeWritten = (before: Adjustments, file: Adjustments, had: Had = () => false, asked?: Asked): Take => {
  const known = before as unknown as Values;
  const fresh = file as unknown as Values;
  const plain = normalizeLoadedAdjustments(before) as Values;
  const keys = Object.keys(fresh);
  const changed = keys.filter((key) => !sameAdjustmentValue(plain[key], fresh[key]) && !had(key, fresh[key]));
  const toolsOf = (values: Values) => (values.activeTools ?? {}) as Values;
  const tools = Object.entries(toolsOf(fresh)).filter(([tool, isOn]) => isOn !== toolsOf(plain)[tool]);
  const done = new WeakMap<Adjustments, Adjustments>();
  const take: Take = (adjustments) => {
    const own = adjustments as unknown as Values;
    const isUntouched = (key: string) => own[key] === known[key] || sameAdjustmentValue(own[key], known[key]);
    const changes: Values = {};
    for (const key of changed) {
      if (key === 'activeTools') {
        const free = tools.filter(([tool]) => toolsOf(own)[tool] === toolsOf(known)[tool]);
        if (free.length) changes[key] = { ...toolsOf(own), ...Object.fromEntries(free) };
      } else if (partnersOf(key, keys).every(isUntouched)) changes[key] = fresh[key];
    }
    return Object.keys(changes).length ? { ...adjustments, ...changes } : adjustments;
  };
  return (adjustments) => {
    let next = done.get(adjustments);
    if (next) return next;
    next = asked && isNewer(adjustments, asked) ? adjustments : take(adjustments);
    done.set(adjustments, next);
    if (next !== adjustments) forms.set(adjustments, next);
    return next;
  };
};

/** For a save without the Editor's help: what the file held before the note, and the saves that came in between. */
const takeFor = (edit: WaitingEdit, note: Written, file: Adjustments): Take | undefined => {
  const between: Adjustments[] = [];
  let before = edit.known;
  for (let save = edit.earlier; save; save = save.earlier) {
    if (save.written && save.endedAt < note.until) {
      before = save.written;
      break;
    }
    between.push(save.adjustments);
    before = save.known;
  }
  return before && takeWritten(before, file, holds(between), note);
};

/**
 * Each save of the photo that was made before now takes in what was written. With `show`, also those made until the
 * end of `catchUp`: that reads the file and then shows the values in the Editor. `show` gives what the saves take.
 */
export const noteWritten = (
  path: string,
  read: (path: string) => Promise<Adjustments>,
  askedAt: number,
  show?: (path: string, file: Adjustments, asked: Asked) => Take,
) => {
  const photo: FollowedPhoto = { path };
  let file: Adjustments | undefined;
  const close = () => {
    if (note.until === Infinity) note.until = ++clock;
  };
  const land = (now: string, adjustments: Adjustments) => {
    if (!file) {
      file = adjustments;
      if (show) note.take = show(now, file, note);
      close();
    }
    return file;
  };
  const note: Written = {
    photo,
    askedAt,
    notedAt: ++clock,
    until: show ? Infinity : ++clock,
    read: async () => {
      const now = photo.path ?? path;
      return file ?? land(now, await read(now));
    },
  };
  keep(notes, note);
  /** A save must not wait for this one, which waits for a rename: that waits for the save. */
  const catchUp = async () => {
    while (!file && photo.path !== null) {
      await waitForNewName(photo.path);
      const { path: now, moves } = photo as FollowedPhoto;
      if (now === null) break;
      const [result] = await Promise.allSettled([read(now)]);
      // While a rename runs, the file can be missing.
      if (photo.moves !== moves || heldName(now)) continue;
      if (result.status === 'rejected') throw result.reason;
      land(now, result.value);
    }
  };
  return { catchUp, close };
};

/** For a save, when it is made. */
export const noteSaveMade = (path: string, adjustments: Adjustments, edit: WaitingEdit = noteWaitingEdit(path)) => {
  const save: Save = { ...edit, photo: { path }, adjustments, endedAt: Infinity };
  keep(saves, save);
  return {
    /** At its turn: what it has to take in, or null. */
    writtenSince: (target: string): Promise<Take> | null => {
      const open = of(notes, target).filter(({ until }) => until > save.madeAt);
      if (!open.length) return null;
      return Promise.all(
        open.map(async (note) => {
          try {
            const file = await note.read();
            return note.take ?? takeFor(save, note, file);
          } catch (err) {
            console.error('Failed to read what was written meanwhile:', err);
          }
        }),
      ).then((takes) => (values) => takes.reduce((next, take) => (take ? take(next) : next), values));
    },
    /** `written`: none when it failed. Only the first call counts. */
    end: (written?: Adjustments) => {
      if (save.endedAt !== Infinity) return;
      save.written = written;
      save.endedAt = ++clock;
      // A note that comes later needs no more than this save.
      if (written && !of(notes, save.photo.path).length) save.earlier = undefined;
      save.drop?.();
    },
  };
};
