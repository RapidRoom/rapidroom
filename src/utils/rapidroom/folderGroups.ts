export const groupImagesByFolder = <T extends { path: string }>(images: T[], baseFolderPath: string | null) => {
  const groups: Record<string, T[]> = {};

  images.forEach((img) => {
    const physicalPath = img.path.split('?vc=')[0];
    const separator = physicalPath.includes('/') ? '/' : '\\';
    const lastSep = physicalPath.lastIndexOf(separator);
    const dir = lastSep > -1 ? physicalPath.substring(0, lastSep) : physicalPath;

    if (!groups[dir]) {
      groups[dir] = [];
    }
    groups[dir].push(img);
  });

  const sortedKeys = Object.keys(groups).sort((a, b) => {
    if (a === baseFolderPath) return -1;
    if (b === baseFolderPath) return 1;
    return a.localeCompare(b, undefined, { numeric: true });
  });

  return sortedKeys.map((dir) => ({
    path: dir,
    images: groups[dir],
  }));
};
