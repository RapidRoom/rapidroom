// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { undoLibraryChange } from '../../utils/libraryUndo';
import { moveWithEdits } from '../../utils/rapidroom/moveWithEdits';
import { holdRatings, noteNewNames } from '../../utils/rapidroom/pendingValues';
import { useLibraryActions } from '../useLibraryActions';
import { useShownRatings } from './useShownRatings';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const A = '/p/a.raw';
const B = '/p/b.raw';
let root: Root;
let shown: Record<string, number>;
let actions: ReturnType<typeof useLibraryActions>;
const Page = () => {
  shown = useShownRatings();
  actions = useLibraryActions();
  return null;
};
const wait = (ms = 20) => act(async () => void (await new Promise((resolve) => setTimeout(resolve, ms))));
const list = (...paths: string[]) =>
  useLibraryStore.setState({ imageList: paths.map((path) => ({ path, rating: 0, flag: null }) as ImageFile) });
const rate = (stars: number, path = A) => act(async () => actions.handleRate(stars, [path]));
const written = () =>
  invoke.mock.calls.filter(([command]) => command === Invokes.SetRatingForPaths).map(([, args]) => args);

/** A move that runs until `end` is called. */
const startMove = async () => {
  let end = (_error?: string) => {};
  const moving = moveWithEdits(
    [A],
    () => new Promise<void>((resolve, reject) => (end = (error) => (error ? reject(new Error(error)) : resolve()))),
    () => ({ [A]: '/q/a.raw' }),
  ).catch(() => {});
  await wait();
  return async (error?: string) => {
    await act(async () => end(error));
    await moving;
    await wait();
  };
};

beforeEach(async () => {
  resetTauriMock();
  mockCommand(Invokes.SetRatingForPaths, () => null);
  useLibraryStore.setState({ imageRatings: {} });
  list(A, B);
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Page)));
});
afterEach(() => act(async () => root.unmount()));

it('stars given while the photo moves show at once and are written once, in the new place', async () => {
  const end = await startMove();
  await rate(3);
  expect(shown[A]).toBe(3);
  await rate(3);
  expect(shown[A]).toBe(0);
  await rate(4);
  expect(shown).toEqual({ [A]: 4 });
  expect(useLibraryStore.getState().imageRatings).toEqual({});
  expect(written()).toEqual([]);

  await end();
  expect(written().map((args) => args?.rating)).toEqual([3, 0, 4]);
  expect(written().every((args) => `${args?.paths}` === '/q/a.raw')).toBe(true);
  expect(shown).toBe(useLibraryStore.getState().imageRatings);
});

it('stars stay when the move fails, and go with Ctrl+Z', async () => {
  const end = await startMove();
  await rate(2);
  await rate(5);
  await act(async () => void (await undoLibraryChange()));
  expect(shown[A]).toBe(2);
  await end('disk full');
  expect(shown).toBe(useLibraryStore.getState().imageRatings);
  expect(shown[A]).toBe(2);
});

it('stars go along when two photos swap their names', async () => {
  let end = () => {};
  const renaming = holdRatings(new Promise<void>((resolve) => (end = resolve)));
  await rate(3, A);
  const swap = (path: string) => ({ [A]: B, [B]: A })[path] ?? path;
  await act(async () => noteNewNames(swap, [A, B]));
  expect(shown).toEqual({ [B]: 3 });
  await act(async () => end());
  await renaming;
  await wait();
  expect(shown).toEqual({ [B]: 3 });
  expect(written()).toMatchObject([{ paths: [B], rating: 3 }]);
});

it('newer stars show when the photo has left the list while its move still runs', async () => {
  const end = await startMove();
  await rate(3);
  list(B);
  await rate(5);
  expect(shown[A]).toBe(5);
  await end();
  expect(written().map((args) => args?.rating)).toEqual([3, 5]);
});

it('the same stars again stay on a photo that is rejected, before the move or during it', async () => {
  useLibraryStore.setState({
    imageList: [{ path: A, rating: 3, flag: ImageFlag.Reject } as ImageFile],
    imageRatings: { [A]: 3 },
  });
  mockCommand(Invokes.SetFlagForPaths, () => null);
  const end = await startMove();
  await rate(3);
  expect(shown[A]).toBe(3);
  await act(async () => actions.handleToggleFlag(ImageFlag.Reject, [A]));
  await rate(3);
  expect(shown[A]).toBe(3);
  await rate(3);
  expect(shown[A]).toBe(0);
  await end();
  expect(written().map((args) => args?.rating)).toEqual([3, 3, 0]);
});
