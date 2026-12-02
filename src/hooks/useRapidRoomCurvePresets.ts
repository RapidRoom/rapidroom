import type { MutableRefObject } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import type { Preset } from '../types/editor';
import { COPYABLE_ADJUSTMENT_KEYS, CURVE_ADJUSTMENT_KEYS, type Adjustments } from '../utils/adjustments';
import type { UserPreset } from './usePresets';

export type CaptureCurrentFn = (
  includeMasks: boolean,
  includeCropTransform: boolean,
  tool: boolean,
  includedKeys?: string[],
) => Promise<{ adjustments: Partial<Adjustments>; isCurrent: () => boolean } | null>;

export function curvePresetOverwriteKeys(preset: Preset): string[] {
  return preset.curvePreset ? CURVE_ADJUSTMENT_KEYS : COPYABLE_ADJUSTMENT_KEYS;
}

export function useRapidRoomCurvePresets(
  captureCurrent: CaptureCurrentFn,
  presetsRef: MutableRefObject<UserPreset[]>,
  setPresets: (presets: UserPreset[]) => void,
  savePresetsToBackend: (presets: UserPreset[]) => void,
) {
  const { t } = useTranslation();

  const rejectEmptyCurveCapture = (adjustments: Partial<Adjustments>) => {
    if (Object.keys(adjustments).length > 0) return false;
    toast.info(t('adjustments.curves.presets.empty'));
    return true;
  };

  const hasCurveChanges = async () => {
    const capture = await captureCurrent(false, false, true, CURVE_ADJUSTMENT_KEYS);
    if (!capture?.isCurrent()) return false;
    return !rejectEmptyCurveCapture(capture.adjustments);
  };

  const addCurvePreset = async (name: string) => {
    const capture = await captureCurrent(false, false, true, CURVE_ADJUSTMENT_KEYS);
    if (!capture?.isCurrent() || rejectEmptyCurveCapture(capture.adjustments)) return null;
    const newPresetData: Preset = {
      adjustments: capture.adjustments,
      id: crypto.randomUUID(),
      name,
      includeMasks: false,
      includeCropTransform: false,
      presetType: 'tool',
      curvePreset: true,
    };
    const updatedPresets = [...presetsRef.current, { preset: newPresetData }];
    setPresets(updatedPresets);
    savePresetsToBackend(updatedPresets);
    return newPresetData;
  };

  const isEmptyCurveOverwrite = (preset: Preset, adjustments: Partial<Adjustments>) =>
    Boolean(preset.curvePreset) && rejectEmptyCurveCapture(adjustments);

  return { addCurvePreset, hasCurveChanges, isEmptyCurveOverwrite };
}
