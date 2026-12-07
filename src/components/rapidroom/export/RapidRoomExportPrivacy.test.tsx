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

const legacyPreset: ExportPreset = {
  id: 'legacy-preset',
  name: 'Legacy',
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
};

async function mountPanel(presets: ExportPreset[]) {
  let latest = { exportPresets: presets } as AppSettings;
  function Harness() {
    const [settings, setSettings] = useState(latest);
    latest = settings;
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
  return () => latest;
}

function getPrivacyCheckbox() {
  const label = [...host.querySelectorAll('label')].find((el) =>
    el.textContent?.includes('export.metadata.removePrivateMetadata'),
  );
  expect(label).toBeTruthy();
  expect(label!.previousElementSibling?.textContent).toContain('export.metadata.removeGps');
  return label!.querySelector('input[type="checkbox"]') as HTMLInputElement;
}

async function clickExport() {
  const exportButton = [...host.querySelectorAll('button')].find((el) =>
    el.textContent?.includes('export.status.exportSingle'),
  )!;
  await act(async () => exportButton.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  return mocks.invoke.mock.calls.filter(([command]) => command === Invokes.ExportImages).at(-1)?.[1];
}

async function saveNewPreset(presetName: string) {
  const add = host.querySelector<HTMLButtonElement>('[data-tooltip="ui.exportPresets.saveAsNewTooltip"]')!;
  await act(async () => add.click());

  const name = host.querySelector<HTMLInputElement>('[placeholder="ui.exportPresets.presetNamePlaceholder"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(name, presetName);
    name.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () => name.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })));
}

it.each([
  { profile: 'fresh settings', presets: [], startsOn: true },
  { profile: 'legacy last-used settings', presets: [{ ...legacyPreset, id: '__last_used__' }], startsOn: false },
])('uses the expected privacy setting for $profile and exports that setting', async ({ presets, startsOn }) => {
  await mountPanel(presets);

  const checkbox = getPrivacyCheckbox();
  expect(checkbox.checked).toBe(startsOn);

  expect(await clickExport()).toMatchObject({
    exportSettings: {
      keepMetadata: true,
      stripGps: true,
      stripPrivateMetadata: startsOn,
    },
  });

  if (!startsOn) {
    await act(async () => checkbox.click());
    expect(checkbox.checked).toBe(true);
    expect(await clickExport()).toMatchObject({
      exportSettings: {
        keepMetadata: true,
        stripGps: true,
        stripPrivateMetadata: true,
      },
    });
  }
});

it('saves a new preset with the current privacy setting from fresh settings, explicit off, and legacy settings', async () => {
  const freshSettings = await mountPanel([]);
  await saveNewPreset('Fresh Share');
  expect(freshSettings().exportPresets?.find((preset) => preset.name === 'Fresh Share')).toMatchObject({
    stripPrivateMetadata: true,
  });

  const checkbox = getPrivacyCheckbox();
  await act(async () => checkbox.click());
  expect(checkbox.checked).toBe(false);
  await saveNewPreset('Archive Full');
  expect(freshSettings().exportPresets?.find((preset) => preset.name === 'Archive Full')).toMatchObject({
    stripPrivateMetadata: false,
  });

  await act(async () => root?.unmount());
  host.remove();
  resetExportSessionSettings();

  const lastUsed = { ...legacyPreset, id: '__last_used__' };
  const legacySettings = await mountPanel([legacyPreset, lastUsed]);
  await saveNewPreset('Legacy Copy');

  const { exportPresets } = legacySettings();
  expect(exportPresets).toContainEqual(legacyPreset);
  expect(exportPresets).toContainEqual(lastUsed);
  expect(exportPresets?.find((preset) => preset.name === 'Legacy Copy')).toMatchObject({
    fileFormat: legacyPreset.fileFormat,
    stripPrivateMetadata: false,
  });
});
