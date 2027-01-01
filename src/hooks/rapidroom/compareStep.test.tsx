// @vitest-environment jsdom
import { act, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import HistoryList from '../../components/panel/editor/HistoryList';
import CompareStepLabel from '../../components/rapidroom/CompareStepLabel';
import ClassicHistoryPanel from '../../components/rapidroom/history/HistoryPanel';
import { compareWithHistoryStep, compareWithSavedSnapshot, compareWithSnapshot } from '../../store/useCompareStep';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useSnapshotStore } from '../../store/useSnapshotStore';
import { useUIStore } from '../../store/useUIStore';
import { emit, invoke, mockCommand } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { Theme, type AppSettings } from '../../types/settings';
import { Panel, type Option } from '../../types/ui';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { isStepCompareOpen } from '../../utils/rapidroom/compareStep';
import { landInStep } from '../../utils/rapidroom/replaceStep';
import { useSavedHistoryStore } from '../../utils/savedHistory';
import { useImageProcessing } from '../useImageProcessing';
import { useKeyboardShortcuts } from '../useKeyboardShortcuts';
import { useTauriListeners } from '../useTauriListeners';

const menu = vi.hoisted(() => vi.fn());
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', async (importOriginal) => ({
  ...(await importOriginal<typeof import('react-i18next')>()),
  useTranslation: () => ({
    t: (key: string, values?: { name?: string }) => (values?.name ? `${key}|${values.name}` : key),
    i18n: { language: 'en' },
  }),
}));

vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PATH = '/photos/A.ARW';
const stores = [useEditorStore, useUIStore, useSettingsStore, useSnapshotStore, useSavedHistoryStore] as const;
const initial = stores.map((store) => store.getState());
const editor = () => useEditorStore.getState();
const callbacks = {
  sortedImageList: [],
  handleBackToLibrary: vi.fn(),
  handleDeleteSelected: vi.fn(),
  handleDeleteRejected: vi.fn(),
  handleGoHome: vi.fn(),
  handleImageSelect: vi.fn(),
  handlePasteFiles: vi.fn(),
  handleZoomChange: vi.fn(),
};

let root: Root;
let node: HTMLDivElement;
/** What the comparison side was asked to show, oldest first. */
let compared: Adjustments[];
let live: number;
let answer: (original: boolean) => ArrayBuffer;

const settle = () => act(async () => void (await vi.advanceTimersByTimeAsync(700)));
const key = async (code: string, name = code) => {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent('keydown', { code, key: name, bubbles: true, cancelable: true }));
  });
  await settle();
};
const edit = async (patch: Partial<Adjustments>, dragging = false) => {
  await act(async () =>
    useEditorStore.setState((state) => ({
      adjustments: { ...state.adjustments, ...patch },
      isSliderDragging: dragging,
    })),
  );
  await settle();
};
const label = () => node.querySelector('[data-testid="compare-step-label"]')?.textContent ?? null;
// Rows are listed newest first: step n of 0..3 is row 3 - n.
const button = (step: number) =>
  node.querySelectorAll<HTMLButtonElement>('[data-modern] [aria-label^="editor.compareStep"]')[3 - step];
const click = async (target: HTMLElement) => {
  await act(async () => target.click());
  await settle();
};

function Harness() {
  useImageProcessing(createRef(), prev, refs);
  useKeyboardShortcuts(callbacks);
  useTauriListeners({ refreshAllFolderTrees: () => {}, refreshImageList: () => {}, prevAdjustmentsRef: prev });
  return (
    <>
      <div data-modern>
        <HistoryList />
      </div>
      <div data-classic>
        <ClassicHistoryPanel />
      </div>
      <CompareStepLabel />
    </>
  );
}
let prev: { current: { path: string; adjustments: Adjustments } | null };
let refs: Parameters<typeof useImageProcessing>[2];

