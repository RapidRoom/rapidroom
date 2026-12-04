// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { emit, listen, mockCommand } from '../test/tauriMock';
import { Theme } from '../types/settings';
import { useSettingsStore } from '../store/useSettingsStore';
import { visibleControls, WindowControlState } from './windowControls';
import TitleBar from './TitleBar';

const windowMock = vi.hoisted(() => ({
  listen: vi.fn(),
  onResized: vi.fn(),
  minimize: vi.fn(),
  close: vi.fn(),
  maximize: vi.fn(),
  unmaximize: vi.fn(),
  setFullscreen: vi.fn(),
  toggleMaximize: vi.fn(),
  isFullscreen: vi.fn(),
}));
const osMock = vi.hoisted(() => ({ name: 'linux' }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => windowMock }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => osMock.name }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const state: WindowControlState = {
  canMinimize: false,
  canMaximize: true,
  nativeWayland: true,
  maximized: false,
  fullscreen: false,
};
const originalSettings = useSettingsStore.getState();
let root: Root | null = null;
let element: HTMLDivElement;
beforeEach(() => {
  vi.clearAllMocks();
  osMock.name = 'linux';
  windowMock.listen.mockImplementation(listen);
  windowMock.onResized.mockResolvedValue(() => {});
  mockCommand('get_window_control_state', () => state);
  element = document.createElement('div');
  document.body.append(element);
  root = createRoot(element);
});
afterEach(async () => {
  await act(async () => root?.unmount());
  root = null;
  element.remove();
  useSettingsStore.setState(originalSettings, true);
});
const mount = () => act(async () => root!.render(createElement(TitleBar)));
const button = (label: string) => element.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);

it('hides only unsupported controls in Auto and retains maximize and close', async () => {
  await mount();
  expect(button('Minimize window')).toBeNull();
  expect(button('Maximize window')).not.toBeNull();
  expect(button('Close window')).not.toBeNull();
  await act(async () =>
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark, windowControls: 'always' } }),
  );
  expect(button('Minimize window')).not.toBeNull();
  await act(async () =>
    useSettingsStore.setState({ appSettings: { lastRootPath: null, theme: Theme.Dark, windowControls: 'hide' } }),
  );
  expect(button('Minimize window')).toBeNull();
  expect(button('Maximize window')).toBeNull();
  expect(button('Close window')).not.toBeNull();
});

it('accepts a compositor state event without a resize and rejects a stale snapshot', async () => {
  let resolve!: (s: WindowControlState) => void;
  mockCommand(
    'get_window_control_state',
    () =>
      new Promise<WindowControlState>((r) => {
        resolve = r;
      }),
  );
  await mount();
  await act(async () => emit('window-control-state', { ...state, maximized: true }));
  expect(button('Restore window')).not.toBeNull();
  await act(async () => resolve(state));
  expect(button('Restore window')).not.toBeNull();
});

it('does not show Restore until the compositor grants maximization', async () => {
  await mount();
  await act(async () => button('Maximize window')!.click());
  expect(windowMock.maximize).toHaveBeenCalledOnce();
  expect(button('Maximize window')).not.toBeNull();
  await act(async () => emit('window-control-state', { ...state, maximized: true }));
  mockCommand('get_window_control_state', () => ({ ...state, maximized: true }));
  await act(async () => button('Restore window')!.click());
  expect(windowMock.unmaximize).toHaveBeenCalledOnce();
});

it('cleans up a listener that finishes attaching after unmount', async () => {
  let resolve!: (unlisten: () => void) => void;
  const unlisten = vi.fn();
  windowMock.listen.mockImplementation(
    () =>
      new Promise<() => void>((r) => {
        resolve = r;
      }),
  );
  await mount();
  await act(async () => root!.unmount());
  root = null;
  await act(async () => resolve(unlisten));
  expect(unlisten).toHaveBeenCalledOnce();
  expect(windowMock.onResized).not.toHaveBeenCalled();
});

it('unknown compositors remain usable and user overrides are independent', () => {
  expect(visibleControls({ ...state, canMinimize: true }, 'auto')).toEqual({ minimize: true, maximize: true });
  expect(visibleControls(null, 'always')).toEqual({ minimize: true, maximize: true });
  expect(visibleControls(state, 'hide')).toEqual({ minimize: false, maximize: false });
});

it('keeps both controls while the state is pending or when reading it fails', async () => {
  mockCommand('get_window_control_state', () => new Promise<WindowControlState>(() => {}));
  await mount();
  expect(button('Minimize window')).not.toBeNull();
  expect(button('Maximize window')).not.toBeNull();
  await act(async () => root!.unmount());
  mockCommand('get_window_control_state', () => Promise.reject(new Error('no state')));
  root = createRoot(element);
  const error = vi.spyOn(console, 'error').mockImplementation(() => {});
  await mount();
  error.mockRestore();
  expect(button('Minimize window')).not.toBeNull();
  expect(button('Maximize window')).not.toBeNull();
  expect(visibleControls(null, 'auto')).toEqual({ minimize: true, maximize: true });
});

it('does not hide controls outside native Wayland', async () => {
  mockCommand('get_window_control_state', () => ({ ...state, nativeWayland: false, canMinimize: false }));
  await mount();
  expect(button('Minimize window')).not.toBeNull();
  expect(button('Maximize window')).not.toBeNull();
});

it('uses the original maximize action on X11 and when state is unavailable', async () => {
  mockCommand('get_window_control_state', () => ({ ...state, nativeWayland: false }));
  await mount();
  await act(async () => button('Maximize window')!.click());
  expect(windowMock.toggleMaximize).toHaveBeenCalledOnce();
  expect(windowMock.maximize).not.toHaveBeenCalled();
  mockCommand('get_window_control_state', () => Promise.reject(new Error('no state')));
  const error = vi.spyOn(console, 'error').mockImplementation(() => {});
  await act(async () => button('Maximize window')!.click());
  error.mockRestore();
  expect(windowMock.toggleMaximize).toHaveBeenCalledTimes(2);
});

it('toggles fullscreen from the macOS green button without the state IPC', async () => {
  osMock.name = 'macos';
  mockCommand('get_window_control_state', () => Promise.reject(new Error('no state')));
  windowMock.isFullscreen.mockResolvedValue(false);
  const error = vi.spyOn(console, 'error').mockImplementation(() => {});
  await mount();
  await act(async () => button('Maximize window')!.click());
  error.mockRestore();
  expect(windowMock.setFullscreen).toHaveBeenCalledWith(true);
  expect(windowMock.maximize).not.toHaveBeenCalled();
});
