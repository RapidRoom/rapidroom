import {
  flushCatalogWrites,
  loadPresetCatalog,
  saveCatalogPresets,
  setCatalogPresets,
  usePresetCatalog,
} from '../../store/usePresetCatalog';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import type { Preset } from '../../types/editor';
import { captureAdjustments } from '../adjustmentCapture';
import { ADJUSTMENT_GROUPS, CURVE_ADJUSTMENT_KEYS, type Adjustments } from '../adjustments';
import { sameAdjustmentValue } from '../editHistory';
import { withEyes } from './sectionEyes';
import { createResetAdjustmentsWithLensDefaults } from '../rawLensDefaults';

export const PRESET_EDIT_GROUPS = ['tone', 'color', 'curves', 'detail', 'effects', 'masks', 'geometry'] as const;
export type PresetEditGroup = (typeof PRESET_EDIT_GROUPS)[number];
const keysFor = (section: string) => ADJUSTMENT_GROUPS[section].flatMap(({ keys }) => keys);
const groupKeys: Record<PresetEditGroup, string[]> = {
  tone: keysFor('basic').filter((key) => !CURVE_ADJUSTMENT_KEYS.includes(key)),
  color: keysFor('color'),
  curves: CURVE_ADJUSTMENT_KEYS,
  detail: keysFor('details'),
  effects: keysFor('effects'),
  masks: keysFor('masks'),
  geometry: keysFor('geometry'),
};

export function capturePresetEditGroups(source: Adjustments, defaults: Adjustments) {
  // Match equivalent objects regardless of property order, while keeping the
  // shared capture rules for curve bundles and policy-dependent adjustments.
  const comparableDefaults = { ...defaults };
  for (const keys of Object.values(groupKeys)) {
    for (const key of keys) {
      if (sameAdjustmentValue(source[key], defaults[key])) comparableDefaults[key] = source[key];
    }
  }
  return new Map(
    PRESET_EDIT_GROUPS.flatMap((group) => {
      const patch = captureAdjustments(source, groupKeys[group], comparableDefaults);
      return Object.values(patch).some((value) => value !== undefined) ? [[group, patch] as const] : [];
    }),
  );
}

export function defaultPresetEditGroups(changes: ReturnType<typeof capturePresetEditGroups>): PresetEditGroup[] {
  return [...changes.keys()].filter((group) => group !== 'masks' && group !== 'geometry');
}

export async function preparePresetFromEdit() {
  const { selectedImage, adjustments } = useEditorStore.getState();
  const settings = useSettingsStore.getState().appSettings;
  if (!selectedImage?.isReady) throw new Error('Open a photo before saving a preset');
  const snapshot = structuredClone(adjustments);
  const isCurrent = () => {
    const current = useEditorStore.getState();
    return (
      current.selectedImage === selectedImage &&
      sameAdjustmentValue(current.adjustments, snapshot) &&
      useSettingsStore.getState().appSettings === settings
    );
  };
  const defaults = await createResetAdjustmentsWithLensDefaults(selectedImage);
  if (!isCurrent()) throw new Error('Active photo or edit changed');
  return { changes: capturePresetEditGroups(snapshot, defaults), isCurrent };
}

export interface PresetFromEditOptions {
  name: string;
  presetType: 'style' | 'tool';
  groups: PresetEditGroup[];
  folderId: string | null;
}

export function presetEditFolders(catalog: ReturnType<typeof usePresetCatalog.getState>['presets']) {
  return catalog.flatMap(({ folder }) => (folder?.id ? [{ id: folder.id, name: folder.name ?? '' }] : []));
}

export async function savePresetFromEdit(
  draft: Awaited<ReturnType<typeof preparePresetFromEdit>>,
  options: PresetFromEditOptions,
): Promise<Preset> {
  const name = options.name.trim();
  if (!name) throw new Error('A preset name is required');
  const groups = options.groups.filter((group) => draft.changes.has(group));
  if (!groups.length) throw new Error('Select at least one changed adjustment group');
  const patches = groups.map((group) => draft.changes.get(group)!);
  const activeTools = Object.assign({}, ...patches.map((patch) => patch.activeTools));
  const adjustments: Partial<Adjustments> = withEyes(Object.assign({}, ...patches), { activeTools });
  await loadPresetCatalog();
  if (!draft.isCurrent()) throw new Error('Active photo or edit changed');
  const { presets, loadError } = usePresetCatalog.getState();
  if (loadError) throw new Error(loadError);

  const preset: Preset = {
    id: crypto.randomUUID(),
    name,
    presetType: options.presetType,
    adjustments,
    includeMasks: groups.includes('masks'),
    includeCropTransform: groups.includes('geometry'),
  };
  const { folderId } = options;
  if (folderId && presets.filter(({ folder }) => folder?.id === folderId).length !== 1)
    throw new Error('The selected preset folder is no longer available');
  const updated = folderId
    ? presets.map((item) =>
        item.folder?.id === folderId
          ? { ...item, folder: { ...item.folder, children: [...item.folder.children, preset] } }
          : item,
      )
    : [...presets, { preset }];

  setCatalogPresets(updated);
  saveCatalogPresets(updated);
  try {
    await flushCatalogWrites();
  } catch (error) {
    const current = usePresetCatalog.getState().presets;
    if (current === updated) {
      setCatalogPresets(presets);
      // A prior catalog edit may have been coalesced into this failed write.
      saveCatalogPresets(presets);
    } else {
      const remaining = current
        .filter((item) => item.preset?.id !== preset.id)
        .map((item) =>
          item.folder?.children.some((child) => child.id === preset.id)
            ? {
                ...item,
                folder: { ...item.folder, children: item.folder.children.filter((child) => child.id !== preset.id) },
              }
            : item,
        );
      setCatalogPresets(remaining);
      saveCatalogPresets(remaining);
    }
    throw error;
  }
  return preset;
}