beforeEach(async () => {
  vi.useFakeTimers();
  compared = [];
  live = 0;
  answer = () => new TextEncoder().encode('WGPU_RENDER').buffer as ArrayBuffer;
  mockCommand(Invokes.ApplyAdjustments, (args) => {
    if (args!.original) compared.push(args!.jsAdjustments as Adjustments);
    else live += 1;
    return answer(!!args!.original);
  });
  mockCommand(Invokes.ReleaseOriginalPreview, () => undefined);
  mockCommand(Invokes.SnapshotList, () => useSnapshotStore.getState().snapshots);
  mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, () => undefined);
  mockCommand(Invokes.SaveMetadataAndEditHistory, () => ({ historyWarning: null }));
  prev = { current: null };
  refs = { previewJobIdRef: { current: 0 }, latestRenderedJobIdRef: { current: 0 }, currentResRef: { current: 0 } };
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.History });
  useSettingsStore.setState({
    osPlatform: 'linux',
    appSettings: { theme: Theme.Dark, lastRootPath: null, lightroomKeymap: true } as AppSettings,
  });
  editor().resetHistory(INITIAL_ADJUSTMENTS, PATH);
  useEditorStore.setState({
    selectedImage: {
      path: PATH,
      isReady: true,
      loadGeneration: 1,
      width: 1000,
      height: 800,
      isRaw: true,
      exif: {},
      thumbnailUrl: '',
    } as SelectedImage,
    originalSize: { width: 1000, height: 800 },
    displaySize: { width: 1000, height: 800 },
  });
  useSavedHistoryStore.setState({ path: PATH, writable: true });
  for (const exposure of [1, 2, 3]) {
    const adjustments = { ...INITIAL_ADJUSTMENTS, exposure };
    editor().pushHistory(adjustments, `Exposure ${exposure}`);
    useEditorStore.setState({ adjustments });
  }
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root.render(<Harness />));
  await settle();
});

afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  stores.forEach((store, index) => (store.setState as (state: unknown, replace: true) => void)(initial[index], true));
  vi.clearAllMocks();
  vi.useRealTimers();
});

it('shows the chosen step beside the photo, and one more click goes back', async () => {
  const { adjustments, history, historyIndex } = editor();
  await click(button(1));
  expect(editor().compareView).toBe('sideBySide');
  expect(compared.map(({ exposure }) => exposure)).toEqual([1]);
  expect(editor().originalPreview?.step).toBe(editor().compareStep!.id);
  expect(label()).toContain('editor.compareStep.step|Exposure 1');
  expect(button(1).getAttribute('aria-pressed')).toBe('true');
  // Only looking: the photo and its History stay as they are.
  expect([editor().adjustments, editor().history, editor().historyIndex]).toEqual([adjustments, history, historyIndex]);

  await click(button(2));
  expect(compared.map(({ exposure }) => exposure)).toEqual([1, 2]);
  await click(button(2));
  expect(editor()).toMatchObject({ compareView: 'off', compareStep: null, originalPreview: null });
  expect(label()).toBeNull();
  expect(invoke.mock.calls.filter(([name]) => name === Invokes.ReleaseOriginalPreview)).toHaveLength(1);
});

it('keeps the split view that is saved or already open', async () => {
  useSettingsStore.setState((state) => ({ appSettings: { ...state.appSettings!, compareMode: 'vertical' } }));
  await click(button(1));
  expect(editor().compareView).toBe('vertical');
  await act(async () => editor().setEditor({ compareView: 'horizontal' }));
  await click(button(2));
  expect(editor().compareView).toBe('horizontal');
});

it('renders the step once: drags, edits and Undo change only the live side', async () => {
  await click(button(1));
  const before = live;
  for (const exposure of [3.1, 3.2, 3.3]) await edit({ exposure }, true);
  await edit({ exposure: 3.4 });
  await act(async () => editor().pushHistory(editor().adjustments, 'Exposure 3.4'));
  await act(async () => editor().undo());
  await settle();
  expect(live).toBeGreaterThan(before + 3);
  expect(compared).toHaveLength(1);
  expect(editor().originalPreview?.step).toBe(editor().compareStep!.id);
});

it('shows the step in the current crop and says so', async () => {
  const crop = { unit: '%' as const, x: 10, y: 10, width: 50, height: 50 };
  await click(button(1));
  expect(label()).not.toContain('editor.compareStep.framing');
  await edit({ crop, rotation: 2 });
  expect(compared).toHaveLength(2);
  expect(compared[1]).toMatchObject({ exposure: 1, crop, rotation: 2 });
  expect(label()).toContain('editor.compareStep.framing');
});

