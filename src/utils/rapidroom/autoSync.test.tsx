// @vitest-environment jsdom
import { act, createElement, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { debouncedSave, debouncedSetHistory, markEditorDraftLoaded } from '../../hooks/useEditorActions';
import { useImageProcessing } from '../../hooks/useImageProcessing';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import type { AppSettings } from '../../types/settings';
import { COPYABLE_ADJUSTMENT_KEYS, INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import type { BatchMark } from '../autoSyncBatch';
import { globalImageCache } from '../ImageLRUCache';
import { forgetLibraryChanges } from '../libraryUndo';
import { queuePhotoWrite } from '../photoWriteQueue';
import { beginAiCompletion, loadSavedHistory, recordAiCompletion, serializeHistory } from '../savedHistory';
import { followWritten, sendBatchEdit, startBatchEdit } from './batchEdits';
import { moveWithEdits } from './moveWithEdits';
import { DEFAULT_RENAME_OPTIONS } from '../batchRename';
import { renamePhotos } from './renameSteps';
import { waitForAppliedPresetWrites } from '../appliedPreset';
import { commitPresetApplication, preparePresetApplication } from '../presetApplication';
import { pastePatchOnto } from './sectionEyes';
import ControlsPanel from '../../components/panel/right/ControlsPanel';
import { useVideoStore } from '../../store/useVideoStore';
import { createProject, settingsFor } from '../video/model';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('i18next', () => ({
  default: { t: (key: string, options?: { count?: number }) => `${key} ${options?.count ?? ''}`.trim() },
}));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: '3rdParty', init: () => {} },
  Trans: ({ i18nKey }: { i18nKey?: string }) => i18nKey ?? null,
}));
vi.mock('../../context/ContextMenuContext', () => ({
  useContextMenu: () => ({ showContextMenu: vi.fn() }),
}));
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    error: vi.fn(),
    info: vi.fn(),
    success: vi.fn(),
    dismiss: vi.fn(),
    isActive: () => false,
  }),
}));

const [a, b, c] = ['/a.jpg', '/b.jpg', '/c.jpg'];
type Edits = Partial<Adjustments>;
let disk: Record<string, Edits>;
let batches: Map<number, Map<string, { other: Edits; written: string; undone: boolean }>>;
let root: Root;

const editor = useEditorStore.getState;
const wait = (ms = 70) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const exposures = () => [a, b, c].map((path) => disk[path].exposure);
const commands = (name: string) => invoke.mock.calls.filter(([command]) => command === name);
const select = (...paths: string[]) => act(async () => useLibraryStore.setState({ multiSelectedPaths: paths }));
const autoSync = (isOn: boolean) =>
  act(async () =>
    useSettingsStore.setState({
      appSettings: {
        copyPasteSettings: { autoSync: isOn, includedAdjustments: ['exposure', 'contrast'] },
      } as unknown as AppSettings,
    }),
  );
const slide = (edits: Edits) =>
  act(async () => {
    const adjustments = { ...editor().adjustments, ...edits };
    debouncedSetHistory(adjustments);
    editor().setEditor({ adjustments });
  });
/** One edit that has become a History step and was saved. */
const edit = async (edits: Edits) => {
  await slide(edits);
  await wait(1000);
};
const press = async (key: 'undo' | 'redo') => {
  await act(async () => editor()[key]());
  await wait(1000);
};
/** Opens a photo that has the open photo's edits and saved History. */
const openSaved = async (path: string) => {
  const history = structuredClone(
    serializeHistory(editor(), { snapshots: [], compacted: 0, stepIds: [] }, editor().adjustments),
  );
  const adjustments = structuredClone(editor().adjustments);
  mockCommand('read_edit_history', () => ({ history, warning: null, writable: false }));
  disk[path] = adjustments;
  await act(async () => {
    editor().setEditor({ selectedImage: { path, isReady: true, width: 10, height: 10 } as SelectedImage });
    editor().setEditor({ adjustments });
    editor().resetHistory(adjustments, path);
    await loadSavedHistory(path);
  });
  await wait();
};

