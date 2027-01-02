// @vitest-environment jsdom
// #1320: a star or flag for the whole stack also reaches photos that an album does not have.
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { useLibraryStore } from '../../store/useLibraryStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { forgetLibraryChanges, redoLibraryChange, undoLibraryChange } from '../../utils/libraryUndo';
import { useLibraryActions } from '../useLibraryActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const [COVER, SECOND, THIRD] = ['/p/cover.raw', '/p/second.raw', '/p/third.raw'];
type Values = { rating: number; flag: ImageFlag | null };
let disk: Record<string, Values>;
let refused: string[];
let actions: ReturnType<typeof useLibraryActions>;
let root: Root;
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done, 20))));

const write =
  (change: (values: Values, args: Record<string, unknown>) => Values) => (args?: Record<string, unknown>) => {
    const paths = args!.applyToStack ? Object.keys(disk) : (args!.paths as string[]);
    paths.filter((path) => !refused.includes(path)).forEach((path) => (disk[path] = change(disk[path], args!)));
    return paths.filter((path) => refused.includes(path)).map((path) => ({ path, reason: 'damaged' }));
  };

beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  refused = [];
  disk = {
    [COVER]: { rating: 1, flag: null },
    [SECOND]: { rating: 4, flag: ImageFlag.Pick },
    [THIRD]: { rating: 0, flag: ImageFlag.Reject },
  };
  mockCommand(Invokes.StackMemberPaths, () => Object.keys(disk));
  mockCommand(Invokes.ReadPendingValues, (args) =>
    (args!.paths as string[]).map((path) => ({ path, ...disk[path], tags: null, label: null })),
  );
  mockCommand(
    Invokes.SetFlagForPaths,
    write((values, { flag }) => ({ ...values, flag: flag as ImageFlag | null })),
  );
  mockCommand(
    Invokes.SetRatingForPaths,
    write(({ flag }, args) => {
      const rating = args.rating as number;
      return { rating, flag: rating > 0 && flag === ImageFlag.Reject ? null : flag };
    }),
  );
  // The album has only the cover.
  useLibraryStore.setState({
    applyMetadataToStack: true,
    imageList: [{ path: COVER, flag: null, tags: [], stack: { id: 'burst', position: 0 } } as unknown as ImageFile],
    imageRatings: { [COVER]: 1 },
    multiSelectedPaths: [],
    libraryActivePath: null,
  });
  function Harness() {
    actions = useLibraryActions();
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});
afterEach(async () => {
  await act(async () => root.unmount());
  useLibraryStore.setState({ applyMetadataToStack: false });
});

it('takes a flag back from the members of the stack that the album does not have', async () => {
  const before = structuredClone(disk);
  actions.handleSetFlag(ImageFlag.Reject, [COVER]);
  await settle();
  const after = structuredClone(disk);
  expect(Object.values(after).map(({ flag }) => flag)).toEqual(Array(3).fill(ImageFlag.Reject));
  await act(() => undoLibraryChange());
  expect(disk).toEqual(before);
  await act(() => redoLibraryChange());
  expect(disk).toEqual(after);
});

it('gives each member its own stars and its Reject back, also when undo is pressed at once', async () => {
  const before = structuredClone(disk);
  actions.handleRate(5, [COVER]);
  await act(() => undoLibraryChange());
  await settle();
  expect(disk).toEqual(before);
});

it('leaves a member out that could not be saved', async () => {
  refused = [SECOND];
  actions.handleRate(5, [COVER]);
  await settle();
  refused = [];
  disk[SECOND] = { rating: 2, flag: null };
  await act(() => undoLibraryChange());
  expect(disk[SECOND]).toEqual({ rating: 2, flag: null });
  expect(disk[THIRD]).toEqual({ rating: 0, flag: ImageFlag.Reject });
});
