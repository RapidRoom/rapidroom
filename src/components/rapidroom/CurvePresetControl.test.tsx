// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import type { Preset, SelectedImage } from '../../types/editor';
import { Theme } from '../../types/settings';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { saveCatalogPresets, usePresetCatalog } from '../../store/usePresetCatalog';
import { usePresetApplication } from '../../utils/presetApplication';
import { debouncedSave, debouncedSetHistory } from '../../hooks/useEditorActions';
import { mockCommand } from '../../test/tauriMock';
import CurvePresetControl from './CurvePresetControl';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const editorInitial = useEditorStore.getState();
const settingsInitial = useSettingsStore.getState();
const image: SelectedImage = {
  path: '/photo.raw',
  width: 6000,
  height: 4000,
  isRaw: true,
  exif: {},
  isReady: true,
  thumbnailUrl: '',
};
const curve = (middle: number) => ({
  ...INITIAL_ADJUSTMENTS.curves,
  luma: [
    { x: 0, y: 0 },
    { x: 128, y: middle },
    { x: 255, y: 255 },
  ],
});
let container: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  useEditorStore.setState(editorInitial, true);
  useSettingsStore.setState(settingsInitial, true);
  useSettingsStore.setState({ appSettings: { theme: Theme.Dark, lastRootPath: null } });
  usePresetApplication.setState({ application: null });
  useEditorStore.setState({
    selectedImage: image,
    adjustments: { ...INITIAL_ADJUSTMENTS, exposure: 2, curves: curve(120) },
  });
  usePresetCatalog.setState({ presets: [], isLoading: false, loaded: true });
  mockCommand('save_applied_preset', () => undefined);
  mockCommand('save_presets', () => undefined);
  mockCommand('get_default_raw_lens_adjustments', () => ({}));

  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => root.render(<Harness />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  debouncedSetHistory.cancel();
  debouncedSave.cancel();
  saveCatalogPresets.cancel();
  useEditorStore.setState(editorInitial, true);
  useSettingsStore.setState(settingsInitial, true);
  usePresetApplication.setState({ application: null });
  vi.restoreAllMocks();
});

async function click(element: Element) {
  await act(async () => {
    element.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  });
}

async function enterName(input: HTMLInputElement, name: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, name);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

async function choosePreset(name: string) {
  await click(container.querySelector('button[aria-haspopup="listbox"]')!);
  const option = [...document.body.querySelectorAll('[role="option"]')].find((item) => item.textContent === name)!;
  await click(option);
}

