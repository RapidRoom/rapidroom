// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import SettingsPanel from '../panel/SettingsPanel';
import { useUIStore } from '../../store/useUIStore';
import { guardWindowClose } from '../../utils/windowClose';

const relaunch = vi.hoisted(() => vi.fn(async () => {}));
vi.mock('@tauri-apps/plugin-process', () => ({ relaunch }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
  initReactI18next: { type: '3rdParty', init: () => {} },
  Trans: () => null,
}));
vi.mock('tauri-plugin-clerk', () => ({ initClerk: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ label: 'main', listen: vi.fn() }) }));

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
window.matchMedia = () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }) as never;

let root: Root;
let node: HTMLDivElement;
beforeEach(async () => {
  relaunch.mockClear();
  useUIStore.getState().setUI({ settingsCategory: 'processing' });
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
  await act(async () =>
    root.render(
      <SettingsPanel
        appSettings={{} as Parameters<typeof SettingsPanel>[0]['appSettings']}
        onBack={vi.fn()}
        onLibraryRefresh={vi.fn()}
        onSettingsChange={vi.fn()}
        rootPaths={[]}
      />,
    ),
  );
  await act(async () => node.querySelector<HTMLInputElement>('#gpu-compat-toggle')!.click());
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
});

it.each([true, false])('Save & Relaunch asks what closing asks (may close: %s)', async (mayClose) => {
  const guard = vi.fn(async () => mayClose);
  const remove = guardWindowClose(guard);
  const button = [...node.querySelectorAll('button')].find((b) =>
    b.textContent?.includes('settings.processing.saveRelaunch'),
  );
  await act(async () => button!.click());
  remove();
  expect(guard).toHaveBeenCalledTimes(1);
  expect(relaunch).toHaveBeenCalledTimes(mayClose ? 1 : 0);
});
