// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cancelCanvasTool, useEditorStore } from '../../store/useEditorStore';
import {
  INITIAL_ADJUSTMENTS,
  INITIAL_MASK_ADJUSTMENTS,
  INITIAL_MASK_CONTAINER,
  type MaskAdjustments,
} from '../../utils/adjustments';
import ColorPanel from '../adjustments/Color';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof ResizeObserver;

const editorInitial = useEditorStore.getState();
let container: HTMLDivElement;
let root: Root;

const mask = () => useEditorStore.getState().adjustments.masks[0].adjustments;
const setMask = (update: (prev: MaskAdjustments) => MaskAdjustments) =>
  useEditorStore.setState((state) => ({
    adjustments: {
      ...state.adjustments,
      masks: state.adjustments.masks.map((m) => ({ ...m, adjustments: update(m.adjustments) })),
    },
  }));

function Harness() {
  const adjustments = useEditorStore((state) => state.adjustments.masks[0].adjustments);
  const props = { adjustments, setAdjustments: setMask, appSettings: null, isForMask: true };
  return <ColorPanel {...(props as unknown as React.ComponentProps<typeof ColorPanel>)} />;
}

const render = async (isRaw: boolean) => {
  useEditorStore.setState({
    selectedImage: {
      path: '/photo',
      width: 6000,
      height: 4000,
      isRaw,
      isReady: true,
      exif: {},
      thumbnailUrl: '',
      asShotWhiteBalance: { temperature: 4100, tint: 6 },
    },
    activeMaskContainerId: 'm1',
    adjustments: {
      ...INITIAL_ADJUSTMENTS,
      whiteBalance: { temperature: 5550, tint: -3 },
      masks: [{ ...INITIAL_MASK_CONTAINER, id: 'm1', adjustments: { ...INITIAL_MASK_ADJUSTMENTS } }],
    },
  });
  await act(async () => root.render(<Harness />));
};
const button = (text: string) =>
  [...container.querySelectorAll('button')].find((item) => item.textContent === text || item.dataset.tooltip === text);
const click = (text: string) =>
  act(async () => void button(text)!.dispatchEvent(new MouseEvent('click', { bubbles: true })));

beforeEach(() => {
  useEditorStore.setState(editorInitial, true);
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  useEditorStore.setState(editorInitial, true);
});

it('switches a mask to the photo’s light in Kelvin and back', async () => {
  await render(true);
  await click('adjustments.color.maskLight.absolute');
  expect(mask()).toMatchObject({ whiteBalanceMode: 'absolute', whiteBalance: { temperature: 5550, tint: -3 } });
  const range = container.querySelector<HTMLInputElement>('input[type="range"]')!;
  expect(Number(range.max)).toBeCloseTo(Math.log(50000));
  await click('adjustments.color.maskLight.relative');
  expect(mask()).toEqual(INITIAL_MASK_ADJUSTMENTS);
});

it('starts the picker for this mask and drops it with the mask', async () => {
  await render(true);
  await click('adjustments.color.wbPickerTooltip');
  expect(useEditorStore.getState()).toMatchObject({ isWbPickerActive: true, wbPickerMaskId: 'm1' });
  await act(async () => void cancelCanvasTool());
  expect(useEditorStore.getState()).toMatchObject({ isWbPickerActive: false, wbPickerMaskId: null });
  await click('adjustments.color.wbPickerTooltip');
  await act(async () => useEditorStore.setState({ activeMaskContainerId: null }));
  expect(useEditorStore.getState()).toMatchObject({ isWbPickerActive: false, wbPickerMaskId: null });
});

it('keeps JPEG masks relative', async () => {
  await render(false);
  expect(button('adjustments.color.maskLight.absolute')).toBeUndefined();
  expect(button('adjustments.color.wbPickerTooltip')).toBeUndefined();
});
