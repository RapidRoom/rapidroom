import { describe, expect, it } from 'vitest';
import {
  captureClock,
  captureSortTime,
  dateDiffersFromFolder,
  displayCaptureClock,
  folderCaptureShift,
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

describe('photo dates and folder windows (#745)', () => {
  it('uses the photo date as the final time, else the camera date plus the folder shift', () => {
    const original = { DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' };
    const override = '2025-01-02T03:04:05';
    expect(displayCaptureClock(original, 60, override)).toEqual({
      date: '2025-01-02',
      time: '03:04:05',
      zone: 'UTC-10:00',
    });
    expect(displayCaptureClock(original, 60)).toMatchObject({ date: '2026-10-20', time: '00:30:00' });
    expect(displayCaptureClock(undefined, -60, override)).toMatchObject({ date: '2025-01-02', time: '03:04:05' });
    expect(displayCaptureClock(undefined, 60)).toBeNull();
    expect(captureSortTime(original, override)).toBe(Date.UTC(2025, 0, 2, 13, 4, 5));
    expect(normalizeCaptureOverride('2025-01-02T03:04')).toBe('2025-01-02T03:04:00');
    expect(normalizeCaptureOverride('2025-02-30T03:04')).toBeNull();
    expect(original.DateTimeOriginal).toBe('2026:10:19 23:30:00');
  });

  it('compares the displayed time with the window the backend parsed for the folder', () => {
    const day = { start: '2026-10-31T00:00:00', end: '2026-11-01T04:00:00' };
    const at = (time: string) => ({ DateTimeOriginal: time });
    expect(dateDiffersFromFolder(day, at('2026:10:31 12:00:00'), 0)).toBe(false);
    expect(dateDiffersFromFolder(day, at('2026:11:01 03:59:59'), 0)).toBe(false);
    expect(dateDiffersFromFolder(day, at('2026:11:01 04:00:00'), 0)).toBe(true);
    expect(dateDiffersFromFolder(day, at('2026:10:30 23:59:59'), 0)).toBe(true);
    expect(dateDiffersFromFolder(day, at('2026:10:30 23:30:00'), 60)).toBe(false);
    expect(dateDiffersFromFolder(day, at('2026:11:05 12:00:00'), 0, '2026-10-31T09:00:00')).toBe(false);
    expect(dateDiffersFromFolder(null, at('1999:01:01 00:00:00'), 0)).toBe(false);
    expect(dateDiffersFromFolder(day, null, 0)).toBe(false);
  });
});
