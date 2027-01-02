// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import { Invokes } from '../types/invokes';
import { mockCommand } from '../test/tauriMock';
import { INITIAL_ADJUSTMENTS, PasteMode, COPYABLE_ADJUSTMENT_KEYS, pastePatch } from '../utils/adjustments';
import { createAdjustmentItem, createProject, lookOf, settingsFor } from '../utils/video/model';
import { useEditorActions } from '../hooks/useEditorActions';
import { resolvedCopiedDefaults, useEditorStore } from './useEditorStore';
import { useLibraryStore } from './useLibraryStore';
import { useProcessStore } from './useProcessStore';
import { useSettingsStore } from './useSettingsStore';
import { useUIStore } from './useUIStore';
import { useVideoStore } from './useVideoStore';
import { copyLook, pasteCopiedLookToItem } from './videoEditing';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialLibraryState = useLibraryStore.getState();
const initialProcessState = useProcessStore.getState();
const initialSettingsState = useSettingsStore.getState();
const initialUiState = useUIStore.getState();
const initialVideoState = useVideoStore.getState();

afterEach(() => {
  useEditorStore.setState(initialEditorState, true);
  useLibraryStore.setState(initialLibraryState, true);
  useProcessStore.setState(initialProcessState, true);
  useSettingsStore.setState(initialSettingsState, true);
  useUIStore.setState(initialUiState, true);
  useVideoStore.setState(initialVideoState, true);
});

async function mountEditorActions() {
  let actions!: ReturnType<typeof useEditorActions>;
  function Harness() {
    actions = useEditorActions();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
  return { actions, unmount: () => act(async () => root.unmount()) };
}

describe('unified photo/video adjustment clipboard', () => {
  it('uses the copied photo resolved defaults when pasting into a video item', async () => {
    const photoPath = '/photos/raw.NEF';
    const photoDefaults = {
      ...INITIAL_ADJUSTMENTS,
      lensCorrectionMode: 'auto' as const,
      lensMaker: 'Nikon',
      lensModel: 'NIKKOR Z 24-70mm f/2.8 S',
      distortion: 12,
    };
    const photoAdjustments = {
      ...photoDefaults,
      exposure: 1.25,
    };

    mockCommand(Invokes.GetDefaultAdjustments, () => ({
      adjustments: INITIAL_ADJUSTMENTS,
      camera: null,
      source: 'factory',
    }));
    mockCommand(Invokes.GetDefaultRawLensAdjustments, () => ({
      lensCorrectionMode: 'auto',
      lensMaker: 'Nikon',
      lensModel: 'NIKKOR Z 24-70mm f/2.8 S',
      distortion: 12,
    }));
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: photoAdjustments }));
    mockCommand(Invokes.VideoSetProject, () => 1);
    mockCommand(Invokes.VideoRenderFrame, () => null);

    useUIStore.setState({ activeView: 'editor' });
    useEditorStore.setState({
      selectedImage: {
        path: photoPath,
        width: 4000,
        height: 3000,
        isRaw: true,
        isReady: true,
        exif: {},
        thumbnailUrl: '',
      },
      adjustments: { ...photoAdjustments, activeTools: { basic: false, grain: false } },
    });
    useSettingsStore.setState({
      appSettings: {
        ...(initialSettingsState.appSettings ?? {}),
        copyPasteSettings: {
          mode: PasteMode.Merge,
          includedAdjustments: COPYABLE_ADJUSTMENT_KEYS,
        },
      } as NonNullable<typeof initialSettingsState.appSettings>,
    });

    const { actions, unmount } = await mountEditorActions();
    try {
      await act(async () => actions.handleCopyAdjustments());

      const editorState = useEditorStore.getState();
      expect(resolvedCopiedDefaults(editorState)).toMatchObject({
        lensCorrectionMode: 'auto',
        lensMaker: 'Nikon',
        distortion: 12,
      });

      const expectedPatch = pastePatch(editorState.copiedAdjustments!, resolvedCopiedDefaults(editorState), {
        mode: PasteMode.Merge,
        includedAdjustments: COPYABLE_ADJUSTMENT_KEYS,
      });
      expect(expectedPatch.exposure).toBe(1.25);
      expect(expectedPatch.lensCorrectionMode).toBeUndefined();
      expect(expectedPatch.lensMaker).toBeUndefined();
      expect(expectedPatch.distortion).toBeUndefined();

      const project = createProject('Clip Test', settingsFor(undefined));
      const adjustmentItem = createAdjustmentItem(0, 120000);
      project.videoTracks[0].items.push(adjustmentItem);
      useVideoStore.setState({ project, session: { kind: 'project', path: '/videos/test.rrp', draft: false } });

      pasteCopiedLookToItem(adjustmentItem.id);

      const updatedProject = useVideoStore.getState().project!;
      const updatedItem = updatedProject.videoTracks[0].items[0];
      const pastedLook = lookOf(updatedProject, updatedItem);
      expect(pastedLook?.exposure).toBe(1.25);
      expect(pastedLook?.activeTools).toEqual({ basic: false });
      expect(pastedLook?.lensCorrectionMode).toBe(INITIAL_ADJUSTMENTS.lensCorrectionMode);
      expect(pastedLook?.lensMaker).toBe(INITIAL_ADJUSTMENTS.lensMaker);
      expect(pastedLook?.distortion).toBe(INITIAL_ADJUSTMENTS.distortion);
    } finally {
      await unmount();
    }
  });

  it('replaces clipboard defaults with INITIAL_ADJUSTMENTS when copying from video', () => {
    mockCommand(Invokes.VideoSetProject, () => 1);
    mockCommand(Invokes.VideoRenderFrame, () => null);
    const project = createProject('Video Copy', settingsFor(undefined));
    const item = createAdjustmentItem(0, 120000);
    item.look = 'look-1';
    project.looks['look-1'] = { ...INITIAL_ADJUSTMENTS, contrast: 35 };
    project.videoTracks[0].items.push(item);

    useEditorStore.setState({
      copiedAdjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 },
      copiedAdjustmentDefaults: {
        adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 1 },
        defaults: { ...INITIAL_ADJUSTMENTS, distortion: 15 },
      },
    });
    useVideoStore.setState({ project, session: { kind: 'project', path: '/videos/test.rrp', draft: false } });

    copyLook(item.id);

    const state = useEditorStore.getState();
    expect(state.copiedAdjustments?.contrast).toBe(35);
    expect(resolvedCopiedDefaults(state)).toEqual(INITIAL_ADJUSTMENTS);
  });
});
