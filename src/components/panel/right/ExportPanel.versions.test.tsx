// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ExportPanel from './ExportPanel';
import { resetExportSessionSettings } from '../../../hooks/useExportSettings';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useUIStore } from '../../../store/useUIStore';
import { Invokes } from '../../../types/invokes';
import { SortDirection, type ImageFile } from '../../../types/library';
import { type AppSettings } from '../../../types/settings';
import { Panel } from '../../../types/ui';
import { Status, type ExportPreset, type ExportState } from '../../../types/export';
import { cancelExport } from '../../../utils/rapidroom/exportCancellation';
import { failedVersionsText } from '../../../utils/rapidroom/exportVersions';

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  open: vi.fn(),
  save: vi.fn(),
  confirm: vi.fn(),
  state: vi.fn(),
  waitForSave: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ save: mocks.save, open: mocks.open, confirm: mocks.confirm }));
vi.mock('../../../hooks/useOsPlatform', () => ({ useOsPlatform: () => 'linux' }));
vi.mock('../../../hooks/useEditorActions', () => ({
  debouncedSave: { flush: vi.fn() },
  waitForPendingEditorSaves: mocks.waitForSave,
}));
vi.mock('../../immich/ImmichExportOptions', () => ({
  default: () => null,
  useImmichExportAvailable: () => true,
  useImmichExportChoice: () => ({ album: 'trip', withOriginal: true }),
}));
const t = (key: string, values?: object) => (values ? `${key} ${JSON.stringify(values)}` : key);
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t, i18n: { language: 'en' } }) }));
vi.mock('i18next', () => ({ default: { t: (key: string, values: object) => t(key, values), language: 'en' } }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const paths = ['/photos/a.ARW', '/photos/b.ARW'];
const old: ExportPreset = {
  id: 'old',
  name: 'Saved years ago',
  fileFormat: 'jpeg',
  jpegQuality: 77,
  enableResize: false,
  resizeMode: 'longEdge',
  resizeValue: 2048,
  dontEnlarge: true,
  keepMetadata: true,
  preserveTimestamps: false,
  stripGps: false,
  filenameTemplate: '{original_filename} {dcp_title}',
  enableWatermark: false,
  watermarkPath: null,
  watermarkAnchor: 'bottomRight',
  watermarkScale: 10,
  watermarkSpacing: 5,
  watermarkOpacity: 75,
};
const everything = {
  ...old,
  id: 'everything',
  name: 'Everything',
  fileFormat: 'tiff',
  tiffBitDepth: 8,
  colorSpace: 'displayP3',
  dpi: 300,
  enableResize: true,
  resizeMode: 'shortEdge',
  resizeValue: 1500,
  dontEnlarge: false,
  enablePad: true,
  padRatioWidth: 4,
  padRatioHeight: 5,
  padColor: '#123456',
  enableBorder: true,
  borderBasis: 'eachEdge',
  borderHorizontalPercent: 3,
  borderVerticalPercent: 4.5,
  borderColor: '#654321',
  preserveTimestamps: true,
  stripPrivateMetadata: true,
  exportMasks: true,
  exportOriginal: true,
  originalCrop: false,
  originalKeepExposure: true,
  preserveFolders: true,
  filenameTemplate: '{original_filename}_all',
  enableWatermark: true,
  watermarkSource: 'text',
  watermarkText: 'me',
  watermarkAnchor: 'topCenter',
  outputSharpening: { target: 'print', amount: 'high' },
  onConflict: 'overwriteIfChanged',
} as ExportPreset;
const hdr: ExportPreset = {
  ...old,
  id: 'hdr',
  name: 'HDR',
  fileFormat: 'jxl',
  jxlBitDepth: 16,
  hdr: true,
  hdrHeadroom: 3,
};
const beside = { ...old, id: 'beside', name: 'Beside', destinationType: 'originalFolder', subfolder: 'web' };
const upload = { ...everything, id: 'upload', name: 'Upload', destinationType: 'immich' } as ExportPreset;
const lut = { ...old, id: 'lut', name: 'Look file', fileFormat: 'cube', dpi: 0 };
const instagram = { ...old, id: 'recipe-instagram-crop-3x4', name: 'Instagram', instagramRatio: '4:5' } as ExportPreset;
const presets: ExportPreset[] = [old, everything, hdr, beside, upload, lut];

let root: Root | undefined;
let host: HTMLDivElement;
let settings: AppSettings;

async function openPanel(
  ticked: string[] = [],
  { photos = paths, state = {} }: { photos?: string[]; state?: Partial<ExportState> } = {},
) {
  await act(async () => root?.unmount());
  host?.remove();
  function Harness() {
    const [exportState, setExportState] = useState<ExportState>({
      status: Status.Idle,
      errorMessage: '',
      progress: { current: 0, total: 0 },
      ...state,
    });
    const [current, setCurrent] = useState({
      exportPresets: presets,
      tickedExportPresets: ticked,
    } as AppSettings);
    settings = current;
    return (
      <ExportPanel
        selectedImage={null}
        multiSelectedPaths={photos}
        rootPaths={['/photos']}
        exportState={exportState}
        setExportState={(update) => {
          mocks.state(update);
          setExportState((prev) => ({ ...prev, ...(typeof update === 'function' ? update(prev) : update) }));
        }}
        appSettings={current}
        onSettingsChange={setCurrent}
        isVisible
      />
    );
  }
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(async () => root!.render(<Harness />));
}

const click = (element: Element | null | undefined) => {
  expect(element).toBeTruthy();
  return act(async () => (element as HTMLElement).click());
};
const openList = () => click(host.querySelector('button[aria-haspopup="listbox"]'));
const tickBoxOf = (name: string) =>
  document.querySelector<HTMLInputElement>(`input[aria-label='export.versions.tick {"name":"${name}"}']`);
const exportButton = (label = 'export') =>
  [...host.querySelectorAll('button')].find((button) => button.textContent?.includes(`export.status.${label}`));
const sent = (command: string) => mocks.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
// As the backend gets it: without the keys that are undefined.
const plain = (value: unknown) => JSON.parse(JSON.stringify(value));

beforeEach(() => {
  resetExportSessionSettings();
  mocks.open.mockResolvedValue('/exports');
  mocks.confirm.mockResolvedValue(true);
  const answers: Record<string, unknown> = {
    [Invokes.GetExportRecipes]: [instagram],
    [Invokes.SystemFonts]: [],
    [Invokes.FontWeights]: [],
    instagram_export_folder: '/Pictures/Instagram',
    immich_prepare_export: '/cache/immich',
  };
  mocks.invoke.mockImplementation((command: string) => Promise.resolve(answers[command] ?? 0));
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

it.each([...presets, instagram].map((preset) => [preset.name, preset] as const))(
  'sends for the ticked preset "%s" what the panel sends after it was chosen',
  async (name, preset) => {
    await openPanel();
    await openList();
    await click([...document.querySelectorAll('[role="option"]')].find((option) => option.textContent === name));
    await click(exportButton());
    const [alone] = sent(Invokes.ExportImages);
    expect(alone).toBeTruthy();

    resetExportSessionSettings();
    await openPanel([preset.id]);
    await click(exportButton());
    const [{ versions, ...together }] = sent(Invokes.ExportImageVersions);
    expect(plain(versions)).toEqual([
      {
        name,
        outputFolderOrFile: alone.outputFolderOrFile,
        outputFormat: alone.outputFormat,
        exportSettings: plain(alone.exportSettings),
      },
    ]);
    const { paths, baseOriginFolders, currentEditPath, currentEditAdjustments } = alone;
    expect(together).toEqual({ paths, baseOriginFolders, currentEditPath, currentEditAdjustments });
  },
);

it('exports all ticked presets once, in the order of the list, with one question for a folder', async () => {
  await openPanel(['everything', 'deleted-preset', 'beside', instagram.id, 'old']);
  expect(exportButton()!.textContent).toContain('export.versions.each {"versions":4}');
  await click(exportButton());
  expect(mocks.open).toHaveBeenCalledOnce();
  expect(sent(Invokes.ExportImages)).toEqual([]);
  const [{ versions }] = sent(Invokes.ExportImageVersions);
  expect(
    versions.map((version: { name: string; outputFolderOrFile: string }) => [version.name, version.outputFolderOrFile]),
  ).toEqual([
    ['Instagram', '/Pictures/Instagram'],
    ['Saved years ago', '/exports'],
    ['Everything', '/exports'],
    ['Beside', 'originalFolderDummy'],
  ]);
  expect(mocks.state).toHaveBeenLastCalledWith(
    expect.objectContaining({ progress: { current: 0, total: 8, photos: 0 }, versions: 4, isOriginalFolder: true }),
  );
});

it('asks for no folder when each ticked preset has its own, and exports nothing when the question is cancelled', async () => {
  await openPanel(['beside', instagram.id]);
  await click(exportButton());
  expect(mocks.open).not.toHaveBeenCalled();
  expect(sent(Invokes.ExportImageVersions)).toHaveLength(1);

  mocks.open.mockResolvedValue(null);
  await openPanel(['old', 'upload', instagram.id]);
  await click(exportButton());
  expect(sent(Invokes.ExportImageVersions)).toHaveLength(1);
  // No folder was made for an export that never starts.
  expect(sent('immich_prepare_export')).toEqual([]);
  expect(sent('instagram_export_folder').filter((args) => args.create)).toHaveLength(1);
});

it('exports the other presets when the folder of one can not be used', async () => {
  const answer = mocks.invoke.getMockImplementation()!;
  mocks.invoke.mockImplementation((command: string) => {
    if (command === 'instagram_export_folder') return Promise.reject('Could not create export folder');
    if (command === 'immich_prepare_export') return Promise.reject(new Error('Not signed in'));
    return answer(command);
  });
  await openPanel(['old', 'upload', instagram.id]);
  await click(exportButton());
  const [{ versions }] = sent(Invokes.ExportImageVersions);
  expect(versions.map((version: { name: string; blocked?: string }) => [version.name, version.blocked])).toEqual([
    ['Instagram', 'Could not create export folder'],
    ['Saved years ago', undefined],
    ['Upload', 'Not signed in'],
  ]);
});

it('remembers the ticks, locks the settings below and frees them again', async () => {
  await openPanel();
  const qualityField = () => host.querySelector('input[type="range"]')!;
  expect(qualityField().matches(':disabled')).toBe(false);
  await openList();
  await click(tickBoxOf('HDR'));
  await click(tickBoxOf('Instagram'));
  expect(settings.tickedExportPresets).toEqual(['hdr', instagram.id]);
  expect(document.querySelector('[role="listbox"]')).not.toBeNull();
  expect(qualityField().matches(':disabled')).toBe(true);
  expect(host.querySelector('[data-ticked-export-presets]')!.textContent).toContain('HDR');

  await click(tickBoxOf('HDR'));
  expect(settings.tickedExportPresets).toEqual([instagram.id]);
  await click(host.querySelector(`[aria-label='export.versions.untick {"name":"Instagram"}']`));
  expect(settings.tickedExportPresets).toEqual([]);
  expect(qualityField().matches(':disabled')).toBe(false);
});

it('goes on with the arrow keys from the row of a tick box', async () => {
  await openPanel();
  await openList();
  const box = tickBoxOf('HDR')!;
  const names = [...document.querySelectorAll('[role="option"]')].map((option) => option.textContent);
  for (const [key, step] of [
    ['ArrowDown', 1],
    ['ArrowUp', -1],
  ] as const) {
    await act(async () => box.focus());
    await act(async () => void box.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true })));
    expect(document.activeElement?.textContent).toBe(names[names.indexOf('HDR') + step]);
  }
});

it('exports Instagram alone when it is asked for by its shortcut', async () => {
  await openPanel(['old', 'hdr']);
  await act(async () => useUIStore.setState({ instagramExportRequest: 5 }));
  expect(settings.tickedExportPresets).toEqual([]);
});

it('asks about the size limit once for all presets', async () => {
  const limited = {
    maxTextureDimension: 8192,
    clamped: [{ path: paths[0], actualWidth: 8192, actualHeight: 5464, requestedWidth: 9504, requestedHeight: 6336 }],
  };
  const invoke = mocks.invoke.getMockImplementation()!;
  mocks.invoke.mockImplementation((command: string) =>
    command === Invokes.CheckExportGpuLimit ? Promise.resolve(limited) : invoke(command),
  );
  mocks.confirm.mockResolvedValue(false);
  await openPanel(['old', 'hdr']);
  await click(exportButton());
  expect(mocks.confirm).toHaveBeenCalledOnce();
  expect(mocks.confirm.mock.calls[0][0]).toMatch(/^Saved years ago: [^]*HDR: /);
  expect(mocks.open).not.toHaveBeenCalled();
  expect(sent(Invokes.ExportImageVersions)).toEqual([]);
});

it.each([true, false])('can cancel while the editor save is pending, save succeeds = %s', async (succeeds) => {
  const save = Promise.withResolvers<void>();
  mocks.waitForSave.mockReturnValueOnce(save.promise);
  await openPanel([old.id, hdr.id]);
  await click(exportButton());
  expect(sent(Invokes.ExportImageVersions)).toEqual([]);
  await click(exportButton('cancelExport'));
  expect(sent(Invokes.CancelExport)).toEqual([]);
  expect(host.textContent).toContain('export.status.cancelled');
  await act(async () => {
    if (succeeds) save.resolve();
    else save.reject('save failed');
  });
  expect(sent(Invokes.ExportImageVersions)).toEqual([]);
  expect(host.textContent).toContain('export.status.cancelled');
  await click(exportButton('cancelled'));
  expect(sent(Invokes.ExportImageVersions)).toHaveLength(1);
  await click(exportButton('cancelExport'));
  expect(sent(Invokes.CancelExport)).toHaveLength(1);
});

it('can also stop an unticked export from Jobs before the save finishes', async () => {
  const save = Promise.withResolvers<void>();
  mocks.waitForSave.mockReturnValueOnce(save.promise);
  await openPanel();
  await click(exportButton());
  await act(cancelExport);
  expect(host.textContent).toContain('export.status.cancelled');
  await click(exportButton('cancelled'));
  expect(sent(Invokes.ExportImages)).toHaveLength(1);
  await act(async () => save.reject('earlier save failed'));
  expect(sent(Invokes.ExportImages)).toHaveLength(1);
  expect(exportButton('cancelExport')).toBeTruthy();
});

it('counts photos, not files, while it exports', async () => {
  const running = { status: Status.Exporting, versions: 2, progress: { current: 7, total: 20, photos: 3 } };
  await openPanel(['old', 'hdr'], { state: running });
  expect(host.textContent).toContain('export.versions.progress {"current":3,"total":10,"versions":2}');
  await openPanel(['old', 'hdr'], {
    photos: [paths[0]],
    state: { ...running, progress: { current: 1, total: 2, photos: 0 } },
  });
  expect(host.textContent).toContain('export.status.exportingProgress {"current":1,"total":2}');
});

it('names the preset and the photo of each version that failed', () => {
  const reason = 'No space left on device';
  const text = failedVersionsText(
    [
      { path: '/photos/a.ARW', preset: 'HDR', reason },
      { path: '/photos/b.ARW', preset: 'HDR', reason },
      { path: '/photos/b.ARW', preset: 'Instagram', reason: 'Failed to open /photos/b.ARW' },
    ],
    6,
  );
  expect(text.split('\n')).toEqual([
    'export.versions.failed {"failed":3,"total":6}',
    `HDR, a.ARW & b.ARW: ${reason}`,
    'Instagram, b.ARW: Failed to open b.ARW',
  ]);
});

it('does not wait for ever for built-in presets that could not be loaded', async () => {
  const answer = mocks.invoke.getMockImplementation()!;
  mocks.invoke.mockImplementation((command: string) =>
    command === Invokes.GetExportRecipes ? Promise.reject('no presets') : answer(command),
  );
  const logged = vi.spyOn(console, 'error').mockImplementation(() => undefined);
  await openPanel([old.id, instagram.id]);
  await click(exportButton());
  expect(sent(Invokes.ExportImageVersions)[0].versions).toMatchObject([{ name: old.name }]);
  logged.mockRestore();
});

// #1362, for the ticked presets too.
it('numbers the photos in the order shown, not in the order clicked', async () => {
  const library = useLibraryStore.getState();
  const shown = ['/photos/1.jpg', '/photos/2.jpg', '/photos/10.jpg'];
  useLibraryStore.setState({
    imageList: shown.map((path) => ({ path, modified: 0 }) as ImageFile),
    sortCriteria: { key: 'name', order: SortDirection.Ascending },
  });
  await openPanel([old.id, hdr.id], { photos: [shown[2], shown[0], shown[1]] });
  await click(exportButton());
  expect(sent(Invokes.ExportImageVersions)).toMatchObject([{ paths: shown }]);
  useLibraryStore.setState(library, true);
});
