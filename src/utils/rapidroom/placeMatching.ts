import type { Coordinates } from './parseLocation';

// Which place a photo gets from points with a time (#1225). Times are seconds since 1970; a `clock`
// time is what a camera's clock showed, without knowing its time zone.

export interface PhotoMoment {
  path: string;
  utc: number | null;
  clock: number | null;
  /** The moment if the clock was set to the time zone of this computer. */
  here: number | null;
  gps: Coordinates | null;
  /** The file itself has a place. */
  inFile: boolean;
  /** The user took the place away. */
  isRemoved: boolean;
  isAway: boolean;
}

export interface KnownPoint extends Coordinates {
  utc: number | null;
  clock: number | null;
  /** Of a GPX track; photos have none. */
  segment?: number;
}

/** What a photo's time was compared with, and so what was assumed. */
type TimeBasis =
  /** Both moments are known. */
  | 'exact'
  /** The camera's clock showed the same local time as the phone's. */
  | 'sameClock'
  /** The camera's clock was set to the time zone of this computer. */
  | 'thisComputer';

export interface Proposal {
  path: string;
  /** What keeps the photo from a place; null if it gets one. */
  without: 'hasPlace' | 'isKnownPoint' | 'isRemoved' | 'noTime' | 'tooFar' | 'isAway' | null;
  gps: Coordinates | null;
  /** To the nearest known point. */
  seconds: number | null;
  /** On the line between two points, and not at one of them. */
  isBetween: boolean;
  /** Known points near in time are too far apart to belong to one moment, so only the user can tell. */
  isUnsure: boolean;
  basis: TimeBasis | null;
}

// Measured with 39 public tracks (walks and some rides) and phone photos at random times on them. The
// line between two points is the better guess while someone is on the way. But people take several
// photos where they stop, so between photos that are further apart the nearer one is better.
const LINE_BETWEEN_PHOTOS = 10 * 60;
const LINE_IN_A_TRACK = 60 * 60;
const LINE_METRES = 20_000;

// Two people with phones are rarely 100 km apart, and a plane covers about 15 km a minute. Places
// further apart than both together are not from one moment: the same local time before and after a
// flight, the track of someone else, or a wrong place.
const APART_METRES = 100_000;
const FLIGHT_METRES_PER_SECOND = 250;

const EARTH_RADIUS = 6_371_008.8;

const metresBetween = (a: Coordinates, b: Coordinates) => {
  const rad = Math.PI / 180;
  const half = (degrees: number) => Math.sin((degrees * rad) / 2) ** 2;
  const h = half(b.lat - a.lat) + Math.cos(a.lat * rad) * Math.cos(b.lat * rad) * half(b.lon - a.lon);
  return 2 * EARTH_RADIUS * Math.asin(Math.min(1, Math.sqrt(h)));
};

interface Timeline {
  times: number[];
  points: KnownPoint[];
  /** From one point to the next, further than anyone gets in that time. */
  jumps: { from: number[]; to: number[] };
}

export interface KnownPoints {
  utc: Timeline;
  clock: Timeline;
}

const timeline = (points: KnownPoint[], key: 'utc' | 'clock'): Timeline => {
  const sorted = points.filter((point) => point[key] !== null).sort((a, b) => a[key]! - b[key]!);
  const times = sorted.map((point) => point[key]!);
  const jumps: Timeline['jumps'] = { from: [], to: [] };
  for (let next = 1; next < sorted.length; next += 1) {
    const [from, to] = [times[next - 1], times[next]];
    if (metresBetween(sorted[next - 1], sorted[next]) > APART_METRES + FLIGHT_METRES_PER_SECOND * (to - from)) {
      jumps.from.push(from);
      jumps.to.push(to);
    }
  }
  return { times, points: sorted, jumps };
};

export const knownPoints = (points: KnownPoint[]): KnownPoints => ({
  utc: timeline(points, 'utc'),
  clock: timeline(points, 'clock'),
});

