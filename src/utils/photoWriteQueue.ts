import { invoke } from '@tauri-apps/api/core';
import type { Adjustments } from './adjustments';

// Controls and Style metadata share one writer per photo. A slow earlier
// autosave must finish before a newer stack and its paired controls are saved.
const pending = new Map<string, Promise<unknown>>();
// What opening a photo waits for: the same, but a command on many photos ends it for each as it goes on.
const landing = new Map<string, Promise<unknown>>();
type Landed = (path: string) => void;
export interface PhotoWriteIntent {
  path: string;
  snapshot: Adjustments;
  /** Whether an import replaced it; a function while only the end of a rename tells. */
  consumed: boolean | (() => boolean);
  controls: boolean;
  release(): void;
}
const isConsumed = ({ consumed }: Pick<PhotoWriteIntent, 'consumed'>) =>
  typeof consumed === 'function' ? consumed() : consumed;
const intents = new Set<PhotoWriteIntent>();
/** With the names that an import knows these photos by: those before a rename that ends while it runs. */
let pausedIntents: Map<PhotoWriteIntent, string> | null = null;
export function registerPhotoWriteIntent(path: string, snapshot: Adjustments, controls = true): PhotoWriteIntent {
  const intent: PhotoWriteIntent = { path, snapshot, controls, consumed: false, release: () => intents.delete(intent) };
  intents.add(intent);
  pausedIntents?.set(intent, path);
  return intent;
}
export function pendingPhotoWriteDrafts(): Array<{ path: string; adjustments: Adjustments }> {
  const latest = new Map<string, Adjustments>();
  for (const intent of intents) if (intent.controls && !isConsumed(intent)) latest.set(intent.path, intent.snapshot);
  return [...latest].map(([path, adjustments]) => ({ path, adjustments }));
}
interface BufferedWrite {
  paths: string[];
  snapshot?: Adjustments;
  write: (paths: string[], landed: Landed) => Promise<unknown>;
  onConsumed?: (path: string) => Promise<unknown>;
  intent?: Pick<PhotoWriteIntent, 'consumed'>;
  /** Counts up in the order given. */
  turn?: number;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  done: Promise<unknown>;
}
interface Hold {
  covers: (path: string) => boolean;
  /** What the command was given; all photos without it. */
  given?: string[];
  /** Earlier holds that it waits for. */
  earlier: Hold[];
  writes: BufferedWrite[];
  released: Promise<void>;
  follow?: (path: string) => string | null;
  /** The names that it gave to photos. */
  named?: Set<string>;
  /** Names of its photos that a rename gave to other photos before it could tell where its own are. */
  reused: Set<string>;
}
export const RENAMED = 'These photos were just renamed or moved. Check the selection and try again';
let paused: BufferedWrite[] | null = null;
const holds = new Set<Hold>();
const reads = new Set<{ path: string; isOutdated: boolean }>();

/** Also for a command outside the queue, once it has written these photos. */
export const outdateReads = (paths: string[]) => {
  for (const read of reads) if (paths.includes(read.path)) read.isOutdated = true;
};
/** Photos that a slow task works on: `path` goes along with each rename and move, and is null once deleted. */
export interface FollowedPhoto {
  path: string | null;
  /** Counts the changes of `path`, which can end on the name it began with. */
  moves?: number;
  last?: string;
  /** Another photo has its last name now. */
  isReplaced?: boolean;
}
const followed = new Set<FollowedPhoto>();
/** Commands outside the queue that are writing these photos now: a rename, move or delete waits for them. */
const unqueued = new Set<{ paths: string[]; end: Promise<unknown>; interrupt?: () => void }>();
export const followPhoto = (photo: FollowedPhoto) => {
  followed.add(photo);
  return () => void followed.delete(photo);
};
export type Follow = (path: string) => string | null;
/**
 * A name is free as soon as the file is moved or deleted, and the command that did it can go on for long. What is kept
 * for that photo gets this name once another photo has the old one, until the command tells where the photo is.
 */
