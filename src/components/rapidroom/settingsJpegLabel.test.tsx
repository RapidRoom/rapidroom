// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import SettingsPanel from '../panel/SettingsPanel';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
  initReactI18next: { type: '3rdParty', init: () => {} },
  Trans: () => null,
}));

vi.mock('tauri-plugin-clerk', () => ({ initClerk: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ label: 'main', listen: vi.fn() }) }));

(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

window.matchMedia = () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }) as never;

it('shows the JPEG metadata setting label once', async () => {
  const node = document.createElement('div');
  const root = createRoot(node);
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

  const labels = [...node.querySelectorAll('*')].filter(
    (element) => element.children.length === 0 && element.textContent === 'settings.general.writeJpegMetadata',
  );
  expect(labels).toHaveLength(1);
  await act(async () => root.unmount());
});
