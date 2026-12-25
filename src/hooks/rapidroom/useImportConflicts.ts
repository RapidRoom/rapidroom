import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { v4 as uuidv4 } from 'uuid';
import { Invokes } from '../../types/invokes';
import type { CatalogApp } from '../../types/organize';

interface Target {
  app: CatalogApp;
  path: string;
}

/** Without an `id`: drops the catalog of a preview that came too late. */
export const stopImportCount = (id?: string) => {
  invoke(Invokes.ImportCatalogStopCounting, { id }).catch((err) =>
    console.error('Failed to stop comparing the catalog:', err),
  );
};

/**
 * How many photos have different values in RapidRoom and in the catalog, `null` until that is known.
 * `read` is the catalog whose preview is shown. Stops when the window closes or shows another one.
 */
export const useImportConflicts = (read: Target | null) => {
  const [counted, setCounted] = useState<{ target: Target; count: number } | null>(null);

  useEffect(() => {
    if (!read) return;
    const id = uuidv4();
    let open = true;
    let running = true;
    const settle = (count: number) => {
      running = false;
      if (open) setCounted({ target: read, count });
    };
    invoke<number | null>(Invokes.ImportCatalogConflicts, { app: read.app, path: read.path, id })
      .then((count) => settle(count ?? 0))
      .catch((err) => {
        console.error('Failed to compare the catalog with RapidRoom:', err);
        settle(0);
      });
    return () => {
      open = false;
      if (running) stopImportCount(id);
    };
  }, [read]);

  return counted && counted.target === read ? counted.count : null;
};
