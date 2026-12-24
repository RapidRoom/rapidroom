// @vitest-environment jsdom
import { act } from 'react';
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
it('keeps the three header buttons compact in a window narrower than 1600 px', async () => {
  const node = document.createElement('div');
  const root = createRoot(node);
  await act(async () => root.render(<ControlsPanel />));
  const header = node.querySelector('button')!.parentElement!;
  const buttons = [...header.querySelectorAll('button')];
  expect(buttons).toHaveLength(3);
  for (const button of buttons) expect(button.className).toContain('max-[1599px]:p-1.5');
  await act(async () => root.unmount());
});
