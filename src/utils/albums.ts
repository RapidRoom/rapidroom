import { invoke } from '@tauri-apps/api/core';
import { useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';
import type { AlbumItem } from '../types/library';

export async function refreshAlbumTree(): Promise<AlbumItem[]> {
  try {
    const albumTree = await invoke<AlbumItem[]>(Invokes.GetAlbums);
    useLibraryStore.getState().setLibrary({ albumTree });
    return albumTree;
  } catch (err) {
    console.error('Failed to refresh albums:', err);
    return useLibraryStore.getState().albumTree;
  }
}