beforeEach(async () => {
  vi.useFakeTimers();
  resetTauriMock();
  vi.clearAllMocks();
  disk = { [a]: { exposure: 0 }, [b]: { exposure: 1 }, [c]: { exposure: 2 } };
  batches = new Map();
  // Behaves like rapidroom_batch_undo.rs.
  mockCommand('apply_adjustments_to_paths', (args) => {
    for (const path of args!.paths as string[]) {
      const before = disk[path] ?? {};
      disk[path] = pastePatchOnto(before, args!.adjustments as Edits);
      const written = JSON.stringify(disk[path]);
      for (const { id } of (args!.batches ?? []) as BatchMark[]) {
        const photos = batches.get(id) ?? new Map();
        batches.set(id, photos);
        photos.set(path, { other: photos.get(path)?.other ?? before, written, undone: false });
      }
    }
    return { succeeded: args!.paths, failed: [] };
  });
  mockCommand('count_batch_edits', (args) => ({ count: batches.get(args!.id as number)?.size ?? 0 }));
  mockCommand('swap_batch_edits', (args) => {
    const { ids, undo } = args as { ids: number[]; undo: boolean };
    const report = { restored: [] as string[], skipped: 0, failed: [] };
    for (const [path, photo] of ids.flatMap((id) => [...batches.get(id)!])) {
      if (photo.undone === undo) continue;
      const current = disk[path];
      if (JSON.stringify(current) !== photo.written) {
        report.skipped += 1;
        continue;
      }
      disk[path] = photo.other;
      Object.assign(photo, { other: current, written: JSON.stringify(photo.other), undone: undo });
      report.restored.push(path);
    }
    return report;
  });
  mockCommand('apply_adjustments', () => new ArrayBuffer(0));
  mockCommand('save_metadata_and_update_thumbnail', (args) => {
    disk[args!.path as string] = args!.adjustments as Edits;
  });
  mockCommand('save_applied_preset', () => undefined);
  mockCommand('load_applied_preset', () => null);
  useUIStore.setState({ activeView: 'editor' });
  const image = { path: a, isReady: true, loadGeneration: 1, width: 10, height: 10 } as SelectedImage;
  editor().setEditor({ selectedImage: image });
  editor().resetHistory({ ...INITIAL_ADJUSTMENTS, exposure: 0 }, a);
  await autoSync(true);
  await select(a, b, c);
  const refs = {
    previewJobIdRef: { current: 0 },
    latestRenderedJobIdRef: { current: 0 },
    currentResRef: { current: 0 },
  };
  const previous = { current: null };
  function Harness() {
    useImageProcessing(createRef(), previous, refs);
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  await wait();
});

afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSave.cancel();
  debouncedSetHistory.cancel();
  vi.useRealTimers();
});

it('undo and redo of an edit made before the photos were selected change only the open photo', async () => {
  await select(a);
  await edit({ exposure: 5 });
  await select(a, b, c);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
  await press('redo');
  expect(exposures()).toEqual([5, 1, 2]);
});

it('sends the eye of the values it sends, and passes on a switched eye as one Undo step (#1340, #1398)', async () => {
  await autoSync(false);
  await edit({ activeTools: { basic: false, grain: false } });
  await autoSync(true);
  await edit({ exposure: 5 });
  expect(commands('apply_adjustments_to_paths').at(-1)![1]).toMatchObject({
    adjustments: { exposure: 5, activeTools: { basic: false } },
  });
  expect(disk[b].activeTools).toEqual({ basic: false });

  // Switching an included section eye back on sends only that eye, not unrelated ones, as one Undo step.
  disk[c] = { exposure: 5, activeTools: { grain: false } };
  await edit({ activeTools: { basic: true, grain: false } });
  expect(commands('apply_adjustments_to_paths').at(-1)![1]).toMatchObject({
    adjustments: { activeTools: { basic: true } },
  });
  expect(disk[b].activeTools).toEqual({ basic: true });
  expect(disk[c].activeTools).toEqual({ grain: false });
  await press('undo');
  expect(disk[b].activeTools).toEqual({ basic: false });
  expect(disk[c].activeTools).toEqual({ grain: false });
  await press('redo');
  expect(disk[b].activeTools).toEqual({ basic: true });
});

