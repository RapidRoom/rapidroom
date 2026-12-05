import { describe, expect, it } from 'vitest';
import {
  captureClock,
  captureSortTime,
  dateDiffersFromFolder,
  displayCaptureClock,
  folderCaptureShift,
  folderDateForPath,
  normalizeCaptureOverride,
  parseCaptureOffset,
} from './captureTime';

const hawaii = { DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' };

describe('capture clock and recorded zones', () => {
  it('preserves camera time independent of laptop zone and rolls a display-only Japan shift forward', () => {
    expect(displayCaptureClock(hawaii)).toEqual({ date: '2026-10-19', time: '23:30:00', zone: 'UTC-10:00' });
    expect(displayCaptureClock(hawaii, 19 * 60)).toEqual({ date: '2026-10-20', time: '18:30:00', zone: 'UTC-10:00' });
    expect(hawaii).toEqual({ DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' });
  });
  it('orders true instants even when the camera-clock dates are reversed', () => {
    const japan = { DateTimeOriginal: '2026-10-20 12:00:00', OffsetTimeOriginal: '+09:00' };
    expect(captureSortTime(japan)).toBe(Date.parse('2026-10-20T03:00:00Z'));
    expect(captureSortTime(hawaii)).toBe(Date.parse('2026-10-20T09:30:00Z'));
    expect(captureSortTime(japan)!).toBeLessThan(captureSortTime(hawaii)!);
    expect(captureSortTime({ DateTimeOriginal: '2026-10-20 18:30:00', OffsetTimeOriginal: '+09:00' })).toBe(
      captureSortTime(hawaii),
    );
  });
  it('pairs CreateDate with its digitized fraction rather than the original exposure fraction', () => {
    const created = { CreateDate: '2026:10:20 18:30:00', OffsetTimeDigitized: '+09:00', SubSecTimeDigitized: '100' };
    const expected = Date.parse('2026-10-20T09:30:00.100Z');
    expect(captureSortTime(created)).toBe(expected);
    expect(captureSortTime({ ...created, SubSecTimeOriginal: '900' })).toBe(expected);
    expect(captureSortTime({ ...created, CreateDate: '2026:10:20 18:30:00.250' })).toBe(expected + 150);
  });
  it('keeps legacy clock order without a zone and accepts fractional zones with a safe fallback', () => {
    expect(displayCaptureClock({ DateTimeOriginal: hawaii.DateTimeOriginal })).toMatchObject({
      time: '23:30:00',
      zone: null,
    });
    expect(parseCaptureOffset('+05:45')).toBe(345);
    expect(parseCaptureOffset('-03:30')).toBe(-210);
    for (const invalid of ['+24:00', '-10:60', '9:00', 'bad']) expect(parseCaptureOffset(invalid)).toBeNull();
    expect(captureClock({ ...hawaii, OffsetTimeOriginal: 'bad', OffsetTime: '+09:00' })?.offset).toBe(540);
    expect(captureClock({ DateTimeOriginal: '2026:02:30 12:00:00' })).toBeNull();
  });
  it('shifts only the source folder, including virtual copies and Windows paths', () => {
    const shifts = { '/trip': 1140, '/trip/day': -60, 'C:/photos': 30 };
    expect(folderCaptureShift('/trip/a.ARW?vc=copy', shifts)).toBe(1140);
    expect(folderCaptureShift('/trip/day/b.jpg', shifts)).toBe(-60);
    expect(folderCaptureShift('/trip/other/b.jpg', shifts)).toBe(0);
    expect(folderCaptureShift('C:\\photos\\a.ARW', shifts)).toBe(30);
    expect(folderCaptureShift('/trip/a.ARW', { '/trip': Infinity })).toBe(0);
    expect(folderCaptureShift('/trip/a.ARW', { '/trip': 2881 })).toBe(0);
  });
});

describe('folder dates and per-photo overrides (#745)', () => {
  it('detects every supported path layout and chooses the nearest dated folder', () => {
    expect(folderDateForPath('/library/2026/a.ARW')).toEqual({ precision: 'year', value: '2026' });
    expect(folderDateForPath('/library/2026-10/a.ARW')).toEqual({ precision: 'month', value: '2026-10' });
    expect(folderDateForPath('/library/Trip 2026-10-19/a.ARW')).toEqual({ precision: 'day', value: '2026-10-19' });
    expect(folderDateForPath('/library/2026/10/19/a.ARW')).toEqual({ precision: 'day', value: '2026-10-19' });
    expect(folderDateForPath('/library/2026/2026-10/a.ARW')).toEqual({ precision: 'month', value: '2026-10' });
    expect(folderDateForPath('/library/2026/2026-10/nested/a.ARW')).toEqual({ precision: 'month', value: '2026-10' });
    expect(folderDateForPath('/library/holiday/a.ARW')).toBeNull();
    expect(folderDateForPath('/library/2026-02-30/a.ARW')).toBeNull();
  });

  it('uses override, then original, and applies the folder shift afterward, even without EXIF', () => {
    const original = { DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' };
    const override = '2025-01-02T03:04:05';
    expect(displayCaptureClock(original, 60, override)).toEqual({
      date: '2025-01-02',
      time: '04:04:05',
      zone: 'UTC-10:00',
    });
    expect(displayCaptureClock(original, 60)).toMatchObject({ date: '2026-10-20', time: '00:30:00' });
    expect(displayCaptureClock(undefined, -60, override)).toMatchObject({ date: '2025-01-02', time: '02:04:05' });
    expect(displayCaptureClock(undefined, 60)).toBeNull();
    expect(normalizeCaptureOverride('2025-01-02T03:04')).toBe('2025-01-02T03:04:00');
    expect(normalizeCaptureOverride('2025-02-30T03:04')).toBeNull();
    expect(original.DateTimeOriginal).toBe('2026:10:19 23:30:00');
  });

  it('compares at folder precision and uses the effective shifted override', () => {
    const exif = { DateTimeOriginal: '2026:11:01 00:30:00' };
    expect(dateDiffersFromFolder('/lib/2026/a.jpg', exif, undefined)).toBe(false);
    expect(dateDiffersFromFolder('/lib/2026-10/a.jpg', exif, undefined)).toBe(true);
    expect(dateDiffersFromFolder('/lib/2026-10-31/a.jpg', exif, { '/lib/2026-10-31': -120 })).toBe(false);
    expect(dateDiffersFromFolder('/lib/2025-01-02/a.jpg', exif, undefined, '2025-01-02T03:04:05')).toBe(false);
  });
});
