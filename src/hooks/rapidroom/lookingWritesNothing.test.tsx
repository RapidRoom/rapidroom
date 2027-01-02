// @vitest-environment jsdom
import { act, createElement, type RefObject } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { JobKind, useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { toast } from 'react-toastify';
import { type Channel, invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { Preset } from '../../types/editor';
import { ImageFlag, type ImageFile } from '../../types/library';
import type { AppSettings } from '../../types/settings';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS, PasteMode, type Adjustments } from '../../utils/adjustments';
import { loadAppliedPreset } from '../../utils/appliedPreset';
import { prepareEditorDraftForXmpImport } from '../../utils/editorAutosave';
import { setPhotoFlags } from '../../utils/libraryOps';
import { globalImageCache } from '../../utils/ImageLRUCache';
import { forgetLibraryChanges, nextLibraryUndo, undoLibraryChange } from '../../utils/libraryUndo';
import { failedPhotoPath } from '../../utils/rapidroom/failedPhoto';
import { applyTetherPreset } from '../../utils/rapidroom/tetherPreset';
import { activeStyleStack } from '../../utils/presetApplication';
import { useSavedHistoryStore } from '../../utils/savedHistory';
import { changeStyleStack } from '../../utils/styleStack';
import { useAppNavigation, type AppNavigationProps } from '../useAppNavigation';
import { debouncedSave, editorCloseGuard, useEditorActions } from '../useEditorActions';
import { transferFiles, useFileOperations } from '../useFileOperations';
import { useImageLoader } from '../useImageLoader';
import { useImageProcessing } from '../useImageProcessing';
import { useLibraryActions } from '../useLibraryActions';
import { useSavedHistorySync } from '../useRapidRoomHistory';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('../../utils/decodeImage', () => ({ decodeImage: () => after(decodeMs, () => {}) }));

const A = '/photos/A.ARW';
const B = '/photos/B.ARW';
const stores = [useEditorStore, useLibraryStore, useSettingsStore, useUIStore, useSavedHistoryStore].map((store) => {
  const initial = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(initial, true);
});

let root: Root;
let navigation: ReturnType<typeof useAppNavigation>;
let actions: ReturnType<typeof useEditorActions>;
let files: ReturnType<typeof useFileOperations>;
let library: ReturnType<typeof useLibraryActions>;
/** The fake disk; every write takes `writeMs` before it lands there. */
let disk: Map<string, Adjustments>;
let writeMs: number;
let refreshMs: number;
let decodeMs = 0;

const after = async <T,>(ms: number, value: () => T) => {
  await new Promise((resolve) => setTimeout(resolve, ms));
  return value();
};
const wait = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const open = async (path: string, ms: number) => {
  await act(async () => void navigation.handleImageSelect(path));
  await wait(ms);
};
const refresh = () => after(refreshMs, () => {});
const edit = (exposure: number) => act(async () => actions.setAdjustments({ exposure }));
const shown = () => useEditorStore.getState().adjustments.exposure;
const saves = () => invoke.mock.calls.filter(([command]) => String(command).startsWith('save_metadata'));

beforeEach(async () => {
  vi.useFakeTimers();
  // The real one runs on another thread, which the fake clock does not wait for.
  vi.spyOn(crypto.subtle, 'digest').mockImplementation(async (_, data) => {
    const sum = (data as Uint8Array).reduce((hash, byte) => (hash * 31 + byte) >>> 0, 7);
    return Uint32Array.of(sum).buffer;
  });
  vi.stubGlobal(
    'URL',
    class extends URL {
      static createObjectURL = () => 'blob:preview';
      static revokeObjectURL = () => {};
    },
  );
  resetTauriMock();
  disk = new Map();
  writeMs = 10;
  refreshMs = 0;
  decodeMs = 0;
  const save = (args?: Record<string, unknown>) =>
    after(writeMs, () => {
      disk.set(args!.path as string, args!.adjustments as Adjustments);
      return { history: args!.history ?? null, adjustments: args!.adjustments, historyWarning: null };
    });
  mockCommand('clear_session_caches', () => undefined);
  mockCommand(Invokes.LoadMetadata, (args) =>
    after(20, () => ({ adjustments: structuredClone(disk.get(args!.path as string) ?? null) })),
  );
  mockCommand(Invokes.LoadImage, () =>
    after(20, () => ({ load_generation: 1, exif: {}, height: 400, width: 600, is_raw: true, metadata: null })),
  );
  mockCommand(Invokes.ReadEditHistory, () => after(10, () => ({ history: null, warning: null, writable: true })));
  mockCommand(Invokes.HistoryList, () => []);
  mockCommand(Invokes.HistoryState, () => INITIAL_ADJUSTMENTS);
  mockCommand(Invokes.ApplyAdjustments, () => new ArrayBuffer(8));
  mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({}));
  mockCommand('get_default_adjustments', () => ({ adjustments: {}, camera: null, source: 'factory' }));
  mockCommand('count_batch_edits', () => ({ count: 1 }));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, save);
  mockCommand(Invokes.SaveMetadataAndEditHistory, save);

  useSettingsStore.setState({ appSettings: { useWgpuRenderer: false } as AppSettings });
  useLibraryStore.setState({ imageList: [A, B].map((path) => ({ path }) as ImageFile) });
  const refs = {
    transformWrapperRef: { current: null },
    preloadedDataRef: { current: null },
    cachedEditStateRef: { current: null },
    selectedImagePathRef: { current: null },
    isBackendReadyRef: { current: true },
    latestRenderedJobIdRef: { current: 0 },
    previewJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
    prevAdjustmentsRef: { current: null },
  } as AppNavigationProps['refs'];
  function Harness() {
    navigation = useAppNavigation({ clearThumbnailQueue: () => {}, refs });
    actions = useEditorActions();
    library = useLibraryActions();
    files = useFileOperations(refresh, refresh, navigation.handleImageSelect, navigation.handleBackToLibrary, []);
    useSavedHistorySync();
    useImageLoader(refs.cachedEditStateRef as unknown as RefObject<Record<string, unknown> | null>);
    useImageProcessing(refs.transformWrapperRef as never, refs.prevAdjustmentsRef as never, refs);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  useUIStore.setState({ imageSelectHandler: navigation.handleImageSelect, libraryRefreshHandler: refresh });
});

afterEach(async () => {
  // A save that a test leaves behind would block the next one.
  await wait(20000);
  await act(async () => root.unmount());
  debouncedSave.cancel();
  globalImageCache.clear();
  forgetLibraryChanges();
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS, null);
  stores.forEach((reset) => reset());
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('going back before the next photo has loaded writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  expect(globalImageCache.get(A)).toBeDefined();
  await open(A, 1000);
  expect(saves()).toEqual([]);
});

it('loading a photo again writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  globalImageCache.clear();
  await open(A, 1000);
  expect(useEditorStore.getState().selectedImage?.isReady).toBe(true);
  expect(saves()).toEqual([]);
});

it('taking over values another program wrote meanwhile writes nothing', async () => {
  await open(A, 1000);
  await open(B, 10);
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  await open(A, 1000);
  expect(useEditorStore.getState().adjustments.exposure).toBe(0.4);
  expect(saves()).toEqual([]);
});

it('opening a photo with steps in the catalog writes nothing', async () => {
  mockCommand(Invokes.HistoryList, () =>
    after(100, () => [{ id: 's1', at: 1, kind: 'edit', keys: ['exposure'], label: null }]),
  );
  await open(A, 1000);
  expect(useEditorStore.getState().history).toHaveLength(2);
  expect(saves()).toEqual([]);
});

it('an edit survives coming back while it is still being written', async () => {
  writeMs = 2000;
  await open(A, 1000);
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await open(B, 100);
  globalImageCache.clear();
  await open(A, 5000);
  expect(useEditorStore.getState().adjustments.exposure).toBe(0.7);
  expect(disk.get(A)?.exposure).toBe(0.7);
  expect(saves().map(([, args]) => args?.path)).toEqual([A]);
});

it.each([
  ['opened', false],
  ['opened again', true],
])('a slider dragged as soon as a photo is %s is saved, also when its History cannot be', async (_, isAgain) => {
  mockCommand(Invokes.ReadEditHistory, () => ({ history: null, warning: 'unreadable', writable: false }));
  if (isAgain) {
    await open(A, 1000);
    await open(B, 10);
    globalImageCache.clear();
  }
  await open(A, 1);
  while (!useEditorStore.getState().selectedImage?.isReady) await wait(1);
  await wait(10);
  const { setEditor } = useEditorStore.getState();
  await act(async () => setEditor({ isSliderDragging: true }));
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await wait(200);
  await act(async () => setEditor({ isSliderDragging: false }));
  await wait(2000);
  expect(disk.get(A)?.exposure).toBe(0.7);
});

