import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useUIStore } from '../store/useUIStore';
import { Invokes } from '../types/invokes';
import type { AfArea } from '../utils/afPoints';

const CACHE_SIZE = 64;
const cache = new Map<string, Promise<AfArea[]>>();

/** AF areas of a photo, read once per path (a failed read is not remembered). */
export function loadAfAreas(path: string): Promise<AfArea[]> {
  const cached = cache.get(path);
  if (cached) {
    cache.delete(path);
    cache.set(path, cached);
    return cached;
  }
  const pending = invoke<AfArea[]>(Invokes.GetAfAreas, { path }).catch((error) => {
    cache.delete(path);
    console.warn('Could not read the AF areas:', error);
    return [] as AfArea[];
  });
  cache.set(path, pending);
  if (cache.size > CACHE_SIZE) cache.delete(cache.keys().next().value as string);
  return pending;
}

export function clearAfAreaCache() {
  cache.clear();
}

export function toggleAfPoints() {
  const next = !useUIStore.getState().afPoints;
  useUIStore.setState({ afPoints: next });
  return next;
}

/** The AF areas to draw for a photo: null until read (or while the overlay is off), empty if the camera recorded none. */
export function useAfAreas(path: string | null | undefined, enabled: boolean): AfArea[] | null {
  const [loaded, setLoaded] = useState<{ path: string; areas: AfArea[] } | null>(null);

  useEffect(() => {
    if (!enabled || !path) return;
    let cancelled = false;
    loadAfAreas(path).then((areas) => {
      if (!cancelled) setLoaded({ path, areas });
    });
    return () => {
      cancelled = true;
    };
  }, [enabled, path]);

  return enabled && loaded && loaded.path === path ? loaded.areas : null;
}
