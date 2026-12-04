// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it } from 'vitest';
import { Invokes } from '../types/invokes';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { mockCommand, invoke } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { useSavedHistoryStore } from '../utils/savedHistory';
import { debouncedSave, useEditorActions, waitForPendingEditorSaves } from './useEditorActions';
import { useImageLoader } from './useImageLoader';
import { useSavedHistorySync } from './useRapidRoomHistory';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialSavedHistoryState = useSavedHistoryStore.getState();

afterEach(async () => {
  debouncedSave.cancel();
  await waitForPendingEditorSaves();
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
  useSavedHistoryStore.setState(initialSavedHistoryState, true);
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

// The real loader, History sync and editor actions; the backend is mocked. load_metadata for B
// stays pending until the test releases it, as it does on a slow disk or with Immich configured.
async function openEditor(metadataB: () => Promise<unknown>) {
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, (args) => (args?.path === A ? { adjustments: recipeA } : metadataB()));
  mockCommand(Invokes.LoadImage, () => ({
    load_generation: 1,
    as_shot_white_balance: { temperature: 5000, tint: 0 },
    exif: {},
    height: 4000,
    is_raw: true,
    metadata: null,
    width: 6000,
  }));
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

  // Arrow to uncached B: handleImageSelect commits the selection and leaves `adjustments` alone.
  await act(async () => useEditorStore.getState().setEditor({ selectedImage: unloaded(B) }));
  return { actions, unmount: () => act(async () => root.unmount()) };
}

const savesTo = (path: string) =>
  invoke.mock.calls
    .filter(([name, args]) => String(name).startsWith('save_metadata') && (args as { path?: string })?.path === path)
    .map(([, args]) => (args as { adjustments: Adjustments }).adjustments);

it("an edit made while the next photo loads never reaches that photo's History or sidecar", async () => {
  let releaseB!: (value: unknown) => void;
  const { actions, unmount } = await openEditor(() => new Promise((resolve) => (releaseB = resolve)));

  // The rotate shortcut fires before B's metadata has arrived.
  await act(async () => actions.handleRotate(90));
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
  expect(state.history[0].exposure).toBe(-0.3);
  expect(savesTo(B).filter((saved) => saved.exposure === 1.5)).toEqual([]);
  await unmount();
});

it("a failed metadata load does not open the photo with the previous photo's recipe", async () => {
  const { actions, unmount } = await openEditor(() => Promise.reject(new Error('metadata read failed')));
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
  await unmount();
});
