import { trackCommand } from '../libraryMetadataWrites';
import { commandLine } from '../photoWriteQueue';
import { askedAt, inValueOrder, namesNow, type ValueEdit } from './pendingValues';

/**
 * For values of one kind that have a line of their own (stacks, photo dates): they don't wait for keywords that are
 * being given, which takes minutes for many photos. `run` gets the names that the photos have once no rename runs,
 * and `edit.at` is the place of its step. Ctrl+Z pressed meanwhile waits for it.
 */
export const valueLine = () => {
  const inLine = commandLine();
  return <T>(paths: string[], run: (names: string[], edit: ValueEdit) => Promise<T>): Promise<T | undefined> =>
    trackCommand(
      inValueOrder(askedAt(), (edit) => {
        edit.earlier = null;
        return inLine(paths, async (photos) => {
          const names = await namesNow(photos.names(), edit);
          return names?.length ? photos.withNames((now) => run(now, edit)) : undefined;
        });
      }),
    );
};
