import { invoke } from '@tauri-apps/api/core';
import { findAlbum, useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';
import type { AlbumItem } from '../types/library';

export interface AlbumsSnapshot {
  tree: AlbumItem[];
  revision: number;
}

const ALBUMS_CONFLICT_PREFIX = 'ALBUMS_CONFLICT:';
const MAX_EDIT_RETRIES = 4;

let appliedRevision = -1;

export function resetAlbumSyncState() {
  appliedRevision = -1;
}

function applyAlbumSnapshot(snapshot: AlbumsSnapshot): AlbumItem[] {
  if (snapshot.revision >= appliedRevision) {
    appliedRevision = snapshot.revision;
    useLibraryStore.getState().setLibrary({ albumTree: snapshot.tree });
    return snapshot.tree;
  }
  return useLibraryStore.getState().albumTree;
}

export async function loadAlbumTree(): Promise<AlbumItem[]> {
  return applyAlbumSnapshot(await invoke<AlbumsSnapshot>(Invokes.GetAlbumsSnapshot));
}

export async function refreshAlbumTree(): Promise<AlbumItem[]> {
  try {
    return await loadAlbumTree();
  } catch (err) {
    console.error('Failed to refresh albums:', err);
    return useLibraryStore.getState().albumTree;
  }
}

/**
 * Applies `mutate` against the latest backend album snapshot using compare-and-swap
 * on `expectedRevision`. Never falls back to a stale in-memory store tree when reading
 * fails, and retries automatically if a concurrent file operation or edit wins first.
 */
export async function editAlbumTree(
  mutate: (tree: AlbumItem[]) => boolean,
  { retryOnConflict = true } = {},
): Promise<AlbumItem[] | null> {
  for (let attempt = 0; attempt < MAX_EDIT_RETRIES; attempt++) {
    const snapshot = await invoke<AlbumsSnapshot>(Invokes.GetAlbumsSnapshot);
    const nextTree = structuredClone(snapshot.tree);
    if (!mutate(nextTree)) {
      applyAlbumSnapshot(snapshot);
      return null;
    }
    try {
      const saved = await invoke<AlbumsSnapshot>(Invokes.SaveAlbums, {
        tree: nextTree,
        expectedRevision: snapshot.revision,
      });
      return applyAlbumSnapshot(saved);
    } catch (err) {
      if (String(err).startsWith(ALBUMS_CONFLICT_PREFIX)) {
        if (!retryOnConflict) {
          await refreshAlbumTree();
          throw new Error('The album or selection changed. Select the photos again and retry.', { cause: err });
        }
        if (attempt + 1 < MAX_EDIT_RETRIES) continue;
      }
      throw err;
    }
  }
  throw new Error('Failed to save album changes after concurrent updates');
}

/**
 * Takes `paths` out of a local album without touching the files on disk.
 * Throws when the album or the selection changed since it was read.
 */
export async function removePathsFromAlbum(albumId: string, paths: string[]): Promise<void> {
  const sortedTree = await editAlbumTree(
    (tree) => {
      const album = findAlbum(tree, albumId);
      if (!album || !paths.every((path) => album.images.includes(path))) return false;
      album.images = album.images.filter((path) => !paths.includes(path));
      return true;
    },
    { retryOnConflict: false },
  );
  if (!sortedTree) throw new Error('The album or selection changed. Select the photos again and retry.');

  const album = findAlbum(sortedTree, albumId);
  if (album) {
    useLibraryStore
      .getState()
      .setLibrary((state) => ({ imageList: state.imageList.filter((image) => album.images.includes(image.path)) }));
  }
}
