import { expect, it } from 'vitest';
import { findHdrBrackets, type BracketPhoto } from './hdrBrackets';

type Extra = Record<string, string>;
let counter = 0;
const clock = (ms: number) => new Date(Date.UTC(2026, 9, 10, 12, 0, 0) + ms).toISOString();

/** `at` in seconds; `level` in stops, by shutter time from 1/100 s. */
const photo = (at: number, level: number, extra: Partial<Extra> = {}, name?: string): BracketPhoto => {
  const time = clock(Math.round(at * 1000));
  return {
    path: `/day/${name ?? `DSC${String(++counter).padStart(5, '0')}.ARW`}`,
    exif: {
      Make: 'SONY',
      Model: 'ILCE-7CM2',
      DateTimeOriginal: `${time.slice(0, 10)} ${time.slice(11, 19)}`,
      SubSecTimeOriginal: time.slice(20, 23),
      ExposureTime: `1/${100 / 2 ** level}`,
      FNumber: 'f/8',
      PhotographicSensitivity: '100',
      ExposureBiasValue: `${level} EV`,
      ExposureMode: '2',
      FocalLength: '24 mm',
      Orientation: '1',
      ...extra,
    } as Record<string, string>,
  };
};
const bracket = (at: number, levels: number[], extra?: Partial<Extra>, step = 0.2) =>
  levels.map((level, index) => photo(at + index * step, level, extra));
const manual = { ExposureBiasValue: '0', ExposureMode: '1' };
const find = (photos: BracketPhoto[]) => findHdrBrackets(photos).brackets;
const show = (photos: BracketPhoto[]) =>
  find(photos).map(({ paths, doubt }) => `${paths.map((path) => photos.findIndex((p) => p.path === path))} ${doubt}`);

it('finds brackets of 3, 5 and 7 photos, in any order of the files', () => {
  const photos = [
    ...bracket(0, [0, -2, 2]),
    ...bracket(20, [0, -1, 1, -2, 2]),
    ...bracket(40, [-3, -2, -1, 0, 1, 2, 3]),
  ];
  const found = find([...photos].reverse());
  expect(found.map(({ paths }) => paths)).toEqual([
    photos.slice(0, 3).map(({ path }) => path),
    photos.slice(3, 8).map(({ path }) => path),
    photos.slice(8).map(({ path }) => path),
  ]);
  expect(found.map(({ stops }) => stops)).toEqual([
    [0, -2, 2],
    [0, -1, 1, -2, 2],
    [-3, -2, -1, 0, 1, 2, 3],
  ]);
  expect(found.every(({ doubt, isMerged }) => doubt === null && !isMerged)).toBe(true);
});

it('uses real elapsed time in the repeated hour only when the whole bracket has offsets', () => {
  const earlier = { OffsetTimeOriginal: '-04:00' };
  const later = { OffsetTimeOriginal: '-05:00' };
  const first = photo(0, 0, earlier);
  const second = photo(1, -2, earlier);
  const third = photo(2, 2, later);
  expect(show([first, second, third])).toEqual(['0,1 twoPhotos']);
  expect(show([first, photo(1, -2), third])).toEqual(['0,1,2 null']);
  expect(show([photo(0, 0), second, third])).toEqual(['0,1,2 null']);
  expect(show([first, second, third, photo(600, 0)])).toEqual(['0,1 twoPhotos']);
  expect(show([first, second, third, ...bracket(60, [0, -2, 2])])).toEqual(['0,1 twoPhotos', '3,4,5 null']);
});

it('keeps a burst in capture order when the clock changes during it', () => {
  const before = photo(3599, 0, { OffsetTimeOriginal: '-04:00' });
  const after = bracket(0, [-2, 2], { OffsetTimeOriginal: '-05:00' });
  expect(show([...after, before])).toEqual(['2,0,1 null']);
});

it('reads the exposures of the public example brackets', () => {
  const shutter = (at: number, seconds: string, bias: string) =>
    photo(at, 0, { ExposureTime: seconds, ExposureBiasValue: bias, PhotographicSensitivity: '400' });
  const iso = (at: number, value: string, bias: string) =>
    photo(at, 0, { ExposureTime: '1/125', ExposureBiasValue: bias, PhotographicSensitivity: value });
  const photos = [
    shutter(0, '0.5', '-1'),
    shutter(1.1, '1/8', '-3'),
    shutter(1.9, '2', '1'),
    iso(60, '400', '-0.7'),
    iso(60.2, '200', '-1.7'),
    iso(60.4, '800', '0.3'),
  ];
  expect(show(photos)).toEqual(['0,1,2 null', '3,4,5 null']);
});

