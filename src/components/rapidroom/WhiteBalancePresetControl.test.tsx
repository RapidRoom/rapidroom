// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorActions, debouncedSave, debouncedSetHistory } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import WhiteBalancePresetControl from './WhiteBalancePresetControl';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const editorInitial = useEditorStore.getState();
const image: SelectedImage = {
  path: '/photo.raw',
  width: 6000,
  height: 4000,
  isRaw: true,
  exif: {},
  isReady: true,
  thumbnailUrl: '',
};
let container: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  useEditorStore.setState(editorInitial, true);
  useEditorStore.setState({ selectedImage: image, adjustments: { ...INITIAL_ADJUSTMENTS } });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  useEditorStore.setState(editorInitial, true);
});

async function click(element: Element) {
  await act(async () => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
}

async function openOptions() {
  await click(container.querySelector('button[aria-haspopup="listbox"]')!);
  return [...document.body.querySelectorAll('[role="option"]')];
}

it('applies a preset as one labelled undo step', async () => {
  const options = await openOptions();
  const daylight = options.find((option) => option.textContent === 'adjustments.color.whiteBalancePreset.daylight')!;
  await click(daylight);

  let state = useEditorStore.getState();
  expect(state.adjustments).toMatchObject({
    temperature: 0,
    tint: 0,
    whiteBalance: { temperature: 5500, tint: 10 },
  });
  expect(state.history).toHaveLength(2);
  expect(state.historyIndex).toBe(1);
  expect(state.historyDetails[1]?.label).toBe('adjustments.color.whiteBalancePreset.history');

  await act(async () => state.undo());
  state = useEditorStore.getState();
  expect(state.adjustments).toMatchObject({ temperature: 0, tint: 0, whiteBalance: null });
  expect(state.historyIndex).toBe(0);
});

it('shows only As Shot and Custom for non-raw photos', async () => {
  await act(async () => {
    useEditorStore.setState({ selectedImage: { ...image, isRaw: false } });
  });
  const options = await openOptions();

  expect(options.map((option) => option.textContent)).toEqual([
    'adjustments.color.whiteBalancePreset.asShot',
    'adjustments.color.whiteBalancePreset.custom',
  ]);
  expect(options[1].getAttribute('disabled')).not.toBeNull();
});

it('shows Custom when a rendered photo has an absolute RAW preset value', async () => {
  await act(async () => {
    useEditorStore.setState({
      selectedImage: { ...image, path: '/photo.jpg', isRaw: false },
      adjustments: {
        ...INITIAL_ADJUSTMENTS,
        whiteBalance: { temperature: 5500, tint: 10 },
      },
    });
  });

  const trigger = container.querySelector('button[aria-haspopup="listbox"]');
  expect(trigger?.textContent).toBe('adjustments.color.whiteBalancePreset.custom');
});

function Harness() {
  const adjustments = useEditorStore((state) => state.adjustments);
  const { setAdjustments } = useEditorActions();
  return <WhiteBalancePresetControl adjustments={adjustments} setAdjustments={setAdjustments} />;
}
