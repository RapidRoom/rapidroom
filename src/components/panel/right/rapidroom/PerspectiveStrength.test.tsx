// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../../../store/useEditorStore';
import { invoke, mockCommand, resetTauriMock } from '../../../../test/tauriMock';
import type { SelectedImage } from '../../../../types/editor';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../../../../utils/adjustments';
import PerspectiveStrength from './PerspectiveStrength';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string, values?: { max: number }) => (values ? `${key} ${values.max}` : key) }),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const guide = (id: string) => ({ id, type: 'horizontal', p1: { x: 0, y: 0 }, p2: { x: 1, y: 0 } });
const initial = useEditorStore.getState();
let root: Root;
let node: HTMLDivElement;
let edit: Adjustments;

const render = () =>
  act(async () =>
    root.render(
      <PerspectiveStrength
        guided={edit.guidedPerspective}
        setAdjustments={(update) => {
          edit = update(edit);
          void render();
        }}
      />,
    ),
  );
const slider = () => node.querySelector<HTMLInputElement>('input[type="range"]')!;
const slideTo = (value: number) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(slider(), String(value));
    slider().dispatchEvent(new Event('input', { bubbles: true }));
    // The thumb glides to its place.
    await new Promise((resolve) => setTimeout(resolve, 400));
  });
const open = async (strength: number | undefined, maxStrength: number | null) => {
  mockCommand('calculate_guided_perspective', () => ({ maxStrength }));
  const guidedPerspective = { enabled: true, lines: [guide('a'), guide('b')], autoCrop: true, strength };
  edit = { ...INITIAL_ADJUSTMENTS, guidedPerspective } as Adjustments;
  await render();
};

beforeEach(() => {
  resetTauriMock();
  useEditorStore.setState({ selectedImage: { path: '/a.jpg', width: 3504, height: 2336 } as SelectedImage });
  node = document.body.appendChild(document.createElement('div'));
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  useEditorStore.setState(initial, true);
});

it('says how far guides go that meet in the photo, and goes no further', async () => {
  await open(undefined, 86);
  expect(node.textContent).toContain('editor.guided.strengthLimit 86');
  // Opening the panel changes no edit: at 100 the picture is the uncorrected one.
  expect([edit.guidedPerspective!.strength, slider().value, slider().max]).toEqual([undefined, '100', '100']);
  await slideTo(95);
  expect(edit.guidedPerspective!.strength).toBe(86);
  expect([slider().value, slider().max]).toEqual(['86', '86']);
  await slideTo(40);
  expect(edit.guidedPerspective!.strength).toBe(40);
});

it('says when the guides allow nothing at all', async () => {
  await open(undefined, null);
  expect(node.textContent).toContain('editor.guided.strengthNone');
  await slideTo(40);
  expect(edit.guidedPerspective!.strength).toBeUndefined();
});

it('shows ordinary guides as before', async () => {
  await open(70, 100);
  expect(node.textContent).not.toContain('editor.guided.strengthLimit');
  expect([slider().value, slider().max]).toEqual(['70', '100']);
  expect(invoke.mock.calls.filter(([command]) => command === 'calculate_guided_perspective')).toHaveLength(1);
});
