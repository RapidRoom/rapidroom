import { invoke } from '@tauri-apps/api/core';
import { useLibraryStore } from '../../store/useLibraryStore';
import { Invokes } from '../../types/invokes';

type ExifByPath = Record<string, Record<string, string>>;

/**
 * What the Library keeps of the camera data of every photo in `exifByPath` (#1288). Whoever reads another field
 * there has to add it here. The metadata panel asks for the complete data of its photo.
 */
export const LISTED_EXIF_FIELDS = [
  'DateTimeOriginal',
  'CreateDate',
  'SubSecTimeOriginal',
  'SubSecTimeDigitized',
  'OffsetTime',
  'OffsetTimeOriginal',
  'OffsetTimeDigitized',
  'ExposureTime',
  'FNumber',
  'PhotographicSensitivity',
  'ISOSpeedRatings',
  'ISO',
  'FocalLength',
  'FocalLengthIn35mmFilm',
  'Make',
  'Model',
  'Lens',
  'LensMake',
  'LensModel',
  'PixelXDimension',
  'PixelYDimension',
  'ExifImageWidth',
  'ExifImageHeight',
  'Duration',
  'FrameRate',
  'VideoCodec',
  'BitRate',
];

export const readListedExif = (paths: string[], args: Record<string, unknown> = {}) =>
  invoke<ExifByPath>(Invokes.ReadExifForPaths, { paths, fields: LISTED_EXIF_FIELDS, ...args });

const SHOW_AFTER_MS = 5000;

let waiting: ExifByPath = {};
let waitingCount = 0;
let shownCount = 0;
let shownAt = 0;
/** Also while the drive gives nothing more (#1420). */
let timer: ReturnType<typeof setTimeout> | undefined;

/** For a new listing: what still waits belongs to the one before. */
export const startListedExif = () => {
  clearTimeout(timer);
  waiting = {};
  waitingCount = 0;
  shownCount = 0;
  shownAt = performance.now();
};

/** Call it before camera data in `exifByPath` is changed or removed: what was read earlier must not come after that. */
export const showListedExif = () => {
  clearTimeout(timer);
  shownAt = performance.now();
  if (waitingCount === 0) return;
  const read = waiting;
  shownCount += waitingCount;
  waiting = {};
  waitingCount = 0;
  useLibraryStore.getState().setLibrary((state) => ({ exifByPath: { ...state.exifByPath, ...read } }));
};

/**
 * Each showing copies the whole list and may sort and count again. So the steps in which a folder is read wait
 * until they are a quarter of what is shown: the cost per photo stays the same however large the folder is.
 * `isCurrent`: whether their folder is still the open one.
 */
export const addListedExif = (read: ExifByPath, isCurrent = () => true) => {
  Object.assign(waiting, read);
  waitingCount += Object.keys(read).length;
  clearTimeout(timer);
  const left = shownAt + SHOW_AFTER_MS - performance.now();
  if (waitingCount >= shownCount / 4 || left <= 0) showListedExif();
  else timer = setTimeout(() => (isCurrent() ? showListedExif() : startListedExif()), left);
};
