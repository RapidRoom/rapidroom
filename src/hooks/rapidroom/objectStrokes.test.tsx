// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { Invokes } from '../../types/invokes';
import { Mask, ToolType, type MaskParameters, type SubMask } from '../../types/masks';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { strokeToolFor, useObjectStrokes, type ObjectStroke } from '../../utils/rapidroom/objectStrokes';
import { amendStep } from '../../utils/rapidroom/replaceStep';
import { dropStepTakenBack } from '../../utils/savedHistory';
import { useAiMasking } from '../useAiMasking';

vi.mock('react-toastify', () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

interface Request {
  path: string;
  jsAdjustments: Partial<Adjustments>;
  subMask: SubMask;
  stroke: ObjectStroke;
  answer(): Promise<void>;
}

let actions: ReturnType<typeof useAiMasking>;
let requests: Array<Request>;

const stroke = (x: number, tool = ToolType.Brush): ObjectStroke => ({ brushSize: 20, points: [{ x, y: 5 }], tool });
const parameters = (): MaskParameters => useEditorStore.getState().adjustments.masks[0].subMasks[0].parameters;
const settle = () => act(async () => void (await new Promise((done) => setTimeout(done))));
const paint = (painted: ObjectStroke) =>
  act(async () => {
    void actions.handleCorrectObjectMask('sub', painted);
    await Promise.resolve();
  });

const open = (path: string, mask: string | null = 'first') => {
  const adjustments = {
    ...INITIAL_ADJUSTMENTS,
    masks: [
      {
        id: 'container',
        subMasks: [{ id: 'sub', type: Mask.AiSubject, parameters: { maskDataBase64: mask, anchor: {}, grow: 3 } }],
      },
    ],
  } as unknown as Adjustments;
  useEditorStore.setState({
    selectedImage: { path, isReady: true } as SelectedImage,
    adjustments,
  });
  useEditorStore.getState().resetHistory(adjustments, null);
};

const edit = (change: Partial<Adjustments>) =>
  act(async () => {
    const adjustments = { ...useEditorStore.getState().adjustments, ...change };
    useEditorStore.setState({ adjustments });
    useEditorStore.getState().pushHistory(adjustments, 'edit');
  });

beforeEach(async () => {
  useObjectStrokes.setState({ pending: [] });
  resetTauriMock();
  requests = [];
  mockCommand(Invokes.CancelAiTask, () => undefined);
  mockCommand('precompute_ai_subject_mask', () => undefined);
  // Answers with the mask it was given and the stroke, so the order shows in the text.
  mockCommand(
    Invokes.CorrectAiObjectMask,
    (args) =>
      new Promise((resolve) => {
        const { path, jsAdjustments, subMask, stroke: painted } = args as unknown as Request;
        const before: MaskParameters = subMask.parameters;
        requests.push({
          path,
          jsAdjustments,
          subMask,
          stroke: painted,
          answer: async () => {
            resolve({
              maskDataBase64: `${before.maskDataBase64}+${painted.points[0].x}`,
              strokes: [...(before.strokes ?? []), painted],
            });
            await settle();
          },
        });
      }),
  );
  open('/a.raw');
  function Harness() {
    actions = useAiMasking();
    return null;
  }
  await act(async () => createRoot(document.createElement('div')).render(createElement(Harness)));
});

describe('strokes on an object mask', () => {
  it('correct what the stroke before has made, and each is one step of Undo', async () => {
    const steps = useEditorStore.getState().history.length;
    await paint(stroke(1));
    await paint(stroke(2, ToolType.Eraser));
    expect(requests).toHaveLength(1);
    await requests[0].answer();
    expect(requests[1].subMask.parameters.maskDataBase64).toBe('first+1');
    await requests[1].answer();
    expect(parameters()).toMatchObject({ maskDataBase64: 'first+1+2', grow: 3 });
    expect(parameters().strokes).toHaveLength(2);
    expect(useEditorStore.getState().history).toHaveLength(steps + 2);

    await act(async () => useEditorStore.getState().undo());
    expect(parameters().maskDataBase64).toBe('first+1');
    await act(async () => useEditorStore.getState().undo());
    expect(parameters().maskDataBase64).toBe('first');
  });

  it('are taken back by Undo while the model still works on them', async () => {
    await paint(stroke(1));
    await act(async () => useEditorStore.getState().undo());
    expect(useObjectStrokes.getState().pending).toEqual([]);
    expect(invoke).toHaveBeenCalledWith(Invokes.CancelAiTask, { taskId: expect.stringContaining('object-stroke') });
    await requests[0].answer();
    expect(parameters().maskDataBase64).toBe('first');
  });

  it('leave Undo to an edit that was made after them', async () => {
    await paint(stroke(1));
    await edit({ exposure: 1 });
    await act(async () => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments.exposure).toBe(0);
    expect(useObjectStrokes.getState().pending).toHaveLength(1);
    await act(async () => useEditorStore.getState().undo());
    expect(useObjectStrokes.getState().pending).toEqual([]);

    await requests[0].answer();
    await paint(stroke(2));
    await edit({ masks: [] });
    await act(async () => useEditorStore.getState().undo());
    expect(parameters().maskDataBase64).toBe('first');
    await requests[1].answer();
  });

  it('of another photo leave Undo to the photo that is open', async () => {
    mockCommand(Invokes.LoadMetadata, () => ({ adjustments: null }));
    await paint(stroke(1));
    open('/b.raw');
    await edit({ exposure: 1 });
    await act(async () => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments.exposure).toBe(0);
    expect(useObjectStrokes.getState().pending).toHaveLength(1);
    await requests[0].answer();
  });

  it('are one step of Undo after a selection too', async () => {
    let answer!: (value: unknown) => void;
    mockCommand(Invokes.GenerateAiSubjectMask, () => new Promise((resolve) => (answer = resolve)));
    open('/a.raw', null);
    const [mask] = useEditorStore.getState().adjustments.masks;
    const box = { startX: 1, startY: 1, endX: 9, endY: 9 };
    const parametersWithBox = { ...mask.subMasks[0].parameters, ...box };
    await edit({ masks: [{ ...mask, subMasks: [{ ...mask.subMasks[0], parameters: parametersWithBox }] }] });
    await act(async () => void actions.handleGenerateAiMask('sub', { x: 1, y: 1 }, { x: 9, y: 9 }));
    await paint(stroke(1));
    await paint(stroke(2));
    await act(async () => answer({ ...box, maskDataBase64: 'box' }));
    await settle();
    await requests[0].answer();
    expect(parameters().maskDataBase64).toBe('box+1');
    await act(async () => useEditorStore.getState().undo());
    expect(useObjectStrokes.getState().pending).toEqual([]);
    expect(parameters().maskDataBase64).toBe('box+1');
    await act(async () => useEditorStore.getState().undo());
    expect(parameters().maskDataBase64).toBe('box');
    await requests[1].answer();
  });

  it('do not land on a mask that was undone or selected anew meanwhile', async () => {
    await paint(stroke(1));
    await act(async () =>
      useEditorStore.setState(({ adjustments }) => ({
        adjustments: {
          ...adjustments,
          masks: adjustments.masks.map((c) => ({
            ...c,
            subMasks: c.subMasks.map((sm) => ({ ...sm, parameters: { ...sm.parameters, maskDataBase64: 'other' } })),
          })),
        },
      })),
    );
    await requests[0].answer();
    expect(parameters().maskDataBase64).toBe('other');
    expect(useObjectStrokes.getState().pending).toEqual([]);
  });

  it('wait for the selection they were painted on, and go when a new one is made', async () => {
    let answer!: (value: unknown) => void;
    mockCommand(Invokes.GenerateAiSubjectMask, () => new Promise((resolve) => (answer = resolve)));
    open('/a.raw', null);
    await act(async () => void actions.handleGenerateAiMask('sub', { x: 1, y: 1 }, { x: 9, y: 9 }));
    await paint(stroke(1));
    expect(requests).toHaveLength(0);
    await act(async () => answer({ maskDataBase64: 'box' }));
    await settle();
    expect(requests[0].subMask.parameters.maskDataBase64).toBe('box');
    await requests[0].answer();
    expect(parameters().strokes).toHaveLength(1);

    await paint(stroke(2));
    await act(async () => void actions.handleGenerateAiMask('sub', { x: 1, y: 1 }, { x: 5, y: 5 }));
    await requests[1].answer();
    await act(async () => answer({ maskDataBase64: 'new box' }));
    await settle();
    expect(parameters().maskDataBase64).toBe('new box');
    expect(parameters()).not.toHaveProperty('strokes');
  });

  it('that wait when another photo is opened are finished on their own', async () => {
    const saved: Record<string, Partial<Adjustments>> = { '/a.raw': useEditorStore.getState().adjustments };
    mockCommand(Invokes.LoadMetadata, (args) => ({ adjustments: saved[args?.path as string] }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => {
      const { paths, adjustments } = args as unknown as { paths: [string]; adjustments: Partial<Adjustments> };
      saved[paths[0]] = { ...saved[paths[0]], ...adjustments };
    });
    await paint(stroke(1));
    await paint(stroke(2));
    open('/b.raw', 'other');
    await requests[0].answer();
    expect(requests).toHaveLength(2);
    expect(requests[1]).toMatchObject({ path: '/a.raw', subMask: { parameters: { maskDataBase64: 'first+1' } } });
    await requests[1].answer();
    expect(saved['/a.raw'].masks?.[0].subMasks[0].parameters.maskDataBase64).toBe('first+1+2');
    expect(parameters().maskDataBase64).toBe('other');
    expect(useObjectStrokes.getState().pending).toEqual([]);
  });

  /** A photo with a mask of the same id: a virtual copy, or one that got the edit by a paste. */
  const reopen = (path: string, adjustments: Adjustments) => {
    useEditorStore.getState().stashHistory();
    useEditorStore.setState({ selectedImage: { path, isReady: true } as SelectedImage, adjustments });
    useEditorStore.getState().resetHistory(adjustments, path);
  };
  const onDisk = () => {
    const saved: Record<string, Adjustments> = { '/a.raw': useEditorStore.getState().adjustments };
    mockCommand(Invokes.LoadMetadata, (args) => ({ adjustments: saved[args?.path as string] }));
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => {
      const { paths, adjustments } = args as unknown as { paths: [string]; adjustments: Partial<Adjustments> };
      saved[paths[0]] = { ...saved[paths[0]], ...adjustments };
    });
    return saved;
  };

  it('stay when the same mask is selected anew on a virtual copy', async () => {
    const saved = onDisk();
    mockCommand(Invokes.GenerateAiSubjectMask, () => Promise.resolve({ maskDataBase64: 'box' }));
    await paint(stroke(1));
    await paint(stroke(2));
    open('/a.raw?vc=123456', 'copy');
    await act(async () => void actions.handleGenerateAiMask('sub', { x: 1, y: 1 }, { x: 9, y: 9 }));
    await requests[0].answer();
    await requests[1].answer();
    expect(saved['/a.raw'].masks[0].subMasks[0].parameters.maskDataBase64).toBe('first+1+2');
    expect(parameters().maskDataBase64).toBe('box');
  });

  it('are still the newest for Undo after another photo was open', async () => {
    const saved = onDisk();
    reopen('/a.raw', useEditorStore.getState().adjustments);
    await edit({ exposure: 1 });
    saved['/a.raw'] = useEditorStore.getState().adjustments;
    await paint(stroke(1));
    await paint(stroke(2));
    reopen('/b.raw', { ...INITIAL_ADJUSTMENTS });
    reopen('/a.raw', { ...saved['/a.raw'] });
    await act(async () => useEditorStore.getState().undo());
    expect(useEditorStore.getState().adjustments.exposure).toBe(1);
    expect(useObjectStrokes.getState().pending).toHaveLength(1);
    await requests[0].answer();
    expect(requests).toHaveLength(1);
    expect(parameters().maskDataBase64).toBe('first+1');
  });

  it('stay the newest for Undo when the step below them gets its late values', async () => {
    await edit({ exposure: 1 });
    await paint(stroke(1));
    const pasted = useEditorStore.getState().adjustments;
    const take = () => useEditorStore.setState({ adjustments: { ...pasted, lensMaker: 'Sony' } });
    expect(amendStep(pasted, take)).toBe(true);
    useEditorStore.getState().undo();
    await requests[0].answer();
    expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, lensMaker: 'Sony' });
    expect(parameters().maskDataBase64).toBe('first');
  });

  it('stay the newest for Undo when a step is dropped that took back the one below them', async () => {
    await edit({ exposure: 1 });
    await edit({ contrast: 5 });
    await paint(stroke(1));
    await edit({ contrast: 0 });
    dropStepTakenBack();
    useEditorStore.getState().undo();
    await requests[0].answer();
    expect(useEditorStore.getState().adjustments.exposure).toBe(1);
    expect(parameters().maskDataBase64).toBe('first');
  });

  it('keep the geometry they were painted on', async () => {
    await paint(stroke(1));
    await paint(stroke(2));
    await edit({ orientationSteps: 1 });
    await requests[0].answer();
    expect(requests[1].jsAdjustments.orientationSteps).toBe(0);
    await requests[1].answer();
    expect(parameters()).toMatchObject({ maskDataBase64: 'first+1+2', anchor: { orientationSteps: 0 } });
    expect(useEditorStore.getState().adjustments.orientationSteps).toBe(1);
  });

  it('are taken back before the stroke they wait for, also after an edit in between', async () => {
    await paint(stroke(1));
    await paint(stroke(2));
    await edit({ exposure: 1 });
    await requests[0].answer();
    await act(async () => useEditorStore.getState().undo());
    expect(parameters().maskDataBase64).toBe('first+1');
    expect(useObjectStrokes.getState().pending).toEqual([]);
    await requests[1].answer();
  });

  it('land after a slider that is being dragged, which stays one step', async () => {
    const steps = useEditorStore.getState().history.length;
    await paint(stroke(1));
    await act(async () => useEditorStore.setState({ isSliderDragging: true }));
    await requests[0].answer();
    expect(parameters().maskDataBase64).toBe('first');
    await edit({ exposure: 1 });
    await act(async () => useEditorStore.setState({ isSliderDragging: false }));
    await settle();
    expect(parameters().maskDataBase64).toBe('first+1');
    expect(useEditorStore.getState().history).toHaveLength(steps + 2);
  });
});

it('paints with the tool, flipped by Alt, and selects when there is nothing to correct', () => {
  const none = { hasMask: true, isAlt: false, isShift: false };
  expect(strokeToolFor('select', none)).toBeNull();
  expect(strokeToolFor('select', { ...none, isShift: true })).toBe(ToolType.Brush);
  expect(strokeToolFor('select', { ...none, isAlt: true })).toBe(ToolType.Eraser);
  expect(strokeToolFor('add', { ...none, isAlt: true })).toBe(ToolType.Eraser);
  expect(strokeToolFor('subtract', none)).toBe(ToolType.Eraser);
  expect(strokeToolFor('subtract', { ...none, isAlt: true })).toBe(ToolType.Brush);
  expect(strokeToolFor('add', { ...none, hasMask: false })).toBe(ToolType.Brush);
  expect(strokeToolFor('select', { ...none, hasMask: false, isShift: true })).toBeNull();
});
