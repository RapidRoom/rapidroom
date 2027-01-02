import { invoke } from '@tauri-apps/api/core';
import { useEffect, useMemo } from 'react';
import { create } from 'zustand';
import { shallow } from 'zustand/shallow';
import { useLibraryStore } from '../store/useLibraryStore';
import { Invokes } from '../types/invokes';
import type { ImageFile } from '../types/library';
import { captureFolder, dateDiffersFromFolder, shiftForFolder, type FolderDateWindow } from './captureTime';

interface FolderDateState {
  rootsKey: string;
  /** Folder → window; `null` when the folder name carries no single date. */
  windows: Record<string, FolderDateWindow | null>;
}

export const useFolderDateStore = create<FolderDateState>(() => ({ rootsKey: '', windows: {} }));

const requested = new Set<string>();

/** Asks the backend once per folder; the parser lives only there (`folder_date_windows`). */
async function loadFolderDateWindows(folders: Iterable<string>, roots: string[]): Promise<void> {
  const rootsKey = roots.join('\n');
  if (useFolderDateStore.getState().rootsKey !== rootsKey) {
    requested.clear();
    useFolderDateStore.setState({ rootsKey, windows: {} });
  }
  const missing = [...new Set(folders)].filter((folder) => !requested.has(folder));
  if (missing.length === 0 || roots.length === 0) return;
  missing.forEach((folder) => requested.add(folder));
  try {
    const windows = await invoke<Record<string, FolderDateWindow | null>>(Invokes.FolderDateWindows, {
      folders: missing,
      roots,
    });
    if (useFolderDateStore.getState().rootsKey !== rootsKey) return;
    useFolderDateStore.setState((state) => ({ windows: { ...state.windows, ...windows } }));
  } catch (error) {
    missing.forEach((folder) => requested.delete(folder));
    console.error('Could not read folder dates', error);
  }
}

export function useLoadFolderDateWindows(images: Pick<ImageFile, 'path'>[], roots: string[]): void {
  useEffect(() => {
    void loadFolderDateWindows(
      images.map((image) => captureFolder(image.path)),
      roots,
    );
  }, [images, roots]);
}

type MismatchImage = Pick<ImageFile, 'path' | 'exif' | 'capture_time_override'>;

interface CachedMismatch {
  window: FolderDateWindow;
  exif: unknown;
  shift: number;
  override: string | null | undefined;
  result: boolean;
}

// Image objects stay the same across library updates unless that photo changed, so a recount
// after an EXIF batch only re-parses the photos the batch touched.
const mismatchCache = new WeakMap<object, CachedMismatch>();

export function isDateMismatch(
  image: MismatchImage,
  windows: Record<string, FolderDateWindow | null>,
  exifByPath: Record<string, Record<string, string>>,
  shifts: Record<string, number> | undefined,
  folder = captureFolder(image.path),
): boolean {
  const window = windows[folder];
  if (!window) return false;
  const exif = exifByPath[image.path] ?? image.exif;
  const shift = shiftForFolder(folder, shifts);
  const override = image.capture_time_override;
  const cached = mismatchCache.get(image);
  if (
    cached &&
    cached.window === window &&
    cached.exif === exif &&
    cached.shift === shift &&
    cached.override === override
  )
    return cached.result;
  const result = dateDiffersFromFolder(window, exif, shift, override);
  mismatchCache.set(image, { window, exif, shift, override, result });
  return result;
}

/** Mismatched photos per folder. */
function countDateMismatches(
  images: MismatchImage[],
  windows: Record<string, FolderDateWindow | null>,
  exifByPath: Record<string, Record<string, string>>,
  shifts: Record<string, number> | undefined,
): { total: number; byFolder: Record<string, number> } {
  const byFolder: Record<string, number> = {};
  let total = 0;
  for (const image of images) {
    const folder = captureFolder(image.path);
    if (!isDateMismatch(image, windows, exifByPath, shifts, folder)) continue;
    byFolder[folder] = (byFolder[folder] ?? 0) + 1;
    total++;
  }
  return { total, byFolder };
}

/** The counts of `countDateMismatches`. Camera data that changes none of them does not draw the caller again. */
export function useDateMismatchCounts(images: MismatchImage[], shifts: Record<string, number> | undefined) {
  const windows = useFolderDateStore((state) => state.windows);
  const countsOf = useMemo(() => {
    let counted: Record<string, Record<string, string>> | null = null;
    let counts = { total: 0, byFolder: {} as Record<string, number> };
    return ({ exifByPath }: { exifByPath: Record<string, Record<string, string>> }) => {
      if (exifByPath !== counted) {
        counted = exifByPath;
        const next = countDateMismatches(images, windows, exifByPath, shifts);
        if (!shallow(next.byFolder, counts.byFolder)) counts = next;
      }
      return counts;
    };
  }, [images, windows, shifts]);
  return useLibraryStore(countsOf);
}
