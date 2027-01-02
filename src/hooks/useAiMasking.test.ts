// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { debouncedSetHistory, useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { Invokes } from '../types/invokes';
import type { SelectedImage } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';
import { debouncedSave } from '../utils/editorAutosave';
import { holdPhotoWrites } from '../utils/photoWriteQueue';
import { toast } from 'react-toastify';
import { useAiMasking } from './useAiMasking';

vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock('../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));

const setAdjustments = vi.fn();
vi.mock('./useEditorActions', () => ({ useEditorActions: () => ({ setAdjustments }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const initialEditorState = useEditorStore.getState();
const initialProcessState = useProcessStore.getState();

afterEach(() => {
  useEditorStore.setState(initialEditorState, true);
  useProcessStore.setState(initialProcessState, true);
  setAdjustments.mockClear();
  invoke.mockClear();
});

async function mountAiMasking() {
  let actions!: ReturnType<typeof useAiMasking>;
  function Harness() {
    actions = useAiMasking();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => {
    root.render(createElement(Harness));
  });
  return { actions, unmount: () => act(async () => root.unmount()) };
}

function openPhoto(path: string, parameters: Record<string, unknown>) {
  useEditorStore.setState({
    selectedImage: { path, isReady: true } as SelectedImage,
    adjustments: {
      masks: [
        {
          id: 'container',
          subMasks: [{ id: 'sub', type: 'ai-sky', parameters }],
        },
      ],
      aiPatches: [],
    } as unknown as Adjustments,
  });
}

const subMaskParameters = () =>
  (
    useEditorStore.getState().adjustments as unknown as {
      masks: { subMasks: { parameters: Record<string, unknown> }[] }[];
    }
  ).masks[0].subMasks[0].parameters;

describe('AI depth mask results', () => {
  const echo = { minDepth: 20, maxDepth: 100, minFade: 15, maxFade: 15, feather: 10 };
  function depthCommand() {
    let answer!: (value: unknown) => void;
    mockCommand(
      'generate_ai_depth_mask',
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    return (value: unknown) => answer(value);
  }

  it('keep the range the user set while the model ran, not the one the request echoes back', async () => {
    openPhoto('/a.raw', { ...echo });
    const resolve = depthCommand();
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiDepthMask('sub', {});
    openPhoto('/a.raw', { minDepth: 40, maxDepth: 80, minFade: 15, maxFade: 15, feather: 25 });
    await act(async () => {
      resolve({ ...echo, maskDataBase64: 'depth-of-a', rotation: 0 });
      await pending;
    });
    expect(subMaskParameters()).toEqual({
      minDepth: 40,
      maxDepth: 80,
      minFade: 15,
      maxFade: 15,
      feather: 25,
      maskDataBase64: 'depth-of-a',
      rotation: 0,
      anchor: expect.any(Object),
    });
    await unmount();
  });

  it('take the echoed range when the sub-mask has none yet', async () => {
    openPhoto('/a.raw', {});
    const resolve = depthCommand();
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiDepthMask('sub', {});
    await act(async () => {
      resolve({ ...echo, maskDataBase64: 'depth-of-a' });
      await pending;
    });
    expect(subMaskParameters()).toEqual({ ...echo, maskDataBase64: 'depth-of-a', anchor: expect.any(Object) });
    await unmount();
  });
});

describe('A Background mask without a subject', () => {
  it('leaves the rest of the mask it was added to', async () => {
    const brush = { id: 'brush', type: 'brush', parameters: {} };
    useEditorStore.setState({
      selectedImage: { path: '/a.raw', isReady: true } as SelectedImage,
      adjustments: {
        masks: [
          { id: 'other', subMasks: [{ id: 'sky', type: 'ai-sky', invert: true, parameters: {} }] },
          { id: 'container', subMasks: [brush, { id: 'sub', type: 'ai-foreground', invert: true, parameters: {} }] },
        ],
        aiPatches: [],
      } as unknown as Adjustments,
      activeMaskContainerId: 'container',
      activeMaskId: 'sub',
    });
    mockCommand(Invokes.GenerateAiForegroundMask, () => ({ maskDataBase64: 'x', noResult: 'No foreground found' }));
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    const { actions, unmount } = await mountAiMasking();
    await act(async () => actions.handleGenerateAiForegroundMask('sub'));
    const { adjustments, activeMaskContainerId, activeMaskId } = useEditorStore.getState();
    expect(adjustments.masks.map((mask) => mask.subMasks.map((sub) => sub.id))).toEqual([['sky'], ['brush']]);
    expect({ activeMaskContainerId, activeMaskId }).toEqual({ activeMaskContainerId: 'container', activeMaskId: null });
    expect(toast.error).toHaveBeenCalledWith('Background Mask Failed: No foreground found');
    await unmount();
  });
});

describe('AI mask results', () => {
  it('are dropped when another photo is open by the time the model answers', async () => {
    openPhoto('/a.raw', { grow: 0 });
    let answer!: (value: unknown) => void;
    mockCommand(
      Invokes.GenerateAiSkyMask,
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiSkyMask('sub');
    // The user opens photo B while the model is loading.
    openPhoto('/b.raw', { grow: 0 });
    await act(async () => {
      answer({ maskDataBase64: 'sky-of-a' });
      await pending;
    });
    expect(setAdjustments).not.toHaveBeenCalled();
    expect(useProcessStore.getState().activeAiTasks.sub).toBeUndefined();
    await unmount();
  });

  it('keep what the user changed while the model ran', async () => {
    openPhoto('/a.raw', { grow: 0, feather: 0 });
    useEditorStore.setState(({ adjustments }) => ({
      adjustments: { ...adjustments, lensCorrectionMode: 'auto', cameraLensCorrectionVersion: 1 },
    }));
    let answer!: (value: unknown) => void;
    mockCommand(
      Invokes.GenerateAiSkyMask,
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiSkyMask('sub');
    openPhoto('/a.raw', { grow: 7, feather: 3 });
    await act(async () => {
      answer({ maskDataBase64: 'sky-of-a' });
      await pending;
    });
    expect(subMaskParameters()).toEqual({
      grow: 7,
      feather: 3,
      maskDataBase64: 'sky-of-a',
      anchor: expect.objectContaining({ lensCorrectionMode: 'auto', cameraLensCorrectionVersion: 1 }),
    });
    await unmount();
  });

  it('are there after Redo when the mask was undone while the model ran', async () => {
    const without = { masks: [], aiPatches: [] } as unknown as Adjustments;
    openPhoto('/a.raw', { grow: 0 });
    const added = useEditorStore.getState().adjustments;
    useEditorStore.setState({ history: [without, added], historyIndex: 1 });
    let answer!: (value: unknown) => void;
    mockCommand(Invokes.GenerateAiSkyMask, () => new Promise((resolve) => (answer = resolve)));
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiSkyMask('sub');
    useEditorStore.getState().undo();
    await act(async () => {
      answer({ maskDataBase64: 'sky-of-a' });
      await pending;
    });
    expect(useEditorStore.getState().adjustments.masks).toEqual([]);
    useEditorStore.getState().redo();
    expect(subMaskParameters().maskDataBase64).toBe('sky-of-a');
    await unmount();
  });

  it('of a Background mask without a subject select nothing after Redo', async () => {
    const without = { masks: [], aiPatches: [] } as unknown as Adjustments;
    const subMasks = [{ id: 'sub', type: 'ai-foreground', invert: true, parameters: {} }];
    const added = { masks: [{ id: 'container', subMasks }], aiPatches: [] } as unknown as Adjustments;
    openPhoto('/a.raw', {});
    useEditorStore.setState({ adjustments: added, history: [without, added], historyIndex: 1 });
    let answer!: (value: unknown) => void;
    mockCommand(Invokes.GenerateAiForegroundMask, () => new Promise((resolve) => (answer = resolve)));
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerateAiForegroundMask('sub');
    useEditorStore.getState().undo();
    await act(async () => {
      answer({ maskDataBase64: 'black', noResult: 'No foreground found' });
      await pending;
    });
    useEditorStore.getState().redo();
    expect(subMaskParameters().maskDataBase64).toBe('data:,');
    await unmount();
  });

  it('leave no History step behind for a Background mask without a subject', async () => {
    const edit = (exposure: number, masks: unknown[]) => ({ exposure, masks, aiPatches: [] }) as unknown as Adjustments;
    const background = [{ id: 'container', subMasks: [{ id: 'sub', type: 'ai-foreground', invert: true }] }];
    const answer = async (steps: Adjustments[]) => {
      openPhoto('/a.raw', {});
      useEditorStore.setState({
        adjustments: steps.at(-1)!,
        history: steps,
        historyLabels: steps.map((_, index) => `${index}`),
        historyDetails: steps.map(() => null),
        historySteps: steps.map(() => ({})),
        historyIndex: steps.length - 1,
      });
      mockCommand(Invokes.GenerateAiForegroundMask, () => ({ maskDataBase64: 'x', noResult: 'No foreground found' }));
      setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) => {
        const { adjustments, setEditor } = useEditorStore.getState();
        setEditor({ adjustments: update(adjustments) });
        debouncedSetHistory(useEditorStore.getState().adjustments);
      });
      const { actions, unmount } = await mountAiMasking();
      await act(async () => actions.handleGenerateAiForegroundMask('sub'));
      debouncedSetHistory.flush();
      await unmount();
      return useEditorStore.getState();
    };
    const after = await answer([edit(0, []), edit(1, []), edit(1, background)]);
    expect(after.history).toEqual([edit(0, []), edit(1, [])]);
    expect(after).toMatchObject({ historyIndex: 1, historyLabels: ['0', '1'] });
    expect(after.history[1]).toBe(after.adjustments);
    // What was changed while the model ran stays a step.
    const changed = await answer([edit(1, []), edit(1, background), edit(2, background)]);
    expect(changed.history).toHaveLength(4);
    expect(changed.adjustments).toEqual(edit(2, []));
  });

  it('leave the earlier step alone, so that Undo takes the result back', async () => {
    openPhoto('/a.raw', { grow: 0 });
    const added = useEditorStore.getState().adjustments;
    useEditorStore.setState({ history: [added], historyIndex: 0 });
    mockCommand(Invokes.GenerateAiSkyMask, () => ({ maskDataBase64: 'sky-of-a' }));
    const { actions, unmount } = await mountAiMasking();
    await act(async () => {
      await actions.handleGenerateAiSkyMask('sub');
    });
    expect(useEditorStore.getState().history[0]).toBe(added);
    await unmount();
  });

  it('send the photo path to the foreground command too', async () => {
    openPhoto('/a.raw', {});
    mockCommand(Invokes.GenerateAiForegroundMask, () => ({}));
    const { actions, unmount } = await mountAiMasking();
    await act(async () => {
      await actions.handleGenerateAiForegroundMask('sub');
    });
    expect(invoke).toHaveBeenCalledWith(Invokes.GenerateAiForegroundMask, expect.objectContaining({ path: '/a.raw' }));
    await unmount();
  });
});

describe('the source of a healing spot', () => {
  const spot = {
    id: 'spot',
    subMasks: [{ id: 'sub', type: 'heal', parameters: { lines: [{ brushSize: 20, points: [{ x: 5, y: 5 }] }] } }],
  };
  const open = (path: string, aiPatches: unknown[]) =>
    useEditorStore.setState({
      selectedImage: { path, isReady: true } as SelectedImage,
      adjustments: { masks: [], aiPatches } as unknown as Adjustments,
    });

  it('goes to its photo when another one was opened while it was searched', async () => {
    open('/a.raw', [spot]);
    let answer!: (value: [number, number]) => void;
    mockCommand(Invokes.FindCloneSource, () => new Promise((resolve) => (answer = resolve)));
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { masks: [], aiPatches: [spot] } }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({ failed: [] }));
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleStampSource('sub');
    await act(async () => {});
    open('/b.raw', []);
    await act(async () => (answer([40, 60]), pending));
    expect(invoke).toHaveBeenCalledWith(
      Invokes.ApplyAdjustmentsToPaths,
      expect.objectContaining({
        paths: ['/a.raw'],
        adjustments: {
          aiPatches: [
            expect.objectContaining({
              subMasks: [
                expect.objectContaining({ parameters: expect.objectContaining({ sourceX: 40, sourceY: 60 }) }),
              ],
            }),
          ],
        },
      }),
    );
    expect(setAdjustments).not.toHaveBeenCalled();
    expect(useProcessStore.getState().activeAiTasks.spot).toBeUndefined();
    await unmount();
  });
});

describe('an erase whose photo is renamed while it runs', () => {
  const erase = { id: 'erase', name: 'Inpaint 1', subMasks: [], patchData: null };
  const open = (path: string, aiPatches: unknown[] = [erase]) =>
    useEditorStore.setState({
      selectedImage: { path, isReady: true } as SelectedImage,
      adjustments: { masks: [], aiPatches } as unknown as Adjustments,
    });
  async function start() {
    open('/a.raw');
    let answer!: (value: string) => void;
    mockCommand(Invokes.InvokeGenerativeReplaseWithMaskDef, () => new Promise((resolve) => (answer = resolve)));
    setAdjustments.mockImplementation((update: (prev: Adjustments) => Adjustments) =>
      useEditorStore.setState((state) => ({ adjustments: update(state.adjustments) })),
    );
    const { actions, unmount } = await mountAiMasking();
    const pending = actions.handleGenerativeReplace('erase', '', 'fast');
    await act(async () => {});
    return { unmount, finish: () => act(async () => (answer('{"color":"c","mask":"m"}'), pending)) };
  }
  const rename = async (follow: (path: string) => string | null) => {
    const hold = holdPhotoWrites((path) => path === '/a.raw', ['/a.raw']);
    await hold.settled;
    hold.release(follow);
  };
  const patchData = { color: 'c', mask: 'm' };

  it('lands on the photo that is open under its new name', async () => {
    const { finish, unmount } = await start();
    await rename(() => '/b.raw');
    open('/b.raw');
    await finish();
    expect(useEditorStore.getState().adjustments.aiPatches[0].patchData).toEqual(patchData);
    await unmount();
  });

  it('is saved under the new name when another photo is open', async () => {
    const { finish, unmount } = await start();
    await rename(() => '/b.raw');
    open('/other.raw', []);
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: { masks: [], aiPatches: [erase] } }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({ failed: [] }));
    await finish();
    expect(invoke).toHaveBeenCalledWith(
      Invokes.ApplyAdjustmentsToPaths,
      expect.objectContaining({
        paths: ['/b.raw'],
        adjustments: { aiPatches: [expect.objectContaining({ id: 'erase', patchData })] },
        // Without a name the backend calls the step "Paste / Sync (Library)".
        historyTitle: 'AI: Background completion',
        historyLabel: 'AI: Background completion',
      }),
    );
    expect(setAdjustments).not.toHaveBeenCalled();
    await unmount();
  });

  it('builds on an edit that was not saved yet when another photo is open', async () => {
    const { finish, unmount } = await start();
    open('/other.raw', []);
    const other = { ...erase, id: 'later' };
    const disk = { masks: [], aiPatches: [erase] } as unknown as Adjustments;
    let saved = disk;
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => void (saved = args!.adjustments as Adjustments));
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: saved }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({ failed: [] }));
    debouncedSave('/a.raw', { ...disk, aiPatches: [erase, other] } as unknown as Adjustments);
    await finish();
    const [, args] = invoke.mock.calls.find(([name]) => name === Invokes.ApplyAdjustmentsToPaths)!;
    expect((args!.adjustments as Adjustments).aiPatches.map(({ id }) => id)).toEqual(['erase', 'later']);
    await unmount();
  });

  it('a stroke corrects the mask of an edit that was not saved yet when another photo is open', async () => {
    const edit = (maskDataBase64: string) =>
      ({
        masks: [{ id: 'container', subMasks: [{ id: 'sub', type: 'ai-subject', parameters: { maskDataBase64 } }] }],
        aiPatches: [],
      }) as unknown as Adjustments;
    let saved = edit('older');
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => void (saved = args!.adjustments as Adjustments));
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: saved }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, () => ({ failed: [] }));
    mockCommand(Invokes.CorrectAiObjectMask, () => ({ maskDataBase64: 'corrected' }));
    useEditorStore.setState({
      selectedImage: { path: '/a.raw', isReady: true } as SelectedImage,
      adjustments: edit('newer'),
    });
    const { actions, unmount } = await mountAiMasking();
    await act(async () => {
      debouncedSave('/a.raw', edit('newer'));
      const pending = actions.handleCorrectObjectMask('sub', { points: [], isEraser: false } as never);
      open('/other.raw', []);
      await pending;
    });
    const [, args] = invoke.mock.calls.find(([name]) => name === Invokes.CorrectAiObjectMask)!;
    expect(args!.subMask).toMatchObject({ parameters: { maskDataBase64: 'newer' } });
    await unmount();
  });

  it('says so when the photo is gone from there, and stays quiet when it was deleted', async () => {
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: null }));
    const lost = await start();
    open('/other.raw', []);
    await lost.finish();
    expect(toast.error).toHaveBeenCalledTimes(1);
    await lost.unmount();
    const deleted = await start();
    await rename(() => null);
    open('/other.raw', []);
    await deleted.finish();
    expect(toast.error).toHaveBeenCalledTimes(1);
    await deleted.unmount();
  });
});
