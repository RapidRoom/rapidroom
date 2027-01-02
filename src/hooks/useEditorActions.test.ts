// @vitest-environment jsdom
import { createElement } from 'react';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import i18n from 'i18next';
import { toast } from 'react-toastify';
import { invoke, mockCommand } from '../test/tauriMock';
import { debouncedSetHistory, useEditorActions } from './useEditorActions';
import { useEditorStore } from '../store/useEditorStore';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useProcessStore } from '../store/useProcessStore';
import { Invokes } from '../types/invokes';
import { Theme } from '../types/settings';
import type { SelectedImage } from '../types/editor';
import { INITIAL_ADJUSTMENTS, PasteMode } from '../utils/adjustments';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialSettingsState = useSettingsStore.getState();
const initialProcessState = useProcessStore.getState();

afterEach(() => {
  vi.restoreAllMocks();
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
  useSettingsStore.setState(initialSettingsState, true);
  useProcessStore.setState(initialProcessState, true);
});

async function mountEditorActions() {
  let actions!: ReturnType<typeof useEditorActions>;
  function Harness() {
    actions = useEditorActions();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => {
    root.render(createElement(Harness));
  });
  return { actions, unmount: () => act(async () => root.unmount()) };
}

const showUnsaved = () =>
  vi
    .spyOn(i18n, 't')
    .mockImplementation(((key: string, v: { failed?: number; total?: number; error?: string } = {}) =>
      key === 'library.photosUnsaved'
        ? `${v.failed}/${v.total} ${v.error}`
        : key === 'library.photoUnsaved'
          ? v.error
          : key) as unknown as typeof i18n.t);

function mockPaste() {
  const applied: unknown[] = [];
  mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => {
    applied.push(args);
  });
  useEditorStore.setState({
    copiedAdjustments: {
      ...INITIAL_ADJUSTMENTS,
      exposure: 1,
      contrast: 20,
      baselineExposure: false,
      cameraExposureCompensation: false,
    },
  });
  return applied;
}