const unnamed = (path: string) => `${path}\0`;
const isUnnamed = (path: string) => path.endsWith('\0');
const lastName = (path: string) => (isUnnamed(path) ? path.slice(0, -1) : path);
const renameListeners = new Set<(follow: Follow) => void>();
/** For what is kept by the photos' names: runs at the end of each rename, move and delete, before the writes that waited. */
export const onPhotosRenamed = (listener: (follow: Follow) => void) => {
  renameListeners.add(listener);
  return () => void renameListeners.delete(listener);
};
let turns = 0;
const holdBack = (held: BufferedWrite[], write: Omit<BufferedWrite, 'resolve' | 'reject' | 'done'>) => {
  outdateReads(write.paths);
  const item = write as BufferedWrite;
  const turn = (item.turn ??= ++turns);
  const next = held.findIndex((other) => other.turn! > turn);
  held.splice(next < 0 ? held.length : next, 0, item);
  return (item.done = new Promise((resolve, reject) => Object.assign(item, { resolve, reject })));
};
/** What has to wait for a hold: writes of its photos, and those that come after one that waits there. */
const holdFor = (paths: string[], turn = Infinity, released?: Hold) => {
  const own = new Set(paths);
  return [...holds].find(
    ({ covers, earlier, writes }) =>
      (paths.some(covers) && !(released && earlier.includes(released))) ||
      writes.some((other) => other.turn! < turn && other.paths.some((path) => own.has(path))),
  )?.writes;
};
const heldFor = (paths: string[]) => paused ?? holdFor(paths);
/** Whether a write of the photo that is given now waits for a rename, move, delete or import. */
export const isHeldBack = (path: string) => heldFor([path]) !== undefined;

const track = (writes: typeof pending, path: string, end: Promise<unknown>) => {
  writes.set(path, end);
  const forget = () => writes.get(path) === end && writes.delete(path);
  end.then(forget, forget);
};

function takeTurn<T>(paths: string[], run: (landed: Landed) => Promise<T>): Promise<T> {
  const landings = new Map<string, () => void>();
  const landed = paths.map((path) => new Promise<void>((resolve) => landings.set(path, resolve)));
  const start = () => run((path) => landings.get(path)?.());
  const earlier = new Set(paths.flatMap((path) => pending.get(path) ?? []));
  const next = earlier.size ? Promise.allSettled(earlier).then(start) : start();
  paths.forEach((path, index) => {
    track(pending, path, next);
    track(landing, path, paths.length > 1 ? Promise.race([next, landed[index]]) : next);
  });
  outdateReads(paths);
  return next;
}

const takeItemsTurn = ({
  paths,
  write,
  onConsumed,
  intent,
}: Pick<BufferedWrite, 'paths' | 'write' | 'onConsumed' | 'intent'>) =>
  takeTurn(paths, (landed) =>
    intent && isConsumed(intent) ? (onConsumed?.(paths[0]) ?? Promise.resolve()) : write(paths, landed),
  );

/** `write` gets the photo's path, which is a new one when the photo was renamed meanwhile. */
export function queuePhotoWrite(
  path: string,
  write: (path: string) => Promise<unknown>,
  snapshot?: Adjustments,
  onConsumed?: (path: string) => Promise<unknown>,
  intent?: BufferedWrite['intent'],
): Promise<unknown> {
  const held = heldFor([path]);
  const item = { paths: [path], snapshot, write: ([now]: string[]) => write(now), onConsumed, intent };
  return held ? holdBack(held, item) : takeItemsTurn(item);
}

/**
 * One command that writes many photos: it runs after their earlier writes and before their later ones.
 * It can report each photo as `landed`, which can then be opened while the command goes on.
 */
export function queuePhotosWrite<T>(
  paths: string[],
  write: (paths: string[], landed: Landed) => Promise<T>,
): Promise<T> {
  const held = heldFor(paths);
  return held ? (holdBack(held, { paths, write }) as Promise<T>) : takeTurn(paths, (landed) => write(paths, landed));
}

