import { describe, expect, it } from 'vitest';
import { defaultSelection, deletePreset, isInside, readPresets, savePreset, type ImportPreset } from './importPresets';

const preset = (name: string, destination = '/photos'): ImportPreset => ({
  name,
  destination,
  filenameTemplate: '{original_filename}',
  organizeByDate: true,
  dateFolderFormat: 'YYYY/MM-DD',
  deleteAfterImport: false,
});

describe('import presets', () => {
  it('drops malformed saved presets and fills missing options with safe defaults', () => {
    const presets = readPresets([
      { name: ' Trips ', destination: '/nas/trips', deleteAfterImport: 'yes', filenameTemplate: '  ' },
      { name: '', destination: '/x' },
      { destination: '/y' },
      'junk',
      null,
    ]);
    expect(presets).toEqual([
      {
        name: 'Trips',
        destination: '/nas/trips',
        filenameTemplate: '{original_filename}',
        organizeByDate: true,
        dateFolderFormat: 'YYYY/MM-DD',
        deleteAfterImport: false,
      },
    ]);
    expect(readPresets(undefined)).toEqual([]);
  });

  it('replaces a preset of the same name and keeps names sorted', () => {
    let presets = savePreset([], preset('Weddings'));
    presets = savePreset(presets, preset('Trips'));
    presets = savePreset(presets, preset('weddings ', '/nas/weddings'));
    expect(presets.map((p) => [p.name, p.destination])).toEqual([
      ['Trips', '/photos'],
      ['weddings', '/nas/weddings'],
    ]);
    expect(deletePreset(presets, 'TRIPS').map((p) => p.name)).toEqual(['weddings']);
  });

  it('never keeps delete-after-import in a preset', () => {
    const saved = savePreset([], { ...preset('Cards'), deleteAfterImport: true });
    expect(saved[0].deleteAfterImport).toBe(false);
    expect(readPresets([{ ...preset('Old'), deleteAfterImport: true }])[0].deleteAfterImport).toBe(false);
  });
});

describe('card photo selection', () => {
  it('unticks only photos the backend confirmed as imported', () => {
    const photos = [
      { path: '/card/DCIM/A.ARW', size: 1, kind: 'raw' as const },
      { path: '/card/DCIM/B.ARW', size: 1, kind: 'raw' as const },
      { path: '/card/DCIM/C.ARW', size: 1, kind: 'raw' as const },
    ];
    const checks = [
      { path: '/card/DCIM/A.ARW', archivedAs: '/photos/2026/A.ARW' },
      { path: '/card/DCIM/B.ARW', archivedAs: null },
    ];
    expect([...defaultSelection(photos, checks)]).toEqual(['/card/DCIM/B.ARW', '/card/DCIM/C.ARW']);
  });

  it('knows when a destination is on the card', () => {
    expect(isInside('/run/media/u/CARD/DCIM', '/run/media/u/CARD')).toBe(true);
    expect(isInside('/run/media/u/CARD/', '/run/media/u/CARD')).toBe(true);
    expect(isInside('/run/media/u/CARD2', '/run/media/u/CARD')).toBe(false);
  });
});