it('passes on only the clicked section eye in both layouts, as one Undo step (#1398)', async () => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
      unobserve() {}
    },
  );
  mockCommand('list_camera_profiles', () => []);
  mockCommand('list_luts', () => []);
  mockCommand('load_presets', () => []);
  mockCommand('get_lens_database_status', () => ({ available: true, count: 1 }));
  mockCommand('get_lens_makers', () => []);
  mockCommand('get_lensfun_makers', () => []);
  mockCommand('load_settings', () => ({}));
  const setLayout = (workspacePreset: 'default' | 'lightroom') =>
    act(async () =>
      useSettingsStore.setState({
        appSettings: {
          workspacePreset,
          copyPasteSettings: { autoSync: true, includedAdjustments: COPYABLE_ADJUSTMENT_KEYS },
        } as unknown as AppSettings,
      }),
    );
  const panelNode = document.createElement('div');
  document.body.append(panelNode);
  const panelRoot = createRoot(panelNode);
  const clickEye = async (titleKey: string) => {
    const title = [...panelNode.querySelectorAll('*')].findLast((el) => el.textContent === titleKey)!;
    const eye = title.parentElement!.querySelector<HTMLButtonElement>('button[aria-pressed]')!;
    await act(async () => eye.click());
    await wait(1000);
  };
  try {
    // Standard layout: Photo A already has basic off; clicking Effects sends only Effects' eyes.
    await setLayout('default');
    await autoSync(false);
    await edit({ activeTools: { basic: false } });
    await setLayout('default');
    disk[b] = { exposure: 1, activeTools: { colorGrading: false } };
    disk[c] = {};
    await act(async () => panelRoot.render(createElement(ControlsPanel)));
    await clickEye('editor.adjustments.sections.effects');
    const sent = commands('apply_adjustments_to_paths').at(-1)![1] as { adjustments: Edits };
    expect(sent.adjustments.activeTools).toEqual({
      creative: false,
      lensBlur: false,
      relight: false,
      fog: false,
      lut: false,
      vignette: false,
      motionBlur: false,
      pixelate: false,
      grain: false,
    });
    expect(sent.adjustments.activeTools).not.toHaveProperty('basic');
    expect(disk[b].activeTools).toMatchObject({ colorGrading: false, vignette: false, grain: false });
    expect(disk[c].activeTools).toMatchObject({ vignette: false, grain: false });
    // Clicking Effects again switches it back on for all selected photos, as one Undo step.
    await clickEye('editor.adjustments.sections.effects');
    expect(disk[b].activeTools).toMatchObject({ colorGrading: false, vignette: true, grain: true });
    expect(disk[c].activeTools).toMatchObject({ vignette: true, grain: true });
    await press('undo');
    expect(disk[b].activeTools).toMatchObject({ colorGrading: false, vignette: false, grain: false });
    await press('undo');
    expect(disk[b].activeTools).toEqual({ colorGrading: false });
    expect(disk[c].activeTools).toBeUndefined();

    // Lightroom layout: clicking Detail sends only sharpening and noiseReduction, not presence or basic.
    await setLayout('lightroom');
    await clickEye('lightroomWorkspace.detail');
    const lrSent = commands('apply_adjustments_to_paths').at(-1)![1] as { adjustments: Edits };
    expect(lrSent.adjustments).toEqual({ activeTools: { sharpening: false, noiseReduction: false } });
    expect(disk[b].activeTools).toEqual({ colorGrading: false, sharpening: false, noiseReduction: false });
    expect(disk[c].activeTools).toEqual({ sharpening: false, noiseReduction: false });
    await press('undo');
    expect(disk[b].activeTools).toEqual({ colorGrading: false });
    expect(disk[c].activeTools).toBeUndefined();
    // Turning Basic back on in Lightroom layout sends only basic: true.
    await clickEye('lightroomWorkspace.basic');
    expect(commands('apply_adjustments_to_paths').at(-1)![1]).toMatchObject({
      adjustments: { activeTools: { basic: true } },
    });
  } finally {
    await act(async () => panelRoot.unmount());
    panelNode.remove();
    vi.unstubAllGlobals();
  }
});