it('separates brackets that follow each other at once, also when the light changes', () => {
  const brighter = bracket(0.6, [0, -2, 2]).map(({ path, exif }) => ({
    path,
    exif: { ...exif!, PhotographicSensitivity: '125' },
  }));
  expect(show([...bracket(0, [0, -2, 2]), ...brighter, ...bracket(1.2, [0, -2, 2])])).toEqual([
    '0,1,2 null',
    '3,4,5 null',
    '6,7,8 null',
  ]);
});

it('never groups bursts, single photos and small changes of automatic exposure', () => {
  const auto = { ExposureMode: '0', ExposureBiasValue: '0' };
  expect(show(bracket(0, [0, 0, 0, 0, 0], auto, 0.1))).toEqual([]);
  expect(show(bracket(0, [0, 0, 0, 0], {}, 0.1))).toEqual([]);
  expect(show(bracket(0, [0, 0.33, 0.66, 1, 1.33], auto, 0.1))).toEqual([]);
  expect(show([photo(0, 0, auto), photo(1, 2, auto)])).toEqual([]);
  expect(show([photo(0, 0), photo(30, -2), photo(60, 2)])).toEqual([]);
});

it('keeps one missing photo from shifting the brackets after it', () => {
  const photos = [0, 0.6, 1.2, 1.8].flatMap((at) => bracket(at, [0, -2, 2]));
  // The first photo of the second bracket.
  photos.splice(3, 1);
  expect(show(photos)).toEqual(['0,1,2 null', '3,4 twoPhotos', '5,6,7 null', '8,9,10 null']);
});

it('leaves out a photo taken right before a bracket', () => {
  const noMode = { ExposureMode: '0' };
  const photos = [photo(0, 0, noMode), ...bracket(0.5, [-4, -2, 0, 2, 4]), photo(2, 0, noMode)];
  expect(show(photos)).toEqual(['1,2,3,4,5 null']);
  // Without a word from the camera, only the order tells.
  expect(show([photo(0, 0, noMode), ...bracket(0.5, [-4, -2, 0, 2, 4], noMode)])).toEqual(['1,2,3,4,5 null']);
});

it('keeps a bracket whole that was taken in another order than most', () => {
  const seven = [-3, -2, -1, 0, 1, 2, 3];
  expect(show([...bracket(0, seven), ...bracket(20, seven), ...bracket(40, [0, -2, 2])])).toEqual([
    '0,1,2,3,4,5,6 null',
    '7,8,9,10,11,12,13 null',
    '14,15,16 null',
  ]);
});

it('doubts brackets that touch when it cannot tell where one of them ends', () => {
  expect(show([photo(0, 0), photo(0.2, -2), photo(0.4, 2), photo(0.6, -2), photo(0.8, 2)])).toEqual([
    '0,1,2 missingPhoto',
    '3,4 twoPhotos',
  ]);
});

it('doubts a bracket with a gap, with two photos, with an even number and with a small range', () => {
  expect(show(bracket(0, [0, -1, 1, 3]))).toEqual(['0,1,2,3 missingPhoto']);
  expect(show(bracket(0, [0, -2]))).toEqual(['0,1 twoPhotos']);
  expect(show(bracket(0, [0, -1, 1, -2]))).toEqual(['0,1,2,3 missingPhoto']);
  expect(show(bracket(0, [0, -0.33, 0.33]))).toEqual(['0,1,2 smallRange']);
});

it('takes an even number as normal when most brackets have it', () => {
  expect(show([...bracket(0, [0, -2]), ...bracket(20, [0, -2]), ...bracket(40, [0, -2])])).toEqual([
    '0,1 null',
    '2,3 null',
    '4,5 null',
  ]);
});

it('lists photos exposed by hand on a tripod, in doubt when they took long', () => {
  expect(show(bracket(0, [-2, 0, 2], manual, 1))).toEqual(['0,1,2 null']);
  expect(show(bracket(0, [-2, 0, 2], manual, 6))).toEqual(['0,1,2 slow']);
  expect(show(bracket(0, [-2, 0, 2], manual, 30))).toEqual([]);
});

it('waits for long exposures and for the dark ones after them', () => {
  const long = (at: number, seconds: number) =>
    photo(at, 0, { ExposureTime: String(seconds), ExposureBiasValue: String(Math.log2(seconds / 8)) });
  expect(show([long(0, 8), long(17, 2), long(22, 30)])).toEqual(['0,1,2 null']);
});

it('works without fractions of a second and with other bodies in the same folder', () => {
  const coarse = { SubSecTimeOriginal: '' };
  const first = bracket(0, [0, -2, 2], coarse, 0.3);
  const second = bracket(0.1, [0, -2, 2], { ...coarse, SerialNumber: '2' }, 0.3);
  expect(show([...first, ...second])).toEqual(['0,1,2 null', '3,4,5 null']);
});

