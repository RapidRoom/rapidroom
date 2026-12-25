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
  consumed: boolean;
  controls: boolean;
  release(): void;
}
const intents = new Set<PhotoWriteIntent>();
let pausedIntents: Set<PhotoWriteIntent> | null = null;
export function registerPhotoWriteIntent(path: string, snapshot: Adjustments, controls = true): PhotoWriteIntent {
  const intent: PhotoWriteIntent = { path, snapshot, controls, consumed: false, release: () => intents.delete(intent) };
  intents.add(intent);
  pausedIntents?.add(intent);
  return intent;
}
export function pendingPhotoWriteDrafts(): Array<{ path: string; adjustments: Adjustments }> {
  const latest = new Map<string, Adjustments>();
  for (const intent of intents) if (intent.controls && !intent.consumed) latest.set(intent.path, intent.snapshot);
  return [...latest].map(([path, adjustments]) => ({ path, adjustments }));
}
interface BufferedWrite {
  paths: string[];
  snapshot?: Adjustments;
  write: (paths: string[], landed: Landed) => Promise<unknown>;
  onConsumed?: () => Promise<unknown>;
  intent?: PhotoWriteIntent;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  done: Promise<unknown>;
}
interface Hold {
  covers: (path: string) => boolean;
  writes: BufferedWrite[];
  released: Promise<void>;
}
let paused: BufferedWrite[] | null = null;
const holds = new Set<Hold>();
const reads = new Set<{ path: string; isOutdated: boolean }>();

const outdateReads = (paths: string[]) => {
  for (const read of reads) if (paths.includes(read.path)) read.isOutdated = true;
};
const holdBack = (held: BufferedWrite[], write: Omit<BufferedWrite, 'resolve' | 'reject' | 'done'>) => {
  outdateReads(write.paths);
  const item = write as BufferedWrite;
  held.push(item);
  return (item.done = new Promise((resolve, reject) => Object.assign(item, { resolve, reject })));
};
const heldFor = (paths: string[]) =>
  paused ??
  [...holds].find(({ covers, writes }) =>
    paths.some((path) => covers(path) || writes.some((earlier) => earlier.paths.includes(path))),
  )?.writes;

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
  takeTurn(paths, (landed) => (intent?.consumed ? (onConsumed?.() ?? Promise.resolve()) : write(paths, landed)));

/** `write` gets the photo's path, which is a new one when the photo was renamed meanwhile. */
export function queuePhotoWrite(
  path: string,
  write: (path: string) => Promise<unknown>,
  snapshot?: Adjustments,
  onConsumed?: () => Promise<unknown>,
  intent?: PhotoWriteIntent,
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

/**
 * Keeps new writes of the photos back while a command renames or deletes them; `settled` waits for the
 * running ones. The release runs them under the path that `follow` gives, or drops them for null.
 */
export function holdPhotoWrites(covers: (path: string) => boolean) {
  let announce = () => {};
  const hold: Hold = { covers, writes: [], released: new Promise((resolve) => (announce = resolve)) };
  holds.add(hold);
  return {
    settled: Promise.allSettled([...pending].filter(([path]) => covers(path)).map(([, write]) => write)),
    release: (follow: (path: string) => string | null) => {
      if (!holds.delete(hold)) return;
      const rename = (item: BufferedWrite) => (item.paths = item.paths.map(follow).filter((path) => path !== null));
      paused?.forEach(rename);
      // These came before an import that pauses the queue now and waits for them.
      for (const item of hold.writes) {
        if (rename(item).length) void takeItemsTurn(item).then(item.resolve, item.reject);
        else item.resolve(undefined);
      }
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

export function pausePhotoWrites(): (resume: (path: string, snapshot?: Adjustments) => boolean) => void {
  if (paused) throw new Error('Photo writes are already paused');
  const buffer: BufferedWrite[] = [];
  paused = buffer;
  const participating = new Set(intents);
  pausedIntents = participating;
  return (resume) => {
    if (paused !== buffer) return;
    for (const intent of participating) if (!resume(intent.path, intent.snapshot)) intent.consumed = true;
    pausedIntents = null;
    paused = null;
    for (const item of buffer) {
      const [path] = item.paths;
      if (path && (item.intent || resume(path, item.snapshot)))
        void (heldFor(item.paths) ? holdBack(heldFor(item.paths)!, { ...item }) : takeItemsTurn(item)).then(
          item.resolve,
          item.reject,
        );
      else if (path && item.onConsumed) void queuePhotoWrite(path, item.onConsumed).then(item.resolve, item.reject);
      else item.resolve(undefined);
    }
  };
}