it('handles unedited photos, virtual copies, pairs, videos, unwritable photos, and masks like a slider (#1398)', async () => {
  const vc = '/a.ARW?vc=a1b2c3';
  const pairJpg = '/a.JPG';
  const clip = '/clip.mp4';
  const unedited = '/unedited.jpg';
  disk[vc] = { exposure: 1 };
  disk[pairJpg] = { exposure: 2 };
  disk[clip] = { exposure: 0 };
  delete disk[unedited];
  await select(a, vc, pairJpg, clip, unedited);
  await edit({ activeTools: { basic: false } });
  expect([disk[vc].activeTools, disk[pairJpg].activeTools, disk[clip].activeTools, disk[unedited].activeTools]).toEqual(
    Array(4).fill({ basic: false }),
  );
  await press('undo');
  expect([disk[vc].activeTools, disk[pairJpg].activeTools, disk[clip].activeTools, disk[unedited].activeTools]).toEqual(
    Array(4).fill(undefined),
  );

  // Unwritable photo reports once, like a slider.
  mockCommand('apply_adjustments_to_paths', () => ({ succeeded: [b], failed: [{ path: c, error: 'read-only' }] }));
  await select(a, b, c);
  await edit({ activeTools: { basic: false } });
  expect(toast.error).toHaveBeenCalledExactlyOnceWith('library.photosUnsaved', { toastId: 'auto-sync-unsaved' });

  // An open video project saves its own look and does not Auto Sync its section eyes.
  const callsBeforeVideo = commands('apply_adjustments_to_paths').length;
  useVideoStore.setState({
    session: { kind: 'project', path: '/proj.rrvid' } as never,
    project: createProject('Test', settingsFor(undefined)),
  });
  try {
    await act(async () => {
      editor().setEditor({
        selectedImage: { path: clip, isReady: true, loadGeneration: 2, width: 10, height: 10 } as SelectedImage,
      });
      editor().resetHistory({ ...INITIAL_ADJUSTMENTS }, clip);
    });
    await select(clip, b);
    await edit({ activeTools: { basic: false } });
    expect(commands('apply_adjustments_to_paths')).toHaveLength(callsBeforeVideo);
  } finally {
    useVideoStore.setState({ session: null, project: null } as never);
  }
});

it('keeps existing mask eye behavior with Auto Sync (#1398)', async () => {
  const mask = (visible: boolean, basic: boolean) =>
    ({
      masks: [{ id: 'm1', visible, adjustments: { exposure: 1, activeTools: { basic } }, subMasks: [] }],
    }) as unknown as Edits;
  await autoSync(false);
  await edit(mask(true, true));
  await autoSync(true); // includedAdjustments: ['exposure', 'contrast'] (masks excluded)
  await edit(mask(false, false));
  expect(commands('apply_adjustments_to_paths')).toEqual([]);

  await act(async () =>
    useSettingsStore.setState({
      appSettings: {
        copyPasteSettings: { autoSync: true, includedAdjustments: ['exposure', 'masks'] },
      } as unknown as AppSettings,
    }),
  );
  await edit(mask(true, false));
  expect(commands('apply_adjustments_to_paths')).toHaveLength(1);
  const sent = commands('apply_adjustments_to_paths').at(-1)![1] as { adjustments: Edits };
  expect(sent.adjustments).not.toHaveProperty('activeTools');
  expect(sent.adjustments.masks?.[0]).toMatchObject({ visible: true, adjustments: { activeTools: { basic: false } } });
});

