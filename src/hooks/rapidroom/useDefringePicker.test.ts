// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { toast } from 'react-toastify';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { KonvaEventObject } from 'konva/lib/Node';
import '../../i18n';
import { mockCommand } from '../../test/tauriMock';
import type { SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { cancelCanvasTool, debouncedSetHistory, useEditorStore } from '../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { useEditorActions } from '../useEditorActions';
import { useDefringePicker } from './useDefringePicker';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const initialEditor = useEditorStore.getState();
const patch = { defringePurpleAmount: 5, defringePurpleHueLo: 40, defringePurpleHueHi: 60 };
const event = { target: { getStage: () => ({}) }, evt: new MouseEvent('mousedown') } as unknown as KonvaEventObject<
  MouseEvent | TouchEvent
>;
const photo = (path: string): SelectedImage => ({
  path,
  isReady: true,
  width: 6000,
  height: 4000,
  isRaw: true,
  thumbnailUrl: '',
  exif: null,
});
const slow = () => {
  let answer!: (value: Partial<Adjustments>) => void;
  mockCommand(Invokes.PickDefringeColor, () => new Promise<Partial<Adjustments>>((done) => (answer = done)));
  return (value: Partial<Adjustments>) => answer(value);
};
let root: Root, picker: ReturnType<typeof useDefringePicker>;

const prepare = vi.fn(() => null);

beforeEach(async () => {
  prepare.mockClear();
  mockCommand(Invokes.PrepareDefringePicker, prepare);
  mockCommand(Invokes.PickDefringeColor, () => patch);
  const adjustments = structuredClone(INITIAL_ADJUSTMENTS);
  useEditorStore.setState({ adjustments, selectedImage: photo('/owned/a.raw'), isDefringePickerActive: true });
  useEditorStore.getState().resetHistory(adjustments);
  function Harness() {
    const { setAdjustments } = useEditorActions();
    picker = useDefringePicker({
      getCanvasPointer: () => ({ x: 50, y: 50 }),
      imageRenderSize: {
        width: 100,
        height: 100,
        scale: 1,
        offsetX: 0,
        offsetY: 0,
        containerWidth: 100,
        containerHeight: 100,
      },
      zoomScale: 1,
      setAdjustments,
    });
    return null;
  }
  root = createRoot(document.createElement('div'));
  await act(async () => root.render(createElement(Harness)));
});
afterEach(async () => {
  await act(async () => root.unmount());
  debouncedSetHistory.cancel();
  useEditorStore.setState(initialEditor, true);
  vi.restoreAllMocks();
});

it('writes a pick as its own undo step, apart from a slider move just before it', async () => {
  await act(async () =>
    useEditorStore.getState().setEditor((state) => {
      const adjustments = { ...state.adjustments, exposure: 1 };
      debouncedSetHistory(adjustments);
      return { adjustments };
    }),
  );
  await act(async () => picker.start(event));
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, ...patch });
  expect(useEditorStore.getState().isDefringePickerActive).toBe(false);
  expect(useEditorStore.getState().history).toHaveLength(3);
  await act(async () => useEditorStore.getState().undo());
  expect(useEditorStore.getState().adjustments).toMatchObject({ exposure: 1, defringePurpleAmount: 0 });
});

it('adds no undo step when the pick matches what is already set', async () => {
  await act(async () => picker.start(event));
  await act(async () => useEditorStore.getState().setEditor({ isDefringePickerActive: true }));
  await act(async () => picker.start(event));
  expect(useEditorStore.getState().history).toHaveLength(2);
  expect(useEditorStore.getState().isDefringePickerActive).toBe(false);
});

it('changes nothing for a color that is not a fringe, and stays on for another try', async () => {
  mockCommand(Invokes.PickDefringeColor, () => null);
  const info = vi.spyOn(toast, 'info');
  const before = useEditorStore.getState().adjustments;
  await act(async () => picker.start(event));
  expect(useEditorStore.getState().adjustments).toBe(before);
  expect(useEditorStore.getState().history).toHaveLength(1);
  expect(useEditorStore.getState().isDefringePickerActive).toBe(true);
  expect(info).toHaveBeenCalledOnce();
});

it('ends when the photo changes and drops the sample still on its way', async () => {
  const answer = slow();
  let pending!: Promise<void>;
  await act(async () => {
    pending = picker.start(event);
  });
  await act(async () => useEditorStore.getState().setEditor({ selectedImage: photo('/owned/b.raw') }));
  expect(useEditorStore.getState().isDefringePickerActive).toBe(false);
  const before = useEditorStore.getState().adjustments;
  await act(async () => {
    answer(patch);
    await pending;
  });
  expect(useEditorStore.getState().adjustments).toBe(before);
});

it('drops a sample after Escape', async () => {
  const answer = slow();
  const before = useEditorStore.getState().adjustments;
  let pending!: Promise<void>;
  await act(async () => {
    pending = picker.start(event);
  });
  await act(async () => void expect(cancelCanvasTool()).toBe(true));
  await act(async () => {
    answer(patch);
    await pending;
  });
  expect(useEditorStore.getState().adjustments).toBe(before);
});

it('leaves the next photo and its picker alone when the editor closed during a pick', async () => {
  const answer = slow();
  let pending!: Promise<void>;
  await act(async () => {
    pending = picker.start(event);
  });
  await act(async () => root.unmount());
  useEditorStore.getState().setEditor({ selectedImage: photo('/owned/b.raw'), isDefringePickerActive: true });
  const before = useEditorStore.getState().adjustments;
  await act(async () => {
    answer(patch);
    await pending;
  });
  expect(useEditorStore.getState().adjustments).toBe(before);
  expect(useEditorStore.getState().isDefringePickerActive).toBe(true);
});

it('takes the first click of a new session while a pick from before Escape still runs', async () => {
  const answerOld = slow();
  let old!: Promise<void>;
  await act(async () => {
    old = picker.start(event);
  });
  await act(async () => void cancelCanvasTool());
  await act(async () => useEditorStore.getState().setEditor({ isDefringePickerActive: true }));
  mockCommand(Invokes.PickDefringeColor, () => ({ ...patch, defringePurpleHueLo: 20, defringePurpleHueHi: 40 }));
  await act(async () => picker.start(event));
  expect(useEditorStore.getState().adjustments).toMatchObject({ defringePurpleHueLo: 20 });
  await act(async () => {
    answerOld(patch);
    await old;
  });
  expect(useEditorStore.getState().adjustments).toMatchObject({ defringePurpleHueLo: 20 });
});

it('prepares the sampler when the picker is switched on', async () => {
  expect(prepare).toHaveBeenCalledOnce();
  await act(async () => useEditorStore.getState().setEditor({ isDefringePickerActive: false }));
  expect(prepare).toHaveBeenCalledOnce();
});

it.each([
  ['the white balance picker', { isWbPickerActive: true }],
  ['the Point Color picker', { isPointColorPickerActive: true }],
  ['the color mixer picker', { mixerPickerProperty: 'hue' as const }],
  ['Black & White', { adjustments: { ...INITIAL_ADJUSTMENTS, monochromeEnabled: true } }],
])('ends when %s starts', async (_name, change) => {
  await act(async () => useEditorStore.getState().setEditor(change));
  expect(useEditorStore.getState().isDefringePickerActive).toBe(false);
});
