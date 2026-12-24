import type { Adjustments } from './adjustments';

// Controls and Style metadata share one writer per photo. A slow earlier
// autosave must finish before a newer stack and its paired controls are saved.
const pending = new Map<string, Promise<unknown>>();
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
  write: (paths: string[]) => Promise<unknown>;
  onConsumed?: () => Promise<unknown>;
  intent?: PhotoWriteIntent;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  done: Promise<unknown>;
}
interface Hold {
  covers: (path: string) => boolean;
  writes: BufferedWrite[];
}
let paused: BufferedWrite[] | null = null;
const holds = new Set<Hold>();
const reads = new Set<{ path: string; isOutdated: boolean }>();

const holdBack = (held: BufferedWrite[], write: Omit<BufferedWrite, 'resolve' | 'reject' | 'done'>) => {
  const item = write as BufferedWrite;
  held.push(item);
  return (item.done = new Promise((resolve, reject) => Object.assign(item, { resolve, reject })));
};
const heldFor = (paths: string[]) =>
  paused ?? [...holds].find(({ covers }) => paths.some((path) => covers(path)))?.writes;

function takeTurn<T>(paths: string[], run: () => Promise<T>): Promise<T> {
  const earlier = new Set(paths.flatMap((path) => pending.get(path) ?? []));
  const next = earlier.size ? Promise.allSettled(earlier).then(run) : run();
  for (const path of paths) pending.set(path, next);
  for (const read of reads) if (paths.includes(read.path)) read.isOutdated = true;
  void next
    .finally(() => {
      for (const path of paths) if (pending.get(path) === next) pending.delete(path);
    })
    .catch(() => {});
  return next;
}

/** `write` gets the photo's path, which is a new one when the photo was renamed meanwhile. */
export function queuePhotoWrite(
  path: string,
  write: (path: string) => Promise<unknown>,
  snapshot?: Adjustments,
  onConsumed?: () => Promise<unknown>,
  intent?: PhotoWriteIntent,
): Promise<unknown> {
  const held = heldFor([path]);
  if (held) return holdBack(held, { paths: [path], snapshot, write: ([now]) => write(now), onConsumed, intent });
  return takeTurn([path], () => (intent?.consumed ? (onConsumed?.() ?? Promise.resolve()) : write(path)));
}

/** One command that writes many photos: it runs after their earlier writes and before their later ones. */
export function queuePhotosWrite<T>(paths: string[], write: (paths: string[]) => Promise<T>): Promise<T> {
  const held = heldFor(paths);
  return held ? (holdBack(held, { paths, write }) as Promise<T>) : takeTurn(paths, () => write(paths));
}

const queueAgain = ({ paths, snapshot, write, onConsumed, intent, resolve, reject }: BufferedWrite) =>
  void (
    paths.length === 1
      ? queuePhotoWrite(paths[0], (path) => write([path]), snapshot, onConsumed, intent)
      : queuePhotosWrite(paths, write)
  ).then(resolve, reject);

/** Resolves once the photo's own writes have ended, also when one failed. */
export async function waitForPhotoWrite(path: string): Promise<void> {
  const next = () =>
    pending.get(path) ??
    [paused ?? [], ...[...holds].map(({ writes }) => writes)].flat().find(({ paths }) => paths.includes(path))?.done;
  for (let write = next(); write; write = next()) await write.catch(() => {});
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
  const hold: Hold = { covers, writes: [] };
  holds.add(hold);
  return {
    settled: Promise.allSettled([...pending].filter(([path]) => covers(path)).map(([, write]) => write)),
    release: (follow: (path: string) => string | null) => {
      if (!holds.delete(hold)) return;
      for (const item of hold.writes) {
        const paths = item.paths.map(follow).filter((path) => path !== null);
        if (paths.length) queueAgain({ ...item, paths });
        else item.resolve(undefined);
      }
    },
  };
}

export async function waitForPhotoWrites(): Promise<void> {
  let failure: PromiseRejectedResult | undefined;
  while (pending.size) {
    const results = await Promise.allSettled([...pending.values()]);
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
      if (item.intent || resume(path, item.snapshot)) queueAgain(item);
      else if (item.onConsumed) void queuePhotoWrite(path, item.onConsumed).then(item.resolve, item.reject);
      else item.resolve(undefined);
    }
  };
}
