// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, expect, it, vi } from 'vitest';
import { Invokes } from '../types/invokes';
import { debouncedSetHistory, useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { mockCommand, invoke } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS, PasteMode, type Adjustments } from '../utils/adjustments';
import { useSavedHistoryStore } from '../utils/savedHistory';
import { debouncedSave, useEditorActions, waitForPendingEditorSaves } from './useEditorActions';
import { useImageLoader } from './useImageLoader';
import { useSavedHistorySync } from './useRapidRoomHistory';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialSettingsState = useSettingsStore.getState();
const initialSavedHistoryState = useSavedHistoryStore.getState();

let unmountHarness: (() => Promise<void>) | undefined;

afterEach(async () => {
  await unmountHarness?.();
  unmountHarness = undefined;
  debouncedSave.cancel();
  await waitForPendingEditorSaves();
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
  useSettingsStore.setState(initialSettingsState, true);
  useSavedHistoryStore.setState(initialSavedHistoryState, true);
  vi.restoreAllMocks();
});

const A = '/photos/A.ARW';
const B = '/photos/B.ARW';
const recipeA: Adjustments = { ...INITIAL_ADJUSTMENTS, exposure: 1.5, contrast: 40 };
const recipeB: Adjustments = { ...INITIAL_ADJUSTMENTS, exposure: -0.3 };

const settle = (ms = 0) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

const unloaded = (path: string) => ({
  exif: null,
  height: 0,
  isRaw: false,
  isReady: false,
  metadata: null,
  path,
  thumbnailUrl: '',
  width: 0,
});

const loadedImage = {
  load_generation: 1,
  as_shot_white_balance: { temperature: 5000, tint: 0 },
  exif: {},
  height: 4000,
  is_raw: true,
  metadata: null,
  width: 6000,
};

async function mountActions() {
  let actions!: ReturnType<typeof useEditorActions>;
  function Harness() {
    actions = useEditorActions();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  unmountHarness = () => act(async () => root.unmount());
  return { actions };
}

// The real loader, History sync and editor actions; the backend is mocked. For photo B,
// load_metadata and load_image can be held open, as on a slow disk, a NAS or with Immich configured.
async function openEditor(metadataB: () => Promise<unknown>, imageB: () => unknown = () => loadedImage) {
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, (args) => (args?.path === A ? { adjustments: recipeA } : metadataB()));
  mockCommand(Invokes.LoadImage, (args) => (args?.path === A ? loadedImage : imageB()));
  mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: null, writable: true }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
  mockCommand(Invokes.SaveMetadataAndEditHistory, (args) => ({
    history: args?.history ?? null,
    adjustments: args?.adjustments,
    historyWarning: null,
  }));

  let actions!: ReturnType<typeof useEditorActions>;
  function Harness() {
    const cachedEditStateRef = useRef<Record<string, unknown> | null>(null);
    actions = useEditorActions();
    useSavedHistorySync();
    useImageLoader(cachedEditStateRef);
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));

  // Photo A opens and is ready with its own recipe.
  await act(async () => useEditorStore.getState().setEditor({ selectedImage: unloaded(A) }));
  await settle();
  expect(useEditorStore.getState().selectedImage?.isReady).toBe(true);
  expect(useEditorStore.getState().adjustments.exposure).toBe(1.5);

  // Arrow to uncached B: handleImageSelect stashes A's History, commits the selection and leaves `adjustments` alone.
  await act(async () => {
    useEditorStore.getState().stashHistory();
    useEditorStore.getState().setEditor({ selectedImage: unloaded(B) });
  });
  unmountHarness = () => act(async () => root.unmount());
  return { actions };
}

const savesTo = (path: string) =>
  invoke.mock.calls
    .filter(([name, args]) => String(name).startsWith('save_metadata') && (args as { path?: string })?.path === path)
    .map(([, args]) => (args as { adjustments: Adjustments }).adjustments);

it("an edit made before the next photo's recipe loads never reaches that photo's History or sidecar", async () => {
  let releaseB!: (value: unknown) => void;
  const { actions } = await openEditor(() => new Promise((resolve) => (releaseB = resolve)));

  // The rotate shortcut fires before B's metadata has arrived.
  const info = vi.spyOn(toast, 'info').mockImplementation(() => 'info');
  await act(async () => actions.handleRotate(90));
  // The user is told that nothing was changed.
  expect(info).toHaveBeenCalledTimes(1);
  // Ignored: the store still holds A's recipe, so any edit now would be built on it.
  expect(useEditorStore.getState().adjustments.orientationSteps ?? 0).toBe(0);
  await settle(100);

  // load_metadata(B) returns; the loader installs B's recipe and marks B ready.
  releaseB({ adjustments: recipeB });
  await settle();
  const ready = useEditorStore.getState();
  expect(ready.selectedImage?.path).toBe(B);
  expect(ready.selectedImage?.isReady).toBe(true);
  expect(useSavedHistoryStore.getState()).toMatchObject({ path: B, writable: true });

  // Past the History debounce (500 ms) and the autosave debounce (300 ms).
  await settle(1000);
  await waitForPendingEditorSaves();

  const state = useEditorStore.getState();
  expect(state.adjustments.exposure).toBe(-0.3);
  expect(state.history).toHaveLength(1);
  expect(state.history[0]?.exposure).toBe(-0.3);
  expect(savesTo(B).filter((saved) => saved.exposure === 1.5)).toEqual([]);
});