it.each([false, true])(
  'applies only saved curves and renames or deletes the selected preset (nested=%s)',
  async (nested) => {
    const savedCurve: Preset = {
      id: 'signature',
      name: 'Signature',
      presetType: 'tool',
      curvePreset: true,
      adjustments: { curves: curve(170), curveMode: 'point' },
    };
    const curveItem = nested
      ? { folder: { id: 'curves', name: 'Curves', children: [savedCurve] } }
      : { preset: savedCurve };
    usePresetCatalog.setState({
      presets: [
        curveItem,
        { preset: { id: 'exposure', name: 'Exposure look', presetType: 'tool', adjustments: { exposure: 3 } } },
      ],
    });
    const crop = useEditorStore.getState().adjustments.crop;
    await act(async () => root.render(<Harness />));

    await click(container.querySelector('button[aria-haspopup="listbox"]')!);
    const options = [...document.body.querySelectorAll('[role="option"]')];
    expect(options.map((option) => option.textContent)).toEqual(['Signature']);
    await click(options[0]);
    expect(useEditorStore.getState().adjustments.curves).toEqual(curve(170));
    expect(useEditorStore.getState().adjustments.exposure).toBe(2);
    expect(useEditorStore.getState().adjustments.crop).toBe(crop);

    await click(container.querySelector('button[aria-label="adjustments.curves.presets.rename"]')!);
    const renameDialog = document.body.querySelector('[role="dialog"]')!;
    await enterName(renameDialog.querySelector('input')!, 'Renamed curve');
    const renameButton = [...renameDialog.querySelectorAll('button')].find(
      (button) => button.textContent === 'adjustments.curves.presets.rename',
    )!;
    await click(renameButton);
    const renamed = usePresetCatalog.getState().presets[0];
    expect(nested ? renamed.folder?.children[0].name : renamed.preset?.name).toBe('Renamed curve');

    await click(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')!);
    const remaining = usePresetCatalog.getState().presets;
    expect(remaining).toHaveLength(nested ? 2 : 1);
    if (nested) expect(remaining[0].folder?.children).toHaveLength(0);
    expect(remaining.at(-1)?.preset?.id).toBe('exposure');
  },
);

function Harness() {
  const adjustments = useEditorStore((state) => state.adjustments);
  return (
    <CurvePresetControl
      adjustments={adjustments}
      setAdjustments={(update) =>
        useEditorStore.setState({ adjustments: update(useEditorStore.getState().adjustments) })
      }
    />
  );
}

it('saves the current curve set through the preset catalog', async () => {
  await act(async () => {
    usePresetCatalog.setState({
      presets: [
        { preset: { id: 'existing', name: 'Existing curve', curvePreset: true, adjustments: { curves: curve(120) } } },
      ],
    });
  });
  await click(container.querySelector('button[aria-label="adjustments.curves.presets.save"]')!);
  const dialog = await vi.waitFor(() => {
    const element = document.body.querySelector('[role="dialog"]');
    expect(element).not.toBeNull();
    return element!;
  });
  await enterName(dialog.querySelector('input')!, 'My curve');
  const saveButton = [...dialog.querySelectorAll('button')].find(
    (button) => button.textContent === 'adjustments.curves.presets.save',
  )!;
  await click(saveButton);
  await vi.waitFor(() => expect(usePresetCatalog.getState().presets).toHaveLength(2));
  const preset = usePresetCatalog.getState().presets[1].preset!;
  expect(container.querySelector('button[aria-haspopup="listbox"]')!.textContent).toContain('My curve');
  expect(preset).toMatchObject({ name: 'My curve', presetType: 'tool', curvePreset: true });
  expect(preset.adjustments).toEqual({
    activeTools: { curves: true },
    curves: curve(120),
    pointCurves: INITIAL_ADJUSTMENTS.pointCurves,
    parametricCurve: INITIAL_ADJUSTMENTS.parametricCurve,
    curveMode: 'point',
    nestedLookCurves: [],
    importedLightroomCurves: false,
  });
});

it('refuses a default curve before opening the save dialog and clears dropdown trigger margin', async () => {
  const info = vi.spyOn(toast, 'info').mockImplementation(() => '');
  await act(async () => {
    useEditorStore.setState({ adjustments: { ...INITIAL_ADJUSTMENTS } });
  });
  const trigger = container.querySelector('button[aria-haspopup="listbox"]')!;
  expect(trigger.className).toContain('mr-0!');
  expect(trigger.parentElement?.className).toContain('flex-1');

  await click(container.querySelector('button[aria-label="adjustments.curves.presets.save"]')!);
  await vi.waitFor(() => expect(info).toHaveBeenCalledWith('adjustments.curves.presets.empty'));
  expect(document.body.querySelector('[role="dialog"]')).toBeNull();
});

it('applies a point preset over a parametric target without retaining the target curve state', async () => {
  const pointCurves = curve(170);
  const savedCurve: Preset = {
    id: 'point',
    name: 'Point look',
    presetType: 'tool',
    curvePreset: true,
    adjustments: {
      curves: pointCurves,
      pointCurves,
      parametricCurve: INITIAL_ADJUSTMENTS.parametricCurve,
      curveMode: 'point',
    },
  };
  usePresetCatalog.setState({ presets: [{ preset: savedCurve }] });
  await act(async () =>
    useEditorStore.setState({
      adjustments: {
        ...INITIAL_ADJUSTMENTS,
        exposure: 2,
        curveMode: 'parametric',
        curves: curve(90),
        pointCurves: curve(80),
        parametricCurve: {
          ...INITIAL_ADJUSTMENTS.parametricCurve!,
          luma: { ...INITIAL_ADJUSTMENTS.parametricCurve!.luma, highlights: 65 },
        },
      },
    }),
  );

  await choosePreset('Point look');
  expect(useEditorStore.getState().adjustments).toMatchObject({
    exposure: 2,
    curveMode: 'point',
    curves: pointCurves,
    pointCurves,
    parametricCurve: INITIAL_ADJUSTMENTS.parametricCurve,
  });
});

it('clears the selected name after a curve edit but not an unrelated adjustment', async () => {
  const appliedCurve = curve(170);
  const savedCurve: Preset = {
    id: 'signature',
    name: 'Signature',
    presetType: 'tool',
    curvePreset: true,
    adjustments: {
      curves: {
        red: appliedCurve.red,
        luma: appliedCurve.luma,
        green: appliedCurve.green,
        blue: appliedCurve.blue,
      },
      curveMode: 'point',
    },
  };
  usePresetCatalog.setState({ presets: [{ preset: savedCurve }] });
  await choosePreset('Signature');
  const dropdown = container.querySelector('button[aria-haspopup="listbox"]')!;
  expect(dropdown.textContent).toContain('Signature');

  await act(async () =>
    useEditorStore.setState({ adjustments: { ...useEditorStore.getState().adjustments, exposure: 4 } }),
  );
  expect(dropdown.textContent).toContain('Signature');

  await act(async () =>
    useEditorStore.setState({ adjustments: { ...useEditorStore.getState().adjustments, curves: curve(120) } }),
  );
  expect(dropdown.textContent).toContain('adjustments.curves.presets.select');
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.rename"]')).toBeNull();
});

it('restores the selected preset and actions after undo and redo to its curve', async () => {
  const savedCurve: Preset = {
    id: 'signature',
    name: 'Signature',
    presetType: 'tool',
    curvePreset: true,
    adjustments: { curves: curve(170), curveMode: 'point' },
  };
  await act(async () => {
    usePresetCatalog.setState({ presets: [{ preset: savedCurve }] });
    useEditorStore.getState().resetHistory(useEditorStore.getState().adjustments);
  });
  await choosePreset('Signature');
  const applied = useEditorStore.getState().adjustments;
  await act(async () => {
    useEditorStore.getState().pushHistory(applied);
    const edited = { ...applied, curves: curve(90) };
    useEditorStore.setState({ adjustments: edited });
    useEditorStore.getState().pushHistory(edited);
  });
  const dropdown = container.querySelector('button[aria-haspopup="listbox"]')!;
  expect(dropdown.textContent).toContain('adjustments.curves.presets.select');
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.rename"]')).toBeNull();
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')).toBeNull();

  await act(async () => useEditorStore.getState().undo());
  await act(async () => useEditorStore.getState().undo());
  await act(async () => useEditorStore.getState().redo());
  expect(useEditorStore.getState().adjustments.curves).toEqual(savedCurve.adjustments.curves);
  expect(dropdown.textContent).toContain('Signature');
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.rename"]')).not.toBeNull();
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')).not.toBeNull();
});

it('prefers the applied identical preset and falls back after deletion, excluding empty curves', async () => {
  const first: Preset = {
    id: 'first',
    name: 'First curve',
    curvePreset: true,
    presetType: 'tool',
    adjustments: { curves: curve(120) },
  };
  const second = { ...first, id: 'second', name: 'Second curve' };
  await act(async () => {
    usePresetCatalog.setState({
      presets: [
        { preset: { ...first, id: 'empty', name: 'Empty curve', adjustments: {} } },
        { preset: first },
        { preset: second },
      ],
    });
  });
  const dropdown = container.querySelector('button[aria-haspopup="listbox"]')!;
  expect(dropdown.textContent).toContain('First curve');
  await choosePreset('Second curve');
  expect(dropdown.textContent).toContain('Second curve');
  const applied = useEditorStore.getState().adjustments;
  await act(async () => useEditorStore.setState({ adjustments: { ...applied, curves: curve(90) } }));
  expect(dropdown.textContent).toContain('adjustments.curves.presets.select');
  await act(async () => useEditorStore.setState({ adjustments: applied }));
  expect(dropdown.textContent).toContain('Second curve');

  await click(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')!);
  expect(dropdown.textContent).toContain('First curve');
  await click(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')!);
  expect(dropdown.textContent).toContain('adjustments.curves.presets.select');
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.rename"]')).toBeNull();
  expect(container.querySelector('button[aria-label="adjustments.curves.presets.delete"]')).toBeNull();
});
