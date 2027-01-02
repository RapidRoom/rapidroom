// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { useEditorStore } from '../../../store/useEditorStore';
import { usePresetCatalog } from '../../../store/usePresetCatalog';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { invoke, mockCommand } from '../../../test/tauriMock';
import type { SelectedImage } from '../../../types/editor';
import { INITIAL_ADJUSTMENTS, INITIAL_MASK_CONTAINER, normalizeLoadedAdjustments } from '../../../utils/adjustments';
import { Invokes } from '../../../types/invokes';
import CreatePresetFromEditModal from './CreatePresetFromEditModal';
import PresetsPanel from './PresetsPanel';

vi.mock('../../../context/ContextMenuContext', () => ({ useContextMenu: () => ({ showContextMenu: vi.fn() }) }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it('opens from the panel with changed groups ticked and saves a sparse Style in the chosen folder', async () => {
  const editor = useEditorStore.getState();
  const catalog = usePresetCatalog.getState();
  const folder = { folder: { id: 'portraits', name: 'Portraits', children: [] } };
  const defaults = normalizeLoadedAdjustments({ ...INITIAL_ADJUSTMENTS, saturation: 18 });
  const image: SelectedImage = {
    path: '/portrait.jpg',
    isReady: true,
    isRaw: false,
    exif: {},
    width: 1200,
    height: 800,
    thumbnailUrl: '',
  };
  mockCommand(Invokes.GetDefaultAdjustments, () => ({ adjustments: defaults, camera: null, source: 'factory' }));
  mockCommand('save_presets', () => undefined);
  useEditorStore.setState({
    selectedImage: image,
    adjustments: {
      ...defaults,
      contrast: 17,
      brightness: 23,
      crop: { x: 10, y: 10, width: 50, height: 50, unit: '%' },
      masks: [{ ...INITIAL_MASK_CONTAINER, id: 'mask' }],
    },
  });
  usePresetCatalog.setState({ presets: [folder], loaded: true, isLoading: false, loadError: null });
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  try {
    await act(async () => root.render(<PresetsPanel onNavigateToCommunity={() => {}} />));
    await act(async () =>
      container.querySelector<HTMLButtonElement>('[aria-label="editor.presets.tooltips.saveNew"]')!.click(),
    );
    const dialog = container.querySelector('[role="dialog"]')!;
    const checkbox = (label: string) =>
      [...dialog.querySelectorAll('label')].find((item) => item.textContent === label)!.querySelector('input')!;
    expect(checkbox('modals.copyPaste.groups.tone').checked).toBe(true);
    expect(checkbox('editor.adjustments.sections.color').checked).toBe(false);
    for (const label of ['modals.copyPaste.groups.masks', 'modals.createPresetFromEdit.geometry']) {
      expect(checkbox(label).checked).toBe(false);
      expect(checkbox(label).disabled).toBe(false);
    }

    const name = dialog.querySelector<HTMLInputElement>('input[aria-label]')!;
    const folders = dialog.querySelector('select')!;
    expect([...folders.options].map((option) => option.value)).toEqual(['', 'portraits']);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(name, ' Portrait light ');
      name.dispatchEvent(new Event('input', { bubbles: true }));
      folders.value = 'portraits';
      folders.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await act(async () => dialog.querySelector<HTMLButtonElement>('button[type="submit"]')!.click());
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(invoke).toHaveBeenCalledWith('save_presets', {
      presets: [
        {
          folder: {
            ...folder.folder,
            children: [
              {
                id: expect.any(String),
                name: 'Portrait light',
                presetType: 'style',
                includeMasks: false,
                includeCropTransform: false,
                adjustments: { contrast: 17, brightness: 23, activeTools: { basic: true } },
              },
            ],
          },
        },
      ],
    });
  } finally {
    await act(async () => root.unmount());
    container.remove();
    useEditorStore.setState(editor, true);
    usePresetCatalog.setState(catalog, true);
  }
});

it('prepares a fresh draft after a stale save so the retry succeeds', async () => {
  const editor = useEditorStore.getState();
  const catalog = usePresetCatalog.getState();
  const settings = useSettingsStore.getState();
  const defaults = normalizeLoadedAdjustments(INITIAL_ADJUSTMENTS);
  const image: SelectedImage = {
    path: '/retry.jpg',
    isReady: true,
    isRaw: false,
    exif: {},
    width: 1200,
    height: 800,
    thumbnailUrl: '',
  };
  mockCommand(Invokes.GetDefaultAdjustments, () => ({ adjustments: defaults, camera: null, source: 'factory' }));
  mockCommand('save_presets', () => undefined);
  useEditorStore.setState({ selectedImage: image, adjustments: { ...defaults, contrast: 9 } });
  usePresetCatalog.setState({ presets: [], loaded: true, isLoading: false, loadError: null });
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  try {
    await act(async () => root.render(<CreatePresetFromEditModal onClose={() => root.render(<></>)} />));
    const name = container.querySelector<HTMLInputElement>('input[aria-label]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(name, 'Retry');
      name.dispatchEvent(new Event('input', { bubbles: true }));
    });
    // An unrelated settings write (e.g. a layout change) makes the prepared draft stale.
    useSettingsStore.setState({ appSettings: { ...(settings.appSettings ?? {}) } as never });
    const submit = () => container.querySelector<HTMLButtonElement>('button[type="submit"]')!.click();
    await act(async () => submit());
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(usePresetCatalog.getState().presets).toEqual([]);

    await act(async () => submit());
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(usePresetCatalog.getState().presets).toMatchObject([
      { preset: { name: 'Retry', adjustments: { contrast: 9 } } },
    ]);
  } finally {
    await act(async () => root.unmount());
    container.remove();
    useEditorStore.setState(editor, true);
    usePresetCatalog.setState(catalog, true);
    useSettingsStore.setState(settings, true);
  }
});