/** The index of the first time after `time`, or from `time` on. */
const firstAfter = (times: number[], time: number, isIncluded = false) => {
  let low = 0;
  let high = times.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (times[middle] < time || (times[middle] === time && !isIncluded)) low = middle + 1;
    else high = middle;
  }
  return low;
};

/** Points from both ends of a jump are near enough in time. */
const hasJump = ({ jumps }: Timeline, time: number, longestGap: number) =>
  jumps.to[firstAfter(jumps.from, time - longestGap, true)] <= time + longestGap;

const gapAt = ({ times }: Timeline, time: number) => {
  const next = firstAfter(times, time);
  return Math.min(next > 0 ? time - times[next - 1] : Infinity, next < times.length ? times[next] - time : Infinity);
};

/** Of the photo, before the correction. */
const comparedTime = (photo: PhotoMoment, known: KnownPoints) => {
  const hasMoments = known.utc.times.length > 0;
  const hasClocks = known.clock.times.length > 0;
  if (photo.utc !== null && hasMoments) return { time: photo.utc, line: known.utc, basis: 'exact' as const };
  if (photo.clock !== null && hasClocks) return { time: photo.clock, line: known.clock, basis: 'sameClock' as const };
  if (photo.here !== null && hasMoments) return { time: photo.here, line: known.utc, basis: 'thisComputer' as const };
  return null;
};

const coordinates = ({ lat, lon, alt }: Coordinates): Coordinates => ({ lat, lon, alt: alt ?? null });

const onTheLine = (a: KnownPoint, b: KnownPoint, share: number): Coordinates => {
  const between = (from: number, to: number) => from + (to - from) * share;
  // Across the date line, from 179° to −179°.
  const around = Math.abs(b.lon - a.lon) > 180 ? Math.sign(a.lon - b.lon) * 360 : 0;
  const lon = between(a.lon, b.lon + around);
  return {
    lat: between(a.lat, b.lat),
    lon: lon > 180 ? lon - 360 : lon < -180 ? lon + 360 : lon,
    alt: a.alt != null && b.alt != null ? between(a.alt, b.alt) : null,
  };
};

const placeAt = ({ times, points }: Timeline, time: number) => {
  const next = firstAfter(times, time);
  const [a, b] = [points[next - 1], points[next]];
  if (!a && !b) return null;
  const before = a ? time - times[next - 1] : Infinity;
  const after = b ? times[next] - time : Infinity;
  if (a && b && before > 0) {
    const longest = a.segment === undefined ? LINE_BETWEEN_PHOTOS : LINE_IN_A_TRACK;
    // Nobody knows the way from one track, or part of a track, to the next.
    if (a.segment === b.segment && before + after <= longest && metresBetween(a, b) <= LINE_METRES)
      return { gps: onTheLine(a, b, before / (before + after)), isBetween: true };
  }
  return { gps: coordinates(before <= after ? a : b), isBetween: false };
};

export interface MatchOptions {
  /** Longest time to the nearest known point, in seconds. */
  longestGap: number;
  /** Added to the time of the photos, in seconds. */
  correction: number;
  replace: boolean;
  /** Photos that the places come from. They always keep their own. */
  sources: Set<string>;
}

/** Why a photo keeps what it has, whatever its time is. */
export const reasonToKeep = (
  photo: PhotoMoment,
  { replace, sources }: Pick<MatchOptions, 'replace' | 'sources'>,
): Proposal['without'] => {
  if (photo.isAway) return 'isAway';
  if (sources.has(photo.path)) return 'isKnownPoint';
  if (replace) return null;
  // Someone who took a place away, such as that of their home, does not want it back from a neighbour.
  return photo.gps ? 'hasPlace' : photo.isRemoved ? 'isRemoved' : null;
};