it('undo gives every photo of a synced step its own value back, also with another selection and Auto Sync off', async () => {
  await edit({ exposure: 5 });
  expect(exposures()).toEqual([5, 5, 5]);
  await autoSync(false);
  await select(a);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
  await press('redo');
  expect(exposures()).toEqual([5, 5, 5]);
  expect(toast.info).not.toHaveBeenCalled();
});

it('an edit without Auto Sync that replaces an undone synced step stays with the open photo', async () => {
  await edit({ exposure: 5 });
  await press('undo');
  await autoSync(false);
  await edit({ exposure: 7 });
  await press('undo');
  await press('redo');
  expect(exposures()).toEqual([7, 1, 2]);
});

it('a jump in the History takes back all steps it crosses, and the next edit syncs only its own change', async () => {
  await edit({ exposure: 5 });
  await select(a, b);
  await edit({ contrast: 10 });
  await edit({ exposure: 6 });
  expect(exposures()).toEqual([6, 6, 5]);
  await act(async () => editor().goToHistoryIndex(0));
  await slide({ contrast: 30 });
  await wait(1000);
  expect(exposures()).toEqual([0, 1, 2]);
  expect([disk[b].contrast, disk[c].contrast]).toEqual([30, undefined]);
});

it('changes that become one History step are one step for the other photos too', async () => {
  await slide({ exposure: 5 });
  await wait(100);
  await slide({ exposure: 6 });
  await wait(1000);
  expect(commands('apply_adjustments_to_paths')).toHaveLength(2);
  expect(editor().history).toHaveLength(2);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
  await press('redo');
  expect(exposures()).toEqual([6, 6, 6]);
});

it('says so when a photo does not get the edit, one message at a time', async () => {
  mockCommand('apply_adjustments_to_paths', () => ({ succeeded: [b], failed: [{ path: c, error: 'damaged' }] }));
  await edit({ exposure: 5 });
  expect(toast.error).toHaveBeenCalledExactlyOnceWith('library.photosUnsaved', { toastId: 'auto-sync-unsaved' });
});

it('a drag sends nothing until the slider is let go, and is one step for all photos despite a pause', async () => {
  await act(async () => editor().setEditor({ isSliderDragging: true }));
  for (const exposure of [3, 4, 5]) await slide({ exposure });
  await wait(600);
  await slide({ exposure: 6 });
  expect(commands('apply_adjustments_to_paths')).toHaveLength(0);
  await act(async () => editor().setEditor({ isSliderDragging: false }));
  await wait(1000);
  expect(exposures()).toEqual([6, 6, 6]);
  expect(commands('apply_adjustments_to_paths')).toHaveLength(1);
  expect(editor().history).toHaveLength(2);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
});

it('an AI result that lands in a step already sent is taken back with it on every photo', async () => {
  const mask = (parameters: object) =>
    ({ masks: [{ id: 'm', subMasks: [{ id: 's', type: 'ai-sky', parameters }] }] }) as unknown as Edits;
  await act(async () =>
    useSettingsStore.setState({
      appSettings: {
        copyPasteSettings: { autoSync: true, includedAdjustments: ['exposure', 'masks'] },
      } as unknown as AppSettings,
    }),
  );
  await act(async () => {
    const styled = { ...editor().adjustments, exposure: 5, ...mask({}) };
    editor().setEditor({ adjustments: styled });
    editor().pushHistory(styled, 'Style: Sky');
  });
  await wait(1000);
  await act(async () => {
    const before = editor().adjustments;
    editor().setEditor({ adjustments: { ...before, ...mask({ maskDataBase64: 'sky' }) } });
    recordAiCompletion(before, ['s']);
  });
  await wait(1000);
  expect(exposures()).toEqual([5, 5, 5]);
  expect([editor().history.length, disk[b].masks?.[0].subMasks[0].parameters]).toEqual([2, { maskDataBase64: 'sky' }]);
  await press('undo');
  expect([exposures(), disk[b].masks]).toEqual([[0, 1, 2], undefined]);
  await press('redo');
  expect([exposures(), disk[b].masks, disk[c].masks]).toEqual([
    [5, 5, 5],
    ...Array(2).fill(editor().adjustments.masks),
  ]);
  expect(toast.info).not.toHaveBeenCalled();
});

