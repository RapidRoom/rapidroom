import type { StackMember } from '../../types/library';
import { parseCaptureOffset } from '../captureTime';

/** Why a bracket is listed but not ticked. */
type BracketDoubt = 'missingPhoto' | 'twoPhotos' | 'unevenSteps' | 'smallRange' | 'slow' | 'autoExposure';

export interface BracketPhoto {
  path: string;
  exif?: Record<string, string> | null;
  stack?: StackMember | null;
}

export interface HdrBracket {
  /** In the order they were taken. */
  paths: string[];
  /** Exposure of each photo in stops, compared with the middle one. */
  stops: number[];
  doubt: BracketDoubt | null;
  /** A merge result lies in the same stack. */
  isMerged: boolean;
}

interface Shot {
  path: string;
  folder: string;
  stem: string;
  extension: string;
  /** Camera clock for the list, even when a bracket was found by elapsed time. */
  clock: number;
  time: number;
  offset: number | null;
  isToTheSecond: boolean;
  seconds: number;
  iso: number;
  /** Shutter time, ISO and aperture together, in stops. */
  ev: number;
  /** The camera's exposure compensation. */
  bias: number | null;
  isAutoBracket: boolean;
  isAutoExposure: boolean;
  focal: number | null;
  frame: string;
  camera: string;
  stack: string | null;
}

/** Cameras take a bracket in one go; by hand on a tripod there are some seconds between the photos. */
const QUICK_GAP_MS = 2000;
const SLOW_GAP_MS = 10_000;
const SAME_EXPOSURE = 0.3;
const SAME_BIAS = 0.17;
/** Automatic exposure changes by less than this from one photo to the next. */
const MIN_STEP = 0.6;
const MIN_RANGE = 1.4;
const EVEN_STEPS = 0.5;
/** So many of the most frequent orders are tried. Without a limit, thousands of changing exposures take seconds. */
const MAX_ORDERS = 20;

const MERGED = /[_-]hdr(?:[_-]\d+)?$/i;
/** Of two files with the same name, the later kind was made from the earlier one. */
const KINDS = [/^dng$/, /^tiff?$/, /^(?:jpe?g|heic|heif|hif)$/];
const kindOf = (extension: string) => KINDS.findIndex((kind) => kind.test(extension));

const names = new Intl.Collator(undefined, { numeric: true });
const inOrder = (a: Shot, b: Shot) => a.time - b.time || names.compare(a.path, b.path);

const text = (value: string | undefined) => value?.trim().replace(/^"|"$/g, '').trim() ?? '';

/** `1/100 s`, `f/2.8`, `-2/3`, `+0.7 EV`, `50 mm`. */
const number = (value: string | undefined): number | null => {
  const found = /(-|\+)?\s*(\d+(?:\.\d+)?)(?:\s*\/\s*(\d+(?:\.\d+)?))?/.exec(text(value));
  if (!found) return null;
  const size = Number(found[2]) / Number(found[3] ?? 1);
  return Number.isFinite(size) ? (found[1] === '-' ? -size : size) : null;
};

const positive = (value: string | undefined) => {
  const size = number(value);
  return size && size > 0 ? size : null;
};

const captureTime = (exif: Record<string, string>) => {
  const date = /^(\d{4})[:-](\d\d)[:-](\d\d)[ T](\d\d):(\d\d):(\d\d)/.exec(text(exif.DateTimeOriginal));
  if (!date) return null;
  const [year, month, ...rest] = date.slice(1).map(Number);
  const fraction = text(exif.SubSecTimeOriginal).replace(/^\./, '');
  const isToTheSecond = !/^\d+$/.test(fraction);
  const time = Date.UTC(year, month - 1, rest[0], rest[1], rest[2], rest[3]);
  return { time: time + (isToTheSecond ? 0 : Number(`0.${fraction}`) * 1000), isToTheSecond };
};

