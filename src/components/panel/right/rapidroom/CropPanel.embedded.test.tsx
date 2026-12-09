// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import CropPanel from '../CropPanel';
import { useUIStore } from '../../../../store/useUIStore';
import { useEditorStore } from '../../../../store/useEditorStore';
import { INITIAL_ADJUSTMENTS } from '../../../../utils/adjustments';
import { debouncedSetHistory } from '../../../../hooks/useEditorActions';
import { invoke } from '../../../../test/tauriMock';
import { Panel } from '../../../../types/ui';
import type { SelectedImage } from '../../../../types/editor';
vi.mock('../../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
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

it('conceals inactive regions without mounting their interactive controls', async () => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  useEditorStore.setState({
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
  });
  useUIStore.setState({ cropSectionsState: { lens: true, transform: true } });
  const host = document.createElement('div');
  node = host;
  document.body.append(host);
  root = createRoot(host);
  const render = (section: 'all' | 'transform' | 'lens') =>
    act(async () => root!.render(<CropPanel section={section} />));

  await render('all');
  expect(host.textContent).toContain('editor.crop.aspectRatioHeading');
  expect(host.querySelector('[data-crop-section="header"] input[type="range"]')).not.toBeNull();
  for (const part of ['header', 'transform', 'lens']) {
    expect(parts(host, part).length).toBeGreaterThan(0);
    expect(parts(host, part).every((el) => !el.hidden && !el.hasAttribute('inert'))).toBe(true);
  }

  const bodyLabel = {
    lens: 'modals.lensCorrection.modeManual',
    transform: 'modals.transform.vertical',
  };
  for (const [shown, hidden] of [
    ['lens', 'transform'],
    ['transform', 'lens'],
  ] as const) {
    await render(shown);
    expect(concealed(host, 'header')).toBe(true);
    expect(concealed(host, hidden)).toBe(true);
    const visible = parts(host, shown)[0];
    expect(visible.hidden).toBe(false);
    expect(visible.hasAttribute('inert')).toBe(false);
    expect(visible.textContent).toContain(bodyLabel[shown]);
    expect(host.textContent).not.toContain('editor.crop.aspectRatioHeading');
    expect(host.textContent).not.toContain('editor.crop.labels.rotateLeft');
    expect(host.querySelector('[data-crop-section="header"] input[type="range"]')).toBeNull();
    expect(parts(host, hidden)[0].textContent).not.toContain(bodyLabel[hidden]);
  }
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