it('uses the before/after keys on the chosen step, and Esc returns to the original', async () => {
  await click(button(1));
  await key('KeyY', 'y');
  expect(isStepCompareOpen(editor())).toBe(false);
  await key('Backslash', '\\');
  expect(editor()).toMatchObject({ showOriginal: true, previewOverride: { exposure: 1 } });
  expect(label()).toContain('Exposure 1');
  await key('KeyY', 'y');
  expect(editor()).toMatchObject({ showOriginal: false, compareView: 'sideBySide' });
  expect(compared.at(-1)!.exposure).toBe(1);

  await key('Escape');
  expect(editor()).toMatchObject({ compareView: 'off', compareStep: null });
  expect(callbacks.handleBackToLibrary).not.toHaveBeenCalled();
  await key('KeyY', 'y');
  expect(compared.at(-1)!.exposure).toBe(0);
  await key('Escape');
  expect(callbacks.handleBackToLibrary).toHaveBeenCalledOnce();
});

it('shows the photo again when an Undo happens while the step fills the canvas', async () => {
  await click(button(1));
  await key('KeyY', 'y');
  await key('Backslash', '\\');
  await act(async () => editor().undo());
  await settle();
  expect(editor()).toMatchObject({ showOriginal: false, previewOverride: null, adjustments: { exposure: 2 } });
});

it('ends with the photo and with a cleared History', async () => {
  await click(button(1));
  await act(async () => editor().resetHistory(editor().adjustments, PATH));
  await settle();
  expect(editor()).toMatchObject({ compareView: 'off', compareStep: null, originalPreview: null });

  await act(async () => compareWithHistoryStep(0));
  await settle();
  expect(isStepCompareOpen(editor())).toBe(true);
  await act(async () =>
    useEditorStore.setState((state) => ({ selectedImage: { ...state.selectedImage!, path: '/photos/B.ARW' } })),
  );
  await settle();
  expect(editor()).toMatchObject({ compareView: 'off', compareStep: null, originalPreview: null });
});

it('keeps the step when a new edit drops it from the list', async () => {
  await act(async () => editor().goToHistoryIndex(1));
  await click(button(3));
  await edit({ exposure: 5 });
  await act(async () => editor().pushHistory(editor().adjustments, 'Exposure 5'));
  await settle();
  expect(editor().history).toHaveLength(3);
  expect(label()).toContain('Exposure 3');
  expect(compared.map(({ exposure }) => exposure)).toEqual([3]);
});

it('shows an AI result that lands in the compared step', async () => {
  await click(button(3));
  const step = editor().adjustments;
  await act(async () => {
    useEditorStore.setState({ adjustments: { ...step, contrast: 20 } });
    landInStep(step);
  });
  await settle();
  expect(compared.at(-1)).toMatchObject({ exposure: 3, contrast: 20 });
  expect(editor().originalPreview?.step).toBe(editor().compareStep!.id);
});

