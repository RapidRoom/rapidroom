import type { ImageFile } from '../types/library';

const physicalPath = (path: string) => path.split('?vc=')[0];

const isVariant = (image: ImageFile) => !image.is_virtual_copy && !image.path.includes('?vc=');

// Files sharing a `group_id` are the RAW, JPEG and so on of one shot. They are
// ordered RAW first, then by path, so cycling is the same every time.
const byVariantOrder = (a: ImageFile, b: ImageFile) =>
  Number(b.is_raw) - Number(a.is_raw) || a.path.localeCompare(b.path);

/**
 * The next file of the same shot after `currentPath` (wrapping around), or
 * null when the photo has no other variant. A virtual copy cycles from its
 * source file's place, so it never gets stuck on a copy.
 */
export function nextVariantPath(images: ImageFile[], currentPath: string): string | null {
  const source = physicalPath(currentPath);
  const current = images.find((image) => image.path === source);
  if (!current?.group_id) return null;
  const family = images.filter((image) => image.group_id === current.group_id && isVariant(image));
  if (family.length < 2) return null;
  family.sort(byVariantOrder);
  const index = family.findIndex((image) => image.path === source);
  return family[(index + 1) % family.length].path;
}