const readShot = ({ path, exif, stack }: BracketPhoto): Shot | null => {
  const taken = exif && captureTime(exif);
  const seconds = positive(exif?.ExposureTime);
  const iso = positive(exif?.PhotographicSensitivity ?? exif?.ISOSpeedRatings ?? exif?.ISOSpeed);
  if (!exif || !taken || !seconds || !iso) return null;
  const slash = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  const name = path.slice(slash + 1);
  const dot = name.lastIndexOf('.');
  const aperture = positive(exif.FNumber) ?? 1;
  const mode = text(exif.ExposureMode).toLowerCase();
  const turned = text(exif.Orientation).toLowerCase();
  const isPortrait = /^[5-8]$|^row 0 at (?:left|right)/.test(turned);
  return {
    path,
    folder: path.slice(0, Math.max(slash, 0)),
    stem: dot > 0 ? name.slice(0, dot) : name,
    extension: dot > 0 ? name.slice(dot + 1).toLowerCase() : '',
    ...taken,
    clock: taken.time,
    offset: parseCaptureOffset(exif.OffsetTimeOriginal) ?? parseCaptureOffset(exif.OffsetTime),
    seconds,
    iso,
    ev: Math.log2((seconds * iso) / (aperture * aperture)),
    bias: number(exif.ExposureBiasValue),
    isAutoBracket: mode === '2' || mode.includes('bracket'),
    isAutoExposure: mode === '0' || mode === 'auto exposure',
    focal: positive(exif.FocalLength),
    frame: isPortrait ? 'portrait' : 'landscape',
    camera: [exif.Make, exif.Model, exif.SerialNumber ?? exif.BodySerialNumber].map(text).join('|'),
    stack: stack?.id ?? null,
  };
};

