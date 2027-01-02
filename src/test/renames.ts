import { holdPhotoWrites } from '../utils/photoWriteQueue';

/** A rename that runs; the answer ends it. With null, the photo is deleted. */
export const startRename = (names: Record<string, string | null>) => {
  const { settled, release } = holdPhotoWrites((path) => path in names, Object.keys(names));
  settled.catch(() => {});
  const given = Object.values(names).filter((name) => name !== null);
  return () => release((path) => (path in names ? names[path] : path), given);
};
/** Two photos that swap their names: what goes to the old name reaches the other photo. */
export const startSwap = (a: string, b: string) => startRename({ [a]: b, [b]: a });
