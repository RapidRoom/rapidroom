// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import CropPanel from './CropPanel';
import { useUIStore } from '../../../store/useUIStore';
import { useEditorStore } from '../../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from '../../../utils/adjustments';
import { debouncedSetHistory } from '../../../hooks/useEditorActions';
import { invoke } from '../../../test/tauriMock';
import { Panel } from '../../../types/ui';
import type { SelectedImage } from '../../../types/editor';
vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: React.ReactNode }) => children,
}));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root | undefined;
let node: HTMLDivElement | undefined;
const initial = useEditorStore.getState();
const initialUi = useUIStore.getState();
afterEach(async () => {
  await act(async () => root?.unmount());
  node?.remove();
  debouncedSetHistory.cancel();
  useEditorStore.setState(initial, true);
  useUIStore.setState(initialUi, true);
  document.querySelector('[role="dialog"]')?.remove();
});
it('mounting and changing embedded Lens/Transform panels preserves an existing rotated crop and history', async () => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  const adjustments = {
    ...INITIAL_ADJUSTMENTS,
    orientationSteps: 1,
    aspectRatio: 1.5,
    crop: { unit: 'px' as const, x: 12, y: 24, width: 900, height: 600 },
    rotation: 7,
  };
  useEditorStore.getState().resetHistory(adjustments);
  useEditorStore.setState({
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
  });
  const history = useEditorStore.getState().history;
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root!.render(<CropPanel section="lens" />));
  expect(node.textContent).toContain('modals.lensCorrection.title');
  expect(concealed(node, 'header')).toBe(true);
  expect(concealed(node, 'transform')).toBe(true);
  expect(concealed(node, 'lens')).toBe(false);
  expect(useEditorStore.getState().adjustments).toBe(adjustments);
  await act(async () => root!.render(<CropPanel section="transform" />));
  expect(node.textContent).toContain('modals.transform.title');
  expect(concealed(node, 'lens')).toBe(true);
  expect(concealed(node, 'transform')).toBe(false);
  expect(useEditorStore.getState().adjustments).toBe(adjustments);
  expect(useEditorStore.getState().history).toBe(history);
});

function parts(root: ParentNode, part: string) {
  return [...root.querySelectorAll<HTMLElement>(`[data-crop-section="${part}"]`)];
}

function concealed(root: ParentNode, part: string) {
  const nodes = parts(root, part);
  expect(nodes.length).toBeGreaterThan(0);
  return nodes.every((el) => el.hidden && el.hasAttribute('inert'));
}

it('keeps inactive crop sections mounted but not focusable, and shows them when the section matches', async () => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  useEditorStore.setState({
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () => root!.render(<CropPanel section="lens" />));
  const hiddenButton = node.querySelector<HTMLButtonElement>('button[data-crop-section="header"]');
  expect(hiddenButton).toBeTruthy();
  // jsdom's focus() ignores the HTML hidden and inert rules. Browsers use this
  // ancestor state to drop the control from tab order and the accessibility tree.
  expect(hiddenButton!.closest('[hidden], [inert]')).not.toBeNull();
  const lensButton = [...node.querySelectorAll<HTMLButtonElement>('[data-crop-section="lens"] button')].find(
    (button) => button.closest('[hidden], [inert]') === null,
  );
  expect(lensButton).toBeTruthy();
  lensButton!.focus();
  expect(document.activeElement).toBe(lensButton);
  await act(async () => root!.render(<CropPanel section="all" />));
  for (const part of ['header', 'transform', 'lens']) {
    for (const el of parts(node, part)) expect(el.hidden).toBe(false);
  }
  const shown = node.querySelector<HTMLButtonElement>('button[data-crop-section="header"]');
  expect(shown).toBeTruthy();
  shown!.focus();
  expect(document.activeElement).toBe(shown);
});

it('reviewer: embedded Lens and Transform do not duplicate crop-only keyboard handlers', async () => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  useEditorStore.getState().setEditor({ overlayRotation: 0 });
  useEditorStore.setState({
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
  });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root!.render(
      <>
        <CropPanel section="lens" />
        <CropPanel section="transform" />
      </>,
    ),
  );
  await act(async () =>
    window.dispatchEvent(
      new KeyboardEvent('keydown', { code: 'KeyO', key: 'O', shiftKey: true, bubbles: true, cancelable: true }),
    ),
  );
  expect(useEditorStore.getState().overlayRotation).toBe(0);
});

it('cycles the active crop overlay once and blocks fields, dialogs and other panels', async () => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  useEditorStore.setState({
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
    overlayRotation: 0,
  });
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.Crop, isSettingsOpen: false });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root!.render(
      <>
        <CropPanel />
        <CropPanel section="lens" />
        <CropPanel section="transform" />
      </>,
    ),
  );
  const press = () =>
    window.dispatchEvent(
      new KeyboardEvent('keydown', { code: 'KeyO', key: 'O', shiftKey: true, bubbles: true, cancelable: true }),
    );
  await act(async () => {
    press();
  });
  expect(useEditorStore.getState().overlayRotation).toBe(1);
  const select = document.createElement('select');
  node.append(select);
  select.focus();
  await act(async () => {
    press();
  });
  expect(useEditorStore.getState().overlayRotation).toBe(1);
  select.remove();
  const dialog = document.createElement('div');
  dialog.setAttribute('role', 'dialog');
  document.body.append(dialog);
  await act(async () => {
    press();
  });
  expect(useEditorStore.getState().overlayRotation).toBe(1);
  dialog.remove();
  await act(async () => useUIStore.setState({ confirmModalState: { ...initialUi.confirmModalState, isOpen: true } }));
  await act(async () => {
    press();
  });
  expect(useEditorStore.getState().overlayRotation).toBe(1);
  await act(async () =>
    useUIStore.setState({ confirmModalState: initialUi.confirmModalState, activePanel: Panel.Adjustments }),
  );
  await act(async () => {
    press();
  });
  expect(useEditorStore.getState().overlayRotation).toBe(1);
});
