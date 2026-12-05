// @vitest-environment jsdom
import { act, createElement, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { Invokes } from '../types/invokes';
import { debouncedSetHistory, isAwaitingRecipe, useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { mockCommand, invoke } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { useSavedHistoryStore } from '../utils/savedHistory';
import {
  debouncedSave,
  flushEditorDraft,
  editorCloseGuard,
  useEditorActions,
  waitForPendingEditorSaves,
} from './useEditorActions';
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

const C = '/photos/C.ARW';

// handleImageSelect's synchronous tail for an uncached target (useAppNavigation.ts:310-320, 416+).
const switchTo = (path: string) =>
  act(async () => {
    flushEditorDraft();
    debouncedSetHistory.flush();
    useEditorStore.getState().stashHistory();
    useEditorStore.getState().setEditor({ selectedImage: unloaded(path) });
  });

it('edit in the decode window, then switch to C before B is ready: the edit is saved to B', async () => {
  let releaseImage!: (value: unknown) => void;
  mockCommand(Invokes.LoadMetadata, () => ({ adjustments: recipeB }));
  const { actions } = await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise((resolve) => (releaseImage = resolve)),
  );
  await settle();
  // C's metadata is held so the loader cannot touch anything for C.
  await act(async () => actions.setAdjustments({ contrast: 33 }));
  expect(useEditorStore.getState().adjustments.contrast).toBe(33);
  await settle(100);
  mockCommand(Invokes.LoadMetadata, (args) => (args?.path === B ? { adjustments: recipeB } : new Promise(() => {})));
  await switchTo(C);
  releaseImage(loadedImage);
  await settle(1000);
  await waitForPendingEditorSaves();
  console.log('P1 saves to B:', JSON.stringify(savesTo(B).map((s) => s.contrast)), 'saves to C:', savesTo(C).length);
  expect(savesTo(C)).toEqual([]);
  expect(savesTo(B).at(-1)?.contrast).toBe(33);
});

it('edit in the decode window, then the close guard: the edit is saved', async () => {
  const { actions } = await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise(() => {}),
  );
  await settle();
  await act(async () => actions.setAdjustments({ contrast: 33 }));
  await settle(600);
  const asked: string[] = [];
  const ok = await editorCloseGuard(async (m) => {
    asked.push(m);
    return true;
  });
  await waitForPendingEditorSaves();
  console.log(
    'P2 close guard ->',
    ok,
    'prompts',
    asked.length,
    'saves to B:',
    JSON.stringify(savesTo(B).map((s) => s.contrast)),
  );
  expect(savesTo(B).at(-1)?.contrast).toBe(33);
});

it("A->B->C, B's recipe arrives after C was selected: gate stays closed, nothing lands on C", async () => {
  let releaseB!: (value: unknown) => void;
  const { actions } = await openEditor(() => new Promise((resolve) => (releaseB = resolve)));
  let releaseC!: (value: unknown) => void;
  mockCommand(Invokes.LoadMetadata, (args) =>
    args?.path === C ? new Promise((resolve) => (releaseC = resolve)) : new Promise((resolve) => (releaseB = resolve)),
  );
  await switchTo(C);
  await settle();
  releaseB({ adjustments: recipeB });
  await settle();
  const s = useEditorStore.getState();
  console.log('P3 awaiting after late B:', isAwaitingRecipe(s), 'exposure', s.adjustments.exposure);
  expect(isAwaitingRecipe(s)).toBe(true);
  await act(async () => actions.setAdjustments({ contrast: 77 }));
  expect(useEditorStore.getState().adjustments.contrast).not.toBe(77);
  releaseC({ adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 0.7 } });
  await settle(1000);
  await waitForPendingEditorSaves();
  expect(useEditorStore.getState().adjustments.exposure).toBe(0.7);
  expect(savesTo(C).filter((x) => x.contrast === 77 || x.exposure === 1.5 || x.exposure === -0.3)).toEqual([]);
});

it('A->B (held)->back to A (uncached, held): gate closed on A until its recipe arrives', async () => {
  const { actions } = await openEditor(() => new Promise(() => {}));
  let releaseA!: (value: unknown) => void;
  mockCommand(Invokes.LoadMetadata, (args) =>
    args?.path === A ? new Promise((resolve) => (releaseA = resolve)) : new Promise(() => {}),
  );
  await switchTo(A);
  await settle();
  expect(isAwaitingRecipe(useEditorStore.getState())).toBe(true);
  await act(async () => actions.setAdjustments({ contrast: 5 }));
  expect(useEditorStore.getState().adjustments.contrast).toBe(40);
  releaseA({ adjustments: recipeA });
  await settle(1000);
  expect(useEditorStore.getState().selectedImage?.isReady).toBe(true);
});

it('no edit during decode: the ready transition does not save', async () => {
  let releaseImage!: (value: unknown) => void;
  await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise((resolve) => (releaseImage = resolve)),
  );
  await settle();
  releaseImage(loadedImage);
  await settle(1000);
  await waitForPendingEditorSaves();
  console.log('P5 saves to B:', savesTo(B).length);
  expect(savesTo(B)).toEqual([]);
});

it('edit during decode, ready: exactly one save to B, none to A', async () => {
  let releaseImage!: (value: unknown) => void;
  const { actions } = await openEditor(
    async () => ({ adjustments: recipeB }),
    () => new Promise((resolve) => (releaseImage = resolve)),
  );
  await settle();
  const before = invoke.mock.calls.length;
  await act(async () => actions.setAdjustments({ contrast: 33 }));
  await settle(600);
  releaseImage(loadedImage);
  await settle(2000);
  await waitForPendingEditorSaves();
  const saves = invoke.mock.calls.slice(before).filter(([n]) => String(n).startsWith('save_metadata'));
  console.log(
    'P6 saves:',
    JSON.stringify(
      saves.map(([n, a]) => [
        n,
        (a as { path: string }).path,
        (a as { adjustments: Adjustments }).adjustments.contrast,
      ]),
    ),
  );
  expect(saves.length).toBe(1);
  expect(savesTo(A)).toEqual([]);
});