it.each(['at once', 'as an ordinary edit'])(
  'a photo edited before the AI result of a synced step (made %s) keeps that edit when the step is undone',
  async (how) => {
    const mask = (parameters: object) =>
      ({ masks: [{ id: 'm', subMasks: [{ id: 's', type: 'ai-sky', parameters }] }] }) as unknown as Edits;
    await act(async () =>
      useSettingsStore.setState({
        appSettings: {
          copyPasteSettings: { autoSync: true, includedAdjustments: ['masks'] },
        } as unknown as AppSettings,
      }),
    );
    await slide(mask({}));
    if (how === 'at once') await act(async () => debouncedSetHistory.flush());
    await wait(1000);
    disk[b] = { ...disk[b], contrast: 77 };
    await act(async () => {
      const before = beginAiCompletion();
      editor().setEditor({ adjustments: { ...before, ...mask({ maskDataBase64: 'sky' }) } });
      recordAiCompletion(before, ['s']);
    });
    await wait(1000);
    expect(editor().history).toHaveLength(2);
    await press('undo');
    expect([disk[b].contrast, disk[c]]).toEqual([77, { exposure: 2 }]);
    expect(toast.info).toHaveBeenCalledWith('library.batchEdits.skipped 1');
  },
);

it('leaves a photo that was edited since alone and says so', async () => {
  await edit({ exposure: 5 });
  disk[b] = { exposure: 9 };
  await press('undo');
  expect(exposures()).toEqual([0, 9, 2]);
  expect(toast.info).toHaveBeenCalledWith('library.batchEdits.skipped 1');
});

it('after a rename, when another photo can have the path, undo changes only the open photo and says so', async () => {
  await edit({ exposure: 5 });
  forgetLibraryChanges();
  await press('undo');
  expect(exposures()).toEqual([0, 5, 5]);
  expect(toast.error).toHaveBeenCalledWith('library.batchEdits.gone');
});

it('waits for a running save of a selected photo, and undo waits for the sync', async () => {
  let finish = () => {};
  void queuePhotoWrite(b, () => new Promise<void>((resolve) => (finish = resolve)));
  await edit({ exposure: 5 });
  await act(async () => editor().undo());
  await wait(1000);
  expect(commands('apply_adjustments_to_paths')).toHaveLength(0);
  disk[b] = { exposure: 7 };
  finish();
  await wait();
  expect(exposures()).toEqual([0, 7, 2]);
  expect(commands('swap_batch_edits')).toHaveLength(1);
});

it('sends one command for the steps undone while an earlier write still runs', async () => {
  for (const exposure of [5, 6, 7, 8]) await edit({ exposure });
  let finish = () => {};
  void queuePhotoWrite(b, () => new Promise<void>((resolve) => (finish = resolve)));
  for (let i = 0; i < 3; i += 1) await act(async () => editor().undo());
  finish();
  await wait(1000);
  expect(exposures()).toEqual([5, 5, 5]);
  expect(commands('swap_batch_edits')).toHaveLength(1);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
});

it('sends one command for a held-down key', async () => {
  for (const exposure of [3, 4, 5]) await edit({ exposure });
  for (let i = 0; i < 3; i += 1) {
    await act(async () => editor().undo());
    await wait(60);
  }
  expect(commands('swap_batch_edits')).toHaveLength(0);
  await wait(1000);
  expect(commands('swap_batch_edits')).toHaveLength(1);
  expect(exposures()).toEqual([0, 1, 2]);
});

it('steps undone before and after another edit stay apart', async () => {
  for (const exposure of [5, 6]) await edit({ exposure });
  let finish = () => {};
  void queuePhotoWrite(b, () => new Promise<void>((resolve) => (finish = resolve)));
  await press('undo');
  await edit({ contrast: 10 });
  await press('undo');
  await press('undo');
  finish();
  await wait(1000);
  expect(exposures()).toEqual([0, 1, 2]);
  expect(disk[b].contrast).toBeUndefined();
});

