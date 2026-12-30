// #1086: a Library undo or redo changes a photo's file and then brings the open photo to the same edit.
// An AI result that arrived in between would make a new edit out of values that the undo takes back.
const running = new Map<Promise<unknown>, string[]>();

/** Not over before the next Ctrl+Z that waited for this step has begun. */
const pause = () => new Promise<void>((resolve) => setTimeout(resolve));

export const holdResults = <T>(paths: string[], step: Promise<T>): Promise<T> => {
  const held = step.then(pause, pause);
  running.set(held, paths);
  void held.then(() => running.delete(held));
  return step;
};

const stepsOf = (path?: string | null) =>
  [...running].filter(([, paths]) => path && paths.includes(path)).map(([held]) => held);

export const isLibraryUndoRunning = (path: string) => stepsOf(path).length > 0;

/**
 * Waits only for steps with this photo: one that hangs must not keep back the results of others.
 * Afterwards, look again at which photo is open and what its edit is.
 */
export const waitForLibraryUndo = async (path?: string | null): Promise<void> => {
  for (let steps; (steps = stepsOf(path)).length;) await Promise.all(steps);
};
