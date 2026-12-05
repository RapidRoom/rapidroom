import { describe, expect, it } from 'vitest';
import type { ImageFile } from '../types/library';
import { normalizeFolderListing } from './folderListing';

const photo = { path: '/photos/a.jpg' } as ImageFile;

describe('folder listing compatibility', () => {
  it('keeps legacy live array responses online', () => {
    expect(normalizeFolderListing([photo])).toEqual({ images: [photo], offline: false, snapshotAt: null });
  });

  it('retains cached rows and their snapshot date offline', () => {
    expect(normalizeFolderListing({ images: [photo], offline: true, snapshotAt: 123 })).toEqual({
      images: [photo],
      offline: true,
      snapshotAt: 123,
    });
  });

  it('clears offline state when a reconnect returns a live listing', () => {
    expect(normalizeFolderListing({ images: [photo], offline: false, snapshotAt: 456 })).toMatchObject({
      offline: false,
    });
  });
});