it('undo on a copy of the photo, which has the same saved History, changes only the copy', async () => {
  await edit({ exposure: 5 });
  await openSaved('/a_copy.jpg');
  await press('undo');
  expect(disk['/a_copy.jpg'].exposure).toBe(0);
  expect(exposures()).toEqual([5, 5, 5]);
});

it('undo still reaches the other photos after the open one was moved to another folder', async () => {
  await edit({ exposure: 5 });
  await moveWithEdits(
    [a],
    async () => {},
    () => ({ [a]: '/moved/a.jpg' }),
  );
  await openSaved('/moved/a.jpg');
  await press('undo');
  expect([disk[b].exposure, disk[c].exposure]).toEqual([1, 2]);
});

it('the first drag after opening a photo with saved History is one step despite a pause', async () => {
  await select(a);
  await edit({ contrast: 1 });
  await openSaved(a);
  await select(a, b, c);
  await act(async () => editor().setEditor({ isSliderDragging: true }));
  await slide({ exposure: 5 });
  await wait(600);
  await slide({ exposure: 6 });
  await act(async () => editor().setEditor({ isSliderDragging: false }));
  await wait(1000);
  await press('undo');
  expect(exposures()).toEqual([0, 1, 2]);
});

it('does not send an imported recipe of the open photo to the others', async () => {
  const imported = { ...INITIAL_ADJUSTMENTS, exposure: 3 };
  await act(async () => {
    editor().setEditor({ adjustments: imported });
    editor().resetHistory(imported);
  });
  await edit({ contrast: 10 });
  expect(exposures()).toEqual([3, 1, 2]);
  expect(disk[b].contrast).toBe(10);
});

it('what Auto writes into the open photo while an edit waits stays there, and the others get only the edit', async () => {
  mockCommand('load_metadata', (args) => ({ adjustments: { ...disk[args!.path as string] } }));
  markEditorDraftLoaded(a, editor().adjustments);
  await slide({ contrast: 30 });
  disk[a] = { ...disk[a], exposure: 3 };
  await act(async () => followWritten([a]));
  await wait(2000);
  expect(exposures()).toEqual([3, 1, 2]);
  expect([a, b, c].map((path) => disk[path].contrast)).toEqual([30, 30, 30]);
});

it('a Style and its Amount go to the other photos as in the Editor, on their own edits', async () => {
  const style = { id: 'look', name: 'Look', adjustments: { contrast: 40 } };
  const lists: Record<string, unknown> = {};
  mockCommand('read_batch_style_photo', (args) => ({
    saved: JSON.stringify(disk[args!.path as string]),
    adjustments: disk[args!.path as string],
    record: lists[args!.path as string] ?? null,
    pasted: null,
    size: null,
    cameraModel: null,
  }));
  mockCommand('write_batch_style_photos', (args) => {
    const edits = args!.edits as { path: string; next: string }[];
    for (const { path, next } of edits) {
      disk[path] = JSON.parse(next).adjustments;
      lists[path] = JSON.parse(next).appliedPreset;
    }
    return { succeeded: edits.map(({ path }) => path), failed: [] };
  });
  mockCommand('queue_ai_jobs', () => undefined);
  mockCommand('save_applied_preset', () => undefined);
  mockCommand('load_applied_preset', () => null);
  const include = (includedAdjustments: string[]) =>
    act(async () =>
      useSettingsStore.setState({
        appSettings: { copyPasteSettings: { autoSync: true, includedAdjustments } } as unknown as AppSettings,
      }),
    );
  const apply = async (amount: number) => {
    await act(async () =>
      commitPresetApplication(preparePresetApplication(style, amount), (adjustments) => {
        debouncedSetHistory(adjustments);
        editor().setEditor({ adjustments });
      }),
    );
    await wait(1000);
  };
  disk[b].contrast = 10;
  await include(['contrast', 'appliedStyles']);
  // The record's checksum takes real time, which the fake timers do not wait for.
  const expectContrast = (values: number[]) =>
    act(() =>
      vi.waitFor(() => expect([a, b, c].map((path) => disk[path].contrast)).toEqual(values), { timeout: 4000 }),
    );
  await apply(50);
  await expectContrast([20, 25, 20]);
  await apply(100);
  await expectContrast([40, 40, 40]);
  expect(lists[b]).toMatchObject({ stack: { base: { contrast: 10 }, entries: [{ presetId: 'look', amount: 100 }] } });
  expect([disk[b].exposure, disk[c].exposure]).toEqual([1, 2]);
  expect(commands('apply_adjustments_to_paths')).toHaveLength(0);

  await include(['contrast']);
  await apply(50);
  expect(commands('apply_adjustments_to_paths').at(-1)?.[1]).toMatchObject({
    adjustments: { contrast: 20 },
    dropsStyles: true,
  });
  // The next tests wait for the saves of all photos.
  const saved = vi.fn();
  void waitForAppliedPresetWrites().then(saved);
  await act(() => vi.waitFor(() => expect(saved).toHaveBeenCalled()));
});