it('starts anew when the camera is turned or zoomed', () => {
  const turned = { Orientation: '8' };
  expect(
    show([
      photo(0, 0),
      photo(0.2, -2),
      photo(0.4, 2),
      ...bracket(0.6, [0, -2, 2], turned),
      photo(1.4, -4, { FocalLength: '60 mm' }),
    ]),
  ).toEqual(['0,1,2 null', '3,4,5 null']);
});

it('leaves out the JPEG beside a RAW and files made from a photo', () => {
  const raws = bracket(0, [0, -2, 2]);
  const made = raws.flatMap(({ path, exif }) => [
    { path: path.replace('.ARW', '.JPG'), exif },
    { path: path.replace('.ARW', '.dng'), exif },
    { path: path.replace('.ARW', '_denoised.dng'), exif },
  ]);
  const jpegs = bracket(30, [0, -2, 2]).map(({ path, exif }) => ({ path: path.replace('.ARW', '.JPG'), exif }));
  const photos = [...made, ...raws, ...jpegs];
  expect(show(photos)).toEqual(['9,10,11 null', '12,13,14 null']);
});

it('takes a stack as a border and tells when its result is there', () => {
  const inStack = (id: string, photos: BracketPhoto[]) =>
    photos.map((entry, position) => ({ ...entry, stack: { id, position } }));
  const [first] = bracket(0, [0]);
  const sources = [first, ...bracket(20, [-2, 2])];
  const result = { path: first.path.replace('.ARW', '_Hdr.dng'), exif: first.exif };
  const photos = [...inStack('a', [result, ...sources]), ...inStack('b', bracket(0.4, [0, -2, 2]))];
  expect(show(photos)).toEqual(['1,2,3 null', '4,5,6 null']);
  expect(find(photos).map(({ isMerged }) => isMerged)).toEqual([true, false]);
  // A stacked burst is no bracket.
  expect(show(inStack('c', bracket(0, [0, 0, 0], manual)))).toEqual([]);
});

it('counts the photos without a date or an exposure', () => {
  const { brackets, unread } = findHdrBrackets([
    ...bracket(0, [0, -2, 2]),
    { path: '/day/scan.tif', exif: {} },
    { path: '/day/new.ARW' },
  ]);
  expect([brackets.length, unread]).toEqual([1, 2]);
});

it('doubts exposures that automatic exposure or ISO changed by itself', () => {
  const auto = { ExposureMode: '0', ExposureBiasValue: '0' };
  expect(show(bracket(0, [-1.67, 0, 1.33], auto, 0.5))).toEqual(['0,1,2 autoExposure']);
  const autoIso = ['100', '400', '1600'].map((iso, i) => photo(i / 2, 0, { ...manual, PhotographicSensitivity: iso }));
  expect(show(autoIso)).toEqual(['0,1,2 autoExposure']);
  // A burst that was stacked by its time is no bracket for that.
  const burst = bracket(0, [-1, -0.67, 0, 0.33, 1], auto, 0.1);
  expect(show(burst.map((entry, position) => ({ ...entry, stack: { id: 'a', position } })))).toEqual([]);
});

it('doubts brackets that are all shifted because the first one begins too late', () => {
  const levels = [-1, 1, 0, -1, 1, 0, -1];
  expect(show(levels.map((level, index) => photo(index * 0.3, level)))).toEqual([
    '0,1,2 missingPhoto',
    '3,4,5 missingPhoto',
  ]);
});

it('doubts a set with photos of two bodies of one kind', () => {
  const photos = [
    photo(0, 0, {}, 'DSC00100.ARW'),
    photo(0.2, -2, {}, 'DSC07001.ARW'),
    photo(0.4, 2, {}, 'DSC07002.ARW'),
  ];
  expect(show(photos)).toEqual(['0,1,2 missingPhoto']);
  const over = ['DSC09999.ARW', 'DSC00001.ARW', 'DSC00002.ARW'];
  expect(show([0, -2, 2].map((level, index) => photo(index * 0.2, level, {}, over[index])))).toEqual(['0,1,2 null']);
});

it('takes a bracket as complete whose step the longest exposure cut short', () => {
  const dim = (at: number, level: number, aperture: string) =>
    photo(at, level, { ExposureTime: '1/3', FNumber: aperture });
  expect(show([dim(0, -2, 'f/5.6'), dim(0.5, 0, 'f/4'), dim(1, 2, 'f/2')])).toEqual(['0,1,2 null']);
  // One is missing: the camera's steps are uneven too.
  expect(show([dim(0, -2, 'f/8'), dim(0.5, 0, 'f/4'), dim(1, 4, 'f/1.4')])).toEqual(['0,1,2 missingPhoto']);
});
