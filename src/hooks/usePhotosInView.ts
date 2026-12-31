import { useCallback, useEffect, useRef } from 'react';
import type { ImageFile } from '../types/library';
import { setPhotosInView } from '../utils/thumbnails';

interface PhotoRow {
  type: string;
  images?: ImageFile[];
}

/** Tells the thumbnail queue which photos of a list are in view. The result is the list's `onRowsRendered`. */
export function usePhotosInView(rows: PhotoRow[] | undefined) {
  const list = useRef({}).current;
  const range = useRef<{ startIndex: number; stopIndex: number } | null>(null);

  const report = useCallback(() => {
    if (!range.current || !rows) return;
    const { startIndex, stopIndex } = range.current;
    const shown = rows.slice(startIndex, stopIndex + 1).flatMap((row) => row.images ?? []);
    setPhotosInView(
      list,
      shown.map((image) => image.path),
    );
  }, [list, rows]);

  useEffect(report, [report]);
  useEffect(() => () => setPhotosInView(list, []), [list]);

  return useCallback(
    (visible: { startIndex: number; stopIndex: number }) => {
      range.current = visible;
      report();
    },
    [report],
  );
}