const failSaves = () => {
  const fail = () => after(writeMs, () => Promise.reject(new Error('read-only')));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, fail);
  mockCommand(Invokes.SaveMetadataAndEditHistory, fail);
};
const close = async () => {
  const ask = vi.fn(() => Promise.resolve(false));
  let closes: boolean | undefined;
  void editorCloseGuard(ask).then((answer) => (closes = answer));
  await wait(1000);
  return [closes, ask.mock.calls.length];
};

it.each([
  ['while the photo decodes', 30],
  ['after the photo has loaded', 1000],
])('closing asks about an edit made %s that could not be saved, not about one taken back', async (_, ms) => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await open(A, ms);
  expect([shown(), !!useEditorStore.getState().selectedImage?.isReady]).toEqual([0.1, ms === 1000]);
  failSaves();
  await edit(0.7);
  await wait(3000);
  expect(await close()).toEqual([false, 1]);
  expect(await close()).toEqual([false, 1]);
  await act(async () => useEditorStore.getState().undo());
  await wait(3000);
  expect([shown(), await close()]).toEqual([0.1, [true, 0]]);
});

it('closing asks about a paste taken back while the photo decodes when that could not be saved', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await paste(0.3, [B], 0);
  await open(A, 30);
  await act(async () => actions.handlePasteAdjustments([A]));
  await act(async () => useEditorStore.getState().undo());
  expect([shown(), !!useEditorStore.getState().selectedImage?.isReady]).toEqual([0.1, false]);
  failSaves();
  await wait(3000);
  expect(await close()).toEqual([false, 1]);
});

it('an edit made while the photo decodes is saved once, and so is its undo', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await open(A, 30);
  await edit(0.7);
  await wait(3000);
  expect([shown(), disk.get(A)?.exposure, saves().length]).toEqual([0.7, 0.7, 1]);
  await act(async () => useEditorStore.getState().undo());
  await wait(3000);
  expect([shown(), disk.get(A)?.exposure, saves().length]).toEqual([0.1, 0.1, 2]);
  await open(B, 1000);
  await open(A, 1000);
  expect([await close(), saves().length]).toEqual([[true, 0], 2]);
});

it('a photo left while its write runs is not read afterwards', async () => {
  writeMs = 2000;
  await open(A, 1000);
  await act(async () => actions.setAdjustments({ exposure: 0.7 }));
  await open(B, 100);
  globalImageCache.clear();
  const reads = () =>
    invoke.mock.calls.filter(([command, args]) => command === Invokes.LoadMetadata && args?.path === A).length;
  const before = reads();
  await open(A, 100);
  await open(B, 5000);
  expect(reads()).toBe(before);
});

/** A command on many photos; it lands after `ms`, as `change` of what is in each file then, `gap` ms apart. */
const mockBatch = (
  command: Invokes,
  ms: number,
  change: (args: Record<string, unknown>) => Partial<Adjustments>,
  gap = 0,
) =>
  mockCommand(command, async (args) => {
    const paths = args!.paths as string[];
    await after(ms, () => {});
    for (const path of paths) {
      if (gap && path !== paths[0]) await after(gap, () => {});
      disk.set(path, { ...INITIAL_ADJUSTMENTS, ...disk.get(path), ...change(args!) });
      (args!.onWritten as Channel<string[]> | undefined)?.onmessage([path]);
    }
    return { succeeded: paths, failed: [] };
  });
const paste = async (exposure: number, paths: string[], ms: number, gap = 0) => {
  mockBatch(Invokes.ApplyAdjustmentsToPaths, ms, (args) => args.adjustments as Partial<Adjustments>, gap);
  useSettingsStore.setState(({ appSettings }) => ({
    appSettings: {
      ...appSettings,
      copyPasteSettings: { mode: PasteMode.Replace, includedAdjustments: ['exposure'] },
    } as AppSettings,
  }));
  useEditorStore.getState().setEditor({ copiedAdjustments: { ...INITIAL_ADJUSTMENTS, exposure } });
  await act(async () => actions.handlePasteAdjustments(paths));
};
const mockReset = (ms: number) => mockBatch(Invokes.ResetAdjustmentsForPaths, ms, () => ({ exposure: 0, contrast: 5 }));

it('a paste in the Library comes after the edit that is still being written', async () => {
  writeMs = 2000;
  await open(A, 1000);
  await edit(0.7);
  await open(B, 1000);
  await act(async () => navigation.handleBackToLibrary());
  await paste(0.3, [A, B], 10);
  await wait(20000);
  expect([disk.get(A)?.exposure, disk.get(B)?.exposure]).toEqual([0.3, 0.3]);
});

it('an edit right after a paste onto the open photo is not overtaken by it', async () => {
  await open(A, 1000);
  await paste(0.3, [A], 2000);
  await edit(0.7);
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0.7, 0.7]);
});

it.each([
  ['before its values are read', 5],
  ['while they are read', 15],
  ['while it decodes', 30],
])('a photo that is reset %s shows and keeps the reset values', async (_, ms) => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4, contrast: 5 });
  mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({ contrast: 5 }));
  mockReset(500);
  await open(A, ms);
  expect(useEditorStore.getState().selectedImage?.isReady).toBe(false);
  await act(async () => actions.handleResetAdjustments([A]));
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0, 0]);
  await edit(0.1);
  await wait(1000);
  expect(disk.get(A)).toMatchObject({ exposure: 0.1, contrast: 5 });
});

it.each([
  ['from its file', false],
  ['from the cache', true],
])('an edit made during an XMP import survives coming back %s', async (_, isCached) => {
  await open(A, 1000);
  const { finish } = await prepareEditorDraftForXmpImport();
  await edit(0.7);
  await wait(500);
  await open(B, 1000);
  if (!isCached) globalImageCache.clear();
  await open(A, 1000);
  await act(async () => finish([]));
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0.7, 0.7]);
});

it('a photo that is opening when an XMP import ends does not get the values of the last one', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  await open(A, 1000);
  const { finish } = await prepareEditorDraftForXmpImport();
  await edit(0.5);
  await open(B, 1000);
  await edit(-0.2);
  await wait(500);
  globalImageCache.clear();
  await open(A, 5);
  await act(async () => finish([]));
  await wait(5000);
  expect([disk.get(A)?.exposure, disk.get(B)?.exposure]).toEqual([0.5, -0.2]);
});

it('a reset during an XMP import comes after the edit that the import held back', async () => {
  mockReset(10);
  await open(A, 1000);
  const { finish } = await prepareEditorDraftForXmpImport();
  await edit(0.7);
  await wait(500);
  await open(B, 1000);
  await act(async () => actions.handleResetAdjustments([A]));
  await act(async () => finish([]));
  await wait(5000);
  expect(disk.get(A)?.exposure).toBe(0);
});

const RENAMED = '/photos/C.ARW';
const mockRename = (ms: number) =>
  mockCommand(Invokes.RenameFiles, () =>
    after(ms, () => {
      const values = disk.get(A);
      if (values) disk.set(RENAMED, values);
      disk.delete(A);
      useLibraryStore.setState({ imageList: [RENAMED, B].map((path) => ({ path }) as ImageFile) });
      const change = [{ from: A, to: RENAMED }];
      return { files: change, images: change };
    }),
  );
const rename = () => {
  useUIStore.setState({ renameTargetPaths: [A] });
  return act(async () => void files.handleSaveRename('C', { groupMode: 'auto', groupSeconds: 1 }));
};

