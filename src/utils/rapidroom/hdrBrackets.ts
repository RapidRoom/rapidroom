import type { StackMember } from '../../types/library';

/** Why a bracket is listed but not ticked. */
export type BracketDoubt = 'missingPhoto' | 'twoPhotos' | 'unevenSteps' | 'smallRange' | 'slow';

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
  /** Milliseconds on the camera's clock. */
  time: number;
  isToTheSecond: boolean;
  seconds: number;
  /** Shutter time, ISO and aperture together, in stops. */
  ev: number;
  /** The camera's exposure compensation. */
  bias: number | null;
  isAutoBracket: boolean;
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

const MERGED = /[_-]hdr(?:[_-]\d+)?$/i;
const DEVELOPED = /^(?:jpe?g|heic|heif|hif)$/;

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
    seconds,
    ev: Math.log2((seconds * iso) / (aperture * aperture)),
    bias: number(exif.ExposureBiasValue),
    isAutoBracket: mode === '2' || mode.includes('bracket'),
    focal: positive(exif.FocalLength),
    frame: isPortrait ? 'portrait' : 'landscape',
    camera: [exif.Make, exif.Model, exif.SerialNumber ?? exif.BodySerialNumber].map(text).join('|'),
    stack: stack?.id ?? null,
  };
};

/** The JPEG beside a RAW, and files that were made from another photo: they carry its time and exposure. */
const isMadeFrom = (shot: Shot, source: Shot) => {
  if (shot === source || Math.abs(shot.time - source.time) >= 1000) return false;
  if (Math.abs(shot.ev - source.ev) > 0.05) return false;
  if (shot.stem.toLowerCase() === source.stem.toLowerCase())
    return DEVELOPED.test(shot.extension) && !DEVELOPED.test(source.extension);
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

/** The order in which this camera takes its brackets, when it is seen at least twice. */
const usualPattern = (sets: Shot[][]) => {
  const counts = new Map<string, { pattern: number[]; count: number }>();
  for (const set of sets) {
    if (set.length < 3) continue;
    const pattern = patternOf(set);
    const key = pattern.map((level) => level.toFixed(2)).join(' ');
    counts.set(key, { pattern, count: (counts.get(key)?.count ?? 0) + 1 });
  }
  const [best] = [...counts.values()].sort((a, b) => b.count - a.count || b.pattern.length - a.pattern.length);
  return best && best.count > 1 ? best.pattern : null;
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

const stepsOf = (set: Shot[]) => {
  const sorted = set.map(({ ev }) => ev).sort((a, b) => a - b);
  return sorted.slice(1).map((ev, index) => ev - sorted[index]);
};

/** No bracket at all (false), a doubtful one, or a good one (null). */
const judge = (set: Shot[], isSizeUsual: (size: number) => boolean): BracketDoubt | null | false => {
  if (set.length < 2) return false;
  const steps = stepsOf(set);
  const range = spread(set.map(({ ev }) => ev));
  const isByCamera =
    set.every(({ isAutoBracket }) => isAutoBracket) ||
    (set.every(({ bias }) => bias !== null) && spread(set.map(({ bias }) => bias!)) > 0.2);
  const isMeant = isByCamera || set[0].stack !== null;
  // Equal exposures are a burst, small changes come from automatic exposure.
  if (range < MIN_STEP) return false;
  if (!isMeant && (set.length < 3 || Math.min(...steps) < MIN_STEP)) return false;
  if (Math.min(...steps) < SAME_EXPOSURE) return 'unevenSteps';
  if (spread(steps) > EVEN_STEPS) return Math.max(...steps) > 1.7 * Math.min(...steps) ? 'missingPhoto' : 'unevenSteps';
  // Cameras take an odd number of photos, unless this one does it otherwise again and again.
  if (set.length % 2 === 0 && !isSizeUsual(set.length)) return set.length === 2 ? 'twoPhotos' : 'missingPhoto';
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
    // A stack is a border: its photos go together with no others, whatever the time between them.
    const runs = groupBy(originals, (shot) => shot.stack ?? '').flatMap((sameStack) =>
      splitWhere(sameStack, (a, b) => !isSameView(a, b) || (!a.stack && gapBetween(a, b) > QUICK_GAP_MS)),
    );
    const pattern = usualPattern(runs.flatMap(splitAtRepeats));
    const cut = runs.map((run) => {
      const byPattern = pattern && run.length > 1 ? splitByPattern(run, pattern) : null;
      const sets = byPattern ?? splitAtRepeats(run);
      // Without a usual order, brackets that touch each other must all look the same.
      const isGuess = !byPattern && new Set(sets.map((set) => patternOf(set).join(' '))).size > 1;
      return { sets, isGuess };
    });
    const sizes = cut.flatMap(({ sets }) => sets.filter((set) => set.length > 1).map((set) => set.length));
    const isSizeUsual = (size: number) => {
      const count = sizes.filter((other) => other === size).length;
      return count > 1 && count * 2 > sizes.length;
    };

    const add = (set: Shot[], doubt: BracketDoubt | null) => {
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
    };
    const singles: Shot[] = [];
    for (const { sets, isGuess } of cut) {
      const isBracketRun = sets.some((set) => judge(set, isSizeUsual) !== false);
      for (const set of sets) {
        const verdict = judge(set, isSizeUsual);
        if (verdict !== false) add(set, verdict ?? (isGuess ? 'missingPhoto' : null));
        else if (!isBracketRun && set.length === 1 && !set[0].stack) singles.push(set[0]);
      }
    }
    singles.sort(inOrder);
    for (const set of slowSets(singles, originals)) add(set, 'slow');
  }

  found.sort((a, b) => inOrder(a.first, b.first));
  return { brackets: found.map(({ bracket }) => bracket), unread: photos.length - shots.length };
}
