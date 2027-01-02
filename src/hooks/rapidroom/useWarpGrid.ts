import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Invokes } from '../../types/invokes';
import type { SelectedImage } from '../../types/editor';
import { parseWarpGrid, type WarpGrid } from '../../utils/warpGrid';

/** Where the lens and perspective corrections move the points of the open photo. */
export function useWarpGrid(image: SelectedImage | null, geometry: string): WarpGrid | null {
  const [grid, setGrid] = useState<WarpGrid | null>(null);
  const isReady = !!image?.isReady;
  useEffect(() => {
    if (!isReady) {
      setGrid(null);
      return;
    }
    let isCurrent = true;
    invoke<ArrayBuffer>(Invokes.WarpGrid, { jsAdjustments: JSON.parse(geometry) })
      .then((buffer) => {
        if (isCurrent) setGrid(parseWarpGrid(buffer));
      })
      .catch((e) => {
        console.error('Warp grid failed', e);
        // The grid of the photo before this one would move the points of this one.
        if (isCurrent) setGrid(null);
      });
    return () => {
      isCurrent = false;
    };
    // A photo from the cache is shown before the backend has it; its load generation says when to ask again.
  }, [image?.path, isReady, image?.loadGeneration, geometry]);
  return grid;
}
