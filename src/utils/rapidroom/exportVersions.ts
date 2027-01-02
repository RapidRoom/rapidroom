import i18n from 'i18next';
import {
  ConflictAction,
  DEFAULT_EXPORT_DPI,
  DEFAULT_HDR_HEADROOM,
  ExportColorSpace,
  FILE_FORMATS,
  FileFormats,
  MAX_EXPORT_DPI,
  sanitizeFilenameTemplate,
  type ExportPreset,
  type ExportSettings,
  type InstagramFrame,
  BorderBasis,
} from '../../types/export';
import { watermarkExportSettings, watermarkFromPreset } from '../watermark';
import { nameList } from './nameList';
import { shortReason, type UnsavedPhoto } from './unsavedPhotos';

/** One of several presets that an export writes for each photo (#1229). */
export interface ExportVersion {
  name: string;
  outputFolderOrFile: string;
  exportSettings: ExportSettings;
  outputFormat: string;
  /** Why none of its files can be written, such as a folder on a drive that is away. */
  blocked?: string;
}

export enum VersionDestination {
  Asked = 'asked',
  Immich = 'immich',
  Instagram = 'instagram',
  Original = 'original',
}

export const versionDestination = (preset: ExportPreset, canExportToImmich: boolean): VersionDestination => {
  if (preset.instagramRatio) return VersionDestination.Instagram;
  if (preset.destinationType === 'originalFolder') return VersionDestination.Original;
  if (preset.destinationType === 'immich' && canExportToImmich) return VersionDestination.Immich;
  return VersionDestination.Asked;
};

const versionFormat = (preset: ExportPreset) =>
  (FILE_FORMATS.find((format) => format.id === preset.fileFormat) ?? FILE_FORMATS[0]).extensions[0];

/**
 * What the export panel sends after this preset was chosen in it. The panel builds that from its
 * controls, so a new control needs its line here too; ExportPanel.versions.test.tsx compares both.
 */
const presetExportSettings = (
  preset: ExportPreset,
  destination: VersionDestination,
  framesByPath: Record<string, InstagramFrame> = {},
): ExportSettings => {
  const isImmich = destination === VersionDestination.Immich;
  const isOriginalFolder = destination === VersionDestination.Original;
  const { dpi } = preset;
  const isDpiValid = typeof dpi === 'number' && Number.isInteger(dpi) && dpi > 0 && dpi <= MAX_EXPORT_DPI;
  return {
    filenameTemplate: sanitizeFilenameTemplate(preset.filenameTemplate),
    jpegQuality: preset.jpegQuality,
    tiffBitDepth: preset.tiffBitDepth ?? 16,
    jxlBitDepth: preset.jxlBitDepth ?? 8,
    colorSpace: preset.colorSpace ?? ExportColorSpace.Srgb,
    hdr: preset.hdr ?? false,
    hdrHeadroom: preset.hdrHeadroom ?? DEFAULT_HDR_HEADROOM,
    keepMetadata: preset.keepMetadata,
    preserveTimestamps: preset.preserveTimestamps ?? false,
    preserveFolders: !isImmich && (preset.preserveFolders ?? false),
    destinationType: isImmich ? 'immich' : isOriginalFolder ? 'originalFolder' : 'customFolder',
    subfolder: destination === VersionDestination.Instagram ? '' : preset.subfolder || '',
    onConflict: isImmich ? ConflictAction.CreateUnique : (preset.onConflict ?? ConflictAction.CreateUnique),
    resize: preset.enableResize
      ? { mode: preset.resizeMode, value: preset.resizeValue, dontEnlarge: preset.dontEnlarge }
      : null,
    border: preset.enableBorder
      ? {
          basis: (preset.borderBasis as BorderBasis | undefined) ?? BorderBasis.LongEdge,
          horizontalPercent: preset.borderHorizontalPercent ?? 2,
          verticalPercent: preset.borderVerticalPercent ?? 2,
          color: preset.borderColor ?? '#ffffff',
        }
      : null,
    pad: preset.enablePad
      ? {
          ratioWidth: preset.padRatioWidth ?? 1,
          ratioHeight: preset.padRatioHeight ?? 1,
          color: preset.padColor ?? '#ffffff',
        }
      : null,
    stripGps: preset.stripGps,
    stripPrivateMetadata: preset.stripPrivateMetadata ?? false,
    exportMasks: !isImmich && (preset.exportMasks ?? false),
    exportOriginal:
      !isImmich && preset.exportOriginal
        ? { crop: preset.originalCrop ?? true, keepExposure: preset.originalKeepExposure ?? false }
        : null,
    watermark: watermarkExportSettings(watermarkFromPreset(preset)),
    instagram: preset.instagramRatio ? { ratio: preset.instagramRatio, framesByPath } : null,
    dpi: [FileFormats.Jpeg, FileFormats.Png, FileFormats.Tiff].includes(preset.fileFormat as FileFormats)
      ? isDpiValid
        ? dpi
        : DEFAULT_EXPORT_DPI
      : undefined,
    outputSharpening: preset.outputSharpening ?? null,
    printProfile: null,
  };
};

