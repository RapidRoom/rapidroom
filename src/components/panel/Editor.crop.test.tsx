// @vitest-environment jsdom
import { act, createRef } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../../test/tauriMock';
import { useEditorStore } from '../../store/useEditorStore';
import { useUIStore } from '../../store/useUIStore';
import { withRotation } from '../../hooks/useEditorActions';
import { Invokes } from '../../types/invokes';
import { Panel } from '../../types/ui';
import type { SelectedImage } from '../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../utils/adjustments';
import { calculateAutoCropForRotation, calculateCenteredCrop } from '../../utils/cropUtils';
import Editor from './Editor';

const canvas = vi.hoisted(() => ({ props: null as unknown as { onStraighten(angle: number): void } }));
vi.mock('./editor/ImageCanvas', () => ({
  default: (props: typeof canvas.props) => {
    canvas.props = props;
    return null;
  },
}));
vi.mock('./editor/EditorToolbar', () => ({ default: () => null }));
vi.mock('./editor/ReferencePane', () => ({ default: () => null }));
vi.mock('./editor/overlays/SpeedEditOverlay', () => ({ default: () => null }));
vi.mock('./editor/overlays/WatermarkPlacer', () => ({ default: () => null, useWatermarkFitFrame: () => null }));
vi.mock('../video/ViewerModePill', () => ({ default: () => null }));
vi.mock('../../store/useCloudStore', () => ({ useCloudStore: { getState: () => ({}) } }));
vi.mock('../../context/CloudAuthContext', () => ({ useCloudAuth: () => ({ getToken: vi.fn() }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const image = { path: '/a.raw', width: 6000, height: 4000, isReady: true } as SelectedImage;
const offCentre = { unit: 'px' as const, x: 300, y: 400, width: 2400, height: 1600 };

let root: Root;
let host: HTMLDivElement;

const show = (change: Partial<Adjustments>) =>
  act(async () => {
    useEditorStore.setState((state) => ({ adjustments: { ...state.adjustments, ...change } }));
  });
const shown = () => useEditorStore.getState().adjustments;

async function open(panel: Panel, change: Partial<Adjustments>) {
  useUIStore.setState({ activePanel: panel, activeView: 'editor' });
  useEditorStore.setState({ selectedImage: image, adjustments: { ...INITIAL_ADJUSTMENTS, ...change } });
  await act(async () =>
    root.render(
      <Editor
        onBackToLibrary={vi.fn()}
        onContextMenu={vi.fn()}
        transformWrapperRef={createRef()}
        wgpuBackgroundRef={createRef()}
      />,
    ),
  );
}

beforeEach(() => {
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      disconnect() {}
    },
  );
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1200);
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(800);
  for (const command of [Invokes.UpdateWgpuTransform, Invokes.ReanchorSubMasks, Invokes.AnchoredBoxes])
    mockCommand(command, () => null);
  mockCommand(Invokes.GenerateMaskOverlay, () => new ArrayBuffer(0));
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  useEditorStore.setState(useEditorStore.getInitialState(), true);
  useUIStore.setState(useUIStore.getInitialState(), true);
  invoke.mockClear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('a crop in the open Crop panel', () => {
  it('comes back with Undo of a 90 degree turn', async () => {
    await open(Panel.Crop, { crop: offCentre });
    const before = shown();
    await show({ orientationSteps: 1, crop: calculateCenteredCrop(6000, 4000, 1, 2 / 3) });
    await show({ orientationSteps: before.orientationSteps, crop: before.crop });
    expect(shown().crop).toEqual(offCentre);
  });

  it('comes back with Undo of a rotation', async () => {
    await open(Panel.Crop, { crop: offCentre });
    await show({ rotation: 5 });
    await show({ rotation: 0, crop: offCentre });
    expect(shown().crop).toEqual(offCentre);
  });

  it('is turned once by Straighten', async () => {
    await open(Panel.Crop, { crop: offCentre });
    const expected = withRotation(shown(), image, 5).crop;
    await act(async () => canvas.props.onStraighten(5));
    expect(shown()).toMatchObject({ rotation: 5, crop: expected });
  });

  it('follows a rotation that leaves the crop to the canvas', async () => {
    await open(Panel.Crop, { crop: offCentre });
    await show({ rotation: 5 });
    expect(shown().crop).toEqual(calculateAutoCropForRotation(6000, 4000, 0, 3 / 2, 5, offCentre, 5));
    expect(shown().crop).not.toEqual(offCentre);
  });
});

describe('a crop saved in percent', () => {
  const percent = { unit: '%' as const, x: 10, y: 10, width: 50, height: 50 };

  it('is resized from its real size with Ctrl and the wheel', async () => {
    await open(Panel.Adjustments, { crop: percent });
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Control' }));
    });
    await act(async () => {
      host
        .querySelector('[data-editor-viewport]')!
        .dispatchEvent(new WheelEvent('wheel', { deltaY: -100, clientX: 600, clientY: 400, cancelable: true }));
    });
    expect(shown().crop).toMatchObject({ unit: 'px', width: 2850, height: 1900 });
  });

  it('puts the red mask overlay on the mask', async () => {
    const mask = { id: 'mask', visible: true, invert: false, opacity: 100, subMasks: [], adjustments: {} };
    await open(Panel.Masks, { crop: percent, masks: [mask] as unknown as Adjustments['masks'] });
    await act(async () => useEditorStore.setState({ activeMaskContainerId: 'mask' }));
    const [, args] = invoke.mock.calls.findLast(([name]) => name === Invokes.GenerateMaskOverlay)!;
    expect(args!.cropOffset).toEqual([600, 400]);
  });
});