it.each([
  ['made during a rename', 10, 900],
  ['still being written when it is renamed', 2000, -1],
])('an edit %s is saved under the new name', async (_, ms, editAfter) => {
  writeMs = ms;
  mockRename(1000);
  await open(A, 1000);
  if (editAfter < 0) await edit(0.7);
  await rename();
  if (editAfter > 0) {
    await wait(editAfter);
    await edit(0.7);
  }
  await wait(8000);
  expect([...disk.keys()]).toEqual([RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.7);
  expect(useEditorStore.getState().selectedImage?.path).toBe(RENAMED);
  expect(shown()).toBe(0.7);
});

it('a paste during a rename goes to the new name', async () => {
  mockRename(1000);
  await rename();
  await paste(0.3, [A, B], 2000);
  await wait(5000);
  expect([...disk.keys()].sort()).toEqual([B, RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.3);
});

it('a photo opened under its old name while the list refreshes after a rename is opened under the new one', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  mockRename(100);
  refreshMs = 1000;
  await rename();
  await wait(200);
  await open(A, 5000);
  expect(useEditorStore.getState().selectedImage?.path).toBe(RENAMED);
  expect(shown()).toBe(0.4);
});

it('an edit that an XMP import holds back follows a rename', async () => {
  mockRename(100);
  await open(A, 1000);
  const { finish } = await prepareEditorDraftForXmpImport();
  await edit(0.7);
  await wait(500);
  await rename();
  await wait(1000);
  await act(async () => finish([]));
  await wait(5000);
  expect([...disk.keys()]).toEqual([RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.7);
});

it('an XMP import that starts during a rename lets the held edit through first', async () => {
  mockRename(1000);
  await open(A, 1000);
  await rename();
  await edit(0.7);
  await wait(500);
  let atImport: number | undefined;
  void prepareEditorDraftForXmpImport().then((pause) => {
    atImport = disk.get(RENAMED)?.exposure;
    pause.finish([]);
  });
  await wait(5000);
  expect(atImport).toBe(0.7);
  expect([...disk.keys()]).toEqual([RENAMED]);
});

it('an undo right after a paste onto the open photo is saved', async () => {
  useUIStore.setState({ activeView: 'editor' });
  await open(A, 1000);
  await paste(0.3, [A], 500);
  await act(async () => useEditorStore.getState().undo());
  await open(B, 5000);
  expect(disk.get(A)?.exposure).toBe(0);
});

it('an edit made while its photo is deleted leaves no file behind, and a failed delete keeps it', async () => {
  const fails = Promise.withResolvers<void>();
  mockCommand('delete_files_from_disk', () => fails.promise);
  await open(A, 1000);
  await act(async () => void files.executeDelete([A]));
  await edit(0.7);
  await wait(1000);
  await act(async () => fails.reject(new Error('refused')));
  await wait(1000);
  expect(disk.get(A)?.exposure).toBe(0.7);

  disk.clear();
  mockCommand('delete_files_from_disk', () =>
    after(1000, () => ({ trashed: 1, notTrashed: [], unfinishedRequests: [], trashError: null, network: false })),
  );
  await act(async () => void files.executeDelete([A]));
  await wait(500);
  await edit(0.9);
  await wait(5000);
  expect([...disk.keys()]).toEqual([]);
});

it('the delete dialog lists the files as they are once the last edit is saved', async () => {
  writeMs = 5000;
  mockCommand('paths_on_network_share', () => false);
  mockCommand('plan_delete_choices', () => {
    const files = disk.has(A) ? [A, `${A}.rrdata`] : [A];
    return ['selected', 'wholeShot'].map((choice) => ({ choice, available: true, files, kept: [] }));
  });
  await open(A, 1000);
  await edit(0.7);
  await act(async () => void files.requestDeletePaths([A]));
  await wait(6000);
  const { isOpen, choices } = useUIStore.getState().deleteChoicesModalState;
  expect(isOpen).toBe(true);
  expect(choices[0].files).toEqual([A, `${A}.rrdata`]);
});

const N = '/photos/day/N.ARW';
const MOVED = '/photos/new/N.ARW';
/** The disk after N went into another folder, or its folder got another name. */
const mockMove = (command: Invokes, target: string, outcome: unknown) =>
  mockCommand(command, () =>
    after(1000, () => {
      const values = disk.get(N);
      if (values) disk.set(target, values);
      disk.delete(N);
      return outcome;
    }),
  );

it.each([
  ['moved', 'made meanwhile', 10, 900],
  ['moved', 'still being written', 2000, -1],
  ['in a folder that is renamed', 'made meanwhile', 10, 900],
  ['in a folder that is renamed', 'still being written', 2000, -1],
])('the open photo is %s: an edit %s and the next one go with it', async (how, _, ms, editAfter) => {
  writeMs = ms;
  const target = how === 'moved' ? MOVED : '/photos/night/N.ARW';
  mockMove(Invokes.MoveFiles, target, { moved: { [N]: MOVED }, error: null });
  mockMove(Invokes.RenameFolder, target, undefined);
  useUIStore.setState({
    activeView: 'editor',
    folderActionTarget: '/photos/day',
    imageSelectHandler: navigation.handleImageSelect,
  });
  await open(N, 1000);
  if (editAfter < 0) await edit(0.7);
  await act(async () => {
    if (how === 'moved') void transferFiles(JobKind.Move, [N], '/photos/new');
    else void files.handleRenameFolder('night');
  });
  if (editAfter > 0) {
    await wait(editAfter);
    await edit(0.7);
  }
  await wait(8000);
  expect([useEditorStore.getState().selectedImage?.path, shown()]).toEqual([target, 0.7]);
  expect(globalImageCache.get(N)).toBeUndefined();
  await edit(0.9);
  await wait(5000);
  expect([...disk.keys()]).toEqual([target]);
  expect(disk.get(target)?.exposure).toBe(0.9);
});

it('a photo moved from the Library is no longer the open one', async () => {
  mockMove(Invokes.MoveFiles, MOVED, { moved: { [N]: MOVED }, error: null });
  await open(N, 1000);
  await act(async () => void navigation.handleBackToLibrary());
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await wait(5000);
  expect(useEditorStore.getState().selectedImage).toBeNull();
});

it('a renamed photo is not remembered under its old name', async () => {
  mockRename(10);
  await open(A, 1000);
  await open(B, 1000);
  expect(globalImageCache.get(A)).toBeDefined();
  await rename();
  await wait(1000);
  expect(globalImageCache.get(A)).toBeUndefined();
});

it.each([
  ['straightened', () => actions.handleAutoStraightenPaths([A])],
  ['switched to other values', () => actions.handleEnableAdjustments([A], { rotation: 3 })],
])('a photo %s in the Library keeps that when another one is opened meanwhile', async (_, command) => {
  mockCommand(Invokes.ApplyAutoStraightenToPaths, async () => {
    const before = disk.get(A);
    await after(2000, () => {});
    // The backend leaves a photo alone that changed while it was analysed.
    if (disk.get(A) === before) disk.set(A, { ...INITIAL_ADJUSTMENTS, ...before, rotation: 3 });
  });
  mockBatch(Invokes.ApplyAdjustmentsToPaths, 2000, (args) => args.adjustments as Partial<Adjustments>);
  await open(A, 1000);
  await act(async () => void navigation.handleBackToLibrary());
  await act(async () => command());
  await wait(300);
  await open(B, 5000);
  expect(disk.get(A)?.rotation).toBe(3);
  expect(saves()).toEqual([]);
});

it('a save that hangs stops a rename with a message and does not hold other photos back', async () => {
  let answer = () => {};
  const save = (args?: Record<string, unknown>) =>
    args!.path === A
      ? new Promise<void>((resolve) => (answer = resolve))
      : after(10, () => void disk.set(args!.path as string, args!.adjustments as Adjustments));
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, save);
  mockCommand(Invokes.SaveMetadataAndEditHistory, (args) =>
    save(args).then(() => ({ history: null, adjustments: args!.adjustments, historyWarning: null })),
  );
  const failed = vi.spyOn(toast, 'error');
  await open(A, 1000);
  await edit(0.7);
  await open(B, 1000);
  await act(async () => void files.handleUndoRename());
  await edit(0.3);
  await wait(31000);
  expect(failed).toHaveBeenCalledTimes(1);
  expect(invoke.mock.calls.some(([command]) => command === Invokes.UndoLastRename)).toBe(false);
  expect(disk.get(B)?.exposure).toBe(0.3);
  await act(async () => answer());
});

it('closing the window asks while a paste still waits for another one', async () => {
  await paste(0.3, [A, B], 5000);
  await paste(0.4, [A, B], 5000);
  const ask = vi.fn(() => Promise.resolve(false));
  let closes: boolean | undefined;
  void editorCloseGuard(ask).then((answer) => (closes = answer));
  await wait(3100);
  expect(ask).toHaveBeenCalledTimes(1);
  expect(closes).toBe(false);
});

const isReady = () => useEditorStore.getState().selectedImage?.isReady;

it('a photo that a long paste has written opens before the paste ends, and is saved after it', async () => {
  await paste(0.3, [A, B], 1000, 4000);
  await open(A, 900);
  expect(isReady()).toBe(false);
  expect(invoke).toHaveBeenCalledWith('write_photo_first', { path: A });
  await wait(1000);
  expect([isReady(), shown()]).toEqual([true, 0.3]);
  await edit(0.7);
  await open(B, 1000);
  expect([isReady(), saves()]).toEqual([false, []]);
  const ask = vi.fn(() => Promise.resolve(false));
  void editorCloseGuard(ask);
  await wait(3000);
  expect(ask).not.toHaveBeenCalled();
  expect([isReady(), shown()]).toEqual([true, 0.3]);
  expect([disk.get(A)?.exposure, disk.get(B)?.exposure]).toEqual([0.7, 0.3]);
});

it('a photo that a long paste could not write opens with its own values, and its next edit is saved', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await paste(0.3, [A, B], 0);
  await wait(100);
  mockCommand(Invokes.ApplyAdjustmentsToPaths, async (args) => {
    (args!.onWritten as Channel<string[]>).onmessage([A]);
    await after(4000, () => {});
    return { succeeded: [B], failed: [{ path: A, error: 'read-only' }] };
  });
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await act(async () => actions.handlePasteAdjustments([A, B]));
  await open(A, 1000);
  expect([isReady(), shown()]).toEqual([true, 0.1]);
  await edit(0.7);
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0.7, 0.7]);
});

