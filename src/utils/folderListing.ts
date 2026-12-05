import type { FolderListing, ImageFile } from '../types/library';

export const normalizeFolderListing = (listing: FolderListing | ImageFile[]): FolderListing =>
  Array.isArray(listing)
    ? { images: listing, offline: false, snapshotAt: null, truncated: false }
    : {
        images: Array.isArray(listing.images) ? listing.images : [],
        offline: listing.offline === true,
        snapshotAt: typeof listing.snapshotAt === 'number' ? listing.snapshotAt : null,
        truncated: listing.truncated === true,
      };
