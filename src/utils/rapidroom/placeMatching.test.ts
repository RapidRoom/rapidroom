import { describe, expect, it } from 'vitest';
import {
  correctionFromPair,
  formatCorrection,
  guessCorrection,
  knownPoints,
  parseCorrection,
  proposePlaces,
  type KnownPoint,
  type PhotoMoment,
} from './placeMatching';

const NOON = 1_730_808_000;
const MINUTE = 60;
const HOUR = 3600;

const photo = (path: string, values: Partial<PhotoMoment>): PhotoMoment => ({
  path,
  utc: null,
  clock: null,
  here: null,
  gps: null,
  inFile: false,
  isRemoved: false,
  isAway: false,
  ...values,
});
/** A phone in Tokyo. */
const phone = (minutes: number, lat: number, lon = 139.7): KnownPoint => ({
  utc: NOON + minutes * MINUTE,
  clock: NOON + minutes * MINUTE + 9 * HOUR,
  lat,
  lon,
  alt: null,
});
const track = (minutes: number, lat: number, segment = 1, lon = 139.7): KnownPoint => ({
  utc: NOON + minutes * MINUTE,
  clock: null,
  lat,
  lon,
  alt: minutes,
  segment,
});
const OPTIONS = { longestGap: 30 * MINUTE, correction: 0, replace: false, sources: new Set<string>() };
const propose = (photos: PhotoMoment[], points: KnownPoint[], options = {}) =>
  proposePlaces(photos, knownPoints(points), { ...OPTIONS, ...options });
const at = (minutes: number) => photo('a', { utc: NOON + minutes * MINUTE });
const placeAt = (minutes: number, points: KnownPoint[], options = {}) => propose([at(minutes)], points, options)[0];

describe('the place between two points', () => {
  it('is the nearer phone photo when they are far apart in time, and on the line within ten minutes', () => {
    const far = [phone(0, 35), phone(20, 35.01)];
    expect(placeAt(8, far)).toMatchObject({ gps: { lat: 35 }, seconds: 480, isBetween: false });
    expect(placeAt(12, far)).toMatchObject({ gps: { lat: 35.01 }, seconds: 480 });
    const close = [phone(0, 35), phone(10, 35.01)];
    expect(placeAt(4, close)).toMatchObject({ seconds: 240, isBetween: true });
    expect(placeAt(4, close).gps!.lat).toBeCloseTo(35.004, 9);
    // 55 km in ten minutes: one of the two places is wrong.
    expect(placeAt(4, [phone(0, 35), phone(10, 35.5)])).toMatchObject({ gps: { lat: 35 }, isBetween: false });
  });

  it('is on the line for an hour within a track, but not from one segment to the next', () => {
    expect(placeAt(20, [track(0, 35), track(50, 35.05)]).gps).toMatchObject({ alt: 20 });
    expect(placeAt(20, [track(0, 35), track(50, 35.05)]).gps!.lat).toBeCloseTo(35.02, 9);
    expect(placeAt(20, [track(0, 35), track(50, 35.05, 2)])).toMatchObject({ gps: { lat: 35 }, isBetween: false });
    // Nor within the ten minutes that photos have: the nearer end, or none when both are too far away.
    const apart = [track(0, 35), track(10, 35.1, 2)];
    expect(placeAt(4, apart)).toMatchObject({ gps: { lat: 35 }, seconds: 240, isBetween: false });
    expect(placeAt(6, apart)).toMatchObject({ gps: { lat: 35.1 }, seconds: 240, isBetween: false });
    expect(placeAt(5, apart, { longestGap: 4 * MINUTE })).toMatchObject({ gps: null, without: 'tooFar' });
    expect(placeAt(20, [track(0, 35), track(70, 35.05)])).toMatchObject({ gps: { lat: 35 }, isBetween: false });
  });

  it('crosses the date line the short way', () => {
    const lon = (minutes: number) => placeAt(minutes, [track(0, 0, 1, 179.95), track(10, 0, 1, -179.95)]).gps!.lon;
    expect(lon(2)).toBeCloseTo(179.97, 9);
    expect(lon(8)).toBeCloseTo(-179.97, 9);
  });

  it('ends at the longest gap', () => {
    expect(placeAt(-30, [phone(0, 35)])).toMatchObject({ without: null, gps: { lat: 35 } });
    expect(placeAt(-31, [phone(0, 35)])).toMatchObject({ without: 'tooFar', gps: null, seconds: 31 * MINUTE });
    expect(placeAt(-31, [phone(0, 35)], { longestGap: 31 * MINUTE }).without).toBeNull();
    expect(placeAt(7, [phone(7, 35)], { longestGap: 0 })).toMatchObject({ gps: { lat: 35 }, seconds: 0 });
  });
});

