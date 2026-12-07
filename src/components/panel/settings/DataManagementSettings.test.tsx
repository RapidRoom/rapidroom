// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import DataManagementSettings, { type DataConfirmRequest } from './DataManagementSettings';
import type { AppSettings } from '../../../types/settings';

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('../../../store/videoIntegration', () => ({ restoreAfterCacheClear: vi.fn() }));

const usage = {
  thumbnails: 0,
  aiDenoise: 0,
  aiUpscale: 0,
  aiMaps: 0,
  searchIndex: 2048,
  metadata: 0,
  immich: 0,
  immichProjects: 0,
  immichExports: 0,
  models: 0,
  logs: 0,
  videoProxies: 0,
  videoReversed: 0,
  videoAnalysis: 0,
  videoTimelapses: 0,
};

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
let container: HTMLDivElement | undefined;

afterEach(async () => {
  await act(async () => root?.unmount());
  container?.remove();
  root = undefined;
  container = undefined;
  mocks.invoke.mockReset();
});

it('shows the search index size and clears it after confirmation', async () => {
  mocks.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_storage_usage') return usage;
    if (command === 'get_log_file_path') return '/logs/rapidroom.log';
    return undefined;
  });
  const onRequestConfirm = vi.fn();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () =>
    root?.render(
      <DataManagementSettings
        appSettings={{} as AppSettings}
        rootPaths={[]}
        onLibraryRefresh={vi.fn()}
        onRequestConfirm={onRequestConfirm}
        onSettingsChange={vi.fn()}
      />,
    ),
  );

  const label = container.querySelector('[data-tooltip="settings.data.storage.searchIndexDesc"]');
  expect(label?.textContent).toBe('settings.data.storage.searchIndex');
  const row = label?.parentElement?.parentElement?.parentElement?.parentElement;
  expect(row?.textContent).toContain('2 export.bytes.kb');
  const clear = row?.querySelector<HTMLButtonElement>('button');
  expect(clear?.disabled).toBe(false);
  await act(async () => clear?.click());

  expect(onRequestConfirm).toHaveBeenCalledOnce();
  const request: DataConfirmRequest = onRequestConfirm.mock.calls[0][0];
  expect(request.title).toBe('settings.data.storage.searchIndex');
  expect(request.message).toBe('settings.data.modals.searchIndexMessage');
  expect(mocks.invoke).not.toHaveBeenCalledWith('clear_search_index');
  await act(async () => request.onConfirm());
  expect(mocks.invoke).toHaveBeenCalledWith('clear_search_index', undefined);
  expect(mocks.invoke.mock.calls.filter(([command]) => command === 'get_storage_usage')).toHaveLength(2);
});

async function renderPanel(storage: typeof usage, appSettings: AppSettings = {} as AppSettings) {
  mocks.invoke.mockImplementation(async (command: string) => {
    if (command === 'get_storage_usage') return storage;
    if (command === 'get_log_file_path') return '/logs/rapidroom.log';
    return undefined;
  });
  const onRequestConfirm = vi.fn();
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () =>
    root?.render(
      <DataManagementSettings
        appSettings={appSettings}
        rootPaths={[]}
        onLibraryRefresh={vi.fn()}
        onRequestConfirm={onRequestConfirm}
        onSettingsChange={vi.fn()}
      />,
    ),
  );
  return { container, onRequestConfirm };
}

const exportsLabel = '[data-tooltip="settings.data.storage.immichExportsDesc"]';

it('shows kept Immich exports with their size and clears them after confirmation', async () => {
  const { container, onRequestConfirm } = await renderPanel({ ...usage, immichExports: 3 * 1024 * 1024 });

  const label = container.querySelector(exportsLabel);
  expect(label?.textContent).toBe('settings.data.storage.immichExports');
  const row = label?.parentElement?.parentElement?.parentElement?.parentElement;
  expect(row?.textContent).toContain('3 export.bytes.mb');
  const clear = row?.querySelector<HTMLButtonElement>('button');
  expect(clear?.disabled).toBe(false);
  await act(async () => clear?.click());

  const request: DataConfirmRequest = onRequestConfirm.mock.calls[0][0];
  expect(request.title).toBe('settings.data.storage.immichExports');
  expect(request.message).toBe('settings.data.modals.immichExportsMessage');
  expect(mocks.invoke).not.toHaveBeenCalledWith('clear_immich_exports', undefined);
  await act(async () => request.onConfirm());
  expect(mocks.invoke).toHaveBeenCalledWith('clear_immich_exports', undefined);
});

it('hides the Immich exports row until Immich is set up or exports are kept', async () => {
  const { container } = await renderPanel(usage);
  expect(container.querySelector(exportsLabel)).toBeNull();

  await act(async () => root?.unmount());
  container.remove();
  const configured = await renderPanel(usage, { immich: { serverUrl: 'https://photos.example' } } as AppSettings);
  const row =
    configured.container.querySelector(exportsLabel)?.parentElement?.parentElement?.parentElement?.parentElement;
  expect(row).not.toBeNull();
  expect(row?.querySelector<HTMLButtonElement>('button')?.disabled).toBe(true);
});
