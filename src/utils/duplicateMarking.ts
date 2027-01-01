import { ImageFlag, type ImageFile } from '../types/library';

type SetFlag = (flag: ImageFlag | null, paths: string[], options: { exact: true }) => void;

/**
 * Flags the extra copies as rejected, and nothing else (`exact` keeps RAW+JPEG groups and stacks from
 * widening the list). Returns a function that gives every file the flag it had before.
 */
export function markExtrasRejected(images: ImageFile[], extras: string[], setFlag: SetFlag): () => void {
  const before = new Map(images.map((image) => [image.path, image.flag ?? null]));
  setFlag(ImageFlag.Reject, extras, { exact: true });
  return () => {
    const byFlag = new Map<ImageFlag | null, string[]>();
    for (const path of extras) {
      const flag = before.get(path) ?? null;
      const same = byFlag.get(flag);
      if (same) same.push(path);
      else byFlag.set(flag, [path]);
    }
    byFlag.forEach((paths, flag) => setFlag(flag, paths, { exact: true }));
  };
}