describe('useEditorActions.handlePasteAdjustments', () => {
  it('pastes with the default settings when the settings have no copyPasteSettings', async () => {
    // The fallback settings used when load_settings fails have no copyPasteSettings.
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    const applied = mockPaste();
    const { actions, unmount } = await mountEditorActions();

    expect(() => actions.handlePasteAdjustments(['/photos/a.raw'])).not.toThrow();

    expect(applied).toEqual([
      {
        paths: ['/photos/a.raw'],
        dropsStyles: true,
        adjustments: expect.objectContaining({ exposure: 1, contrast: 20 }),
        batches: [{ id: expect.any(Number), undone: false }],
      },
    ]);
    await vi.waitFor(() => expect(useProcessStore.getState().isPasted).toBe(true));
    await unmount();
  });

  it('sets isPasted only after settlement when something succeeds, reconciles successes, and toasts failures', async () => {
    const errorToast = vi.spyOn(toast, 'error').mockImplementation(() => '');
    showUnsaved();
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    useEditorStore.setState({
      copiedAdjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1.5 },
    });
    useLibraryStore.setState({ libraryActivePath: '/photos/ok.raw' });

    let resolvePaste!: (res: unknown) => void;
    mockCommand(
      Invokes.ApplyAdjustmentsToPaths,
      () =>
        new Promise((resolve) => {
          resolvePaste = resolve;
        }),
    );
    mockCommand(Invokes.LoadMetadata, ({ path } = {}) => ({
      adjustments: path === '/photos/ok.raw' ? { ...INITIAL_ADJUSTMENTS, exposure: 1.5 } : null,
    }));

    const { actions, unmount } = await mountEditorActions();
    try {
      actions.handlePasteAdjustments(['/photos/ok.raw', '/photos/bad.raw']);
      // Must not report pasted before the backend command settles.
      expect(useProcessStore.getState().isPasted).toBe(false);

      resolvePaste({
        succeeded: ['/photos/ok.raw'],
        failed: [{ path: '/photos/bad.raw', error: 'unreadable sidecar' }],
      });
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(useProcessStore.getState().isPasted).toBe(true);
      expect(useLibraryStore.getState().libraryActiveAdjustments).toMatchObject({ exposure: 1.5 });
      expect(errorToast).toHaveBeenCalledExactlyOnceWith('1/2 bad.raw: unreadable sidecar');

      // When every write fails, isPasted must remain false.
      useProcessStore.setState({ isPasted: false });
      errorToast.mockClear();
      mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({
        succeeded: [],
        failed: [{ path: '/photos/bad.raw', error: 'disk full' }],
      }));
      actions.handlePasteAdjustments(['/photos/bad.raw']);
      await new Promise((resolve) => setTimeout(resolve, 0));

      expect(useProcessStore.getState().isPasted).toBe(false);
      expect(errorToast).toHaveBeenCalledExactlyOnceWith('bad.raw: disk full');
    } finally {
      await unmount();
    }
  });

  it('reconciles successful photos and toasts failures on partial failure for reset and auto-lens', async () => {
    const errorToast = vi.spyOn(toast, 'error').mockImplementation(() => '');
    showUnsaved();
    useLibraryStore.setState({
      libraryActivePath: '/photos/ok.raw',
      libraryActiveAdjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2.0 },
    });
    mockCommand(Invokes.ResetAdjustmentsForPaths, () => ({
      succeeded: ['/photos/ok.raw'],
      failed: [{ path: '/photos/bad.raw', error: 'corrupt reset sidecar' }],
    }));
    mockCommand('apply_auto_lens_correction_to_paths', () => ({
      succeeded: ['/photos/ok.raw'],
      failed: [{ path: '/photos/bad.raw', error: 'corrupt lens sidecar' }],
    }));
    mockCommand(Invokes.LoadMetadata, () => ({
      adjustments: { ...INITIAL_ADJUSTMENTS, lensCorrectionMode: 'auto' },
    }));

    const { actions, unmount } = await mountEditorActions();
    try {
      actions.handleResetAdjustments(['/photos/ok.raw', '/photos/bad.raw'], true);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(useLibraryStore.getState().libraryActiveAdjustments).toMatchObject({ exposure: 0 });
      expect(errorToast).toHaveBeenCalledExactlyOnceWith('1/2 bad.raw: corrupt reset sidecar');

      errorToast.mockClear();
      actions.handleAutoLensCorrection(['/photos/ok.raw', '/photos/bad.raw']);
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(useLibraryStore.getState().libraryActiveAdjustments).toMatchObject({ lensCorrectionMode: 'auto' });
      expect(errorToast).toHaveBeenCalledExactlyOnceWith('1/2 bad.raw: corrupt lens sidecar');
    } finally {
      await unmount();
    }
  });

  it('says what was not straightened, and what a refused reset left as it was', async () => {
    const errorToast = vi.spyOn(toast, 'error').mockImplementation(() => '');
    showUnsaved();
    mockCommand(Invokes.ApplyAutoStraightenToPaths, () => [{ path: '/photos/bad.raw', reason: 'read-only' }]);
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: null }));
    mockCommand(Invokes.ResetAdjustmentsForPaths, () => {
      throw new Error('This card is read-only');
    });
    const { actions, unmount } = await mountEditorActions();
    actions.handleAutoStraightenPaths(['/photos/ok.raw', '/photos/bad.raw']);
    await vi.waitFor(() => expect(errorToast).toHaveBeenCalledExactlyOnceWith('1/2 bad.raw: read-only'));
    errorToast.mockClear();
    actions.handleResetAdjustments(['/photos/ok.raw', '/photos/bad.raw'], true);
    await vi.waitFor(() =>
      expect(errorToast).toHaveBeenCalledExactlyOnceWith('2/2 ok.raw & bad.raw: This card is read-only'),
    );
    await unmount();
  });

  it('freezes omitted legacy exposure policies when replacing exposure on a fresh target', async () => {
    useSettingsStore.setState({
      appSettings: {
        lastRootPath: null,
        theme: Theme.Dark,
        copyPasteSettings: {
          mode: PasteMode.Replace,
          includedAdjustments: ['exposure'],
          knownAdjustments: [],
          autoSync: false,
        },
      },
    });
    const applied = mockPaste();
    useEditorStore.setState({ copiedAdjustments: { exposure: 1 } });
    const { actions, unmount } = await mountEditorActions();
    actions.handlePasteAdjustments(['/photos/a.raw']);
    expect(applied).toEqual([
      {
        paths: ['/photos/a.raw'],
        dropsStyles: true,
        adjustments: {
          exposure: 1,
          baselineExposure: false,
          cameraExposureCompensation: false,
          activeTools: { basic: true },
        },
        batches: [{ id: expect.any(Number), undone: false }],
      },
    ]);
    await unmount();
  });

  it('pastes the eyes of the values onto the open photo in one step, and keeps its others (#1340)', async () => {
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    const applied = mockPaste();
    const adjustments = { ...INITIAL_ADJUSTMENTS, activeTools: { basic: false, grain: false } };
    useEditorStore.setState({
      selectedImage: { path: '/photos/a.raw', isReady: true, isRaw: true } as SelectedImage,
      copiedAdjustments: { contrast: 20, vignetteAmount: -30, activeTools: { basic: true, vignette: false } },
    });
    useEditorStore.getState().resetHistory(adjustments, '/photos/a.raw');
    const { actions, unmount } = await mountEditorActions();
    await act(async () => actions.handlePasteAdjustments(['/photos/a.raw']));
    const activeTools = { basic: true, vignette: false };
    expect(applied).toMatchObject([{ adjustments: { contrast: 20, vignetteAmount: -30, activeTools } }]);
    const { history, adjustments: pasted } = useEditorStore.getState();
    expect(pasted).toMatchObject({ contrast: 20, vignetteAmount: -30 });
    expect(pasted.activeTools).toEqual({ basic: true, vignette: false, grain: false });
    debouncedSetHistory.flush();
    useEditorStore.getState().undo();
    expect(history.length).toBeLessThanOrEqual(2);
    expect(useEditorStore.getState().adjustments).toEqual(adjustments);
    await unmount();
  });

  it('takes no eyes back from the file after a paste: one that is on can be left out or not (#1340)', async () => {
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    mockPaste();
    const activeTools = { basic: true, grain: false, vignette: false };
    const inFile = {
      ...INITIAL_ADJUSTMENTS,
      contrast: 20,
      vignetteAmount: -30,
      activeTools: { ...activeTools, hue: true },
    };
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: inFile }));
    useEditorStore.setState({
      selectedImage: { path: '/photos/a.raw', isReady: true, isRaw: true } as SelectedImage,
      copiedAdjustments: { contrast: 20, vignetteAmount: -30, activeTools: { basic: true, vignette: false } },
    });
    const adjustments = { ...INITIAL_ADJUSTMENTS, activeTools: { grain: false, basic: false } };
    useEditorStore.getState().resetHistory(adjustments, '/photos/a.raw');
    const { actions, unmount } = await mountEditorActions();
    await act(async () => actions.handlePasteAdjustments(['/photos/a.raw']));
    const pasted = useEditorStore.getState().adjustments;
    expect(pasted.activeTools).toEqual(activeTools);
    await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(invoke).toHaveBeenCalledWith(Invokes.LoadMetadata, { path: '/photos/a.raw' });
    expect(useEditorStore.getState().adjustments).toBe(pasted);
    await unmount();
  });

  it('still respects the saved copyPasteSettings', async () => {
    useSettingsStore.setState({
      appSettings: {
        lastRootPath: null,
        theme: Theme.Dark,
        copyPasteSettings: {
          mode: PasteMode.Replace,
          includedAdjustments: ['exposure'],
          knownAdjustments: [],
          autoSync: false,
        },
      },
    });
    const applied = mockPaste();
    const { actions, unmount } = await mountEditorActions();

    actions.handlePasteAdjustments(['/photos/a.raw']);

    expect(applied).toEqual([
      {
        paths: ['/photos/a.raw'],
        dropsStyles: true,
        adjustments: {
          exposure: 1,
          baselineExposure: false,
          cameraExposureCompensation: false,
          activeTools: { basic: true },
        },
        batches: [{ id: expect.any(Number), undone: false }],
      },
    ]);
    await unmount();
  });
});

