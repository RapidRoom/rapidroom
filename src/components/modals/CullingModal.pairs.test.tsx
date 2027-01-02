// @vitest-environment jsdom
// #1360: a RAW+JPEG pair in the Culling window and its results.
import { act, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useFileOperations } from '../../hooks/useFileOperations';
import { useLibraryActions } from '../../hooks/useLibraryActions';
import { useSortedLibrary } from '../../hooks/useSortedLibrary';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useNavigatorStore } from '../../store/useNavigatorStore';
import { followReviewPaths, reviewPaths, reviewViewId, useReviewStore } from '../../store/useReviewStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { listWork } from '../../test/listWork';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { ImageFlag, type CullingSuggestions, type ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { forgetLibraryChanges, nextLibraryUndo, undoLibraryChange } from '../../utils/libraryUndo';
import { holdRatings } from '../../utils/rapidroom/pendingValues';
import type { MainLibraryProps } from '../panel/MainLibrary';
import PhotoGroupsView from '../panel/library/PhotoGroupsView';
import CullingModal from './CullingModal';

const translate = (key: string, options?: { count?: number }) =>
  options?.count === undefined ? key : `${key}:${options.count}`;
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: translate }) }));
vi.mock('i18next', () => ({
  default: { t: (key: string, options?: { count?: number }) => translate(key, options), exists: () => false },
}));
interface GridProps {
  sections: { images: ImageFile[]; bestPath?: string }[];
  renderItemActions(image: ImageFile, section: unknown, width: number): ReactNode;
}
vi.mock('../panel/library/LibraryGrid', () => ({
  default: ({ sections, renderItemActions }: GridProps) =>
    sections.map((section, index) => (
      <div key={index} data-group>
        {section.images.map((image) => (
          <section key={image.path} data-path={image.path} data-best={section.bestPath === image.path}>
            {renderItemActions(image, section, 200)}
          </section>
        ))}
      </div>
    )),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initial = {
  library: useLibraryStore.getState(),
  navigator: useNavigatorStore.getState(),
  review: useReviewStore.getState(),
  settings: useSettingsStore.getState(),
  ui: useUIStore.getState(),
};
let root: Root;
let host: HTMLElement;
let actions: ReturnType<typeof useLibraryActions>;
let files: ReturnType<typeof useFileOperations>;
let library: ReturnType<typeof useSortedLibrary>;
/** What the backend has. */
let disk: Map<string, Partial<ImageFile>>;

const stemOf = (path: string) => path.replace(/\.[^.]*$/, '');
/** Lists files as the backend does: a pair needs both halves in the list. */
const list = (paths: string[]) => {
  const isCopy = (path: string) => path.includes('?vc=');
  const found = paths.filter((path) => disk.has(path));
  const count = new Map<string, number>();
  found.filter((path) => !isCopy(path)).forEach((path) => count.set(stemOf(path), (count.get(stemOf(path)) ?? 0) + 1));
  const imageList = found.map(
    (path) =>
      ({
        flag: null,
        tags: [],
        is_edited: false,
        ...disk.get(path),
        path,
        is_raw: path.includes('.ARW'),
        is_virtual_copy: isCopy(path),
        group_id: !isCopy(path) && count.get(stemOf(path))! > 1 ? stemOf(path) : null,
      }) as ImageFile,
  );
  const imageRatings = Object.fromEntries(imageList.flatMap(({ path, rating }) => (rating ? [[path, rating]] : [])));
  useLibraryStore.setState({ imageList, imageRatings, multiSelectedPaths: [], libraryActivePath: null });
};

function Results() {
  actions = useLibraryActions();
  files = useFileOperations(vi.fn(), vi.fn(), vi.fn(), vi.fn(), []);
  library = useSortedLibrary();
  const isResults = useLibraryStore((state) => state.activeAlbumId) === reviewViewId('culling');
  const props = { imageList: library.displayList } as unknown as MainLibraryProps;
  return isResults && <PhotoGroupsView {...props} kind="culling" isFiltered={false} selectionModeActive={false} />;
}

const settings = (appSettings: Partial<AppSettings>) =>
  useSettingsStore.setState({ appSettings: { grouping: 'raw', ...appSettings } as AppSettings });
const open = (photos: Record<string, Partial<ImageFile>>) => {
  disk = new Map(Object.entries(photos));
  list(Object.keys(photos));
};
const result = (path: string, qualityScore = 0.5) => ({
  path,
  qualityScore,
  sharpness: 20,
  exposure: 1,
  eyesClosed: false,
});
const press = async (button: Element | null | undefined) => {
  await act(async () => void (button as HTMLButtonElement).click());
};
const buttonNamed = (text: string) => [...host.querySelectorAll('button')].find((b) => b.textContent?.startsWith(text));

/** Runs the Culling window for these photos. Returns what was asked to be calculated. */
const cull = async (paths: string[], answer: Partial<CullingSuggestions>) => {
  mockCommand(Invokes.CullImages, () => ({
    similarGroups: [],
    blurryImages: [],
    closedEyes: [],
    failedPaths: [],
    ...answer,
  }));
  await act(async () =>
    root.render(
      <>
        <CullingModal isOpen onClose={vi.fn()} imagePaths={paths} />
        <Results />
      </>,
    ),
  );
  await press(buttonNamed('modals.culling.startCulling'));
  const call = invoke.mock.calls.filter(([command]) => command === Invokes.CullImages).at(-1);
  return call![1] as { paths: string[]; protectedPaths: string[] };
};

const shown = () =>
  [...host.querySelectorAll('[data-group]')].map((group) =>
    [...group.querySelectorAll('section')].map((photo) => photo.getAttribute('data-path')),
  );
const photo = (path: string) => host.querySelector(`section[data-path="${path}"]`)!;
const keep = (path: string) => press(photo(path).querySelector('[aria-label="library.duplicates.keep"]'));
const reject = (path: string) => press(photo(path).querySelector('[aria-label="library.duplicates.reject"]'));
const flags = () =>
  Object.fromEntries(useLibraryStore.getState().imageList.flatMap(({ path, flag }) => (flag ? [[path, flag]] : [])));
const { Pick, Reject } = ImageFlag;

const PAIRS = { '/p/1.ARW': {}, '/p/1.JPG': {}, '/p/2.ARW': {}, '/p/2.JPG': {}, '/p/3.ARW': {} };
const SIMILAR = { similarGroups: [[result('/p/1.ARW', 0.9), result('/p/2.ARW', 0.4), result('/p/3.ARW', 0.3)]] };

beforeEach(() => {
  resetTauriMock();
  mockCommand(Invokes.SetFlagForPaths, () => []);
  mockCommand(Invokes.SetRatingForPaths, () => []);
  mockCommand(Invokes.SetColorLabelForPaths, () => []);
  mockCommand('is_on_network_share', () => false);
  settings({});
  useUIStore.setState({ activeView: 'library' });
  useNavigatorStore.setState({
    actions: {
      openPaths: (activeAlbumId: string, _name: string, paths: string[]) => {
        useLibraryStore.setState({ activeAlbumId });
        list(paths);
      },
    } as unknown as NonNullable<ReturnType<typeof useNavigatorStore.getState>['actions']>,
  });
  host = document.createElement('div');
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  forgetLibraryChanges();
  useLibraryStore.setState(initial.library, true);
  useNavigatorStore.setState(initial.navigator, true);
  useReviewStore.setState(initial.review, true);
  useSettingsStore.setState(initial.settings, true);
  useUIStore.setState(initial.ui, true);
});

it('calculates one half of a pair and shows the pair once, with its badge', async () => {
  open(PAIRS);
  const asked = await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  expect(asked.paths).toEqual(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW']);
  expect(shown()).toEqual([['/p/1.ARW', '/p/2.ARW', '/p/3.ARW']]);
  expect(library.total).toBe(3);
  expect(library.badges?.get('/p/1')?.label).toBe('ARW+JPG');
  expect(host.textContent).toContain('library.duplicates.photos:3');
  expect(buttonNamed('library.review.rejectSuggested')?.textContent).toBe('library.review.rejectSuggested:2');
});

it('also calculates a pair once when both halves are selected', async () => {
  open(PAIRS);
  const asked = await cull(['/p/1.ARW', '/p/1.JPG', '/p/2.ARW'], SIMILAR);
  expect(asked.paths).toEqual(['/p/1.ARW', '/p/2.ARW']);
});

it('Keep and Reject reach both halves, and Undo gives each its own flag back', async () => {
  open({ ...PAIRS, '/p/2.JPG': { flag: Pick }, '/p/1.JPG': { flag: Reject } });
  await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  const before = flags();
  expect(before).toEqual({ '/p/2.JPG': Pick, '/p/1.JPG': Reject });

  await keep('/p/1.ARW');
  const kept = { '/p/1.ARW': Pick, '/p/1.JPG': Pick, '/p/2.ARW': Reject, '/p/2.JPG': Reject, '/p/3.ARW': Reject };
  expect(flags()).toEqual(kept);
  await act(async () => void (await undoLibraryChange()));
  expect(flags()).toEqual(before);

  await reject('/p/2.ARW');
  expect(flags()).toEqual({ ...before, '/p/2.ARW': Reject, '/p/2.JPG': Reject });
  await act(async () => void (await undoLibraryChange()));
  expect(flags()).toEqual(before);
});

it('Reject suggested reaches both halves and counts photos, and Delete rejected gets both files', async () => {
  open(PAIRS);
  await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  await press(buttonNamed('library.review.rejectSuggested'));
  expect(flags()).toEqual({ '/p/2.ARW': Reject, '/p/2.JPG': Reject, '/p/3.ARW': Reject });
  expect(nextLibraryUndo()?.label).toBe('library.review.rejectSuggested:2');
  await act(async () => files.handleDeleteRejected());
  expect(useUIStore.getState().confirmModalState.message).toBe('library.reject.deleteMessage:3');
});

it('stars and labels in the results reach both halves', async () => {
  open(PAIRS);
  await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  await act(async () => actions.handleRate(4, ['/p/2.ARW']));
  await act(async () => void actions.handleSetColorLabel('red', ['/p/2.ARW']));
  expect(invoke).toHaveBeenCalledWith(
    Invokes.SetRatingForPaths,
    expect.objectContaining({ paths: ['/p/2.ARW', '/p/2.JPG'] }),
  );
  expect(invoke).toHaveBeenCalledWith(
    Invokes.SetColorLabelForPaths,
    expect.objectContaining({ paths: ['/p/2.ARW', '/p/2.JPG'] }),
  );
});

it('a pick or stars on the half that is not shown protect the pair', async () => {
  open({ ...PAIRS, '/p/2.JPG': { rating: 3 } });
  const asked = await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  expect(asked.protectedPaths).toEqual(['/p/2.ARW']);
  expect(buttonNamed('library.review.rejectSuggested')?.textContent).toBe('library.review.rejectSuggested:1');
  // Given by something that reaches one file only.
  await act(async () =>
    useLibraryStore.setState((state) => ({
      imageRatings: {},
      imageList: state.imageList.map((image) => (image.path === '/p/2.JPG' ? { ...image, flag: Pick } : image)),
    })),
  );
  expect(buttonNamed('library.review.rejectSuggested')?.textContent).toBe('library.review.rejectSuggested:1');
});

it('a pair that is shown as two photos stays two', async () => {
  settings({ groupEditedFiles: false });
  open({ ...PAIRS, '/p/2.ARW': { is_edited: true } });
  const asked = await cull(['/p/1.ARW', '/p/2.ARW', '/p/2.JPG'], {
    similarGroups: [[result('/p/1.ARW', 0.9), result('/p/2.JPG', 0.5), result('/p/2.ARW', 0.4)]],
  });
  expect(asked.paths).toEqual(['/p/1.ARW', '/p/2.ARW', '/p/2.JPG']);
  expect(shown()).toEqual([['/p/1.ARW', '/p/2.JPG', '/p/2.ARW']]);
  await reject('/p/2.ARW');
  expect(flags()).toEqual({ '/p/2.ARW': Reject });
});

it('two files of one shot are not each other’s similar photo', async () => {
  settings({ grouping: 'off' });
  open(PAIRS);
  await cull(['/p/1.ARW', '/p/1.JPG', '/p/2.ARW'], {
    similarGroups: [[result('/p/1.JPG', 0.9), result('/p/1.ARW', 0.8), result('/p/2.ARW', 0.4)]],
  });
  expect(useReviewStore.getState().suggestedRejects).toEqual(['/p/2.ARW']);
  await keep('/p/1.JPG');
  expect(flags()).toEqual({ '/p/1.JPG': Pick, '/p/2.ARW': Reject });
  // Only the two files of the first shot are left.
  await act(async () => list(['/p/1.JPG', '/p/1.ARW']));
  expect(shown()).toEqual([]);
});

it('a virtual copy of the best photo is not suggested, and a copy to keep protects its original', async () => {
  open({ '/p/1.ARW': {}, '/p/1.ARW?vc=a': {}, '/p/2.ARW': {}, '/p/2.ARW?vc=b': { flag: Pick }, '/p/3.ARW': {} });
  await cull(Object.keys(Object.fromEntries(disk)), {
    similarGroups: [['/p/1.ARW', '/p/1.ARW?vc=a', '/p/2.ARW', '/p/2.ARW?vc=b', '/p/3.ARW'].map((path) => result(path))],
  });
  expect(useReviewStore.getState().suggestedRejects).toEqual(['/p/3.ARW']);
});

it('the results follow a change of the half that is shown, and a rename of both', async () => {
  open(PAIRS);
  await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  await act(async () => settings({ grouping: 'jpeg' }));
  expect(shown()).toEqual([['/p/1.JPG', '/p/2.JPG', '/p/3.ARW']]);
  expect(photo('/p/1.JPG').getAttribute('data-best')).toBe('true');
  expect(photo('/p/2.JPG').textContent).toContain('library.review.score');

  const follow = (path: string) => path.replace('/p/2.', '/q/Trip.');
  disk = new Map([...disk].map(([path, values]) => [follow(path), values]));
  await act(async () => {
    followReviewPaths(follow);
    list(reviewPaths(reviewViewId('culling'))!);
  });
  expect(shown()).toEqual([['/p/1.JPG', '/q/Trip.JPG', '/p/3.ARW']]);
  await press(buttonNamed('library.review.rejectSuggested'));
  expect(flags()).toEqual({ '/q/Trip.JPG': Reject, '/q/Trip.ARW': Reject, '/p/3.ARW': Reject });
});

it('a rejection that waits for a rename reaches both halves, also when another folder is open by then', async () => {
  open(PAIRS);
  await cull(['/p/1.ARW', '/p/2.ARW', '/p/3.ARW'], SIMILAR);
  let finish = () => {};
  void holdRatings(new Promise<void>((resolve) => (finish = resolve)));
  await reject('/p/2.ARW');
  const sent = () =>
    invoke.mock.calls.filter(([command]) => command === Invokes.SetFlagForPaths).map(([, args]) => args);
  expect(sent()).toEqual([]);
  await act(async () => {
    useLibraryStore.setState({ activeAlbumId: null });
    list([]);
    finish();
    await new Promise((resume) => setTimeout(resume, 20));
  });
  expect(sent()).toEqual([{ flag: Reject, paths: ['/p/2.ARW', '/p/2.JPG'] }]);
});

it('results without the other halves go on as before', async () => {
  open(PAIRS);
  useReviewStore.setState({
    groups: {
      duplicates: null,
      culling: [{ reason: 'similar', paths: ['/p/1.ARW', '/p/2.ARW'], best: '/p/1.ARW', scores: { '/p/1.ARW': 9 } }],
    },
    suggestedRejects: ['/p/2.ARW'],
  });
  useLibraryStore.setState({ activeAlbumId: reviewViewId('culling') });
  list(['/p/1.ARW', '/p/2.ARW']);
  await act(async () => root.render(<Results />));
  expect(shown()).toEqual([['/p/1.ARW', '/p/2.ARW']]);
  await press(buttonNamed('library.review.rejectSuggested'));
  expect(flags()).toEqual({ '/p/2.ARW': Reject });
});

it('goes through many pairs a few times, and not through all of them for each', async () => {
  const COUNT = 1000;
  const numbers = Array.from({ length: COUNT }, (_, i) => i);
  open(Object.fromEntries(numbers.flatMap((i) => [`/p/${i}.ARW`, `/p/${i}.JPG`].map((path) => [path, {}]))));
  const raws = numbers.map((i) => `/p/${i}.ARW`);
  const groups = numbers.filter((i) => i % 10 === 0).map((i) => raws.slice(i, i + 10).map((path) => result(path)));
  const work = await listWork(async () => {
    await cull(raws, { similarGroups: groups });
    await press(buttonNamed('library.review.rejectSuggested'));
    await act(async () => followReviewPaths((path) => path.replace('/p/', '/q/')));
  });
  expect(Object.keys(flags())).toHaveLength(COUNT * 1.8);
  // One search through the list for each photo would add COUNT * COUNT.
  expect(work).toBeLessThan(COUNT * 1500);
});
