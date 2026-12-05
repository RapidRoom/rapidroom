export type CaptureExif = Record<string, string> | null | undefined;

const clean = (value: string) =>
  value
    .trim()
    .replace(/^["']|["']$/g, '')
    .trim();

export function parseCaptureOffset(value: string | undefined): number | null {
  if (!value) return null;
  const text = clean(value);
  if (text === 'Z') return 0;
  const match = /^([+-])(\d{2}):(\d{2})$/.exec(text);
  if (!match || Number(match[2]) > 23 || Number(match[3]) > 59) return null;
  return (Number(match[2]) * 60 + Number(match[3])) * (match[1] === '-' ? -1 : 1);
}

export function captureClock(exif: CaptureExif, override?: string | null) {
  const original = exif?.DateTimeOriginal;
  const text = override || original || exif?.CreateDate;
  if (!text) return null;
  const match = /^(\d{4})[:-](\d{2})[:-](\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?(?:\.(\d+))?$/.exec(clean(text));
  if (!match) return null;
  const [, y, m, d, h, min, sec = '00', fraction] = match;
  const date = new Date(0);
  date.setUTCFullYear(Number(y), Number(m) - 1, Number(d));
  date.setUTCHours(Number(h), Number(min), Number(sec), 0);
  if (
    date.getUTCFullYear() !== Number(y) ||
    date.getUTCMonth() !== Number(m) - 1 ||
    date.getUTCDate() !== Number(d) ||
    date.getUTCHours() !== Number(h) ||
    date.getUTCMinutes() !== Number(min) ||
    date.getUTCSeconds() !== Number(sec)
  )
    return null;
  const subsec = override
    ? (fraction ?? '')
    : (fraction ?? (original ? exif?.SubSecTimeOriginal : exif?.SubSecTimeDigitized) ?? '');
  const subseconds = /^\d+$/.test(subsec) ? Number('0.' + subsec.slice(0, 9)) * 1000 : 0;
  const offset =
    [original ? exif?.OffsetTimeOriginal : exif?.OffsetTimeDigitized, exif?.OffsetTime]
      .map(parseCaptureOffset)
      .find((offset) => offset !== null) ?? null;
  return { wall: date.getTime() + subseconds, offset };
}

export function normalizeCaptureOverride(value: string): string | null {
  const clock = captureClock(undefined, value);
  return clock ? new Date(clock.wall).toISOString().slice(0, 19) : null;
}

export function captureSortTime(exif: CaptureExif, override?: string | null): number | null {
  const clock = captureClock(exif, override);
  // With no recorded zone, preserve camera-clock ordering rather than inventing one.
  return clock ? clock.wall - (clock.offset ?? 0) * 60_000 : null;
}

export function captureFolder(path: string): string {
  const source = path.split('?vc=')[0].replace(/\\/g, '/');
  return source.slice(0, source.lastIndexOf('/')) || '/';
}

export function folderCaptureShift(path: string, shifts: Record<string, number> | undefined): number {
  return shiftForFolder(captureFolder(path), shifts);
}

export function shiftForFolder(folder: string, shifts: Record<string, number> | undefined): number {
  const minutes = shifts?.[folder] ?? 0;
  return Number.isInteger(minutes) && Math.abs(minutes) <= 2880 ? minutes : 0;
}

export function formatClockOffset(minutes: number): string {
  const absolute = Math.abs(minutes);
  return `${minutes < 0 ? '-' : '+'}${String(Math.floor(absolute / 60)).padStart(2, '0')}:${String(absolute % 60).padStart(2, '0')}`;
}

/**
 * A per-photo date is final: the folder display shift is not added on top (#745 default).
 * Keep in step with `SHIFT_ADDS_TO_PHOTO_DATE` in `src-tauri/src/library/capture_dates.rs`.
 */
export const SHIFT_ADDS_TO_PHOTO_DATE = false;

export function displayCaptureClock(exif: CaptureExif, shiftMinutes = 0, override?: string | null) {
  const clock = captureClock(exif, override);
  if (!clock) return null;
  const shift = override && !SHIFT_ADDS_TO_PHOTO_DATE ? 0 : shiftMinutes;
  const date = new Date(clock.wall + shift * 60_000);
  return {
    date: date.toISOString().slice(0, 10),
    time: date.toISOString().slice(11, 19),
    zone: clock.offset === null ? null : `UTC${formatClockOffset(clock.offset)}`,
  };
}

/**
 * The capture times a folder accepts, from the backend's folder-date parser (`folder_date_windows`),
 * which the date-folder move uses too. `end` is exclusive and includes the late-night grace.
 */
export interface FolderDateWindow {
  start: string;
  end: string;
}

const windowBounds = new WeakMap<FolderDateWindow, [number, number]>();

const boundsOf = (window: FolderDateWindow): [number, number] => {
  let bounds = windowBounds.get(window);
  if (!bounds) {
    bounds = [Date.parse(`${window.start}Z`), Date.parse(`${window.end}Z`)];
    windowBounds.set(window, bounds);
  }
  return bounds;
};

export function dateDiffersFromFolder(
  window: FolderDateWindow | null | undefined,
  exif: CaptureExif,
  shiftMinutes: number,
  override?: string | null,
): boolean {
  if (!window) return false;
  const clock = captureClock(exif, override);
  if (!clock) return false;
  const shift = override && !SHIFT_ADDS_TO_PHOTO_DATE ? 0 : shiftMinutes;
  const wall = clock.wall + shift * 60_000;
  const [start, end] = boundsOf(window);
  return wall < start || wall >= end;
}