interface VersionQuestions {
  askFolder: () => Promise<string | null>;
  /** Asked before any folder is chosen or made. */
  confirm: (versions: ExportVersion[]) => Promise<boolean>;
  immichFolder: () => Promise<string>;
  instagramFolder: () => Promise<string>;
}

/**
 * The versions of an export with their folders, or null when a question was cancelled. Presets
 * without a folder of their own share one question.
 */
export const prepareVersions = async (
  presets: ExportPreset[],
  canExportToImmich: boolean,
  framesOf: (preset: ExportPreset) => Record<string, InstagramFrame>,
  questions: VersionQuestions,
): Promise<{ versions: ExportVersion[]; askedFolder: string | null } | null> => {
  const destinations = presets.map((preset) => versionDestination(preset, canExportToImmich));
  const versions = presets.map((preset, index) => ({
    name: preset.name,
    outputFolderOrFile: 'originalFolderDummy',
    exportSettings: presetExportSettings(preset, destinations[index], framesOf(preset)),
    outputFormat: versionFormat(preset),
  }));
  if (!(await questions.confirm(versions))) return null;

  const isUsed = (destination: VersionDestination) => destinations.includes(destination);
  const askedFolder = isUsed(VersionDestination.Asked) ? await questions.askFolder() : null;
  if (isUsed(VersionDestination.Asked) && !askedFolder) return null;
  const folders: Partial<Record<VersionDestination, string | null>> = { [VersionDestination.Asked]: askedFolder };
  const blocked: Partial<Record<VersionDestination, string>> = {};
  const findFolder = async (destination: VersionDestination, find: () => Promise<string>) => {
    if (!isUsed(destination)) return;
    try {
      folders[destination] = await find();
    } catch (error) {
      // The other presets don't need this folder.
      blocked[destination] = error instanceof Error ? error.message : String(error);
    }
  };
  await findFolder(VersionDestination.Instagram, questions.instagramFolder);
  // Last: its folder is only removed by the export itself.
  await findFolder(VersionDestination.Immich, questions.immichFolder);
  return {
    askedFolder,
    versions: versions.map((version, index) => ({
      ...version,
      outputFolderOrFile: folders[destinations[index]] ?? version.outputFolderOrFile,
      blocked: blocked[destinations[index]],
    })),
  };
};

export interface FailedVersion extends UnsavedPhoto {
  preset: string;
}

/** Which versions of which photos were not written: one line for each preset. */
export const failedVersionsText = (failed: FailedVersion[], total: number) => {
  const presets = [...new Set(failed.map(({ preset }) => preset))];
  const lines = presets.map((preset) => {
    const photos = failed.filter((version) => version.preset === preset).map(shortReason);
    const names = nameList([...new Set(photos.map(({ name }) => name))]);
    return `${preset}, ${names}: ${photos[0].text}`;
  });
  return [i18n.t('export.versions.failed', { failed: failed.length, total }), ...lines].join('\n');
};