/** Whether nothing was queued for any of these photos after `write`. */
export const isNewestWrite = (paths: string[], write: Promise<unknown>) =>
  paths.every((path) => pending.get(path) === write);

/** While a command on many photos runs, or waits for its turn. */
export const areManyPhotosPending = () => pending.size > 1;

/** Resolves once the photo's own writes have ended, also when one failed, and a rename or delete of it. */
async function waitForPhotoWrite(path: string): Promise<void> {
  const next = () =>
    landing.get(path) ??
    [...holds].find(({ covers }) => covers(path))?.released ??
    [paused ?? [], ...[...holds].map(({ writes }) => writes)].flat().find(({ paths }) => paths.includes(path))?.done;
  for (let write = next(); write; write = next()) {
    // It waits for a command on many photos, which then writes this one first.
    if (landing.get(path) !== pending.get(path)) void invoke('write_photo_first', { path }).catch(() => {});
    await write.catch(() => {});
  }
}

/** For a photo that a rename, move or delete holds: tells, once that is over, whether another photo got its name. */
export const heldName = (path: string) => {
  const hold = [...holds].find(({ covers }) => covers(path));
  return hold && (() => !!hold.named?.has(path));
};

/** Resolves once no rename, move or delete of the photo is running, without waiting for its writes. */
export async function waitForNewName(path: string): Promise<void> {
  const next = () => [...holds].find(({ covers }) => covers(path));
  for (let hold = next(); hold; hold = next()) await hold.released;
}

/** What `read` gives under the photo's name; again when it got another one meanwhile, which also ends a read that failed. */
export async function readFollowed<T>(path: string, read: (now: string) => Promise<T>): Promise<T> {
  const photo: FollowedPhoto = { path };
  const unfollow = followPhoto(photo);
  try {
    for (;;) {
      if (photo.path && isUnnamed(photo.path)) await waitForNewName(photo.path);
      const asked = photo.path ?? path;
      const { moves } = photo;
      const [result] = await Promise.allSettled([read(asked)]);
      // Also when it has the same name again: another photo could have it in between.
      if (photo.path && photo.moves !== moves) continue;
      if (!photo.path && photo.isReplaced) throw new Error(RENAMED);
      if (result.status === 'rejected') throw result.reason;
      return result.value;
    }
  } finally {
    unfollow();
  }
}

/** `followPhoto` for several photos; deleted ones are not in the names. */
export const followPhotos = (paths: string[]) => {
  const photos = paths.map((path): FollowedPhoto => ({ path }));
  const stops = photos.map(followPhoto);
  const names = () => photos.flatMap(({ path }) => path ?? []);
  const followedNames = {
    photos,
    names,
    /** The names once no rename, move or delete of these photos is running. */
    settledNames: async () => {
      let asked: string[];
      do {
        asked = names();
        await Promise.all(asked.map(waitForNewName));
      } while (names().join('\n') !== asked.join('\n'));
      return asked;
    },
    /**
     * For a command that does not wait for the photos' writes: it gets the names of now, and they stay until it ends.
     * Without names when all were deleted. `interrupt` is called when one of those commands has to wait for it.
     */
    withNames: async <T>(run: (paths: string[]) => Promise<T>, interrupt?: () => void): Promise<T> => {
      let paths: string[];
      do paths = await followedNames.settledNames();
      while ([...holds].some(({ covers }) => paths.some(covers)));
      const end = run(paths);
      const command = { paths, end, interrupt };
      unqueued.add(command);
      try {
        return await end;
      } finally {
        unqueued.delete(command);
      }
    },
    stop: () => stops.forEach((stop) => stop()),
  };
  return followedNames;
};

/**
 * For commands of one kind that run one after the other. One that waits for a rename or move holds back only the
 * later ones for the same photos.
 */
