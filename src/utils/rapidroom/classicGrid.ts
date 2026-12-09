interface GridRowLike {
  type: string;
  images?: unknown[];
}

/** The number, counted from zero, of the first photo in a grid row: all photos in the rows above it. */
export function classicFirstImageIndex(rows: GridRowLike[], rowIndex: number): number {
  let count = 0;
  for (let i = 0; i < rowIndex; i++) if (rows[i]?.type === 'images') count += rows[i].images?.length ?? 0;
  return count;
}
