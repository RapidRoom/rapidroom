import { X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Text from '../../ui/Text';
import { TextVariants } from '../../../types/typography';
import type { ExportPreset } from '../../../types/export';
import { VersionDestination, versionDestination } from '../../../utils/rapidroom/exportVersions';

interface TickedExportPresetsProps {
  canExportToImmich: boolean;
  instagramFolder: string | null;
  onUntick: (ids: string[]) => void;
  presets: ExportPreset[];
}

/** The presets that one export writes together, and where the files of each go (#1229). */
export default function TickedExportPresets({
  canExportToImmich,
  instagramFolder,
  onUntick,
  presets,
}: TickedExportPresetsProps) {
  const { t } = useTranslation();
  const folderOf = (preset: ExportPreset) => {
    switch (versionDestination(preset, canExportToImmich)) {
      case VersionDestination.Instagram:
        return instagramFolder || t('export.instagram.defaultFolder');
      case VersionDestination.Original:
        return [t('export.destination.originalFolder'), preset.subfolder].filter(Boolean).join(' / ');
      case VersionDestination.Immich:
        return t('immich.export.destination');
      case VersionDestination.Asked:
        return t('export.versions.folderAsked');
    }
  };

  return (
    <div className="mt-2 rounded-md bg-surface p-3" data-ticked-export-presets>
      <Text variant={TextVariants.small}>{t('export.versions.hint')}</Text>
      <ul className="mt-2 space-y-1">
        {presets.map((preset) => (
          <li className="flex items-center gap-2" key={preset.id}>
            <div className="min-w-0 flex-1">
              <Text as="div" variant={TextVariants.label} className="truncate" data-tooltip={preset.name}>
                {preset.name}
              </Text>
              <Text variant={TextVariants.small} className="truncate">
                {folderOf(preset)}
              </Text>
            </div>
            <button
              aria-label={t('export.versions.untick', { name: preset.name })}
              className="shrink-0 rounded-md p-1 text-text-secondary transition-colors hover:bg-card-active hover:text-text-primary"
              data-tooltip={t('export.versions.untick', { name: preset.name })}
              onClick={() => onUntick([preset.id])}
              type="button"
            >
              <X size={14} />
            </button>
          </li>
        ))}
      </ul>
      {presets.length > 1 && (
        <button
          className="mt-2 text-xs text-text-secondary underline hover:text-text-primary"
          onClick={() => onUntick(presets.map(({ id }) => id))}
          type="button"
        >
          {t('export.versions.untickAll')}
        </button>
      )}
    </div>
  );
}