it('a photo opens when the paste that it waits for fails as a whole', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
  await paste(0.3, [B], 0);
  mockCommand(Invokes.ApplyAdjustmentsToPaths, () => after(2000, () => Promise.reject(new Error('card is read-only'))));
  await act(async () => actions.handlePasteAdjustments([A, B]));
  await open(A, 1000);
  expect(isReady()).toBe(false);
  await wait(1500);
  expect([isReady(), shown()]).toEqual([true, 0.1]);
});

it('a photo opened during a long paste goes back to its earlier values with the Library undo', async () => {
  mockCommand('swap_batch_edits', () =>
    after(500, () => {
      for (const path of [A, B]) disk.set(path, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
      return { restored: [A, B], skipped: 0, failed: [] };
    }),
  );
  await paste(0.3, [B, A], 100, 3000);
  await act(async () => void undoLibraryChange(nextLibraryUndo()!));
  await open(B, 1000);
  expect([isReady(), shown()]).toEqual([true, 0.3]);
  await wait(4000);
  expect([shown(), disk.get(B)?.exposure]).toEqual([0.1, 0.1]);
});

it('a photo opened while the undo of a paste runs shows its earlier values, and keeps them with the next edit', async () => {
  mockCommand('swap_batch_edits', () =>
    after(5000, () => {
      for (const path of [A, B]) disk.set(path, { ...INITIAL_ADJUSTMENTS, exposure: 0.1 });
      return { restored: [A, B], skipped: 0, failed: [] };
    }),
  );
  await paste(0.3, [A, B], 10);
  await wait(1000);
  await act(async () => void undoLibraryChange(nextLibraryUndo()!));
  await wait(300);
  await open(A, 1000);
  await wait(6000);
  expect([isReady(), shown()]).toEqual([true, 0.1]);
  await act(async () => actions.setAdjustments({ contrast: 9 }));
  await wait(1000);
  expect([disk.get(A)?.exposure, disk.get(A)?.contrast]).toEqual([0.1, 9]);
});

it('a photo opened during a long lens correction has its lens values before the end, and keeps them with the next edit', async () => {
  mockBatch('apply_auto_lens_correction_to_paths' as Invokes, 1000, () => ({ lensMaker: 'Sony' }), 4000);
  const lens = () => useEditorStore.getState().adjustments.lensMaker;
  await act(async () => actions.handleAutoLensCorrection([A, B]));
  await open(A, 900);
  expect(isReady()).toBe(false);
  await wait(1000);
  expect([isReady(), lens(), disk.get(B)?.lensMaker]).toEqual([true, 'Sony', undefined]);
  await edit(0.7);
  await wait(6000);
  expect([lens(), disk.get(A)?.lensMaker, disk.get(A)?.exposure]).toEqual(['Sony', 'Sony', 0.7]);
  expect(disk.get(B)?.lensMaker).toBe('Sony');
});

it('an edit that is undone while a paste is still written does not come back', async () => {
  writeMs = 15;
  await open(A, 1000);
  await paste(0.3, [A], 1000);
  await edit(0.7);
  await wait(500);
  await act(async () => useEditorStore.getState().undo());
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0.3, 0.3]);
});

it('a paste that is undone while the photo still decodes does not stay in the file', async () => {
  mockCommand(Invokes.LoadImage, () =>
    after(1000, () => ({ load_generation: 1, exif: {}, height: 400, width: 600, is_raw: true, metadata: null })),
  );
  await open(A, 300);
  await paste(0.3, [A], 10);
  await wait(200);
  await act(async () => useEditorStore.getState().undo());
  expect([isReady(), shown(), disk.get(A)?.exposure]).toEqual([false, 0, 0.3]);
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0, 0]);
});

it('an edit that is undone while a photo opened again is still compared with its file does not come back', async () => {
  await open(A, 1000);
  await open(B, 1000);
  mockCommand(Invokes.LoadMetadata, () => after(600, () => ({ adjustments: structuredClone(disk.get(A) ?? null) })));
  await open(A, 5);
  await edit(0.7);
  await wait(1000);
  await act(async () => useEditorStore.getState().undo());
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0, 0]);
});

it('a paste that is undone while an XMP import runs does not stay in the file', async () => {
  await open(A, 1000);
  const pause = await prepareEditorDraftForXmpImport();
  await paste(0.3, [A], 10);
  await wait(500);
  await act(async () => useEditorStore.getState().undo());
  await wait(100);
  await act(async () => pause.finish(pause.hasNewerDraft(A) ? [] : [A]));
  await wait(5000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0, 0]);
});

it('a paste and an edit given while an XMP import still waits come before it', async () => {
  await open(A, 1000);
  writeMs = 2000;
  await edit(0.5);
  await wait(500);
  let atImport: number | undefined;
  void prepareEditorDraftForXmpImport().then(async (pause) => {
    atImport = pause.draft?.adjustments.exposure;
    await after(100, () => disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.9 }));
    expect(pause.hasNewerDraft(A)).toBe(false);
    pause.finish([A]);
  });
  await paste(0.3, [A, B], 10);
  await edit(0.7);
  await wait(15000);
  expect(atImport).toBe(0.7);
  expect([disk.get(A)?.exposure, disk.get(B)?.exposure]).toEqual([0.9, 0.3]);
});

it('an edit made during an XMP import is not lost when a paste on that photo follows', async () => {
  await open(A, 1000);
  const pause = await prepareEditorDraftForXmpImport();
  await open(B, 1000);
  await act(async () => actions.setAdjustments({ contrast: 9 }));
  await wait(500);
  await open(A, 500);
  await paste(0.3, [B], 10);
  await act(async () => pause.finish([B].filter((path) => !pause.hasNewerDraft(path))));
  await wait(5000);
  expect([disk.get(B)?.exposure, disk.get(B)?.contrast]).toEqual([0.3, 9]);
});

/** The list shows the new names long before its refresh ends, as with a sort by camera data on a slow share. */
const mockSlowList = (paths: string[]) =>
  useUIStore.setState({
    libraryRefreshHandler: async () => {
      await after(100, () => useLibraryStore.setState({ imageList: paths.map((path) => ({ path }) as ImageFile) }));
      await after(2000, () => {});
    },
  });

