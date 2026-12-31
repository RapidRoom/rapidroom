// Which card the "Import from card" dialog is open for (issue #646).
import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { Invokes } from '../types/invokes';

export interface CardInfo {
  path: string;
  name: string;
}

interface CardImportState {
  cardPath: string | null;
  /** Counts the openings: another card can be mounted at the same path. */
  opened: number;
  openFor(path: string): void;
  close(): void;
}

export const useCardImportStore = create<CardImportState>((set) => ({
  cardPath: null,
  opened: 0,
  openFor: (path) => set((state) => ({ cardPath: path, opened: state.opened + 1 })),
  close: () => set({ cardPath: null }),
}));

/** Opens the dialog for the mounted card, or asks for a folder when no card is mounted. */
export async function openCardImport(): Promise<void> {
  const cards = await invoke<CardInfo[]>(Invokes.ListCards).catch(() => [] as CardInfo[]);
  let path: string | null = cards[0]?.path ?? null;
  if (!path) {
    const selected = await open({ directory: true, multiple: false });
    path = typeof selected === 'string' ? selected : null;
  }
  if (path) useCardImportStore.getState().openFor(path);
}