export const commandLine = () => {
  let last: Promise<unknown> = Promise.resolve();
  const waiting = new Set<{ names: () => string[]; ready: Promise<unknown> }>();
  return async <T>(paths: string[], run: (photos: ReturnType<typeof followPhotos>) => Promise<T>): Promise<T> => {
    const photos = followPhotos(paths);
    const own = new Set(paths);
    const earlier = [...waiting].filter(({ names }) => names().some((path) => own.has(path)));
    const ready = Promise.all(earlier.map((other) => other.ready)).then(photos.settledNames);
    const entry = { names: photos.names, ready };
    waiting.add(entry);
    try {
      await ready;
      waiting.delete(entry);
      const turn = last.then(() => run(photos));
      last = turn.catch(() => {});
      return await turn;
    } finally {
      photos.stop();
    }
  };
};

/** Reads a photo's file after its own writes, and again when a write came in during the read. */
export async function readAfterPhotoWrites<T>(path: string, read: () => Promise<T>): Promise<T> {
  const turn = { path, isOutdated: false };
  reads.add(turn);
  try {
    for (;;) {
      await waitForPhotoWrite(path);
      turn.isOutdated = false;
      const value = await read();
      if (!turn.isOutdated) return value;
    }
  } finally {
    reads.delete(turn);
  }
}

const runAgain = (item: BufferedWrite, released?: Hold) => {
  // Its photos were deleted meanwhile.
  if (!item.paths.length) return item.resolve(undefined);
  const held = holdFor(item.paths, item.turn, released);
  void (held ? holdBack(held, { ...item }) : takeItemsTurn(item)).then(item.resolve, item.reject);
};

/**
 * Keeps new writes of the photos back while a command renames or deletes them; `settled` waits for the
 * running ones and for an earlier rename or delete of the same photos. The release runs them under the
 * path that `follow` gives, or drops them for null. `settled` rejects when that earlier one gave the
 * photos in `given` other names, or their names to others.
 */
export function holdPhotoWrites(isOwn: (path: string) => boolean, given?: string[]) {
  const covers = (path: string) => isOwn(lastName(path));
  let announce = () => {};
  const earlier = [...holds].filter(
    (hold) =>
      !given ||
      !hold.given ||
      given.some(hold.covers) ||
      hold.given.some(covers) ||
      hold.writes.some(({ paths }) => paths.some(covers)),
  );
  const settle = async () => {
    for (const hold of earlier) {
      await hold.released;
      // Also one that it deleted: a rename or move can have given the name to another photo by now.
      const isElsewhere = (path: string) =>
        hold.follow?.(path) !== path || hold.named?.has(path) || hold.reused.has(path);
      if (given?.some(isElsewhere)) throw new Error(RENAMED);
    }
    const commands = [...unqueued].filter(({ paths }) => paths.some(covers));
    commands.forEach(({ interrupt }) => interrupt?.());
    await Promise.allSettled([
      ...[...pending].filter(([path]) => covers(path)).map(([, write]) => write),
      ...commands.map(({ end }) => end),
    ]);
  };
  const released = new Promise<void>((resolve) => (announce = resolve));
  const hold: Hold = { covers, given, earlier, writes: [], released, reused: new Set() };
  holds.add(hold);
  // One that still runs would find no edits under the old name.
  for (const read of reads) if (covers(read.path)) read.isOutdated = true;
  /** The running commands on photos that had these names until now. One that still waits has freed no name. */
  const freedBy = (named: string[] = []) =>
    hold.named
      ? []
      : [...holds].filter(
          (other) =>
            other !== hold &&
            other.given &&
            !other.earlier.some((first) => holds.has(first)) &&
            named.some((path) => other.covers(path) && !covers(path)),
        );
  /** `follow` by the photo and not only by its name. */
  const byPhoto = (follow: Follow, named?: string[]): Follow => {
    const others = freedBy(named);
    const taken = new Set(named?.filter((path) => !covers(path) && others.some((other) => other.covers(path))));
    return (path) => {
      if (taken.has(path)) return unnamed(path);
      return hold.reused.has(path) ? path : follow(hold.reused.has(lastName(path)) ? lastName(path) : path);
    };
  };
  const giveNames = (wanted: Follow, named?: string[]) => {
    const follow = byPhoto(wanted, named);
    for (const other of freedBy(named)) named?.filter(other.covers).forEach((path) => other.reused.add(path));
    hold.follow = follow;
    hold.named = named && new Set(named);
    for (const photo of followed) {
      const last = photo.path ?? photo.last;
      if (last && !(photo.path && covers(last)) && named?.includes(last)) photo.isReplaced = true;
      const path = photo.path && follow(photo.path);
      if (path === photo.path) continue;
      photo.last = last;
      photo.path = path;
      photo.moves = (photo.moves ?? 0) + 1;
    }
    for (const intent of intents) {
      const path = follow(intent.path);
      if (path === null) intents.delete(intent);
      else intent.path = path;
    }
    renameListeners.forEach((listener) => listener(follow));
    const waiting = [...(paused ?? []), ...[...holds].flatMap(({ writes }) => writes)];
    for (const item of waiting) item.paths = item.paths.map(follow).filter((path) => path !== null);
  };
  return {
    settled: settle(),
    /** Whether it still waits for an earlier rename, move or delete to end. */
    isBehind: () => earlier.some((other) => holds.has(other)),
    byPhoto,
    /** Whether another photo has got this name by now. */
    isReused: (path: string) => hold.reused.has(path),
    /** The first half of the release: everything that waits has its new name, and still waits. */
    giveNames,
    release: (follow: Follow, named?: string[]) => {
      if (!holds.has(hold)) return;
      giveNames(follow, named);
      holds.delete(hold);
      // These came before an import that pauses the queue now and waits for them.
      for (const item of hold.writes) runAgain(item, hold);
      announce();
    },
  };
}