it('a paste on the new name does not overtake an edit that a rename still holds back', async () => {
  mockSlowList([RENAMED, B]);
  mockRename(1000);
  await open(A, 1000);
  await rename();
  await edit(0.7);
  await wait(1500);
  await act(async () => void navigation.handleBackToLibrary());
  await paste(0.3, [RENAMED, B], 10);
  await wait(8000);
  expect([...disk.keys()].sort()).toEqual([B, RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.3);
});

it('after a rename that moves names up, a paste goes to the photo that the list shows', async () => {
  mockSlowList([B, RENAMED]);
  mockCommand(Invokes.RenameFiles, () =>
    after(1000, () => {
      const images = [
        { from: B, to: RENAMED },
        { from: A, to: B },
      ];
      return { files: images, images };
    }),
  );
  useUIStore.setState({ renameTargetPaths: [A, B] });
  await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
  await wait(1500);
  await paste(0.3, [B], 10);
  await wait(8000);
  expect(disk.get(RENAMED)).toBeUndefined();
  expect([disk.get(A), disk.get(B)?.exposure]).toEqual([undefined, 0.3]);
});

it('a photo clicked just before the list shows its new name opens under that', async () => {
  await open(B, 1000);
  mockRename(1000);
  [refreshMs, decodeMs] = [3000, 50];
  await rename();
  await wait(980);
  await open(A, 500);
  await edit(0.7);
  await wait(8000);
  expect([useEditorStore.getState().selectedImage?.path, shown()]).toEqual([RENAMED, 0.7]);
  expect([[...disk.keys()], disk.get(RENAMED)?.exposure]).toEqual([[RENAMED], 0.7]);
});

it.each([
  ['', [A]],
  [', after another one that is moved', [B, A]],
])('a photo clicked in the last moment of its own move%s keeps its edit', async (_when, clicks) => {
  const C = '/photos/C.ARW';
  useLibraryStore.setState({ imageList: [A, B, C].map((path) => ({ path }) as ImageFile) });
  const moved = { [A]: '/photos/new/A.ARW', [B]: '/photos/new/B.ARW' };
  mockCommand(Invokes.MoveFiles, () =>
    after(1000, () => {
      for (const [from, to] of Object.entries(moved)) {
        if (disk.has(from)) disk.set(to, disk.get(from)!);
        disk.delete(from);
      }
      return { moved, error: null };
    }),
  );
  await open(C, 1000);
  decodeMs = 50;
  await act(async () => void transferFiles(JobKind.Move, [A, B], '/photos/new'));
  await wait(990);
  for (const path of clicks) await open(path, 20);
  await wait(200);
  await edit(0.7);
  await wait(8000);
  expect(useEditorStore.getState().selectedImage?.path).toBe(moved[A]);
  expect([shown(), [...disk.keys()], disk.get(moved[A])?.exposure]).toEqual([0.7, [moved[A]], 0.7]);
});

it.each(['deleted', 'moved'])(
  'a photo that is %s while a rename moves names up is never another one',
  async (action) => {
    mockSlowList([B, RENAMED]);
    const images = [
      { from: B, to: RENAMED },
      { from: A, to: B },
    ];
    mockCommand(Invokes.RenameFiles, () => after(1000, () => ({ files: images, images })));
    const command = action === 'deleted' ? 'delete_files_from_disk' : Invokes.MoveFiles;
    mockCommand(command, () => ({ moved: {}, notTrashed: [] }));
    const error = vi.spyOn(toast, 'error');
    onTestFinished(() => error.mockRestore());
    useUIStore.setState({ renameTargetPaths: [A, B] });
    await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
    await act(async () => {
      if (action === 'deleted') void files.executeDelete([B]);
      else void transferFiles(JobKind.Move, [B], '/photos/new').catch((err) => toast.error(String(err)));
    });
    await wait(6000);
    expect(invoke.mock.calls.filter(([name]) => name === command)).toEqual([]);
    expect(error).toHaveBeenCalledWith(expect.stringContaining('just renamed or moved'));
  },
);

it('after a rename that moved names up, a delete confirmed late is refused and cut files are the chosen ones', async () => {
  mockSlowList([B, RENAMED]);
  const images = [
    { from: B, to: RENAMED },
    { from: A, to: B },
  ];
  mockCommand(Invokes.RenameFiles, () => after(1000, () => ({ files: images, images })));
  mockCommand('paths_on_network_share', () => false);
  const deleted: unknown[] = [];
  mockCommand('delete_files_from_disk', (args) => (deleted.push(args!.paths), { notTrashed: [] }));
  useProcessStore.setState({ copiedFilePaths: [B] });
  useLibraryStore.setState({ imageList: [{ path: A }, { path: B, flag: ImageFlag.Reject }] as ImageFile[] });
  useUIStore.setState({ renameTargetPaths: [A, B] });
  await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
  await act(async () => void files.handleDeleteRejected());
  await wait(100);
  const { isOpen, onConfirm } = useUIStore.getState().confirmModalState;
  await wait(6000);
  await act(async () => void onConfirm?.());
  await wait(1000);
  expect([isOpen, deleted, useProcessStore.getState().copiedFilePaths]).toEqual([true, [], [RENAMED]]);
});

it.each([
  { click: A, when: 'before', ms: 1170 },
  { click: B, when: 'after', ms: 1210 },
])(
  'a photo chosen just $when the list shows that it took the name of the open one keeps its own edits',
  async ({ click, ms }) => {
    decodeMs = 50;
    disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 1 });
    disk.set(B, { ...INITIAL_ADJUSTMENTS, exposure: 2 });
    const images = [
      { from: B, to: RENAMED },
      { from: A, to: B },
    ];
    mockCommand(Invokes.RenameFiles, () =>
      after(1000, () => {
        disk.set(RENAMED, disk.get(B)!);
        disk.set(B, disk.get(A)!);
        disk.delete(A);
        return { files: images, images };
      }),
    );
    const list = () =>
      after(200, () => useLibraryStore.setState({ imageList: [{ path: B }, { path: RENAMED }] as ImageFile[] }));
    useUIStore.setState({ libraryRefreshHandler: list, renameTargetPaths: [A, B] });
    await open(B, 1000);
    await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
    await act(async () => actions.setAdjustments({ contrast: 3 }));
    await wait(ms);
    await open(click, 6000);
    await act(async () => actions.setAdjustments({ contrast: 7 }));
    await wait(3000);
    expect([B, RENAMED].map((path) => [disk.get(path)?.exposure, disk.get(path)?.contrast])).toEqual([
      [1, 7],
      [2, 3],
    ]);
  },
);

it('"Remove from album" in a dialog open during a rename that moves names up takes out no other photo', async () => {
  mockSlowList([B, RENAMED]);
  const images = [
    { from: B, to: RENAMED },
    { from: A, to: B },
  ];
  mockCommand(Invokes.RenameFiles, () => after(1000, () => ({ files: images, images })));
  mockCommand('paths_on_network_share', () => false);
  const album = (paths: string[]) => [{ type: 'album' as const, id: 'album', name: 'Album', images: paths }];
  mockCommand(Invokes.GetAlbumsSnapshot, () => ({ tree: album([B, RENAMED]), revision: 1 }));
  mockCommand(Invokes.SaveAlbums, (args) => ({ tree: args!.tree, revision: 2 }));
  useLibraryStore.setState({ activeAlbumId: 'album', albumTree: album([A, B]) });
  useUIStore.setState({ renameTargetPaths: [A, B] });
  await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
  await act(async () => void files.requestDeletePaths([B]));
  await wait(6000);
  await act(async () => void useUIStore.getState().confirmModalState.onSecondary?.());
  await wait(100);
  expect(invoke.mock.calls.find(([command]) => command === Invokes.SaveAlbums)?.[1]).toMatchObject({
    tree: album([B, RENAMED]),
  });
});

const renameUp = async () => {
  mockSlowList([B, RENAMED]);
  mockCommand(Invokes.RenameFiles, () =>
    after(1000, () => {
      const [a, b] = [disk.get(A), disk.get(B)];
      disk = new Map([
        [B, a!],
        [RENAMED, b!],
      ]);
      const images = [
        { from: B, to: RENAMED },
        { from: A, to: B },
      ];
      return { files: images, images };
    }),
  );
  useUIStore.setState({ renameTargetPaths: [A, B] });
  await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
};
const onDisk = (exposure: number) => ({ ...INITIAL_ADJUSTMENTS, exposure });
/** All values that the Editor shows in the next `ms`. */
const shownIn = async (ms: number) => {
  const values = new Set([shown()]);
  const stop = useEditorStore.subscribe(({ adjustments }) => values.add(adjustments.exposure));
  await wait(ms);
  stop();
  return [...values];
};

it('a rename that moves names up never shows the edits of the photo that had the name', async () => {
  disk = new Map([
    [A, onDisk(0.1)],
    [B, onDisk(0.2)],
  ]);
  await open(B, 1000);
  await open(A, 1000);
  await renameUp();
  expect(await shownIn(8000)).toEqual([0.1]);
  expect(useEditorStore.getState().selectedImage?.path).toBe(B);
});

it('a photo that gets the name of a deleted one never shows the edits of that', async () => {
  disk = new Map([[A, onDisk(0.1)]]);
  mockCommand('delete_files_from_disk', () => ({ notTrashed: [] }));
  await open(A, 1000);
  await open(B, 1000);
  await act(async () => void files.executeDelete([A]));
  await wait(1000);
  disk.set(A, onDisk(0.2));
  await open(A, 0);
  expect(await shownIn(1000)).not.toContain(0.1);
  expect(shown()).toBe(0.2);
});

it('a photo clicked while it is being deleted does not stay open', async () => {
  mockCommand('delete_files_from_disk', () => after(500, () => ({ notTrashed: [], unfinishedRequests: [] })));
  await open(B, 1000);
  await act(async () => void files.executeDelete([A]));
  await open(A, 300);
  await edit(0.7);
  await wait(5000);
  expect([useUIStore.getState().activeView, [...disk.keys()]]).toEqual(['library', []]);
});

it('the edits that an XMP import holds back stay with their photos when a rename moves names up', async () => {
  disk = new Map([
    [A, onDisk(0.1)],
    [B, onDisk(0.2)],
  ]);
  await open(A, 1000);
  const { finish } = await prepareEditorDraftForXmpImport();
  await edit(0.6);
  await open(B, 1000);
  await edit(0.7);
  await renameUp();
  await wait(8000);
  await act(async () => finish([]));
  await wait(5000);
  expect([...disk].map(([path, { exposure }]) => [path, exposure])).toEqual([
    [B, 0.6],
    [RENAMED, 0.7],
  ]);
});

it('the second of two moves given while a rename moves names up is refused too', async () => {
  mockCommand(Invokes.MoveFiles, () => ({ moved: {}, error: null }));
  disk = new Map([A, B].map((path) => [path, onDisk(0)]));
  await renameUp();
  const errors: string[] = [];
  const move = (path: string) =>
    void transferFiles(JobKind.Move, [path], '/photos/new').catch((err) => errors.push(String(err)));
  await act(async () => [B, B].forEach(move));
  await wait(8000);
  expect(invoke.mock.calls.filter(([command]) => command === Invokes.MoveFiles)).toEqual([]);
  expect(errors).toEqual([1, 2].map(() => expect.stringContaining('just renamed or moved')));
});

