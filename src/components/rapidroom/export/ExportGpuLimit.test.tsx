// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ExportPanel from '../../panel/right/ExportPanel';
import { resetExportSessionSettings } from '../../../hooks/useExportSettings';
import i18n from 'i18next';
import '../../../i18n';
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
  confirm: vi.fn(),
  state: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: mocks.save, open: mocks.open, confirm: mocks.confirm }));
vi.mock('../../../hooks/useOsPlatform', () => ({ useOsPlatform: () => 'linux' }));
vi.mock('../../../hooks/useEditorActions', () => ({
  debouncedSave: { flush: vi.fn() },
  waitForPendingEditorSaves: () => Promise.resolve(),
}));
vi.mock('react-i18next', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-i18next')>();
  return {
    ...actual,
    useTranslation: () => ({ t: i18n.getFixedT('en'), i18n: { language: 'en-US' } }),
  };
});
vi.mock('../../panel/right/ExportPresetsList', () => ({ default: () => null }));
vi.mock('../../ui/Slider', () => ({ default: () => null }));
vi.mock('../../ui/Dropdown', () => ({ default: () => null }));
vi.mock('../../ui/ImagePicker', () => ({ default: () => null }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pano = { path: '/photos/pano1.tiff', isReady: true, width: 24000, height: 8000 } as SelectedImage;
let root: Root | undefined;
let host: HTMLDivElement;

async function clickExport(paths: string[] = []) {
  function Harness() {
    const [settings, setSettings] = useState({
      exportPresets: [
        {
          id: '__last_used__',
          name: 'Ordinary',
          fileFormat: 'tiff',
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
        selectedImage={pano}
        multiSelectedPaths={paths}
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
  const expectedLabel = paths.length > 1 ? `Export ${paths.length} Images` : 'Export Image';
  const button = [...host.querySelectorAll('button')].find((el) => el.textContent?.includes(expectedLabel));
  expect(button).toBeTruthy();
  expect((button as HTMLButtonElement).disabled).toBe(false);
  await act(async () => button!.dispatchEvent(new MouseEvent('click', { bubbles: true })));
}

beforeEach(() => {
  resetExportSessionSettings();
  mocks.save.mockResolvedValue('/exports/pano1_edited.tiff');
  mocks.open.mockResolvedValue('/exports');
  mocks.confirm.mockResolvedValue(true);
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

it('warns before single export starts and aborts when cancelled, or proceeds when confirmed', async () => {
  mocks.invoke.mockImplementation((command: string) => {
    if (command === Invokes.CheckExportGpuLimit) {
      return Promise.resolve({
        maxTextureDimension: 16384,
        clamped: [
          {
            path: pano.path,
            requestedWidth: 24000,
            requestedHeight: 8000,
            actualWidth: 16384,
            actualHeight: 5461,
            maxTextureDimension: 16384,
          },
        ],
      });
    }
    if (command === Invokes.ResolveExportFileStem) return Promise.resolve('pano1_edited');
    if (command === Invokes.GetExportRecipes) return Promise.resolve([]);
    return Promise.resolve(0);
  });

  mocks.confirm.mockResolvedValueOnce(false);
  await clickExport();
  expect(mocks.confirm).toHaveBeenCalledWith(
    'This photo is larger than your graphics card can export (max 16,384 px per side). It will be exported at 16,384 × 5,461.',
    expect.objectContaining({ kind: 'warning', title: 'Export will be scaled down' }),
  );
  expect(mocks.save).not.toHaveBeenCalled();
  expect(mocks.invoke.mock.calls.some(([cmd]) => cmd === Invokes.ExportImages)).toBe(false);

  await act(async () => root?.unmount());
  root = undefined;
  host.remove();
  vi.clearAllMocks();
  mocks.save.mockResolvedValue('/exports/pano1_edited.tiff');
  mocks.confirm.mockResolvedValueOnce(true);

  await clickExport();
  expect(mocks.confirm).toHaveBeenCalledOnce();
  expect(mocks.save).toHaveBeenCalledOnce();
  expect(mocks.invoke.mock.calls.some(([cmd]) => cmd === Invokes.ExportImages)).toBe(true);
});

it('warns before batch export starts and allows continuing', async () => {
  const batch = ['/photos/pano1.tiff', '/photos/pano2.tiff'];
  mocks.invoke.mockImplementation((command: string) => {
    if (command === Invokes.CheckExportGpuLimit) {
      return Promise.resolve({
        maxTextureDimension: 16384,
        clamped: batch.map((path) => ({
          path,
          requestedWidth: 24000,
          requestedHeight: 8000,
          actualWidth: 16384,
          actualHeight: 5461,
          maxTextureDimension: 16384,
        })),
      });
    }
    if (command === Invokes.GetExportRecipes) return Promise.resolve([]);
    return Promise.resolve(0);
  });

  await clickExport(batch);
  expect(mocks.confirm).toHaveBeenCalledWith(
    '2 photos are larger than your graphics card can export (max 16,384 px per side). They will be exported at 16,384 × 5,461.',
    expect.objectContaining({ kind: 'warning', title: 'Export will be scaled down' }),
  );
  expect(mocks.open).toHaveBeenCalledOnce();
  expect(mocks.invoke).toHaveBeenCalledWith(
    Invokes.ExportImages,
    expect.objectContaining({ paths: batch, outputFolderOrFile: '/exports' }),
  );
});
