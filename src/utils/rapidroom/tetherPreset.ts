import { invoke } from '@tauri-apps/api/core';
import type { Preset } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { isRawPath } from '../../store/useVideoStore';
import { forPhoto } from './lightroomNumbers';
import { withEyes } from './sectionEyes';
import { sendBatchEdit, startBatchEdit } from './batchEdits';
import { presetUnavailableReason } from './presetLeftOut';

/** Why the preset isn't for this capture. The camera is only read for a preset made for one. */
export const tetherPresetUnavailable = async (path: string, preset: Preset) => {
  if (!preset.cameraModelRestriction || preset.unavailableReason) return presetUnavailableReason(preset);
  const exif = await invoke<Record<string, Record<string, string>> | null>(Invokes.ReadExifForPaths, { paths: [path] });
  return presetUnavailableReason(preset, exif?.[path]);
};

// #948: the automatic preset of a tethered capture is one Library undo step, named after the preset.
export const applyTetherPreset = (path: string, preset: Preset, historyTitle: string) => {
  const edit = startBatchEdit('edit', [path], false);
  // The batch helpers only know their own labels.
  if (edit) Object.defineProperty(edit.change, 'label', { value: preset.name });
  const sent = sendBatchEdit(
    edit,
    [path],
    (batch) =>
      invoke<{ failed?: Array<{ path: string; error: string }> } | undefined>(Invokes.ApplyAdjustmentsToPaths, {
        ...batch,
        adjustments: withEyes(forPhoto(preset.adjustments, { path, isRaw: isRawPath(path) })),
        historyKind: 'preset',
        historyLabel: preset.name,
        historyTitle,
      }),
    true,
  );
  // Nothing waits for this: a failed apply forgets the step, and the next shot needn't wait.
  void edit?.finish(sent);
  return sent;
};
