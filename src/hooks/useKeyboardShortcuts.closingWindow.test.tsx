// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { useLibraryStore } from '../store/useLibraryStore';
import { useSettingsStore } from '../store/useSettingsStore';
import { useModalGate, useUIStore } from '../store/useUIStore';

const rate = vi.hoisted(() => vi.fn());
vi.mock('../store/videoIntegration', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  projectMediaRating: () => ({ rate, toggleFlag: vi.fn(), setFlag: vi.fn() }),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const stores = [useUIStore, useLibraryStore, useSettingsStore].map((store) => {
  const initial = store.getState();
  return () => (store.setState as (state: unknown, replace: true) => void)(initial, true);
});
const noop = () => {};
/** The keys that reach what is behind the window. */
const behind = vi.fn((event: KeyboardEvent) => void event.key);
let root: Root;
let node: HTMLDivElement;

function Other() {
  useModalGate(true, noop);
  return (
    <div role="dialog">
      <textarea autoFocus />
    </div>
  );
}

function App({ isOpen, other }: { isOpen: boolean; other?: boolean }) {
  useModalGate(isOpen, noop);
  useKeyboardShortcuts({
    sortedImageList: [],
    handleBackToLibrary: noop,
    handleDeleteSelected: noop,
    handleDeleteRejected: noop,
    handleGoHome: noop,
    handleImageSelect: noop,
    handlePasteFiles: noop,
    handleZoomChange: noop,
  });
  // It stays for its fade, like the windows of the app.
  return (
    <>
      <div role="dialog" className={isOpen ? 'opacity-100' : 'opacity-0'}>
        <input />
      </div>
      {other && <Other />}
    </>
  );
}
const draw = (isOpen: boolean, other = false) => act(async () => root.render(<App isOpen={isOpen} other={other} />));
const press = (key: string, options: KeyboardEventInit = {}) =>
  act(async () => {
    const code = key === '3' ? 'Digit3' : key;
    (document.activeElement ?? document.body).dispatchEvent(
      new KeyboardEvent('keydown', { code, key, bubbles: true, cancelable: true, ...options }),
    );
  });

beforeEach(async () => {
  vi.useFakeTimers();
  rate.mockClear();
  behind.mockClear();
  useUIStore.setState({ activeView: 'library' });
  useSettingsStore.setState({ osPlatform: 'linux' });
  window.addEventListener('keydown', behind);
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await draw(true);
  node.querySelector('input')!.focus();
});
afterEach(async () => {
  await act(async () => root.unmount());
  vi.runAllTimers();
  node.remove();
  window.removeEventListener('keydown', behind);
  vi.useRealTimers();
  stores.forEach((reset) => reset());
});

it('a star right after a window was closed arrives while that still fades out (#1425)', async () => {
  await press('3');
  expect(rate).not.toHaveBeenCalled();
  await draw(false);
  await act(async () => vi.advanceTimersByTimeAsync(20));
  await press('3');
  expect(rate).toHaveBeenCalledExactlyOnceWith(3);
});

it('the key that closed a window does nothing behind it until it is gone', async () => {
  await draw(false);
  await act(async () => vi.advanceTimersByTimeAsync(20));
  await press('Enter', { repeat: true });
  await press('Escape');
  await press('3', { repeat: true });
  expect(behind).not.toHaveBeenCalled();
  await act(async () => vi.advanceTimersByTimeAsync(300));
  await press('Enter');
  expect(behind).toHaveBeenCalledOnce();
});

it('a window that opens meanwhile gets its keys', async () => {
  await draw(false);
  await draw(true);
  await press('Enter');
  expect(behind).toHaveBeenCalledOnce();
  await press('3');
  expect(rate).not.toHaveBeenCalled();
});

it('a window that opens in place of the one that closes keeps its focus', async () => {
  await draw(false, true);
  await act(async () => vi.advanceTimersByTimeAsync(20));
  expect(document.activeElement?.tagName).toBe('TEXTAREA');
});
