// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { useEditorStore } from '../store/useEditorStore';
import { useProcessStore } from '../store/useProcessStore';
import { Invokes } from '../types/invokes';
import type { SelectedImage } from '../types/editor';
import type { Adjustments } from '../utils/adjustments';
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
    selectedImage: { path } as SelectedImage,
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
    expect(subMaskParameters()).toEqual({ grow: 7, feather: 3, maskDataBase64: 'sky-of-a' });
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
