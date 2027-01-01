// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { debouncedSave, debouncedSetHistory, useEditorActions } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments, type Curves } from '../../utils/adjustments';
import { matchLookOf, openMatchLook, setMatchLookAmount, useMatchLook } from '../../utils/rapidroom/matchLook';
import { MatchLookAmount, MatchLookPicker } from './MatchLook';

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), open: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke, convertFileSrc: (path: string) => path }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: mocks.open }));
vi.mock('../../utils/thumbnails', () => ({ requestThumbnails: () => () => undefined }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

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
  ['another photo is open', () => useEditorStore.setState({ selectedImage: photo('/a/next.raw') })],
  ['the edit changed', () => useEditorStore.setState({ adjustments: { ...edit, contrast: 3 } })],
])('drops a late answer when %s', async (_name, change) => {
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
      image('/a/away.raw', { is_offline: true }),
    ] as never,
  });
  await act(async () => openMatchLook());
  const pictures = [...document.body.querySelectorAll('button[aria-label$=".raw"], button[aria-label$=".jpg"]')];
  expect(pictures.map((button) => button.getAttribute('aria-label'))).toEqual(['one.raw', 'two.jpg']);
  mocks.open.mockResolvedValue('/x/poster.png');
  const choose = [...document.body.querySelectorAll('button')].find((b) => b.textContent === 'matchLook.chooseFile')!;
  await act(async () => choose.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  expect(useMatchLook.getState()).toMatchObject({ isPicking: false, applied: { reference: '/x/poster.png' } });
});

it('says so when it fails and changes nothing', async () => {
  answer = Promise.reject(new Error('unreadable'));
  await match('/b/broken.jpg');
  expect(editor().adjustments).toBe(edit);
  expect(useMatchLook.getState().working).toBeNull();
});