it('leaves the live side alone while the pointer is over a step', async () => {
  await click(button(1));
  const row = node.querySelector<HTMLButtonElement>('[data-tooltip="Exposure 2"]')!;
  await act(async () => void row.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
  await settle();
  expect(editor().previewOverride).toBeNull();
});

it('reads a step of an earlier session first, and only the newest request opens', async () => {
  let arrive!: (value: unknown) => void;
  mockCommand(Invokes.HistoryState, () => new Promise((resolve) => (arrive = resolve)));
  await act(async () =>
    useEditorStore.setState(({ history, historySteps }) => ({
      history: [null, ...history.slice(1)],
      historySteps: [{ id: 'old' }, ...historySteps.slice(1)],
    })),
  );
  await click(button(0));
  expect(editor().compareStep).toBeNull();
  await act(async () => arrive({ ...INITIAL_ADJUSTMENTS, exposure: -1 }));
  await settle();
  expect(compared.at(-1)!.exposure).toBe(-1);
});

it('compares with a Snapshot until it is updated or deleted', async () => {
  const snapshot = { id: 's1', name: 'Warm', at: 5 };
  mockCommand(Invokes.SnapshotState, () => ({ ...INITIAL_ADJUSTMENTS, exposure: -2 }));
  await act(async () => useSnapshotStore.setState({ path: PATH, snapshots: [snapshot] }));
  await act(async () => void (await compareWithSnapshot(PATH, snapshot)));
  await settle();
  expect(compared.at(-1)!.exposure).toBe(-2);
  await act(async () => useSnapshotStore.setState({ snapshots: [{ ...snapshot, name: 'Warmer' }] }));
  expect(label()).toContain('Warmer');
  await act(async () => useSnapshotStore.setState({ snapshots: [] }));
  await settle();
  expect(editor()).toMatchObject({ compareStep: null, compareView: 'off', originalPreview: null });
});

it('offers the same in the menu and in the Classic panel', async () => {
  const row = node.querySelector<HTMLButtonElement>('[data-tooltip="Exposure 1"]')!;
  await act(async () => void row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  const option = (menu.mock.calls.at(-1)![2] as Option[])[0];
  expect(option.label).toBe('editor.compareStep.start');
  await act(async () => option.onClick!());
  await settle();
  expect(label()).toContain('Exposure 1');

  const classic = node.querySelectorAll<HTMLButtonElement>('[data-classic] [aria-label="editor.compareStep.stop"]');
  expect(classic).toHaveLength(1);
  await click(classic[0]);
  expect(editor().compareStep).toBeNull();
});

it('ends with the Reference View, and ends the Reference View', async () => {
  await click(button(1));
  await act(async () => editor().dispatchReferenceView({ type: 'open-chooser' }));
  await settle();
  expect(editor()).toMatchObject({ compareStep: null, referenceView: { isChooserOpen: true } });
  await click(button(1));
  expect(editor()).toMatchObject({ compareStep: { label: 'Exposure 1' }, referenceView: { mode: 'off' } });
  expect(compared.at(-1)!.exposure).toBe(1);
});

it('opens only the step that was chosen last', async () => {
  const arrive: Record<string, (value: unknown) => void> = {};
  mockCommand(Invokes.HistoryState, (args) => new Promise((resolve) => (arrive[args!.id as string] = resolve)));
  mockCommand(Invokes.SnapshotState, () => new Promise((resolve) => (arrive.snapshot = resolve)));
  await act(async () =>
    useEditorStore.setState(({ history, historySteps }) => ({
      history: [null, ...history.slice(1)],
      historySteps: [{ id: 'old' }, ...historySteps.slice(1)],
    })),
  );
  const snapshot = { id: 's2', name: 'Late', at: 6 };
  await act(async () => useSnapshotStore.setState({ path: PATH, snapshots: [snapshot] }));
  await click(button(0));
  await act(async () => void compareWithSnapshot(PATH, snapshot));
  await click(button(2));
  await act(async () => arrive.old({ ...INITIAL_ADJUSTMENTS, exposure: -1 }));
  await act(async () => arrive.snapshot({ ...INITIAL_ADJUSTMENTS, exposure: -2 }));
  await settle();
  expect(compared.map(({ exposure }) => exposure)).toEqual([2]);
});

it('ends when the Snapshot gets other settings or a named one is deleted', async () => {
  const snapshot = { id: 's3', name: 'Warm', at: 5 };
  mockCommand(Invokes.SnapshotState, () => INITIAL_ADJUSTMENTS);
  await act(async () => useSnapshotStore.setState({ path: PATH, snapshots: [snapshot] }));
  await act(async () => void (await compareWithSnapshot(PATH, snapshot)));
  await act(async () => useSnapshotStore.setState({ snapshots: [{ ...snapshot, at: 9 }] }));
  expect(editor().compareStep).toBeNull();

  const saved = { id: 'n', name: 'Named', createdAt: 1, adjustments: INITIAL_ADJUSTMENTS };
  await act(async () => useSavedHistoryStore.setState({ snapshots: [saved] }));
  await act(async () => compareWithSavedSnapshot(PATH, 'n'));
  expect(isStepCompareOpen(editor())).toBe(true);
  await act(async () => useSavedHistoryStore.setState({ snapshots: [] }));
  expect(editor().compareStep).toBeNull();
});

const ready = async (forEdit = false, event = 'ai-denoise-ready') => {
  await act(async () => void (await emit(event, { path: PATH, forEdit })));
  await settle();
};
const sentToCanvas = () =>
  vi
    .mocked(invoke)
    .mock.calls.filter(([command, args]) => command === Invokes.ApplyAdjustments && !args!.original)
    .map(([, args]) => args as unknown as { isEdit: boolean; jsAdjustments: Adjustments });

it('renders the step again when its denoised picture is ready', async () => {
  await click(button(1));
  await ready();
  expect(compared.map(({ exposure }) => exposure)).toEqual([1, 1]);
});

it('keeps the step on the whole canvas when a denoised picture is ready', async () => {
  await click(button(1));
  await key('KeyY', 'y');
  await key('Backslash', '\\');
  const before = sentToCanvas().length;
  await ready();
  expect(editor()).toMatchObject({ showOriginal: true, previewOverride: { exposure: 1 } });
  // Drawn again, now with the result.
  expect(
    sentToCanvas()
      .slice(before)
      .map(({ jsAdjustments }) => jsAdjustments.exposure),
  ).toEqual([1]);
});

const AI_BASES = [
  ['ai-denoise-error', 'aiDenoiseEnabled'],
  ['ai-upscale-error', 'aiUpscaleEnabled'],
  ['ai-shake-reduction-error', 'shakeReductionEnabled'],
] as const;
const SAVES: unknown[] = [Invokes.SaveMetadataAndUpdateThumbnail, Invokes.SaveMetadataAndEditHistory];
const saves = () => vi.mocked(invoke).mock.calls.filter(([command]) => SAVES.includes(command)).length;
const fail = async (event: string, forEdit: boolean) => {
  await act(async () => void (await emit(event, { path: PATH, error: 'no memory', forEdit })));
  await settle();
};

it.each(AI_BASES)('%s of the compared step leaves the edit alone', async (event, field) => {
  await edit({ [field]: true });
  await click(button(1));
  const { adjustments } = editor();
  const before = saves();
  expect(before).toBeGreaterThan(0);
  await fail(event, false);
  expect(editor().adjustments).toBe(adjustments);
  expect(editor().adjustments[field]).toBe(true);

  // The edit's own failure waits while the step fills the canvas: its next picture tries again.
  await key('KeyY', 'y');
  await key('Backslash', '\\');
  expect(editor().previewOverride).not.toBeNull();
  await fail(event, true);
  expect(editor().adjustments).toBe(adjustments);
  expect(saves()).toBe(before);
});

it.each(AI_BASES)('%s of the edit itself still switches it off', async (event, field) => {
  await edit({ [field]: true });
  await click(button(1));
  await fail(event, true);
  expect(editor().adjustments[field]).toBe(false);
});

it.each(['ai-denoise-ready', 'ai-upscale-ready', 'ai-shake-reduction-ready'])(
  '%s of the compared step does not save the edit again',
  async (event) => {
    await click(button(1));
    const { adjustments } = editor();
    const before = saves();
    await ready(false, event);
    expect(editor().adjustments).toBe(adjustments);
    expect(compared).toHaveLength(2);
    expect(saves()).toBe(before);

    // The edit's own result goes into its thumbnail, which a save renews.
    await ready(true, event);
    expect(saves()).toBe(before + 1);
  },
);

it('tells the backend which picture is the edit, so that a late failure of a step is not taken for its own', async () => {
  const last = () => {
    const { isEdit, jsAdjustments } = sentToCanvas().at(-1)!;
    return [isEdit, jsAdjustments.exposure];
  };
  await edit({ exposure: 3.5 });
  expect(last()).toEqual([true, 3.5]);
  await edit({ exposure: 3.6 }, true);
  expect(last()).toEqual([true, 3.6]);
  await edit({});
  await click(button(1));
  await key('KeyY', 'y');
  await key('Backslash', '\\');
  expect(last()).toEqual([false, 1]);
  await key('Backslash', '\\');
  expect(last()).toEqual([true, 3.6]);
  const sides = vi.mocked(invoke).mock.calls.filter(([command]) => command === Invokes.ApplyAdjustments);
  expect(sides.filter(([, args]) => args!.original && args!.isEdit)).toEqual([]);
});

it('shows a step without mask data on the whole canvas without the mask of the edit', async () => {
  const masks = (data: string | null) =>
    [
      { id: 'm', visible: true, adjustments: {}, subMasks: [{ id: 'sub', parameters: { maskDataBase64: data } }] },
    ] as unknown as Adjustments['masks'];
  await act(async () =>
    useEditorStore.setState(({ history, adjustments }) => ({
      history: [...history.slice(0, 1), { ...history[1]!, masks: masks(null) }, ...history.slice(2)],
      adjustments: { ...adjustments, masks: masks('EDIT') },
    })),
  );
  await settle();
  await click(button(1));
  await key('KeyY', 'y');
  await key('Backslash', '\\');
  // The backend puts the newest data for the id in the place of a null.
  const sent = vi
    .mocked(invoke)
    .mock.calls.filter(([command]) => command === Invokes.ApplyAdjustments)
    .at(-1)![1]!;
  expect(sent.original).toBe(false);
  expect((sent.jsAdjustments as Adjustments).masks[0].subMasks[0].parameters).toEqual({});
});

it('keeps the comparison when Esc leaves the Crop panel', async () => {
  await click(button(1));
  await act(async () => useUIStore.setState({ activePanel: Panel.Crop }));
  await key('Escape');
  expect(isStepCompareOpen(editor())).toBe(true);
});

it('does not mark clipped areas in the step', async () => {
  await act(async () =>
    useEditorStore.setState(({ history }) => ({
      history: [history[0], { ...history[1]!, showClipping: true }, ...history.slice(2)],
    })),
  );
  await click(button(1));
  expect(compared.at(-1)).toMatchObject({ exposure: 1, showClipping: false });
});

it('never draws the edit with the mask data of the step, or the other way round', async () => {
  const masks = (data: string | null) =>
    [
      { id: 'm', visible: true, adjustments: {}, subMasks: [{ id: 'sub', parameters: { maskDataBase64: data } }] },
    ] as unknown as Adjustments['masks'];
  await act(async () =>
    useEditorStore.setState(({ history, adjustments }) => ({
      history: [{ ...history[0]!, masks: masks(null) }, { ...history[1]!, masks: masks('STEP') }, ...history.slice(2)],
      adjustments: { ...adjustments, masks: masks('EDIT') },
    })),
  );
  await settle();

  // Like preview_worker.rs: of the jobs that wait together the newest of each side runs, the edit first.
  const cache = new Map([['sub', 'EDIT']]);
  const drawn: string[] = [];
  let waiting: { args: Record<string, unknown>; done(answer: ArrayBuffer): void }[] = [];
  let isBusy = false;
  const work = async () => {
    if (isBusy) return;
    isBusy = true;
    while (waiting.length) {
      const jobs = waiting;
      waiting = [];
      for (const original of [false, true]) {
        const [job, ...older] = jobs.filter(({ args }) => args.original === original).reverse();
        older.forEach(({ done }) => done(new ArrayBuffer(0)));
        if (!job) continue;
        const subMask = (job.args.jsAdjustments as Adjustments).masks?.[0]?.subMasks[0];
        if (subMask) {
          const data = subMask.parameters.maskDataBase64;
          if (data) cache.set(subMask.id, data);
          const used = data ?? (data === null ? cache.get(subMask.id) : undefined);
          drawn.push(`${original ? 'step' : 'edit'}:${used}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 120));
        job.done(new TextEncoder().encode('WGPU_RENDER').buffer as ArrayBuffer);
      }
    }
    isBusy = false;
  };
  mockCommand(
    Invokes.ApplyAdjustments,
    (args) =>
      new Promise((done) => {
        waiting.push({ args: structuredClone(args!), done });
        void work();
      }),
  );
  const change = (exposure: number) =>
    act(async () => {
      useEditorStore.setState((state) => ({ adjustments: { ...state.adjustments, exposure } }));
      await vi.advanceTimersByTimeAsync(30);
    });

  // A render runs while the step is chosen, and one more edit waits together with the step.
  await change(3.1);
  await act(async () => {
    button(1).click();
    await vi.advanceTimersByTimeAsync(20);
  });
  await change(4);
  await settle();
  await change(5);
  await settle();
  // A step from before its AI mask was computed has no data.
  await click(button(0));
  expect(new Set(drawn)).toEqual(new Set(['edit:EDIT', 'step:STEP', 'step:undefined']));
});
