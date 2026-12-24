// @vitest-environment jsdom
import { act } from 'react';
import i18n from 'i18next';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import ControlsPanel from '../ControlsPanel';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
  initReactI18next: { type: '3rdParty', init: () => {} },
}));

// jsdom has no layout; the widths themselves were measured in the app at 1280x720 in English and German.
it.each([
  ['en', 'max-[1599px]:p-1.5'],
  ['de', 'p-1.5'],
])('keeps the three header buttons compact where the title needs the room (%s)', async (language, padding) => {
  i18n.language = language;
  const node = document.createElement('div');
  const root = createRoot(node);
  await act(async () => root.render(<ControlsPanel />));
  const header = node.querySelector('button')!.parentElement!;
  const buttons = [...header.querySelectorAll('button')];
  expect(buttons).toHaveLength(3);
  for (const button of buttons) expect(button.className.split(' ')).toContain(padding);
  await act(async () => root.unmount());
});
