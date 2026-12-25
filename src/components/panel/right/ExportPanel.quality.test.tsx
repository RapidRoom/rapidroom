// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import ExportPanel from './ExportPanel';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { type SelectedImage } from '../../../types/editor';
import { type AppSettings } from '../../../types/settings';
import { Status } from '../../../types/export';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(async (name: string) => (name === 'get_export_recipes' ? [] : 0)),
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('./ExportPresetsList', () => ({ default: () => null }));
vi.mock('../../ui/Dropdown', () => ({ default: () => null }));
vi.mock('../../ui/ImagePicker', () => ({ default: () => null }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function Harness() {
  const [settings, setSettings] = useState({} as AppSettings);
  return (
    <ExportPanel
      selectedImage={{ path: '/photo.jpg', isReady: true, width: 1200, height: 800 } as SelectedImage}
      multiSelectedPaths={[]}
      rootPaths={[]}
      exportState={{ status: Status.Idle, errorMessage: '', progress: { current: 0, total: 0 } }}
      setExportState={() => {}}
      appSettings={settings}
      onSettingsChange={setSettings}
      isVisible
    />
  );
}

// #959: the export and the settings save both refuse a decimal quality.
it('keeps a typed decimal quality a whole number', async () => {
  useSettingsStore.setState({ appSettings: {} as AppSettings });
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  await act(async () => root.render(<Harness />));

  const shown = [...host.querySelectorAll<HTMLElement>('[data-slider-value]')].find(
    (value) => value.textContent === '90',
  )!;
  await act(async () => shown.click());
  const input = host.querySelector<HTMLInputElement>('input[type="text"][step="1"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, '90.5');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
  await act(() => new Promise((done) => setTimeout(done, 700)));

  const saved = useSettingsStore.getState().appSettings!.exportPresets!;
  expect(saved.find((preset) => preset.id === '__last_used__')?.jpegQuality).toBe(91);
  await act(async () => root.unmount());
  host.remove();
});
