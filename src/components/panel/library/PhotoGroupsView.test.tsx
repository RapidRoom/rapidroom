// @vitest-environment jsdom
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mockCommand, resetTauriMock } from '../../../test/tauriMock';
import PhotoGroupsView from './PhotoGroupsView';
import { useDropHiddenSelection } from '../../../hooks/rapidroom/useDropHiddenSelection';
import { useLibraryActions } from '../../../hooks/useLibraryActions';
import { useSortedLibrary } from '../../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { reviewViewId, useReviewStore } from '../../../store/useReviewStore';
import { useUIStore } from '../../../store/useUIStore';
import { Invokes } from '../../../types/invokes';
import { FlagStatus, ImageFlag, type ImageFile } from '../../../types/library';
import type { MainLibraryProps } from '../MainLibrary';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
interface GridProps {
  sections: { images: ImageFile[] }[];
  renderItemActions(image: ImageFile, section: unknown, width: number): ReactNode;
}
vi.mock('./LibraryGrid', () => ({
  default: ({ sections, renderItemActions }: GridProps) =>
    sections.map((section) =>
      section.images.map((image) => <section key={image.path}>{renderItemActions(image, section, 200)}</section>),
    ),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = { library: useLibraryStore.getState(), review: useReviewStore.getState(), ui: useUIStore.getState() };
const PATHS = ['/a.raw', '/b.raw', '/c.raw'];
let root: Root;
let host: HTMLElement;
let actions: ReturnType<typeof useLibraryActions>;

function Harness() {
  actions = useLibraryActions();
  const { displayList } = useSortedLibrary();
  const multiSelectedPaths = useLibraryStore((state) => state.multiSelectedPaths);
  const activePath = useLibraryStore((state) => state.libraryActivePath);
  useDropHiddenSelection(displayList, true);
  const props = { imageList: displayList, multiSelectedPaths, activePath } as unknown as MainLibraryProps;
  return <PhotoGroupsView {...props} kind="culling" isFiltered selectionModeActive={false} />;
}

const selection = () => {
  const { multiSelectedPaths, libraryActivePath } = useLibraryStore.getState();
  return { multiSelectedPaths, libraryActivePath };
};

beforeEach(async () => {
  resetTauriMock();
  mockCommand(Invokes.SetFlagForPaths, () => undefined);
  useUIStore.setState({ activeView: 'library' });
  useReviewStore.setState({ groups: { duplicates: null, culling: [{ reason: 'blurry', paths: PATHS }] } });
  useLibraryStore.setState({
    activeAlbumId: reviewViewId('culling'),
    imageList: PATHS.map((path) => ({ path, flag: null, tags: [] }) as unknown as ImageFile),
    filterCriteria: { ...initial.library.filterCriteria, flagStatus: FlagStatus.Unflagged },
    libraryActivePath: '/b.raw',
    multiSelectedPaths: ['/b.raw'],
  });
  host = document.createElement('div');
  root = createRoot(host);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  useLibraryStore.setState(initial.library, true);
  useReviewStore.setState(initial.review, true);
  useUIStore.setState(initial.ui, true);
});

it('goes on to the next result when a filter hides the rejected photo', async () => {
  await act(async () => actions.handleSetFlag(ImageFlag.Reject));
  expect(selection()).toEqual({ multiSelectedPaths: ['/c.raw'], libraryActivePath: '/c.raw' });
});

it('keeps the photo selected when its rejection cannot be saved', async () => {
  mockCommand(Invokes.SetFlagForPaths, () => Promise.reject(new Error('read-only folder')));
  await act(async () => actions.handleSetFlag(ImageFlag.Reject));
  expect(selection()).toEqual({ multiSelectedPaths: ['/b.raw'], libraryActivePath: '/b.raw' });
});

it('drops photos from the selection that a filter hides', async () => {
  useLibraryStore.setState({ multiSelectedPaths: ['/a.raw', '/b.raw'] });
  await act(async () =>
    useLibraryStore.setState((state) => ({
      imageList: state.imageList.map((i) => (i.path === '/b.raw' ? { ...i, flag: ImageFlag.Reject } : i)),
    })),
  );
  expect(selection()).toEqual({ multiSelectedPaths: ['/a.raw'], libraryActivePath: '/a.raw' });
});

it('says why the best photo of a group is a suggested reject', async () => {
  await act(async () =>
    useReviewStore.setState({
      groups: {
        duplicates: null,
        culling: [
          { reason: 'similar', paths: ['/a.raw', '/b.raw'], best: '/a.raw', scores: { '/a.raw': 0.8, '/b.raw': 0.4 } },
          { reason: 'blurry', paths: ['/a.raw'], scores: { '/a.raw': 12 } },
        ],
      },
      suggestedRejects: ['/a.raw', '/b.raw'],
    }),
  );
  const [best, other] = [...host.querySelectorAll('section')].map((photo) => photo.textContent);
  expect(best).toContain('library.review.isBlurry');
  expect(other).not.toContain('library.review.isBlurry');
});