it.each(['at once', 'in a dialog'])(
  'deleting a photo again %s while a rename gives its name to another one leaves that alone',
  async (how) => {
    mockSlowList([B]);
    const images = [{ from: A, to: B }];
    mockCommand(Invokes.RenameFiles, () => after(1000, () => ({ files: images, images })));
    mockCommand('paths_on_network_share', () => false);
    mockCommand('delete_files_from_disk', () => ({ notTrashed: [] }));
    useUIStore.setState({ renameTargetPaths: [A, B] });
    await act(async () => void files.handleSaveRename('B', { groupMode: 'auto', groupSeconds: 1 }));
    // B is deleted already, and still in the list.
    useLibraryStore.setState({ imageList: [{ path: A }, { path: B, flag: ImageFlag.Reject }] as ImageFile[] });
    if (how === 'at once') await act(async () => void files.executeDelete([B]));
    else await act(async () => void files.handleDeleteRejected());
    await wait(100);
    const { onConfirm } = useUIStore.getState().confirmModalState;
    await wait(6000);
    if (how === 'in a dialog') await act(async () => void onConfirm?.());
    await wait(1000);
    expect(invoke.mock.calls.filter(([command]) => command === 'delete_files_from_disk')).toEqual([]);
  },
);

it('an edit goes with a photo that is renamed when a move of it is refused', async () => {
  mockRename(1000);
  mockCommand(Invokes.MoveFiles, () => ({ moved: {}, error: 'gone' }));
  await open(A, 1000);
  await rename();
  await edit(0.7);
  await act(async () => void transferFiles(JobKind.Move, [A], '/photos/new').catch(() => {}));
  await wait(5000);
  expect([...disk.keys()]).toEqual([RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.7);
});

it('a reset of many photos that a rename holds back leaves out one that is deleted meanwhile', async () => {
  mockReset(10);
  mockRename(3000);
  mockCommand('delete_files_from_disk', () =>
    after(500, () => ({ trashed: 1, notTrashed: [], unfinishedRequests: [], trashError: null, network: false })),
  );
  await rename();
  await act(async () => void files.executeDelete([B]));
  await act(async () => actions.handleResetAdjustments([A, B]));
  await wait(8000);
  expect([...disk.keys()]).toEqual([RENAMED]);
});

it('a paste and a later reset keep their order on a photo of both when a rename and a move hold them back', async () => {
  mockReset(10);
  mockRename(3000);
  mockMove(Invokes.MoveFiles, MOVED, { moved: { [N]: MOVED }, error: null });
  await rename();
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await paste(0.3, [A, B], 10);
  await act(async () => actions.handleResetAdjustments([N, B]));
  await wait(8000);
  expect([disk.get(RENAMED)?.exposure, disk.get(MOVED)?.exposure, disk.get(B)?.exposure]).toEqual([0.3, 0, 0]);
  expect(disk.size).toBe(3);
});

it('a reset during an XMP import goes with a photo that was just renamed and is then moved', async () => {
  const target = '/photos/new/C.ARW';
  mockSlowList([RENAMED, B]);
  mockReset(10);
  mockRename(1000);
  mockCommand(Invokes.MoveFiles, () => after(1000, () => ({ moved: { [RENAMED]: target }, error: null })));
  await rename();
  await wait(1500);
  const pause = await prepareEditorDraftForXmpImport();
  await act(async () => actions.handleResetAdjustments([RENAMED, B]));
  await act(async () => void transferFiles(JobKind.Move, [RENAMED], '/photos/new'));
  await wait(6000);
  await act(async () => pause.finish([]));
  await wait(3000);
  expect([...disk.keys()].sort()).toEqual([B, target]);
});

it('a paste on the new name does not come before an edit that an XMP import holds back', async () => {
  mockSlowList([RENAMED, B]);
  mockRename(1000);
  await open(A, 1000);
  const pause = await prepareEditorDraftForXmpImport();
  await edit(0.7);
  await wait(500);
  await open(B, 1000);
  await rename();
  await wait(1500);
  await paste(0.3, [RENAMED, B], 10);
  await wait(6000);
  await act(async () => pause.finish([]));
  await wait(3000);
  expect([...disk.keys()].sort()).toEqual([B, RENAMED]);
  expect(disk.get(RENAMED)?.exposure).toBe(0.3);
});

/** As in the backend: a photo that changed while it was analysed is left alone. */
const mockStraighten = (ms: number) =>
  mockCommand(Invokes.ApplyAutoStraightenToPaths, async (args) => {
    const seen = disk.get(A);
    await after(ms, () => {});
    if (disk.get(A) !== seen) throw new Error('changed');
    disk.set(A, { ...INITIAL_ADJUSTMENTS, ...seen, rotation: 3 });
    (args!.onWritten as Channel<string[]> | undefined)?.onmessage([A]);
    await after(3000, () => {});
  });
const rotation = () => useEditorStore.getState().adjustments.rotation;

it('a photo opened while it is straightened shows the result, and keeps it with the next edit', async () => {
  mockStraighten(1000);
  await act(async () => actions.handleAutoStraightenPaths([A, B]));
  await open(A, 500);
  expect([isReady(), rotation()]).toEqual([true, 0]);
  await wait(1000);
  expect(rotation()).toBe(3);
  expect(saves()).toEqual([]);
  await edit(0.7);
  await wait(6000);
  expect([disk.get(A)?.rotation, disk.get(A)?.exposure]).toEqual([3, 0.7]);
});

it('a photo left just as its straightening is written keeps the result when it is edited later', async () => {
  mockStraighten(1000);
  await act(async () => actions.handleAutoStraightenPaths([A, B]));
  await open(A, 996);
  while (!disk.get(A)?.rotation) await wait(1);
  await open(B, 1000);
  await open(A, 1);
  while (!isReady()) await wait(1);
  await edit(0.7);
  await wait(6000);
  expect([disk.get(A)?.rotation, disk.get(A)?.exposure]).toEqual([3, 0.7]);
});

it('a straightened photo that is being renamed is not shown without its edits', async () => {
  disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  mockStraighten(1000);
  mockCommand(Invokes.RenameFiles, async () => {
    await after(15, () => disk.set(RENAMED, disk.get(A)!));
    disk.delete(A);
    await after(1000, () => {});
    useLibraryStore.setState({ imageList: [RENAMED, B].map((path) => ({ path }) as ImageFile) });
    const change = [{ from: A, to: RENAMED }];
    return { files: change, images: change };
  });
  await open(A, 1000);
  await act(async () => actions.handleAutoStraightenPaths([A, B]));
  await wait(990);
  await rename();
  await wait(500);
  await act(async () => actions.setAdjustments({ contrast: 9 }));
  await wait(8000);
  expect([disk.get(RENAMED)?.exposure, disk.get(RENAMED)?.contrast, disk.has(A)]).toEqual([0.4, 9, false]);
});

it('an XMP import wins over a straightening that ends while it runs', async () => {
  mockStraighten(1000);
  await open(A, 1000);
  await act(async () => void navigation.handleBackToLibrary());
  await act(async () => actions.handleAutoStraightenPaths([A, B]));
  const pause = await prepareEditorDraftForXmpImport();
  await wait(1500);
  expect(rotation()).toBe(3);
  expect(pause.hasNewerDraft(A)).toBe(false);
  await act(async () => pause.finish([]));
});

it('a photo that is moved while its edits are read is not opened without them', async () => {
  disk.set(N, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
  mockCommand(Invokes.MoveFiles, async () => {
    disk.set(MOVED, disk.get(N)!);
    disk.delete(N);
    return after(2000, () => ({ moved: { [N]: MOVED }, error: null }));
  });
  useUIStore.setState({ activeView: 'editor' });
  await open(N, 5);
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await wait(500);
  await act(async () => actions.setAdjustments({ contrast: 9 }));
  await wait(5000);
  expect([useEditorStore.getState().selectedImage?.path, shown()]).toEqual([MOVED, 0.4]);
  expect(disk.get(MOVED)?.exposure).toBe(0.4);
});

describe('a straightening that is written while the Editor has something to save (#1328)', () => {
  const inFile = () => [disk.get(A)?.rotation, disk.get(A)?.exposure];
  const inEditor = () => [rotation(), shown()];
  const straighten = async () => {
    mockStraighten(1000);
    await act(async () => actions.handleAutoStraightenPaths([A, B]));
  };
  const slowReads = (ms: number) =>
    mockCommand(Invokes.LoadMetadata, (args) => after(ms, () => ({ adjustments: disk.get(args!.path as string) })));

  it.each([
    ['an edit', () => edit(0.7)],
    ['a paste', () => paste(0.7, [A], 10)],
  ])('stays with %s that is made before the Editor has read it', async (_, change) => {
    await straighten();
    await open(A, 900);
    slowReads(2000);
    await wait(500);
    await change();
    await wait(9000);
    expect([inFile(), inEditor()]).toEqual([
      [3, 0.7],
      [3, 0.7],
    ]);
  });

  it('stays with an edit that is not saved yet, and with its undo', async () => {
    await straighten();
    await open(A, 850);
    await edit(0.7);
    await wait(100);
    expect([rotation(), saves()]).toEqual([0, []]);
    await wait(6000);
    expect([inFile(), inEditor(), saves().length]).toEqual([[3, 0.7], [3, 0.7], 1]);
    await act(async () => useEditorStore.getState().undo());
    await wait(3000);
    expect([inFile(), inEditor()]).toEqual([
      [3, 0],
      [3, 0],
    ]);
  });

  it('stays with an edit that is taken back before the Editor has read it', async () => {
    await straighten();
    await open(A, 850);
    slowReads(2000);
    await edit(0.7);
    await wait(700);
    await act(async () => useEditorStore.getState().undo());
    await wait(9000);
    expect([inFile(), inEditor()]).toEqual([
      [3, 0],
      [3, 0],
    ]);
  });

  it('stays with an edit when a rename takes the file away while the Editor reads it', async () => {
    disk.set(A, { ...INITIAL_ADJUSTMENTS, contrast: 4 });
    mockStraighten(1000);
    mockCommand(Invokes.RenameFiles, async () => {
      await after(25, () => disk.set(RENAMED, disk.get(A)!));
      disk.delete(A);
      await after(1000, () => {});
      useLibraryStore.setState({ imageList: [RENAMED, B].map((path) => ({ path }) as ImageFile) });
      const change = [{ from: A, to: RENAMED }];
      return { files: change, images: change };
    });
    await open(A, 1000);
    await act(async () => actions.handleAutoStraightenPaths([A, B]));
    await wait(985);
    await rename();
    await edit(0.7);
    await wait(9000);
    const saved = disk.get(RENAMED);
    expect([saved?.rotation, saved?.exposure, saved?.contrast, disk.has(A)]).toEqual([3, 0.7, 4, false]);
  });

  it('stays with a paste and an edit that are made while the photo before is still being saved', async () => {
    await open(B, 1000);
    await edit(0.1);
    writeMs = 700;
    await straighten();
    await open(A, 500);
    await paste(0.3, [A], 600);
    await edit(0.7);
    await wait(9000);
    expect([inFile(), inEditor(), disk.get(B)?.exposure]).toEqual([[3, 0.7], [3, 0.7], 0.1]);
  });

  it('does not replace a rotation that the user has changed meanwhile', async () => {
    await straighten();
    await open(A, 850);
    await act(async () => actions.setAdjustments({ rotation: 1 }));
    await wait(9000);
    expect([disk.get(A)?.rotation, rotation()]).toEqual([1, 1]);
  });

  it.each([
    ['', false],
    [' and an edit after it', true],
  ])('does not come back after a Reset%s that is made before the Editor has read it', async (_, isEdited) => {
    disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
    await straighten();
    await open(A, 900);
    slowReads(2000);
    await wait(500);
    await act(async () => actions.handleResetAdjustments([A]));
    if (isEdited) await act(async () => actions.setAdjustments({ contrast: 8 }));
    await wait(9000);
    expect([inFile(), inEditor(), disk.get(A)?.contrast]).toEqual([[0, 0], [0, 0], isEdited ? 8 : 0]);
    for (let step = 0; step <= Number(isEdited); step++) await act(async () => useEditorStore.getState().undo());
    await wait(3000);
    expect([inFile(), inEditor()]).toEqual([
      [3, 0.4],
      [3, 0.4],
    ]);
  });

  it.each([
    ['', false],
    [' and an edit after it', true],
  ])('does not come back after a Reset%s given while it is still worked out', async (_, isEdited) => {
    disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
    await straighten();
    await open(A, 900);
    await act(async () => actions.handleResetAdjustments([A]));
    if (isEdited) await act(async () => actions.setAdjustments({ contrast: 8 }));
    await wait(9000);
    expect([inFile(), inEditor(), disk.get(A)?.contrast]).toEqual([[0, 0], [0, 0], isEdited ? 8 : 0]);
  });

  type Sent = { adjustments: Adjustments; isReset?: boolean };
  const sent = () =>
    vi
      .mocked(invoke)
      .mock.calls.filter(([name]) => String(name).startsWith('save_metadata'))
      .map(([, args]) => [(args as Sent).adjustments.contrast, (args as Sent).isReset]);

  it('a Reset of several photos says so for the open one too (#1407)', async () => {
    disk.set(A, { ...INITIAL_ADJUSTMENTS, contrast: 7 });
    await open(A, 2000);
    await act(async () => actions.handleResetAdjustments([A, B]));
    await wait(3000);
    expect(sent()).toEqual([[0, true]]);
  });

  it('a save with a Reset in it says so to the backend, and the next one does not (#1376)', async () => {
    disk.set(A, { ...INITIAL_ADJUSTMENTS, exposure: 0.4 });
    await open(A, 2000);
    await act(async () => actions.handleResetAdjustments([A]));
    await act(async () => actions.setAdjustments({ contrast: 8 }));
    await wait(3000);
    await act(async () => actions.setAdjustments({ contrast: 9 }));
    await wait(3000);
    expect(sent()).toEqual([
      [8, true],
      [9, undefined],
    ]);
  });

  it('is no newer edit for an XMP import that began with an edit not saved yet', async () => {
    await straighten();
    await open(A, 850);
    await edit(0.7);
    const pause = await prepareEditorDraftForXmpImport();
    await wait(2000);
    expect(inEditor()).toEqual([3, 0.7]);
    expect(pause.hasNewerDraft(A)).toBe(false);
    await act(async () => pause.finish([]));
    await wait(5000);
    expect(inFile()).toEqual([3, 0.7]);
  });

  it.each([
    ['', false],
    [' and the photo is renamed', true],
  ])('stays when an XMP import holds the edit of a photo back that was left%s', async (_, isRenamed) => {
    mockRename(100);
    await open(A, 1000);
    await straighten();
    const { finish } = await prepareEditorDraftForXmpImport();
    await edit(0.7);
    await open(B, 2000);
    expect(inFile()).toEqual([3, 0]);
    if (isRenamed) {
      await wait(3000);
      await rename();
      await wait(1000);
    }
    await act(async () => finish([]));
    await wait(6000);
    const saved = disk.get(isRenamed ? RENAMED : A);
    expect([saved?.rotation, saved?.exposure]).toEqual([3, 0.7]);
  });
});

it('an edit made while the photo is straightened stays', async () => {
  mockStraighten(1000);
  await act(async () => actions.handleAutoStraightenPaths([A, B]));
  await open(A, 700);
  await edit(0.7);
  await wait(8000);
  expect([shown(), disk.get(A)?.exposure]).toEqual([0.7, 0.7]);
});

it('an edit right after a tethered capture comes after its automatic preset', async () => {
  mockBatch(Invokes.ApplyAdjustmentsToPaths, 2000, (args) => args.adjustments as Partial<Adjustments>);
  await open(A, 1000);
  await act(async () => void applyTetherPreset(A, { name: 'Tether', adjustments: { exposure: 0.2 } } as Preset, ''));
  await edit(0.7);
  await wait(8000);
  expect(disk.get(A)?.exposure).toBe(0.7);
});

it('ratings given during a move go with the photo, and others are not held back', async () => {
  const rated: Array<[string, number]> = [];
  mockCommand(Invokes.SetRatingForPaths, (args) => {
    rated.push([(args!.paths as string[])[0], args!.rating as number]);
  });
  mockMove(Invokes.MoveFiles, MOVED, { moved: { [N]: MOVED }, error: null });
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await act(async () => library.handleRate(4, [B], false));
  await wait(100);
  expect(rated).toEqual([[B, 4]]);
  await act(async () => library.handleRate(5, [N], false));
  await act(async () => library.handleRate(3, [A], false));
  await wait(3000);
  expect(rated).toEqual([
    [B, 4],
    [A, 3],
    [MOVED, 5],
  ]);
});

it.each([
  ['a rating', Invokes.SetRatingForPaths, () => library.handleRate(5, [N], false), [5, 3]],
  ['the same rating again', Invokes.SetRatingForPaths, () => library.handleRate(3, [N]), [0, 3]],
  ['two ratings', Invokes.SetRatingForPaths, () => [4, 5].map((value) => library.handleRate(value, [N])), [4, 5, 4]],
  ['Reject', Invokes.SetFlagForPaths, () => library.handleToggleFlag(ImageFlag.Reject, [N]), ['reject', 'pick']],
  ['the same flag again', Invokes.SetFlagForPaths, () => library.handleToggleFlag(ImageFlag.Pick, [N]), [null, 'pick']],
  ['a label', Invokes.SetColorLabelForPaths, () => library.handleSetColorLabel('red', [N]), ['red', 'blue']],
  [
    'Keep or Reject',
    Invokes.SetFlagForPaths,
    () => setPhotoFlags([{ path: N, flag: ImageFlag.Reject }], ''),
    ['reject', 'pick'],
  ],
])('the undo of %s given during a move brings the old value back', async (what, command, give, expected) => {
  // Written values are remembered by path and time, and the clock starts again with each test.
  const target = `/photos/${what}/N.ARW`;
  const written: unknown[] = [];
  mockCommand(command, (args) => void written.push(args!.rating ?? args!.flag ?? args!.color ?? null));
  mockMove(Invokes.MoveFiles, target, { moved: { [N]: target }, error: null });
  const image = { path: N, flag: ImageFlag.Pick, label: 'blue' } as ImageFile;
  useLibraryStore.setState({ imageList: [image], imageRatings: { [N]: 3 } });
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await act(async () => void give());
  await wait(500);
  useLibraryStore.setState({ imageList: [], imageRatings: {} });
  await wait(2000);
  await act(async () => void undoLibraryChange());
  await wait(1000);
  expect(written).toEqual(expected);
});

it('the undo of a rating that waits for a move leaves a newer rating alone', async () => {
  const ratings = new Map<string, number>();
  mockCommand(Invokes.SetRatingForPaths, (args) =>
    (args!.paths as string[]).forEach((path) => ratings.set(path, args!.rating as number)),
  );
  mockMove(Invokes.MoveFiles, MOVED, { moved: { [N]: MOVED }, error: null });
  await act(async () => library.handleRate(2, [A, B], false));
  await wait(100);
  await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
  await act(async () => void undoLibraryChange());
  await act(async () => library.handleRate(5, [A], false));
  await wait(5000);
  expect([ratings.get(A), ratings.get(B)]).toEqual([5, 0]);
});

it('rejected photos that the list shows under new names before the rename ends are not mistaken for others', async () => {
  mockCommand('paths_on_network_share', () => false);
  mockCommand('delete_files_from_disk', () => ({ notTrashed: [] }));
  disk = new Map([A, B].map((path) => [path, onDisk(0)]));
  await renameUp();
  await wait(700);
  // The folder watcher saw the files; the command still runs.
  useLibraryStore.setState({ imageList: [{ path: B, flag: ImageFlag.Reject }, { path: RENAMED }] as ImageFile[] });
  await act(async () => void files.handleDeleteRejected());
  await wait(6000);
  await act(async () => void useUIStore.getState().confirmModalState.onConfirm?.());
  await wait(1000);
  expect(invoke.mock.calls.filter(([command]) => command === 'delete_files_from_disk')).toEqual([]);
});

it('ratings keep their order on a photo that got another name between them', async () => {
  const C = '/photos/C.ARW';
  const rated: number[] = [];
  mockCommand(Invokes.SetRatingForPaths, (args) => {
    if ((args!.paths as string[]).includes(B)) rated.push(args!.rating as number);
  });
  mockCommand(Invokes.ReadPendingValues, () => after(3000, () => [{ path: C, rating: 0 }]));
  disk = new Map([A, B].map((path) => [path, onDisk(0)]));
  await renameUp();
  const list = [B, RENAMED].map((path) => ({ path }));
  useUIStore.setState({
    libraryRefreshHandler: () =>
      after(100, () =>
        useLibraryStore.setState({ imageList: [...list, { path: C, is_pending: true }] as ImageFile[] }),
      ),
  });
  // The first one also waits for the values of C.
  await act(async () => library.handleRate(4, [A, C], false));
  await wait(1500);
  await act(async () => library.handleRate(1, [B], false));
  await wait(8000);
  expect(rated).toEqual([4, 1]);
});

describe('a photo that can not be opened', () => {
  const C = '/photos/C.ARW';
  /** Its picture or its edits can't be read; the other of the two can. */
  const breakPhoto = (broken: string, command: string | null) => {
    for (const each of [Invokes.LoadImage, Invokes.LoadMetadata]) {
      const answer = (path: string) =>
        each === Invokes.LoadImage
          ? { load_generation: 1, exif: {}, height: 400, width: 600, is_raw: true, metadata: null }
          : { adjustments: structuredClone(disk.get(path) ?? null) };
      mockCommand(each, (args) =>
        after(20, () => {
          if (args!.path === broken && each === command) throw 'Permission denied';
          return answer(args!.path as string);
        }),
      );
    }
  };
  beforeEach(() => {
    useLibraryStore.setState({ imageList: [A, B, C].map((path) => ({ path }) as ImageFile) });
    disk.set(B, { ...INITIAL_ADJUSTMENTS, exposure: 0.25 });
    disk.set(C, { ...INITIAL_ADJUSTMENTS, exposure: 0.5 });
  });
  const inFiles = () => [A, B, C].map((path) => disk.get(path)?.exposure);

  it.each([
    ['picture', Invokes.LoadImage],
    ['edits', Invokes.LoadMetadata],
  ])('whose %s can not be read never gets an edit of the photo before, and no empty one', async (_, command) => {
    breakPhoto(B, command);
    await open(A, 1000);
    await edit(0.7);
    await open(B, 1000);
    expect(failedPhotoPath()).toBe(B);
    await edit(-2);
    await act(async () => {
      actions.handleAutoAdjustments();
      actions.handleResetAdjustments();
      useEditorStore.getState().undo();
    });
    await wait(3000);
    expect(inFiles()).toEqual([0.7, 0.25, 0.5]);
    await open(C, 2000);
    expect(shown()).toBe(0.5);
    breakPhoto(B, null);
    await open(B, 2000);
    expect(shown()).toBe(0.25);
    await open(A, 2000);
    expect(shown()).toBe(0.7);
    expect(inFiles()).toEqual([0.7, 0.25, 0.5]);
  });

  it('keeps an edit that was made before its picture turned out to be broken', async () => {
    breakPhoto(B, Invokes.LoadImage);
    await open(A, 1000);
    await open(B, 30);
    await edit(0.6);
    await wait(3000);
    expect(failedPhotoPath()).toBe(B);
    expect(inFiles()).toEqual([undefined, 0.6, 0.5]);
  });

  it('is tried again at its new place when it is moved, with its own edits', async () => {
    useLibraryStore.setState({ imageList: [A, N].map((path) => ({ path }) as ImageFile) });
    disk.set(N, { ...INITIAL_ADJUSTMENTS, exposure: 0.25 });
    breakPhoto(N, Invokes.LoadImage);
    await open(A, 1000);
    await edit(0.7);
    await open(N, 1000);
    expect(failedPhotoPath()).toBe(N);
    mockMove(Invokes.MoveFiles, MOVED, { moved: { [N]: MOVED }, error: null });
    await act(async () => void transferFiles(JobKind.Move, [N], '/photos/new'));
    await wait(5000);
    expect([useEditorStore.getState().selectedImage?.path, shown()]).toEqual([MOVED, 0.25]);
    expect([disk.get(A)?.exposure, disk.get(MOVED)?.exposure, disk.has(N)]).toEqual([0.7, 0.25, false]);
  });
});

it('opening a photo with a Style again does not write its Styles', async () => {
  const record = { id: 'look', name: 'Look', amount: 100, adjustmentsHash: '' };
  const stack = changeStyleStack(
    null,
    INITIAL_ADJUSTMENTS,
    { preset: { id: 'look', name: 'Look', presetType: 'style', adjustments: { contrast: 40 } }, amount: 100 },
    { width: 600, height: 400 },
  );
  disk.set(A, { ...INITIAL_ADJUSTMENTS, contrast: 40 });
  mockCommand('load_applied_preset', (args) => (args!.path === A ? { ...record, stack } : null));
  const written: unknown[] = [];
  mockCommand('save_applied_preset', (args) => void written.push(args!.path));
  for (const path of [A, B, A, B, A]) {
    await open(path, 1000);
    await act(async () => loadAppliedPreset(path));
  }
  await wait(2000);
  expect(activeStyleStack()?.entries.map(({ name }) => name)).toEqual(['Look']);
  expect(written).toEqual([]);
  // With steps in its History, the photo comes back with them.
  await edit(0.7);
  await wait(3000);
  expect(written).toEqual([A]);
  await open(B, 1000);
  await open(A, 3000);
  expect(useEditorStore.getState().history).toHaveLength(2);
  expect(written).toEqual([A]);
});
