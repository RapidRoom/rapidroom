import { invoke } from '@tauri-apps/api/core';
import { confirm } from '@tauri-apps/plugin-dialog';
import type { TFunction } from 'i18next';
import { FileFormats, type ExportSettings } from '../../types/export';
import { Invokes } from '../../types/invokes';

export interface ExportClampedPhoto {
  path: string;
  requestedWidth: number;
  requestedHeight: number;
  actualWidth: number;
  actualHeight: number;
  maxTextureDimension: number;
}

export interface ExportClampPreflight {
  maxTextureDimension: number;
  clamped: ExportClampedPhoto[];
}

export function isExportClampPreflight(value: unknown): value is ExportClampPreflight {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as ExportClampPreflight).maxTextureDimension === 'number' &&
    Array.isArray((value as ExportClampPreflight).clamped)
  );
}

export function formatExportDimension(value: number, locale?: string): string {
  return value.toLocaleString(locale);
}

export function formatExportGpuLimitWarning(
  preflight: ExportClampPreflight,
  t: TFunction,
  totalPhotos = preflight.clamped.length,
  locale?: string,
): string | null {
  const { clamped, maxTextureDimension } = preflight;
  if (clamped.length === 0 || maxTextureDimension <= 0) return null;

  const first = clamped[0];
  const max = formatExportDimension(maxTextureDimension, locale);
  const width = formatExportDimension(first.actualWidth, locale);
  const height = formatExportDimension(first.actualHeight, locale);

  if (clamped.length === 1) {
    return totalPhotos > 1
      ? t('export.gpuLimit.singleInBatch', { max, width, height })
      : t('export.gpuLimit.single', { max, width, height });
  }

  const allSameActualSize = clamped.every(
    (item) => item.actualWidth === first.actualWidth && item.actualHeight === first.actualHeight,
  );
  if (allSameActualSize) {
    return t('export.gpuLimit.multipleSameSize', {
      photos: clamped.length,
      max,
      width,
      height,
    });
  }

  return t('export.gpuLimit.multipleMixedSize', {
    photos: clamped.length,
    max,
    width,
    height,
  });
}

export interface ConfirmExportGpuLimitParams {
  paths: string[];
  exportSettings: ExportSettings;
  outputFormat: string;
  currentEditPath: string | null;
  currentEditAdjustments: unknown;
  t: TFunction;
  locale?: string;
}

export async function confirmExportGpuLimit({
  paths,
  exportSettings,
  outputFormat,
  currentEditPath,
  currentEditAdjustments,
  t,
  locale,
}: ConfirmExportGpuLimitParams): Promise<boolean> {
  if (paths.length === 0 || outputFormat.toLowerCase() === FileFormats.Cube || exportSettings.instagram) {
    return true;
  }

  let preflight: unknown;
  try {
    preflight = await invoke(Invokes.CheckExportGpuLimit, {
      paths,
      exportSettings,
      outputFormat,
      currentEditPath,
      currentEditAdjustments,
    });
  } catch (error) {
    console.warn('Failed to check GPU export size limit:', error);
    return true;
  }

  if (!isExportClampPreflight(preflight)) return true;

  const message = formatExportGpuLimitWarning(preflight, t, paths.length, locale);
  if (!message) return true;

  return confirm(message, {
    title: t('export.gpuLimit.title'),
    kind: 'warning',
    okLabel: t('export.gpuLimit.continue'),
    cancelLabel: t('export.gpuLimit.cancel'),
  });
}
