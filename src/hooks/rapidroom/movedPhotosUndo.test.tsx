// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type ImageFile } from '../../types/library';
import { trackPhotoMove } from '../../utils/filterExitUndo';
import { forgetLibraryChanges, undoLibraryChange, useLibraryHistory } from '../../utils/libraryUndo';
import { useLibraryActions } from '../useLibraryActions';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('i18next', () => ({
  default: { t: (key: string, values?: { action?: string }) => `${key} ${values?.action ?? ''}`, language: 'en' },
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { isActive: vi.fn(() => false), update: vi.fn(), dismiss: vi.fn(), error: vi.fn() }),
}));

let actions: ReturnType<typeof useLibraryActions>;

const flagWrites = () =>
  invoke.mock.calls.filter(([command]) => command === Invokes.SetFlagForPaths).map(([, args]) => args);
const shown = () =>
  vi
    .mocked(toast)
    .mock.calls.map(([content]) =>
      typeof content === 'string' ? content : (content as { props: { message: string } }).props.message,
    );

const move = (path: string) =>
  act(async () => void (await trackPhotoMove(Promise.resolve({ moved: { [path]: `/dest${path}` } }))));

beforeEach(async () => {
  resetTauriMock();
  forgetLibraryChanges();
  mockCommand(Invokes.SetFlagForPaths, () => undefined);
  useUIStore.setState({ activeView: 'library' });
  useLibraryStore.setState({
    imageList: ['/a.raw', '/b.raw'].map((path) => ({ path, rating: 0, tags: [], flag: null }) as unknown as ImageFile),
  });
  function Harness() {
    actions = useLibraryActions(vi.fn());
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});

const flag = (path: string) => act(async () => actions.handleSetFlag(ImageFlag.Pick, [path]));

it('says nothing was undone for moved photos, and takes the step before with the same key', async () => {
  await flag('/b.raw');
  await flag('/a.raw');
  await move('/a.raw');
  invoke.mockClear();
  vi.mocked(toast).mockClear();

  await act(() => undoLibraryChange());

  expect(flagWrites()).toEqual([{ paths: ['/b.raw'], flag: null }]);
  expect(shown()).toEqual([
    expect.stringMatching(/^library\.navigator\.undo\.photosGone /),
    expect.stringMatching(/^library\.navigator\.undo\.undone /),
  ]);
  expect(useLibraryHistory.getState().past).toHaveLength(0);
});

it('only says that the photos are gone when there is no step before', async () => {
  await flag('/a.raw');
  await move('/a.raw');
  vi.mocked(toast).mockClear();

  await act(() => undoLibraryChange());

  expect(shown()).toEqual([expect.stringMatching(/^library\.navigator\.undo\.photosGone /)]);
});