describe('places too far apart for one moment', () => {
  const noZone = (minutes: number) => photo('a', { clock: NOON + minutes * MINUTE + 9 * HOUR });
  /** Honolulu, 19 hours after Tokyo: the phone shows the same local time again. */
  const honolulu = (minutes: number): KnownPoint => ({
    ...phone(minutes, 21.3, -157.9),
    utc: NOON + minutes * MINUTE + 19 * HOUR,
  });
  const unsure = (photos: PhotoMoment[], points: KnownPoint[], options = {}) =>
    propose(photos, points, options).map(({ isUnsure }) => isUnsure);

  it('makes the place unsure before and after a flight when the camera recorded no zone', () => {
    const points = [phone(0, 35.6), honolulu(12), honolulu(50)];
    expect(propose([noZone(2)], points)[0]).toMatchObject({ without: null, gps: { lat: 35.6 }, isUnsure: true });
    // Both ends of the longest gap count; one place alone is no doubt.
    expect(unsure([-18, -19, 30, 31, 55].map(noZone), points)).toEqual([true, false, true, false, false]);
    expect(unsure([noZone(55)], points, { longestGap: 55 * MINUTE })).toEqual([true]);
    // With a zone, the moments are 19 hours apart.
    expect(unsure([at(2), at(12 + 19 * 60)], points)).toEqual([false, false]);
  });

  it('lets two people be 100 km apart, and a plane cover 15 km a minute', () => {
    // 0.01 degrees of latitude are 1.112 km.
    const north = (km: number) => 35 + km / 111.195;
    for (const point of [phone, track]) {
      expect(placeAt(0, [point(0, 35), point(0, north(99))]).isUnsure).toBe(false);
      expect(placeAt(0, [point(0, 35), point(0, north(101))]).isUnsure).toBe(true);
      expect(placeAt(5, [point(0, 35), point(20, north(399))]).isUnsure).toBe(false);
      expect(placeAt(5, [point(0, 35), point(20, north(401))]).isUnsure).toBe(true);
    }
  });

  it('finds the two tracks of people in different countries, whatever lies between', () => {
    const here = Array.from({ length: 60 }, (_, minute) => track(minute, 35));
    const there = Array.from({ length: 10 }, (_, minute) => track(minute + 40.5, 48, 2, 11.6));
    expect(unsure([at(5), at(20), at(45)], [...here, ...there])).toEqual([false, true, true]);
  });
});

describe('the time of a photo', () => {
  const clock = NOON + 9 * HOUR;
  it('is compared as a moment, as a local time, or in the zone of this computer', () => {
    const points = [phone(0, 35)];
    // Never set to the new country, but the camera recorded its zone: still the right moment.
    const home = photo('a', { utc: NOON, clock: NOON - 10 * HOUR, here: NOON });
    expect(propose([home], points)[0]).toMatchObject({ basis: 'exact', seconds: 0 });
    const noZone = photo('a', { clock, here: clock + 10 * HOUR });
    expect(propose([noZone], points)[0]).toMatchObject({ basis: 'sameClock', seconds: 0 });
    expect(propose([{ ...noZone, here: NOON }], [track(0, 35)])[0]).toMatchObject({
      basis: 'thisComputer',
      seconds: 0,
    });
    expect(propose([photo('a', {})], points)[0].without).toBe('noTime');
  });

  it('is moved by the correction', () => {
    const late = photo('a', { clock: clock - 19 * HOUR });
    expect(propose([late], [phone(0, 35)])[0].without).toBe('tooFar');
    expect(propose([late], [phone(0, 35)], { correction: 19 * HOUR })[0]).toMatchObject({ seconds: 0, without: null });
  });

  it('gives the correction from two photos of the same moment', () => {
    const phoneShot = photo('p', { utc: NOON, clock });
    const known = knownPoints([phone(0, 35)]);
    expect(correctionFromPair(photo('c', { utc: NOON - 72, clock: 5 }), phoneShot, known)).toBe(72);
    expect(correctionFromPair(photo('c', { clock: clock + HOUR }), phoneShot, known)).toBe(-HOUR);
    expect(correctionFromPair(photo('c', { clock }), photo('p', { utc: NOON }), known)).toBeNull();
  });

  it('gives no correction between a moment and a local time', () => {
    // Other phone photos have a moment, so the camera's moment is what gets corrected. This one has none.
    const camera = photo('c', { utc: NOON, clock: clock - 19 * HOUR });
    const old = photo('p', { clock });
    expect(correctionFromPair(camera, old, knownPoints([phone(0, 35)]))).toBeNull();
    const clocksOnly = knownPoints([{ ...phone(0, 35), utc: null }]);
    expect(correctionFromPair(camera, old, clocksOnly)).toBe(19 * HOUR);
  });
});

