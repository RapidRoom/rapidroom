import { applyBatchStyle } from '../../components/rapidroom/presets/BatchStyleDialog';
import { useEditorStore } from '../../store/useEditorStore';
import type { Preset } from '../../types/editor';
import { loadAppliedPreset, waitForAppliedPresetWrites } from '../appliedPreset';
import { normalizeLoadedAdjustments, INITIAL_ADJUSTMENTS, PasteMode, type Adjustments } from '../adjustments';
import { readSavedPhoto } from '../editorAutosave';
import { readFollowed } from '../photoWriteQueue';
import { presetCatalogSelector, resolveMcpPreset, type PresetSelector } from '../mcpPresets';
import { activeStyleStack } from '../presetApplication';
import { startBatchEdit } from './batchEdits';
import { readStylePhoto } from './batchStyles';
import { APPLIED_STYLES, pasteStyles, stylesToPaste } from './pasteStyles';

export interface McpStyleOptions extends PresetSelector {
  sourceImagePath?: string;
  skipFull?: boolean;
}

const openPath = () => {
  const { selectedImage } = useEditorStore.getState();
  return selectedImage?.isReady ? selectedImage.path : null;
};

async function readStack(path: string) {
  if (openPath() === path) {
    await loadAppliedPreset(path);
    if (openPath() === path) return activeStyleStack();
  }
  return readFollowed(path, async (now) => {
    await waitForAppliedPresetWrites(now);
    const { before } = await readSavedPhoto(now, () =>
      readStylePhoto(now, { needsSize: false, needsCamera: false, needsWhiteBalance: false }),
    );
    return before.stack;
  });
}

/** The Styles on any photo, without their settings. */
export async function listMcpStyles(path: string) {
  const entries = (await readStack(path))?.entries ?? [];
  return Promise.all(
    entries.map(async (entry, index) => ({
      presetId: await presetCatalogSelector('preset', entry.presetId),
      name: entry.name,
      amount: entry.amount,
      position: index + 1,
      bakedIn: !!entry.bakedIn,
      amountAdjustable: !entry.bakedIn,
    })),
  );
}

/** A Style of the open photo as the list holds it: it can be changed or deleted in the catalog by now. */
export async function appliedMcpStyle(presetId: string | undefined): Promise<Preset> {
  for (const entry of activeStyleStack()?.entries ?? []) {
    if ((await presetCatalogSelector('preset', entry.presetId)) !== presetId) continue;
    const { name, adjustments } = entry;
    return { id: entry.presetId, name, adjustments, presetType: 'style' };
  }
  throw new Error('Style is not applied; read list_applied_styles first');
}

const summary = (succeeded: string[], failed: { path: string; error: string }[]) => ({
  count: succeeded.length,
  failed: failed.map(({ path, error }) => ({ imagePath: path, error })),
});

export async function applyMcpStyleToImages(paths: string[], options: McpStyleOptions) {
  const { preset, id, groupId } = await resolveMcpPreset(options);
  if (preset.presetType === 'tool') throw new Error('Only Styles can be applied to several photos');
  const amount = options.amount ?? 100;
  let full = 0;
  const { result } = await applyBatchStyle(paths, preset, {
    amount,
    signal: new AbortController().signal,
    progress: () => {},
    confirm: async (_kind, count) => {
      full = count;
      return !!options.skipFull;
    },
  });
  if (result.canceled)
    throw new Error(
      `${full} of the photos already have 3 Styles; nothing was changed. Pass skipFull to leave them out`,
    );
  return {
    ...summary(result.succeeded, result.failed),
    skipped: result.skipped,
    appliedPreset: { id, name: preset.name, groupId, amount },
  };
}

export async function copyMcpStyles(
  sourceImagePath: string,
  paths: string[],
  apply: (next: Adjustments, label: string) => void,
) {
  const stack = await readStack(sourceImagePath);
  const defaults = normalizeLoadedAdjustments(INITIAL_ADJUSTMENTS);
  const change = stylesToPaste(stack, {}, defaults, PasteMode.Merge, [APPLIED_STYLES]);
  if (!change) throw new Error('The source photo has no Styles that can be copied');
  const open = openPath();
  const edit = startBatchEdit('paste', paths);
  const work = pasteStyles(paths, open && paths.includes(open) ? open : null, change, edit, (next) =>
    apply(next, 'AI: Paste Styles'),
  );
  void edit?.finish(work);
  const { succeeded, failed } = await work;
  return { sourceImagePath, styleCount: change.entries.length, ...summary(succeeded, failed) };
}
