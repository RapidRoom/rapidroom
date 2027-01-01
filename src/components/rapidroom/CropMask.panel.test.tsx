// @vitest-environment jsdom
// Crop Mask where the app shows it: the Crop panel and the photo's right-click menu.
import { act, type MouseEvent, type ReactNode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import CropPanel from '../panel/right/CropPanel';
import { useAppContextMenus, type UseAppContextMenusProps } from '../../hooks/useAppContextMenus';
import { debouncedSave, debouncedSetHistory } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useUIStore } from '../../store/useUIStore';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { invoke } from '../../test/tauriMock';
import { Panel, type Option } from '../../types/ui';
import type { AppSettings } from '../../types/settings';
import type { SelectedImage } from '../../types/editor';

const menu = vi.hoisted(() => vi.fn());
vi.mock('../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: menu }) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  Trans: ({ children }: { children: ReactNode }) => children,
}));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const editor = useEditorStore.getState();
const settings = useSettingsStore.getState();
const ui = useUIStore.getState();
let root: Root;
let node: HTMLDivElement;
let actions: ReturnType<typeof useAppContextMenus>;

function Menus() {
  actions = useAppContextMenus({ refreshImageList: vi.fn(async () => {}) } as unknown as UseAppContextMenusProps);
  return null;
}
const openMenu = () => {
  const event = { preventDefault: vi.fn(), stopPropagation: vi.fn(), clientX: 1, clientY: 1 };
  actions.handleEditorContextMenu(event as unknown as MouseEvent<HTMLElement>);
  return (menu.mock.calls.at(-1)![2] as Option[]).find(({ label }) => label === 'editor.crop.mask');
};

beforeEach(() => {
  invoke.mockImplementation(async (command) => (command === 'load_settings' ? {} : []));
  useSettingsStore.setState({ appSettings: { adjustmentDensity: 'compact' } as AppSettings });
  useEditorStore.getState().resetHistory(INITIAL_ADJUSTMENTS);
  useEditorStore.setState({
    adjustments: INITIAL_ADJUSTMENTS,
    selectedImage: { path: '/test.raw', width: 4608, height: 3072, isReady: true, exif: {} } as SelectedImage,
  });
  useUIStore.setState({ activeView: 'editor', activePanel: Panel.Crop, isSettingsOpen: false });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  useEditorStore.setState(editor, true);
  useSettingsStore.setState(settings, true);
  useUIStore.setState(ui, true);
});

it('stands in the Crop panel, and the menu of the photo sets the same value without touching the edit', async () => {
  await act(async () =>
    root.render(
      <>
        <CropPanel />
        <Menus />
      </>,
    ),
  );
  const { adjustments, history } = useEditorStore.getState();
  const value = () =>
    [...node.querySelectorAll<HTMLElement>('[data-slider-row]')]
      .find((row) => row.textContent!.includes('editor.crop.mask'))!
      .querySelector('[data-slider-value]')!.textContent;
  expect(value()).toBe('50');
  await act(async () => openMenu()!.submenu![0].onClick!());
  expect(value()).toBe('100');
  await act(async () => openMenu()!.submenu!.at(-1)!.onClick!());
  expect(value()).toBe('settings.view.off');
  expect(useEditorStore.getState().adjustments).toBe(adjustments);
  expect(useEditorStore.getState().history).toBe(history);
});

it('is in the menu only while cropping, and not in the Transform and Lens sections of Classic', async () => {
  useUIStore.setState({ activePanel: Panel.Adjustments });
  await act(async () =>
    root.render(
      <>
        <CropPanel section="transform" />
        <CropPanel section="lens" />
        <Menus />
      </>,
    ),
  );
  expect(openMenu()).toBeUndefined();
  expect(node.textContent).not.toContain('editor.crop.mask');
});
