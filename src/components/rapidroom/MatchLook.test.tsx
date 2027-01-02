// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import type { SelectedImage } from '../../types/editor';
import { Panel } from '../../types/ui';
import { INITIAL_ADJUSTMENTS, type Adjustments, type Curves } from '../../utils/adjustments';
import { holdPhotoWrites, queuePhotoWrite } from '../../utils/photoWriteQueue';
import { matchLookOf, openMatchLook, setMatchLookAmount, useMatchLook } from '../../utils/rapidroom/matchLook';
import { MatchLookAmount, MatchLookPicker } from './MatchLook';

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), open: vi.fn(), error: vi.fn(), info: vi.fn(), warning: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke, convertFileSrc: (path: string) => path }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: mocks.open }));
vi.mock('react-toastify', () => ({ toast: { error: mocks.error, info: mocks.info, warning: mocks.warning } }));
vi.mock('../../utils/thumbnails', () => ({ requestThumbnails: () => () => undefined }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: { name?: string }) => [key, values?.name].filter(Boolean).join(' '),
  }),
}));
vi.mock('i18next', () => ({
  default: { t: (key: string, values?: { error?: string }) => [key, values?.error].filter(Boolean).join(' ') },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
(globalThis as { ResizeObserver?: unknown }).ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const curve = (middle: number) => [
  { x: 0, y: 0 },
  { x: 128, y: middle },
  { x: 255, y: 255 },
];
const look = (middle: number, saturation: number): { curves: Curves; saturation: number } => ({
  curves: { luma: curve(middle), red: curve(130), green: curve(128), blue: curve(120) },
  saturation,
});
const photo = (path: string) =>
  ({ path, width: 6000, height: 4000, isRaw: true, exif: {}, isReady: true, thumbnailUrl: '' }) as SelectedImage;

const editorInitial = useEditorStore.getState();
const libraryInitial = useLibraryStore.getState();
const edit = { ...INITIAL_ADJUSTMENTS, exposure: 0.5, saturation: 20 } as Adjustments;
let answer: unknown;
let container: HTMLDivElement;
let root: Root;
let setAdjustments: ReturnType<typeof useEditorActions>['setAdjustments'];

function Harness() {
  setAdjustments = useEditorActions().setAdjustments;
  return (
    <>
      <MatchLookPicker />
      <MatchLookAmount />
    </>
  );
}

const editor = () => useEditorStore.getState();
const match = (reference: string) => act(async () => matchLookOf(reference, setAdjustments));
const button = (text: string) =>
  [...document.body.querySelectorAll('button')].find((element) => element.textContent === text);
const click = (element: Element) =>
  act(async () => void element.dispatchEvent(new MouseEvent('click', { bubbles: true })));
/** A match that runs until `finish` or `fail`. */
const begin = async (reference: string) => {
  let finish!: (value: unknown) => void;
  let fail!: (error: unknown) => void;
  let done!: Promise<void>;
  answer = new Promise((resolve, reject) => ([finish, fail] = [resolve, reject]));
  await act(async () => void (done = matchLookOf(reference, setAdjustments)));
  const end = (how: () => void) =>
    act(async () => {
      how();
      await done;
    });
  return { finish: () => end(() => finish(look(100, 10))), fail: (error: unknown) => end(() => fail(error)) };
};
const amount = (value: number) => act(async () => setMatchLookAmount(value, setAdjustments));

beforeEach(async () => {
  answer = look(100, 10);
  mocks.invoke.mockImplementation((command: string) => Promise.resolve(command === 'match_look' ? answer : null));
  useEditorStore.setState(editorInitial, true);
  useEditorStore.setState({
    selectedImage: photo('/a/photo.raw'),
    adjustments: edit,
    history: [edit],
    historyIndex: 0,
  });
  useMatchLook.setState({ isPicking: false, working: null, applied: null });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  mocks.invoke.mockReset();
  mocks.open.mockReset();
  mocks.error.mockReset();
  mocks.info.mockReset();
  mocks.warning.mockReset();
  useEditorStore.setState(editorInitial, true);
  useLibraryStore.setState(libraryInitial, true);
});

it('puts the look into ordinary values as one History step and leaves the rest of the edit', async () => {
  await match('/b/other.jpg');
  const { adjustments, history, historyLabels } = editor();
  expect(adjustments.curves).toEqual(look(100, 10).curves);
  expect(adjustments).toMatchObject({ curveMode: 'point', saturation: 10, exposure: 0.5 });
  expect(Object.keys(adjustments).sort()).toEqual([...new Set([...Object.keys(edit), 'activeTools'])].sort());
  expect(history).toHaveLength(2);
  expect(historyLabels[1]).toBe('Match Look');
  // The photo is compared without the values that the look replaces.
  const sent = mocks.invoke.mock.calls.find(([command]) => command === 'match_look')![1];
  expect(sent).toMatchObject({ path: '/a/photo.raw', reference: '/b/other.jpg' });
  expect(sent.adjustments).toMatchObject({ saturation: 0, exposure: 0.5, curves: INITIAL_ADJUSTMENTS.curves });
});

it('keeps Amount and another picture in the same step; 0 is the edit from before', async () => {
  await match('/b/other.jpg');
  await amount(50);
  expect(editor().adjustments.saturation).toBe(15);
  expect(editor().adjustments.curves.luma.find((point) => point.x === 128)!.y).toBeCloseTo(114, 0);
  await amount(0);
  expect(editor().adjustments).toEqual(edit);
  await amount(100);
  expect(editor().adjustments.curves).toEqual(look(100, 10).curves);
  answer = look(150, -5);
  await match('/b/third.jpg');
  expect(editor().adjustments).toMatchObject({ saturation: -5, curves: look(150, -5).curves });
  expect(editor().history).toHaveLength(2);
  // Still mixed with the edit from before, not with the first look.
  await amount(50);
  expect(editor().adjustments.saturation).toBe(7.5);
  act(() => editor().undo());
  expect(editor().adjustments).toEqual(edit);
});

it('takes Amount away after any other change, so that it never undoes that change', async () => {
  await match('/b/other.jpg');
  expect(container.querySelector('input[type="range"]')).not.toBeNull();
  await act(async () => setAdjustments((prev: Adjustments) => ({ ...prev, contrast: 7 })));
  expect(useMatchLook.getState().applied).toBeNull();
  expect(container.querySelector('input[type="range"]')).toBeNull();
  await amount(10);
  expect(editor().adjustments).toMatchObject({ contrast: 7, saturation: 10 });
});

it.each([
  ['another photo is open', () => useEditorStore.setState({ selectedImage: photo('/a/next.raw') }), 0],
  ['the edit changed', () => useEditorStore.setState({ adjustments: { ...edit, contrast: 3 } }), 1],
])('drops a late answer when %s', async (_name, change, messages) => {
  let finish!: (value: unknown) => void;
  answer = new Promise((resolve) => (finish = resolve));
  let done!: Promise<void>;
  await act(async () => void (done = matchLookOf('/b/other.jpg', setAdjustments)));
  act(change);
  const before = editor().adjustments;
  await act(async () => {
    finish(look(100, 10));
    await done;
  });
  expect(editor().adjustments).toBe(before);
  expect(useMatchLook.getState()).toMatchObject({ working: null, applied: null });
  expect(mocks.info).toHaveBeenCalledTimes(messages);
});

it('lets the next photo have its own Match Look while the one before still runs', async () => {
  let finish!: (value: unknown) => void;
  answer = new Promise((resolve) => (finish = resolve));
  let first!: Promise<void>;
  await act(async () => void (first = matchLookOf('/b/other.jpg', setAdjustments)));
  expect(container.textContent).toContain('matchLook.working');
  act(() => useEditorStore.setState({ selectedImage: photo('/a/next.raw') }));
  expect(container.textContent).not.toContain('matchLook.working');
  answer = look(150, -5);
  await match('/b/third.jpg');
  await act(async () => {
    finish(look(100, 10));
    await first;
  });
  expect(editor().adjustments.saturation).toBe(-5);
  expect(useMatchLook.getState().applied).toMatchObject({ path: '/a/next.raw', reference: '/b/third.jpg' });
});

it('takes the place of a parametric curve, and its sections are on', async () => {
  const activeTools = { curves: false, colorPresence: false };
  useEditorStore.setState({ adjustments: { ...edit, curveMode: 'parametric', activeTools } as never });
  await match('/b/other.jpg');
  expect(editor().adjustments).toMatchObject({
    curveMode: 'point',
    activeTools: { curves: true, colorPresence: true },
  });
});

it('replaces the curves of a Lightroom import for good', async () => {
  useEditorStore.setState({ adjustments: { ...edit, importedLightroomCurves: true, nestedLookCurves: [[]] } as never });
  await match('/b/other.jpg');
  expect(editor().adjustments).toMatchObject({ importedLightroomCurves: false, nestedLookCurves: [] });
});

it('offers the other photos of the folder and any file', async () => {
  const image = (path: string, more = {}) => ({ path, modified: 0, is_edited: false, tags: [], ...more });
  useLibraryStore.setState({
    imageList: [
      image('/a/photo.raw'),
      image('/a/one.raw'),
      image('/a/two.jpg'),
      image('/a/clip.mp4', { is_video: true }),
      image('/a/film.rrvideo', { is_video_project: true }),
      image('/a/away.raw', { is_offline: true }),
    ] as never,
  });
  await act(async () => openMatchLook());
  const pictures = [...document.body.querySelectorAll('.grid-cols-5 button')];
  expect(pictures.map((button) => button.getAttribute('aria-label'))).toEqual(['one.raw', 'two.jpg']);
  mocks.open.mockResolvedValue('/x/poster.png');
  const choose = [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'matchLook.chooseFile')!;
  await act(async () => choose.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  expect(useMatchLook.getState()).toMatchObject({ isPicking: false, applied: { reference: '/x/poster.png' } });
});

it.each([
  ['the program', new Error('no graphics card'), 'matchLook.failed Error: no graphics card'],
  ['the picked picture', 'unreadable picture', 'export.watermark.unreadable'],
])('says so when it fails because of %s and changes nothing', async (_name, error, message) => {
  await (await begin('/b/broken.jpg')).fail(error);
  expect(editor().adjustments).toBe(edit);
  expect(mocks.error.mock.calls).toEqual([[message]]);
  expect(useMatchLook.getState().working).toBeNull();
});

it.each(['Load cancelled', 'Culling preview cancelled'])(
  'says nothing when the next photo ended it, and that the photo changed when it was loaded again: %s',
  async (error) => {
    let run = await begin('/b/other.jpg');
    await run.fail(error);
    expect(mocks.info.mock.calls).toEqual([['matchLook.changed']]);
    run = await begin('/b/other.jpg');
    act(() => useEditorStore.setState({ selectedImage: photo('/a/next.raw') }));
    await run.fail(error);
    expect(mocks.info).toHaveBeenCalledOnce();
    expect(mocks.error).not.toHaveBeenCalled();
    expect(useMatchLook.getState().working).toBeNull();
  },
);

it('stops with Cancel: the late answer changes nothing, and the next match counts', async () => {
  const first = await begin('/b/other.jpg');
  await click(button('modals.culling.cancel')!);
  expect(container.textContent).toBe('');
  answer = look(150, -5);
  await match('/b/third.jpg');
  await first.finish();
  expect(editor().adjustments.saturation).toBe(-5);
  const second = await begin('/b/other.jpg');
  await click(button('modals.culling.cancel')!);
  await second.fail(new Error('late'));
  expect(editor().adjustments.saturation).toBe(-5);
  expect(editor().history).toHaveLength(2);
  expect(mocks.error).not.toHaveBeenCalled();
  expect(mocks.info).not.toHaveBeenCalled();
});

it('runs once at a time on a photo, and shows it above the sliders', async () => {
  const shown = () => Object.values(useUIStore.getState().activePanels);
  act(() => useUIStore.getState().setPanel(Panel.Crop));
  expect(shown()).not.toContain(Panel.Adjustments);
  const run = await begin('/b/other.jpg');
  expect(shown()).toContain(Panel.Adjustments);
  await match('/b/third.jpg');
  expect(mocks.invoke.mock.calls.filter(([command]) => command === 'match_look')).toHaveLength(1);
  await run.finish();
  expect(useMatchLook.getState().applied?.reference).toBe('/b/other.jpg');
});

const asked = () =>
  mocks.invoke.mock.calls.filter(([command]) => command === 'match_look').map(([, { reference }]) => reference);

it('reads the picked photo once its own edit is saved', async () => {
  let saved!: () => void;
  void queuePhotoWrite('/b/other.raw', () => new Promise<void>((resolve) => (saved = resolve)));
  const run = await begin('/b/other.raw');
  expect(asked()).toEqual([]);
  expect(useMatchLook.getState().working).not.toBeNull();
  await act(async () => saved());
  expect(asked()).toEqual(['/b/other.raw']);
  await run.finish();
  expect(editor().adjustments.saturation).toBe(10);
});

it('reads the picked photo again when it changed names with another one meanwhile', async () => {
  const swap = (path: string) => ({ '/b/one.raw': '/b/two.raw', '/b/two.raw': '/b/one.raw' })[path] ?? path;
  let finish!: (value: unknown) => void;
  answer = new Promise((resolve) => (finish = resolve));
  let done!: Promise<void>;
  await act(async () => void (done = matchLookOf('/b/one.raw', setAdjustments)));
  const rename = holdPhotoWrites((path) => path.startsWith('/b/'), ['/b/one.raw', '/b/two.raw']);
  await act(async () => finish(look(100, 10)));
  expect(asked()).toEqual(['/b/one.raw']);
  expect(editor().adjustments).toBe(edit);
  answer = look(150, -5);
  await act(async () => {
    rename.release(swap, ['/b/one.raw', '/b/two.raw']);
    await done;
  });
  expect(asked()).toEqual(['/b/one.raw', '/b/two.raw']);
  expect(editor().adjustments.saturation).toBe(-5);
});

it.each(['answers', 'fails'])(
  'says that the open photo changed when it was renamed meanwhile and the run %s',
  async (how) => {
    const run = await begin('/b/other.jpg');
    const rename = holdPhotoWrites((path) => path === '/a/photo.raw', ['/a/photo.raw']);
    // The name is another photo's by now.
    await act(async () => {
      useEditorStore.setState({ selectedImage: photo('/a/new.raw') });
      rename.release((path) => (path === '/a/photo.raw' ? '/a/new.raw' : path), ['/a/new.raw']);
    });
    await (how === 'answers' ? run.finish() : run.fail(new Error('no such file')));
    expect(editor().adjustments).toBe(edit);
    expect(mocks.info.mock.calls).toEqual([['matchLook.changed']]);
    expect(mocks.error).not.toHaveBeenCalled();
    expect(useMatchLook.getState().working).toBeNull();
  },
);

it('names a virtual copy like its photo', async () => {
  await match('/b/other.jpg?vc=a32f17');
  expect(button('matchLook.applied other.jpg')).toBeDefined();
});

it('does not open for a photo whose folder is offline or that is still loading', async () => {
  useLibraryStore.setState({ offlineFolder: '/a' } as never);
  act(openMatchLook);
  expect(useMatchLook.getState().isPicking).toBe(false);
  expect(mocks.warning).toHaveBeenCalledOnce();
  useLibraryStore.setState({ offlineFolder: null });
  useEditorStore.setState({ selectedImage: { ...photo('/a/next.raw'), isReady: false } });
  act(openMatchLook);
  expect(useMatchLook.getState().isPicking).toBe(false);
  expect(mocks.info).toHaveBeenCalledOnce();
  useEditorStore.setState({ selectedImage: photo('/a/next.raw') });
  act(openMatchLook);
  expect(useMatchLook.getState().isPicking).toBe(true);
});