it('a system clock that is set back does not hold up the undo', async () => {
  await edit({ exposure: 5 });
  await act(async () => editor().undo());
  vi.setSystemTime(Date.now() - 3_600_000);
  await wait(1000);
  expect(exposures()).toEqual([0, 1, 2]);
});

it('a quick redo after two undos is not taken for a third undo', async () => {
  for (const exposure of [3, 4, 5]) await edit({ exposure });
  for (const key of ['undo', 'undo', 'redo'] as const) await act(async () => editor()[key]());
  await wait(1000);
  expect(exposures()).toEqual([4, 4, 4]);
});

it('undo of a paste in the Library waits for a running save of its photos', async () => {
  const paste = startBatchEdit('paste', [b, c])!;
  const send = (batch: object) => invoke('apply_adjustments_to_paths', { adjustments: { exposure: 5 }, ...batch });
  await act(() => paste.finish(sendBatchEdit(paste, [b, c], send)));
  let finish = () => {};
  void queuePhotoWrite(b, () => new Promise<void>((resolve) => (finish = resolve)));
  void paste.change.undo();
  await wait();
  expect(commands('swap_batch_edits')).toHaveLength(0);
  finish();
  await wait();
  expect(exposures()).toEqual([0, 1, 2]);
});

it('undo still reaches the other photos after all were renamed, under their new names', async () => {
  await edit({ exposure: 5 });
  const [x, y, z] = ['/x.jpg', '/y.jpg', '/z.jpg'];
  const names: Record<string, string> = { [a]: x, [b]: y, [c]: z };
  mockCommand('rename_files', () => {
    const changes = Object.entries(names).map(([from, to]) => ({ from, to }));
    disk = Object.fromEntries(Object.entries(disk).map(([path, edits]) => [names[path] ?? path, edits]));
    for (const [id, photos] of batches)
      batches.set(id, new Map([...photos].map(([path, photo]) => [names[path] ?? path, photo])));
    return { files: changes, images: changes };
  });
  mockCommand('photo_stamps', () => ({}));
  mockCommand('get_albums_snapshot', () => ({ tree: [], revision: 0 }));
  useUIStore.setState({
    imageSelectHandler: ((path: string) =>
      editor().setEditor({ selectedImage: { ...editor().selectedImage!, path } })) as never,
  });
  const renaming = act(() => renamePhotos([a, b, c], 'template', DEFAULT_RENAME_OPTIONS));
  await wait(500);
  await renaming;
  await wait(500);
  expect(editor().selectedImage?.path).toBe(x);
  globalImageCache.set(y, {} as never);
  await press('undo');
  expect([x, y, z].map((path) => disk[path].exposure)).toEqual([0, 1, 2]);
  // Opening it must not show the edits from before the undo.
  expect(globalImageCache.get(y)).toBeUndefined();
});