/** The JPEG or DNG beside a RAW, and files that were made from another photo: they carry its time and exposure. */
const isMadeFrom = (shot: Shot, source: Shot) => {
  if (shot === source || Math.abs(shot.time - source.time) >= 1000) return false;
  if (Math.abs(shot.ev - source.ev) > 0.05) return false;
  if (shot.stem.toLowerCase() === source.stem.toLowerCase()) return kindOf(shot.extension) > kindOf(source.extension);
  return shot.stem.startsWith(source.stem) && /^[_\- (]/.test(shot.stem.slice(source.stem.length));
};

const spread = (values: number[]) => Math.max(...values) - Math.min(...values);

/** The pause between two photos. The time in the file is that of the start or of the end of the exposure. */
const gapBetween = (a: Shot, b: Shot) => {
  const longest = Math.max(a.seconds, b.seconds);
  // A long exposure can be followed by a dark one of the same length.
  const exposed = longest >= 1 ? 2 * longest + 1 : longest;
  const rounding = a.isToTheSecond || b.isToTheSecond ? 1000 : 0;
  return b.time - a.time - exposed * 1000 - rounding;
};

const isSameView = (a: Shot, b: Shot) =>
  a.frame === b.frame &&
  (a.focal === null || b.focal === null || Math.abs(a.focal - b.focal) <= Math.max(0.5, a.focal * 0.02));

const splitWhere = (shots: Shot[], isBorder: (a: Shot, b: Shot) => boolean) => {
  const runs: Shot[][] = [];
  shots.forEach((shot, index) => {
    if (index === 0 || isBorder(shots[index - 1], shot)) runs.push([shot]);
    else runs[runs.length - 1].push(shot);
  });
  return runs;
};

/**
 * What tells the photos of one run apart. The compensation is better than the measured exposure: automatic
 * exposure can move between two brackets, the compensation does not.
 */
const levelsOf = (run: Shot[]) => {
  const biases = run.map(({ bias }) => bias);
  return biases.every((bias) => bias !== null) && spread(biases as number[]) > 0.2
    ? { levels: biases as number[], tolerance: SAME_BIAS }
    : { levels: run.map(({ ev }) => ev), tolerance: SAME_EXPOSURE };
};

/** An exposure that comes back starts the next bracket. */
const splitAtRepeats = (run: Shot[]) => {
  const { levels, tolerance } = levelsOf(run);
  const sets: Shot[][] = [];
  let used: number[] = [];
  run.forEach((shot, index) => {
    if (sets.length === 0 || used.some((level) => Math.abs(level - levels[index]) < tolerance)) {
      sets.push([]);
      used = [];
    }
    sets[sets.length - 1].push(shot);
    used.push(levels[index]);
  });
  return sets;
};

const middleOf = (levels: number[]) => [...levels].sort((a, b) => a - b)[Math.floor((levels.length - 1) / 2)];

/** The order of exposures in a set, like `0 -2 2`. */
const patternOf = (set: Shot[]) => {
  const { levels } = levelsOf(set);
  const middle = middleOf(levels);
  return levels.map((level) => Math.round((level - middle) * 3) / 3);
};

/** Cuts a run where the usual order starts again, so that a missing photo does not shift the brackets after it. */
const splitByPattern = (run: Shot[], pattern: number[]): Shot[][] | null => {
  const { levels, tolerance } = levelsOf(run);
  let best: Shot[][] | null = null;
  for (const offset of new Set(pattern.map((level) => Math.round((levels[0] - level) * 1000) / 1000))) {
    const places = levels.map((level) => pattern.findIndex((usual) => Math.abs(usual + offset - level) < tolerance));
    if (places.includes(-1)) continue;
    const sets: Shot[][] = [];
    places.forEach((place, index) => {
      if (index === 0 || place <= places[index - 1]) sets.push([]);
      sets[sets.length - 1].push(run[index]);
    });
    if (!best || sets.length < best.length) best = sets;
  }
  return best;
};

const patternKey = (pattern: number[]) => pattern.map((level) => level.toFixed(2)).join(' ');

/** The two orders that cameras offer, for all exposures of a run: dark to bright, and the middle one first. */
const usualOrders = (run: Shot[]) => {
  const { levels, tolerance } = levelsOf(run);
  const rising = [...levels]
    .sort((a, b) => a - b)
    .filter((level, i, all) => i === 0 || level - all[i - 1] >= tolerance);
  const middle = (rising.length - 1) / 2;
  if (middle < 1 || !Number.isInteger(middle)) return [];
  const fromMiddle = rising.map((_, i) => rising[middle + Math.ceil(i / 2) * (i % 2 ? -1 : 1)]);
  return [rising, fromMiddle].map((order) => order.map((level) => level - rising[middle]));
};

/**
 * Brackets that touch each other or a photo before them. When they do not all look the same, the order counts that
 * makes the most brackets complete. It is a guess unless that order is seen twice, or only single photos are left.
 */
const splitRun = (run: Shot[], byRepeats: Shot[][], seen: Map<string, number[][]>, orders: number[][][]) => {
  const own = new Set(byRepeats.map((set) => patternKey(patternOf(set))));
  if (own.size < 2) return { sets: byRepeats, isGuess: false };
  let best = { sets: byRepeats, complete: 0, isGuess: true };
  for (const pattern of [...usualOrders(run), ...orders.map(([first]) => first)]) {
    const sets = splitByPattern(run, pattern);
    // More brackets than returning exposures: this one was taken in another order.
    if (!sets || sets.length > byRepeats.length) continue;
    const complete = sets.filter((set) => set.length === pattern.length).length;
    if (complete < best.complete || (complete === best.complete && sets.length >= best.sets.length)) continue;
    const key = patternKey(pattern);
    const others = (seen.get(key)?.length ?? 0) - byRepeats.filter((set) => patternKey(patternOf(set)) === key).length;
    const areSingles = sets.every((set) => set.length === 1 || set.length === pattern.length);
    best = { sets, complete, isGuess: complete === 0 || (complete + others < 2 && !areSingles) };
  }
  return { sets: best.sets, isGuess: best.isGuess };
};

const stepsOf = (levels: number[]) => {
  const sorted = [...levels].sort((a, b) => a - b);
  return sorted.slice(1).map((level, index) => level - sorted[index]);
};

/** From dark to bright or back, or the middle one first: cameras take a bracket in no other order. */
const isCameraOrder = (set: Shot[]) => {
  const pattern = patternOf(set);
  const steps = pattern.slice(1).map((level, index) => level - pattern[index]);
  return pattern[0] === 0 || steps.every((step) => step > 0) || steps.every((step) => step < 0);
};

/** The number that cameras end a name with. Longer ones are a time. */
const fileNumber = ({ stem }: Shot) => {
  const digits = /\d+$/.exec(stem)?.[0];
  return digits && digits.length >= 4 && digits.length <= 7 ? Number(digits.slice(-4)) : null;
};

/** Two cameras of one kind, whose photos lie in one folder: the numbers in their names are far apart. */
const isNumberJump = (a: Shot, b: Shot) => {
  const [from, to] = [fileNumber(a), fileNumber(b)];
  if (from === null || to === null) return false;
  const step = Math.abs(to - from);
  return Math.min(step, 10_000 - step) > 100;
};

/** No bracket at all (false), a doubtful one, or a good one (null). */
const judge = (set: Shot[], isPatternUsual: (set: Shot[]) => boolean): BracketDoubt | null | false => {
  if (set.length < 2) return false;
  const steps = stepsOf(set.map(({ ev }) => ev));
  const range = spread(set.map(({ ev }) => ev));
  const isByCamera =
    set.every(({ isAutoBracket }) => isAutoBracket) ||
    (set.every(({ bias }) => bias !== null) && spread(set.map(({ bias }) => bias!)) > 0.2);
  // Without a word about a bracket, automatic exposure or ISO followed the light.
  const isAutomatic =
    !isByCamera && (set.every((shot) => shot.isAutoExposure) || set.some(({ iso }) => iso !== set[0].iso));
  const isMeant = isByCamera || (set[0].stack !== null && !isAutomatic);
  // Equal exposures are a burst, small changes come from automatic exposure.
  if (range < MIN_STEP) return false;
  if (!isMeant && (set.length < 3 || Math.min(...steps) < MIN_STEP)) return false;
  if (isAutomatic) return 'autoExposure';
  if (Math.min(...steps) < SAME_EXPOSURE) return 'unevenSteps';
  if (set.some((shot, index) => index > 0 && isNumberJump(set[index - 1], shot))) return 'missingPhoto';
  // In little light the longest exposure or the widest aperture cuts a step short. The camera's own steps tell
  // whether the bracket is complete.
  const biases = set.flatMap(({ isAutoBracket, bias }) => (isAutoBracket && bias !== null ? [bias] : []));
  const wanted = biases.length === set.length && spread(biases) > 0.2 ? stepsOf(biases) : steps;
  if (spread(wanted) > EVEN_STEPS)
    return Math.max(...wanted) > 1.7 * Math.min(...wanted) ? 'missingPhoto' : 'unevenSteps';
  // Cameras take an odd number of photos, unless this one does it otherwise again and again.
  if (set.length % 2 === 0 && !isPatternUsual(set)) return set.length === 2 ? 'twoPhotos' : 'missingPhoto';
  return range < MIN_RANGE ? 'smallRange' : null;
};

const groupBy = <T>(items: T[], keyOf: (item: T) => string) => {
  const groups = new Map<string, T[]>();
  for (const item of items) {
    const key = keyOf(item);
    const group = groups.get(key);
    if (group) group.push(item);
    else groups.set(key, [item]);
  }
  return [...groups.values()];
};

/** Single photos taken one after the other with other exposures, as on a tripod by hand. */
const slowSets = (singles: Shot[], all: Shot[]) => {
  const place = new Map(all.map((shot, index) => [shot, index]));
  return splitWhere(
    singles,
    (a, b) => place.get(b) !== place.get(a)! + 1 || gapBetween(a, b) > SLOW_GAP_MS || !isSameView(a, b),
  )
    .flatMap(splitAtRepeats)
    .filter((set) => set.length > 2 && judge(set, () => false) === null);
};

/**
 * Finds exposure brackets. Virtual copies and videos must be left out before. `unread` counts the photos without
 * a capture time or exposure. That a returning exposure starts the next bracket is the idea of RapidRAW's
 * pull request 2420.
 */
export function findHdrBrackets(photos: BracketPhoto[]): { brackets: HdrBracket[]; unread: number } {
  const shots = photos.map(readShot).filter((shot) => shot !== null);
  const mergedStacks = new Set<string>();
  const stackKey = ({ folder, stack }: Shot) => `${folder}\0${stack}`;
  const found: Array<{ bracket: HdrBracket; first: Shot }> = [];

  const candidates = (originals: Shot[]) => {
    const results: { set: Shot[]; doubt: BracketDoubt | null }[] = [];
    // A stack is a border: its photos go together with no others, whatever the time between them.
    const runs = groupBy(originals, (shot) => shot.stack ?? '').flatMap((sameStack) =>
      splitWhere(
        sameStack,
        (a, b) =>
          !isSameView(a, b) || (!a.stack && (a.isAutoBracket !== b.isAutoBracket || gapBetween(a, b) > QUICK_GAP_MS)),
      ),
    );
    const seen = new Map<string, number[][]>();
    const split = runs.map((run) => ({ run, byRepeats: splitAtRepeats(run) }));
    for (const set of split.flatMap(({ byRepeats }) => byRepeats)) {
      if (set.length < 3) continue;
      const pattern = patternOf(set);
      const key = patternKey(pattern);
      const same = seen.get(key);
      if (same) same.push(pattern);
      else seen.set(key, [pattern]);
    }
    const orders = [...seen.values()].sort((a, b) => b.length - a.length).slice(0, MAX_ORDERS);
    const cut = split.map(({ run, byRepeats }) => splitRun(run, byRepeats, seen, orders));
    const counts = new Map<string, number>();
    let total = 0;
    for (const set of cut.flatMap(({ sets }) => sets)) {
      if (set.length < 2) continue;
      const key = patternKey(patternOf(set));
      counts.set(key, (counts.get(key) ?? 0) + 1);
      total += 1;
    }
    const isPatternUsual = (set: Shot[]) => {
      const count = counts.get(patternKey(patternOf(set))) ?? 0;
      return count > 1 && count * 2 > total;
    };

    const singles: Shot[] = [];
    for (const { sets, isGuess } of cut) {
      const isBracketRun = sets.some((set) => judge(set, isPatternUsual) !== false);
      for (const set of sets) {
        const verdict = judge(set, isPatternUsual);
        // One photo less at the start shifts every bracket that touches the next one.
        const isShifted = sets.length > 1 && set.length > 2 && !isCameraOrder(set);
        if (verdict !== false) results.push({ set, doubt: verdict ?? (isGuess || isShifted ? 'missingPhoto' : null) });
        else if (!isBracketRun && set.length === 1 && !set[0].stack) singles.push(set[0]);
      }
    }
    singles.sort(inOrder);
    for (const set of slowSets(singles, originals)) results.push({ set, doubt: 'slow' });
    return results;
  };

  for (const sameCamera of groupBy(shots, ({ folder, camera }) => `${folder}\0${camera}`)) {
    sameCamera.sort(inOrder);
    const made = new Set<Shot>();
    sameCamera.forEach((shot, index) => {
      for (let next = index + 1; next < sameCamera.length && sameCamera[next].time - shot.time < 1000; next++) {
        if (isMadeFrom(shot, sameCamera[next])) made.add(shot);
        if (isMadeFrom(sameCamera[next], shot)) made.add(sameCamera[next]);
      }
      if (!MERGED.test(shot.stem) || !/^(?:dng|tiff?)$/.test(shot.extension)) return;
      made.add(shot);
      if (shot.stack) mergedStacks.add(stackKey(shot));
    });

    const originals = sameCamera.filter((shot) => !made.has(shot));
    const offsets = new Set(originals.map((shot) => shot.offset));
    const hasUnknown = offsets.delete(null);
    let sets;
    if (offsets.size < 2) {
      sets = candidates(originals);
    } else {
      // Preserve each bracket with an unknown zone, without making unrelated photos use the camera clock too.
      const mixed = hasUnknown
        ? candidates(originals).filter(({ set }) => set.some((shot) => shot.offset === null))
        : [];
      const kept = new Set(mixed.flatMap(({ set }) => set));
      const timed = originals.flatMap((shot) =>
        shot.offset === null || kept.has(shot) ? [] : [{ ...shot, time: shot.time - shot.offset * 60_000 }],
      );
      sets = [...mixed, ...candidates(timed.sort(inOrder))];
    }

    for (const { set, doubt } of sets) {
      const middle = middleOf(set.map(({ ev }) => ev));
      found.push({
        first: set[0],
        bracket: {
          paths: set.map(({ path }) => path),
          stops: set.map(({ ev }) => Math.round((ev - middle) * 3) / 3),
          doubt,
          isMerged: !!set[0].stack && mergedStacks.has(stackKey(set[0])),
        },
      });
    }
  }

  found.sort(({ first: a }, { first: b }) => a.clock - b.clock || names.compare(a.path, b.path));
  return { brackets: found.map(({ bracket }) => bracket), unread: photos.length - shots.length };
}