export async function waitForPhotoWrites(): Promise<void> {
  let failure: PromiseRejectedResult | undefined;
  const running = () => [...pending.values(), ...[...holds].flatMap(({ writes }) => writes.map(({ done }) => done))];
  while (running().length) {
    const results = await Promise.allSettled(running());
    for (const result of results) if (result.status === 'rejected') failure ??= result;
  }
  if (failure) throw failure.reason;
}

/** Starts what the pause held back so far, for an import that still waits: it comes after these. */
export function startPausedPhotoWrites(): boolean {
  const buffer = paused;
  if (!buffer?.length) return false;
  const items = buffer.splice(0);
  paused = null;
  for (const item of items) runAgain(item);
  paused = buffer;
  return true;
}

type Resume = (path: string, snapshot?: Adjustments) => boolean | (() => boolean);
/** `resume` tells whether a write goes on; as a function, it tells that when the write has its turn. */
export function pausePhotoWrites(): (resume: Resume) => void {
  if (paused) throw new Error('Photo writes are already paused');
  const buffer: BufferedWrite[] = [];
  paused = buffer;
  const participating = new Map([...intents].map((intent) => [intent, intent.path]));
  pausedIntents = participating;
  return (resume) => {
    if (paused !== buffer) return;
    const consumedUnless = (goesOn: ReturnType<Resume>) => (typeof goesOn === 'function' ? () => !goesOn() : !goesOn);
    for (const [intent, path] of participating) {
      const { consumed } = intent;
      const isReplaced = consumedUnless(resume(path, intent.snapshot));
      // An earlier import can still wait for a rename to tell.
      intent.consumed = !consumed
        ? isReplaced
        : typeof consumed === 'function'
          ? () => consumed() || isConsumed({ consumed: isReplaced })
          : consumed;
    }
    pausedIntents = null;
    paused = null;
    for (const item of buffer) {
      const [path] = item.paths;
      if (path) item.intent ??= { consumed: consumedUnless(resume(path, item.snapshot)) };
      runAgain(item);
    }
  };
}
