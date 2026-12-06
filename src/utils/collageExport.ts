export const MAX_EXPORT_DIMENSION = 16384;

export const clampExportDimension = (value: number) => Math.min(Math.max(value, 0), MAX_EXPORT_DIMENSION);

export const isValidExportSize = (width: number, height: number) =>
  width >= 1 && height >= 1 && width <= MAX_EXPORT_DIMENSION && height <= MAX_EXPORT_DIMENSION;
