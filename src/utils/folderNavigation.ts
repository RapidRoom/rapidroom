const folderOf = (path: string) => {
  const physical = path.split('?vc=')[0];
  const separator = Math.max(physical.lastIndexOf('/'), physical.lastIndexOf('\\'));
  return separator === -1 ? '' : physical.slice(0, separator);
};

/**
 * The first openable photo of the folder before or after the current one, for
 * recursive views that mix several folders. Folders are taken in the order
 * they first appear in `list`, so this follows whatever sort is active.
 * Returns null at the first or last folder, or when only one folder is shown.
 */
export function neighbourFolderPhoto(
  list: ReadonlyArray<{ path: string }>,
  currentPath: string,
  direction: 1 | -1,
  canOpen: (path: string) => boolean = () => true,
): string | null {
  const firstOpenable = new Map<string, string>();
  for (const { path } of list) {
    const folder = folderOf(path);
    if (!firstOpenable.has(folder) && canOpen(path)) firstOpenable.set(folder, path);
  }
  const folders = [...firstOpenable.keys()];
  const current = folders.indexOf(folderOf(currentPath));
  if (current === -1) return null;
  const target = folders[current + direction];
  return target === undefined ? null : firstOpenable.get(target)!;
}
