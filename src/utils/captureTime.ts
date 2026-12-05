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

export function captureSortTime(exif: CaptureExif, shiftMinutes = 0, override?: string | null): number | null {
  const clock = captureClock(exif, override);
  // With no recorded zone, preserve camera-clock ordering rather than inventing one.
  return clock ? clock.wall + shiftMinutes * 60_000 - (clock.offset ?? 0) * 60_000 : null;
}

export function captureFolder(path: string): string {
  const source = path.split('?vc=')[0].replace(/\\/g, '/');
  return source.slice(0, source.lastIndexOf('/')) || '/';
}

export function folderCaptureShift(path: string, shifts: Record<string, number> | undefined): number {
  const minutes = shifts?.[captureFolder(path)] ?? 0;
  return Number.isInteger(minutes) && Math.abs(minutes) <= 2880 ? minutes : 0;
}

export function formatClockOffset(minutes: number): string {
  const absolute = Math.abs(minutes);
  return `${minutes < 0 ? '-' : '+'}${String(Math.floor(absolute / 60)).padStart(2, '0')}:${String(absolute % 60).padStart(2, '0')}`;
}

export function displayCaptureClock(exif: CaptureExif, shiftMinutes = 0, override?: string | null) {
  const clock = captureClock(exif, override);
  if (!clock) return null;
  const date = new Date(clock.wall + shiftMinutes * 60_000);
  return {
    date: date.toISOString().slice(0, 10),
    time: date.toISOString().slice(11, 19),
    zone: clock.offset === null ? null : `UTC${formatClockOffset(clock.offset)}`,
  };
}

export interface FolderDate {
  precision: 'year' | 'month' | 'day';
  value: string;
}

const validDate = (year: number, month: number, day: number) => {
  if (year < 1 || month < 1 || month > 12 || day < 1) return false;
  const days = [
    31,
    year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0) ? 29 : 28,
    31,
    30,
    31,
    30,
    31,
    31,
    30,
    31,
    30,
    31,
  ];
  return day <= days[month - 1];
};

const dated = (year: string, month?: string, day?: string): FolderDate | null => {
  if (!validDate(Number(year), Number(month ?? 1), Number(day ?? 1))) return null;
  return day
    ? { precision: 'day', value: `${year}-${month}-${day}` }
    : month
      ? { precision: 'month', value: `${year}-${month}` }
      : { precision: 'year', value: year };
};

const componentDate = (component: string): FolderDate | null => {
  const day = /(?:^|[^\d])(\d{4})-(\d{2})-(\d{2})(?:$|[^\d])/.exec(component);
  if (day) return dated(day[1], day[2], day[3]);
  const month = /(?:^|[^\d])(\d{4})-(\d{2})(?:$|[^\d-])/.exec(component);
  if (month) return dated(month[1], month[2]);
  const year = /(?:^|[^\d])(\d{4})(?:$|[^\d-])/.exec(component);
  return year ? dated(year[1]) : null;
};

export function folderDateForPath(path: string): FolderDate | null {
  const parts = captureFolder(path).split('/');
  for (let i = parts.length - 1; i >= 0; i--) {
    if (i >= 2 && /^\d{4}$/.test(parts[i - 2]) && /^\d{2}$/.test(parts[i - 1]) && /^\d{2}$/.test(parts[i])) {
      const tree = dated(parts[i - 2], parts[i - 1], parts[i]);
      if (tree) return tree;
    }
    const date = componentDate(parts[i]);
    if (date) return date;
  }
  return null;
}

export function dateDiffersFromFolder(
  path: string,
  exif: CaptureExif,
  shifts: Record<string, number> | undefined,
  override?: string | null,
): boolean {
  const folderDate = folderDateForPath(path);
  const clock = displayCaptureClock(exif, folderCaptureShift(path, shifts), override);
  if (!folderDate || !clock) return false;
  const length = folderDate.precision === 'year' ? 4 : folderDate.precision === 'month' ? 7 : 10;
  return clock.date.slice(0, length) !== folderDate.value;
}
