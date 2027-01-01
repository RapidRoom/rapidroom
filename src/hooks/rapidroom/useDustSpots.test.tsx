// @vitest-environment jsdom
import { invoke } from '@tauri-apps/api/core';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useDustSpots } from './useDustSpots';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useUIStore } from '../../store/useUIStore';
import { INITIAL_ADJUSTMENTS, type AiPatch } from '../../utils/adjustments';
import { debouncedSave, debouncedSetHistory } from '../useEditorActions';
import type { SelectedImage } from '../../types/editor';
import { holdResults } from '../../utils/rapidroom/resultsWait';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), Channel: vi.fn() }));
vi.mock('react-toastify', () => ({ toast: { info: vi.fn(), error: vi.fn(), warning: vi.fn(), warn: vi.fn() } }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialEditor = useEditorStore.getState();
const initialLibrary = useLibraryStore.getState();
const initialUi = useUIStore.getState();
let node: HTMLDivElement;
let root: Root;
let dust: ReturnType<typeof useDustSpots>;

function Harness() {
  dust = useDustSpots();
  return null;
}

const photo = (path: string) => ({ path, isReady: true, width: 1000, height: 500 }) as SelectedImage;
const spot = (id: string) =>
  ({ id, name: id, invert: false, visible: true, patchData: null, prompt: '', subMasks: [] }) as AiPatch;
const answer = (answers: Record<string, unknown>) =>
  vi.mocked(invoke).mockImplementation((command: string) => Promise.resolve(answers[command]));

beforeEach(async () => {
  useEditorStore.setState(initialEditor, true);
  useEditorStore.getState().resetHistory(structuredClone(INITIAL_ADJUSTMENTS));
  useEditorStore.setState({ selectedImage: photo('/a.raw') });
  useUIStore.setState({ ...initialUi, activeView: 'editor' });
  node = document.createElement('div');
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  vi.clearAllMocks();
  useEditorStore.setState(initialEditor, true);
  useLibraryStore.setState(initialLibrary, true);
  useUIStore.setState(initialUi, true);
});

it('adds all spots in one undo step, after the slider change before it', async () => {
  answer({ find_dust_spots: { patches: [spot('one'), spot('two')], isTooOpen: false } });
  await act(async () => useEditorStore.getState().setEditor({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } }));
  debouncedSetHistory(useEditorStore.getState().adjustments);
  await act(async () => dust.findDust());
  expect(useEditorStore.getState().adjustments.aiPatches.map(({ id }) => id)).toEqual(['one', 'two']);
  await act(async () => useEditorStore.getState().undo());
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, aiPatches: [] });
});

it('leaves the next photo alone when the search ends after a switch', async () => {
  let finish!: (value: unknown) => void;
  vi.mocked(invoke).mockImplementation(() => new Promise((resolve) => (finish = resolve)));
  let search!: Promise<void>;
  await act(async () => {
    search = dust.findDust();
  });
  await act(async () => useEditorStore.setState({ selectedImage: photo('/b.raw') }));
  await act(async () => {
    finish({ patches: [spot('one')], isTooOpen: false });
    await search;
  });
  expect(useEditorStore.getState().adjustments.aiPatches).toEqual([]);
});

it('waits for an undo in the Library, so that it does not keep the values that are taken back', async () => {
  answer({ find_dust_spots: { patches: [spot('one')], isTooOpen: false } });
  useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 } });
  let undone!: () => void;
  const step = holdResults(['/a.raw'], new Promise<void>((resolve) => (undone = resolve)));
  let search!: Promise<void>;
  await act(async () => {
    search = dust.findDust();
  });
  expect(useEditorStore.getState().adjustments.aiPatches).toEqual([]);
  await act(async () => {
    useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 0 } });
    undone();
    await Promise.all([step, search]);
  });
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 0, aiPatches: [{ id: 'one' }] });
});

it('tells an open aperture from a clean photo', async () => {
  answer({ find_dust_spots: { patches: [], isTooOpen: true } });
  await act(async () => dust.findDust());
  answer({ find_dust_spots: { patches: [], isTooOpen: false } });
  await act(async () => dust.findDust());
  expect(vi.mocked(toast.info).mock.calls.flat()).toEqual(['editor.spots.tooOpen', 'editor.spots.noneFound']);
  expect(useEditorStore.getState().history).toHaveLength(1);
});

it('sends only the other selected photos to the batch', async () => {
  useLibraryStore.setState({ multiSelectedPaths: ['/a.raw', '/b.raw', '/c.raw'] });
  answer({
    heal_dust_in_paths: { photos: 1, spots: 4, otherCamera: 1 },
    count_batch_edits: { count: 1, isTooLarge: false },
  });
  await act(async () => dust.healInSelected());
  const [, sent] = vi.mocked(invoke).mock.calls.find(([command]) => command === 'heal_dust_in_paths')!;
  expect(sent).toMatchObject({ paths: ['/b.raw', '/c.raw'], batches: [{ undone: false }] });
  expect(toast.info).toHaveBeenCalledWith('editor.spots.healedInOthers editor.spots.otherCamera');
});

it('names the photos that could not be healed, and says no more when none could', async () => {
  useLibraryStore.setState({ multiSelectedPaths: ['/a.raw', '/b.raw', '/c.raw'] });
  const heal = (report: object) => {
    answer({ heal_dust_in_paths: report, count_batch_edits: { count: 1, isTooLarge: false } });
    return act(async () => dust.healInSelected());
  };
  const [b, c] = ['/b.raw', '/c.raw'].map((path) => ({ path, reason: 'damaged' }));
  await heal({ photos: 1, spots: 4, otherCamera: 0, unsaved: [b] });
  expect(toast.error).toHaveBeenCalledTimes(1);
  expect(toast.info).toHaveBeenCalledTimes(1);
  await heal({ photos: 0, spots: 0, otherCamera: 0, unsaved: [b, c] });
  expect(toast.error).toHaveBeenCalledTimes(2);
  expect(toast.info).toHaveBeenCalledTimes(1);
});

it('waits for the backend when the photo comes from the cache', async () => {
  expect(dust.isReady).toBe(false);
  await act(async () =>
    useEditorStore.setState({ selectedImage: { ...photo('/a.raw'), loadGeneration: 3 } as SelectedImage }),
  );
  expect(dust.isReady).toBe(true);
});

it('says nothing when all the other photos were deleted meanwhile', async () => {
  useLibraryStore.setState({ multiSelectedPaths: ['/a.raw', '/b.raw'] });
  answer({ count_batch_edits: { count: 0, isTooLarge: false } });
  await act(async () => dust.healInSelected());
  expect(toast.error).not.toHaveBeenCalled();
  expect(toast.info).not.toHaveBeenCalled();
});