it('keeps places, and never changes a photo that the places come from', () => {
  const gps = { lat: 1, lon: 2 };
  const photos = [
    photo('placed', { utc: NOON, gps }),
    photo('phone', { utc: NOON, gps, inFile: true }),
    photo('away', { isAway: true }),
  ];
  const reasons = (options = {}) =>
    propose(photos, [phone(0, 35)], { sources: new Set(['phone']), ...options }).map(({ without }) => without);
  expect(reasons()).toEqual(['hasPlace', 'isKnownPoint', 'isAway']);
  expect(reasons({ replace: true })).toEqual([null, 'isKnownPoint', 'isAway']);
});

it('gives a place back that was removed on purpose, and replaces one in the file, only with "replace"', () => {
  const photos = [
    photo('linked', { utc: NOON, gps: { lat: 1, lon: 2 }, inFile: true }),
    photo('home', { utc: NOON, isRemoved: true }),
  ];
  const reasons = (options = {}) => propose(photos, [track(0, 35)], options).map(({ without }) => without);
  expect(reasons()).toEqual(['hasPlace', 'isRemoved']);
  expect(reasons({ replace: true })).toEqual([null, null]);
});

describe('a guess of the clock', () => {
  // Five days, with photos at other hours each day; the camera follows a few minutes later.
  const hours = [9, 10.2, 11.7, 13.1, 15.4, 16, 18.3];
  const days = [0, 1, 2, 3, 4];
  const moments = days.flatMap((day) => hours.map((hour) => NOON + (day * 24 + hour + (day % 3) * 0.7) * HOUR));
  const known = knownPoints(moments.map((utc) => ({ utc, clock: null, lat: 35, lon: 139 })));
  const camera = (wrong: number, from = moments) =>
    from.map((utc, index) => photo(String(index), { utc: utc + 240 - wrong }));

  it('is offered for a clock that is hours wrong, and never for one that fits', () => {
    expect(guessCorrection(camera(14 * HOUR), known, 30 * MINUTE)).toBe(14 * HOUR);
    expect(guessCorrection(camera(0), known, 30 * MINUTE)).toBeNull();
  });
  it('is not offered when two hours more fit almost as well, or when some photos fit now', () => {
    // A phone photo at every full hour from morning to night.
    const hourly = days.flatMap((day) => Array.from({ length: 12 }, (_, hour) => NOON + (day * 24 + hour) * HOUR));
    const everyHour = knownPoints(hourly.map((utc) => ({ utc, clock: null, lat: 35, lon: 139 })));
    expect(guessCorrection(camera(12 * HOUR, hourly), everyHour, 30 * MINUTE)).toBeNull();

    const late = camera(14 * HOUR);
    const fitting = late.slice(0, 12).map(({ utc }) => ({ utc, clock: null, lat: 35, lon: 139 }));
    const some = knownPoints([...known.utc.points, ...fitting]);
    expect(guessCorrection(late, some, 30 * MINUTE)).toBeNull();
  });
  it('is not offered from two days, or without photos', () => {
    const two = moments.slice(0, 2 * hours.length);
    expect(guessCorrection(camera(14 * HOUR, two), known, 30 * MINUTE)).toBeNull();
    expect(guessCorrection([], known, 30 * MINUTE)).toBeNull();
  });
});

it('reads and writes corrections', () => {
  const cases: [string, number | null][] = [
    ['', 0],
    ['+9', 9 * HOUR],
    ['-19:30', -19.5 * HOUR],
    ['−0:05', -5 * MINUTE],
    [' 1:02:03 ', HOUR + 123],
    ['-0', 0],
    ['9:75', null],
    ['9h', null],
    ['1.5', null],
  ];
  for (const [text, seconds] of cases) expect(parseCorrection(text), text).toBe(seconds);
  expect([0, -19.5 * HOUR, 72].map(formatCorrection)).toEqual(['+0:00', '−19:30', '+0:01:12']);
  expect(parseCorrection(formatCorrection(-72))).toBe(-72);
  // A camera whose battery was empty starts years ago.
  const years = 7 * 365 * 24 * HOUR + 61;
  expect(parseCorrection(formatCorrection(years))).toBe(years);
});

it('places 2,000 photos on 100,000 track points at once', () => {
  const points = Array.from({ length: 100_000 }, (_, second) => track(second / 60, 35 + second * 1e-6));
  const photos = Array.from({ length: 2000 }, (_, index) => photo(String(index), { utc: NOON + index * 50 + 0.5 }));
  const start = performance.now();
  const proposals = propose(photos, points);
  expect(proposals.every(({ without }) => without === null)).toBe(true);
  expect(performance.now() - start).toBeLessThan(3000);
});