export const proposePlaces = (
  photos: PhotoMoment[],
  known: KnownPoints,
  { longestGap, correction, replace, sources }: MatchOptions,
): Proposal[] =>
  photos.map((photo) => {
    const proposal: Proposal = {
      path: photo.path,
      without: null,
      gps: null,
      seconds: null,
      isBetween: false,
      isUnsure: false,
      basis: null,
    };
    const without = reasonToKeep(photo, { replace, sources });
    if (without) return { ...proposal, without };
    const compared = comparedTime(photo, known);
    if (!compared) return { ...proposal, without: 'noTime' };
    const { line, basis } = compared;
    const time = compared.time + correction;
    const seconds = gapAt(line, time);
    const place = seconds <= longestGap ? placeAt(line, time) : null;
    if (!place) return { ...proposal, seconds, basis, without: 'tooFar' };
    return { ...proposal, seconds, basis, ...place, isUnsure: hasJump(line, time, longestGap) };
  });

/**
 * What to add to the camera's time, from two photos of the same moment. It corrects the time that the
 * camera photo is compared with, so null if the phone photo has no such time.
 */
export const correctionFromPair = (camera: PhotoMoment, phone: PhotoMoment, known: KnownPoints): number | null => {
  const compared = comparedTime(camera, known);
  if (!compared) return null;
  const same = compared.line === known.utc ? phone.utc : phone.clock;
  return same === null ? null : same - compared.time;
};

const HOUR = 3600;
const QUARTER = HOUR / 4;
const DAY = 24 * HOUR;

// A guess from a short trip was wrong about half the time. Under these conditions it was wrong in one
// of twenty, and never offered when the clock was right.
const GUESS_FROM_DAYS = 3;
const FITS_NOW_AT_MOST = 0.2;
const WOULD_FIT_AT_LEAST = 0.4;
const AHEAD_BY = 0.15;

/**
 * A correction that puts many more photos near a known point. Only when few are now, and no other
 * hour comes close; otherwise null, and only the user can tell.
 */
export const guessCorrection = (photos: PhotoMoment[], known: KnownPoints, longestGap: number): number | null => {
  const compared = photos.flatMap((photo) => comparedTime(photo, known) ?? []);
  if (new Set(compared.map(({ time }) => Math.floor(time / DAY))).size < GUESS_FROM_DAYS) return null;
  const steps = [];
  for (let correction = -DAY; correction <= DAY; correction += QUARTER) {
    let near = 0;
    let cost = 0;
    for (const { time, line } of compared) {
      const gap = gapAt(line, time + correction);
      if (gap <= longestGap) near += 1;
      cost += Math.min(gap / longestGap, 1);
    }
    steps.push({ correction, share: near / compared.length, cost: cost / compared.length });
  }
  const now = steps.find(({ correction }) => correction === 0)!;
  const best = steps.reduce((a, b) =>
    b.cost < a.cost || (b.cost === a.cost && Math.abs(b.correction) < Math.abs(a.correction)) ? b : a,
  );
  const other = Math.min(
    ...steps.filter(({ correction }) => Math.abs(correction - best.correction) > HOUR).map(({ cost }) => cost),
  );
  const isClear =
    now.share <= FITS_NOW_AT_MOST && best.share >= WOULD_FIT_AT_LEAST && other - best.cost >= AHEAD_BY - 1e-9;
  return isClear && best.correction !== 0 ? best.correction : null;
};

/** `+9`, `-19:30` or `0:00:12`, in seconds. Null for anything else. */
export const parseCorrection = (text: string): number | null => {
  const [, sign, hours, minutes = '0', seconds = '0'] =
    /^\s*([+\-−–]?)\s*(\d{1,6})(?::([0-5]?\d))?(?::([0-5]?\d))?\s*$/.exec(text) ?? [];
  if (hours === undefined) return text.trim() === '' ? 0 : null;
  const total = Number(hours) * HOUR + Number(minutes) * 60 + Number(seconds);
  return sign && sign !== '+' ? -total || 0 : total;
};

export const formatCorrection = (seconds: number) => {
  const total = Math.abs(seconds);
  const two = (value: number) => String(value).padStart(2, '0');
  const rest = total % 60;
  const text = `${Math.floor(total / HOUR)}:${two(Math.floor((total % HOUR) / 60))}${rest ? `:${two(rest)}` : ''}`;
  return `${seconds < 0 ? '−' : '+'}${text}`;
};
