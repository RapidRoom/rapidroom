// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ExportPanel from '../../panel/right/ExportPanel';
import { resetExportSessionSettings } from '../../../hooks/useExportSettings';
import { useUIStore } from '../../../store/useUIStore';
import { type SelectedImage } from '../../../types/editor';
import { Invokes } from '../../../types/invokes';
import { type AppSettings } from '../../../types/settings';
import { Panel } from '../../../types/ui';
import { Status, type ExportPreset } from '../../../types/export';

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  save: vi.fn(),
  open: vi.fn(),
  state: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: mocks.save, open: mocks.open, confirm: vi.fn(async () => true) }));
vi.mock('../../../hooks/useOsPlatform', () => ({ useOsPlatform: () => 'linux' }));
vi.mock('../../../hooks/useEditorActions', () => ({
  debouncedSave: { flush: vi.fn() },
  waitForPendingEditorSaves: () => Promise.resolve(),
}));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../panel/right/ExportPresetsList', () => ({ default: () => null }));
vi.mock('../../ui/Slider', () => ({ default: () => null }));
vi.mock('../../ui/Dropdown', () => ({ default: () => null }));
vi.mock('../../ui/ImagePicker', () => ({ default: () => null }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const photo = { path: '/photos/source.jpg', isReady: true, width: 1200, height: 800 } as SelectedImage;
let root: Root | undefined;
let host: HTMLDivElement;

beforeEach(() => {
  resetExportSessionSettings();
  mocks.save.mockResolvedValue('/exports/output.jpg');
  mocks.open.mockResolvedValue('/exports');
  mocks.invoke.mockImplementation((command: string) =>
    Promise.resolve(
      command === Invokes.ResolveExportFileStem ? 'source_edited' : command === Invokes.GetExportRecipes ? [] : 0,
    ),
  );
  useUIStore.setState({
    activePanels: { ...useUIStore.getState().activePanels, rightTop: Panel.Export },
    instagramExportRequest: null,
  });
});

afterEach(async () => {
  await act(async () => root?.unmount());
  root = undefined;
  host?.remove();
  vi.clearAllMocks();
});

it('renders Remove private metadata next to Remove GPS and sends stripPrivateMetadata on export', async () => {
  function Harness() {
    const [settings, setSettings] = useState({
      exportPresets: [
        {
          id: '__last_used__',
          name: 'Ordinary',
          fileFormat: 'jpeg',
          jpegQuality: 90,
          enableResize: false,
          resizeMode: 'width',
          resizeValue: 1080,
          dontEnlarge: false,
          keepMetadata: true,
          preserveTimestamps: false,
          stripGps: true,
          filenameTemplate: '{original_filename}_edited',
          enableWatermark: false,
          watermarkPath: null,
          watermarkAnchor: 'bottomRight',
          watermarkScale: 20,
          watermarkSpacing: 2,
          watermarkOpacity: 100,
        } satisfies ExportPreset,
      ],
    } as AppSettings);
    return (
      <ExportPanel
        selectedImage={photo}
        multiSelectedPaths={[]}
        rootPaths={[]}
        exportState={{ status: Status.Idle, errorMessage: '', progress: { current: 0, total: 0 } }}
        setExportState={mocks.state}
        appSettings={settings}
        onSettingsChange={setSettings}
        isVisible
      />
    );
  }

  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<Harness />));

  const label = [...host.querySelectorAll('label')].find((el) =>
    el.textContent?.includes('export.metadata.removePrivateMetadata'),
  );
  expect(label).toBeTruthy();
  expect(label!.previousElementSibling?.textContent).toContain('export.metadata.removeGps');
  const checkbox = label!.querySelector('input[type="checkbox"]') as HTMLInputElement;
  expect(checkbox.checked).toBe(false);

  await act(async () => {
    checkbox.click();
  });
  expect(checkbox.checked).toBe(true);

  const exportButton = [...host.querySelectorAll('button')].find((el) =>
    el.textContent?.includes('export.status.exportSingle'),
  )!;
  await act(async () => exportButton.dispatchEvent(new MouseEvent('click', { bubbles: true })));

  const call = mocks.invoke.mock.calls.find(([command]) => command === Invokes.ExportImages)?.[1];
  expect(call).toMatchObject({
    exportSettings: {
      keepMetadata: true,
      stripGps: true,
      stripPrivateMetadata: true,
    },
  });
});
