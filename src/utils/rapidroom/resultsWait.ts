// #1086: a Library undo or redo changes a photo's file and then brings the open photo to the same edit.
// An AI result that arrived in between would make a new edit out of values that the undo takes back.
const running = new Set<Promise<unknown>>();

/** Not over before the next Ctrl+Z that waited for this step has begun. */
const pause = () => new Promise<void>((resolve) => setTimeout(resolve));

export const holdResults = <T>(step: Promise<T>): Promise<T> => {
  const held = step.then(pause, pause);
  running.add(held);
  void held.then(() => running.delete(held));
  return step;
};

export const isLibraryUndoRunning = () => running.size > 0;

/** Afterwards, look again at which photo is open and what its edit is. */
export const waitForLibraryUndo = async (): Promise<void> => {
  while (running.size) await Promise.all(running);
};