describe('upstream comparison modes', () => {
  it('persists each selected mode and restores it when toggling comparison', async () => {
    let saved: unknown;
    mockCommand(Invokes.SaveSettings, (args) => {
      saved = args?.settings;
    });
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark } });
    const recipe = { ...INITIAL_ADJUSTMENTS, exposure: 1, rotation: 3, baselineExposure: false };
    useEditorStore.setState({ adjustments: recipe });
    const before = useEditorStore.getState();
    const { actions, unmount } = await mountEditorActions();
    try {
      for (const mode of ['vertical', 'horizontal', 'sideBySide', 'toggle'] as const) {
        await act(async () => actions.selectCompareMode(mode));
        expect(saved).toMatchObject({ compareMode: mode });
        expect(useEditorStore.getState().compareView).toBe(mode === 'toggle' ? 'off' : mode);
        expect(useEditorStore.getState().showOriginal).toBe(mode === 'toggle');
        await act(async () => actions.toggleCompare());
        expect(useEditorStore.getState()).toMatchObject({
          compareView: 'off',
          showOriginal: false,
          previewOverride: null,
        });
        // Rehydration uses the same persisted settings field as a fresh app session.
        useSettingsStore
          .getState()
          .setAppSettings(saved as NonNullable<ReturnType<typeof useSettingsStore.getState>['appSettings']>);
        await act(async () => actions.toggleCompare());
        expect(useEditorStore.getState().compareView).toBe(mode === 'toggle' ? 'off' : mode);
        expect(useEditorStore.getState().showOriginal).toBe(mode === 'toggle');
      }
      expect(useEditorStore.getState().adjustments).toBe(before.adjustments);
      expect(useEditorStore.getState().history).toBe(before.history);
      expect(useEditorStore.getState().previewOverride).toMatchObject({
        exposure: 0,
        rotation: 3,
        baselineExposure: false,
      });
    } finally {
      await unmount();
    }
  });
});