it("an edit made after the photo's recipe loads but before it has decoded is kept and saved", async () => {
  let releaseImage!: (value: unknown) => void;
  const { actions } = await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise((resolve) => (releaseImage = resolve)),
  );
  await settle();
  expect(useEditorStore.getState()).toMatchObject({ adjustments: recipeB, selectedImage: { path: B, isReady: false } });

  // A slider moves while the RAW is still decoding; its History step is pushed before B is ready.
  await act(async () => actions.setAdjustments({ contrast: 33 }));
  expect(useEditorStore.getState().adjustments.contrast).toBe(33);
  await settle(600);
  expect(useEditorStore.getState().history.map((step) => step?.contrast)).toEqual([0, 33]);

  releaseImage(loadedImage);
  await settle(1000);
  await waitForPendingEditorSaves();

  expect(useEditorStore.getState().selectedImage?.isReady).toBe(true);
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: -0.3, contrast: 33 });
  expect(savesTo(B).at(-1)).toMatchObject({ exposure: -0.3, contrast: 33 });
});

it('a lens correction given while the photo decodes is kept by the next edit', async () => {
  let releaseImage!: (value: unknown) => void;
  const { actions } = await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise((resolve) => (releaseImage = resolve)),
  );
  await settle();
  const written: string[][] = [];
  mockCommand('apply_auto_lens_correction_to_paths', (args) => {
    written.push((args as { paths: string[] }).paths);
    return { succeeded: args?.paths, failed: [] };
  });
  mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({ lensMaker: 'Sony', lensModel: 'FE 28-60mm' }));

  // From the filmstrip's menu, for the open photo and its neighbour.
  await act(async () => actions.handleAutoLensCorrection([B, '/photos/C.ARW']));
  await settle();
  expect(written).toEqual([['/photos/C.ARW']]);

  releaseImage(loadedImage);
  await settle();
  await act(async () => actions.setAdjustments({ contrast: 33 }));
  await settle(1000);
  await waitForPendingEditorSaves();
  expect(savesTo(B).at(-1)).toMatchObject({ exposure: -0.3, contrast: 33, lensMaker: 'Sony', lensModel: 'FE 28-60mm' });
});

it("a failed metadata load does not open the photo with the previous photo's recipe", async () => {
  const { actions } = await openEditor(() => Promise.reject(new Error('metadata read failed')));
  await settle();

  const state = useEditorStore.getState();
  // The open is abandoned instead of marking B ready with A's adjustments.
  expect(state.selectedImage?.path === B && state.selectedImage.isReady).toBe(false);
  expect(useLibraryStore.getState().isViewLoading).toBe(false);

  // Nothing typed afterwards can be saved into B.
  await act(async () => actions.handleRotate(90));
  await settle(1000);
  await waitForPendingEditorSaves();
  expect(savesTo(B)).toEqual([]);
});

it('a paste leaves out only the photo whose recipe is still loading, and says so', async () => {
  const applied: string[][] = [];
  mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => {
    applied.push((args as { paths: string[] }).paths);
    return undefined;
  });
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { ...INITIAL_ADJUSTMENTS } }));
  const info = vi.spyOn(toast, 'info').mockImplementation(() => 'info');
  useSettingsStore.setState({
    appSettings: {
      copyPasteSettings: {
        mode: PasteMode.Replace,
        includedAdjustments: ['exposure', 'contrast'],
        knownAdjustments: [],
        autoSync: false,
      },
    },
  } as never);
  const { actions } = await mountActions();

  // Filmstrip: click C (it starts opening), shift-click to E, paste at once.
  useEditorStore.getState().stashHistory();
  useEditorStore.setState({
    selectedImage: unloaded('/p/C.ARW'),
    adjustments: recipeA,
    copiedAdjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1.5, contrast: 20 },
  });
  useLibraryStore.setState({ multiSelectedPaths: ['/p/C.ARW', '/p/D.ARW', '/p/E.ARW'] });
  await act(async () => actions.handlePasteAdjustments());
  await settle();

  expect(applied).toEqual([['/p/D.ARW', '/p/E.ARW']]);
  expect(info).toHaveBeenCalledTimes(1);
  expect(useEditorStore.getState().adjustments).toBe(recipeA);
});

it('resetting History drops a History step still waiting to be pushed', async () => {
  vi.useFakeTimers();
  try {
    useEditorStore.getState().resetHistory(recipeA, A);
    debouncedSetHistory({ ...recipeA, contrast: 41 });
    useEditorStore.getState().resetHistory(recipeB, B);
    vi.advanceTimersByTime(1000);
    expect(useEditorStore.getState().history).toEqual([recipeB]);
  } finally {
    vi.useRealTimers();
  }
});
