import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { CheckCircle2, CircleAlert, FolderSearch } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import { useSettingsStore } from '../../store/useSettingsStore';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import Text from '../ui/Text';

export interface CatalogFolder {
  catalogPath: string;
  path: string;
  found: boolean;
  relinked: boolean;
  photos: number;
}

interface CatalogFoldersProps {
  disabled: boolean;
  folders: CatalogFolder[];
  /** Changes made here go back to Lightroom, but not for relinked folders. */
  isLightroomSynced: boolean;
  /** The settings hold a new place; the catalog has to be read again. */
  onRelinked(): void;
}

/** Folders of a catalog that are not here, or somewhere else than it says, such as those of a Windows catalog. */
export default function CatalogFolders({ disabled, folders, isLightroomSynced, onRelinked }: CatalogFoldersProps) {
  const { t } = useTranslation();
  if (folders.length === 0) return null;

  const relink = async (folder: CatalogFolder) => {
    try {
      const chosen = await openDialog({
        directory: true,
        multiple: false,
        title: t('modals.lightroomImport.relinkTitle', { path: folder.catalogPath }),
      });
      if (typeof chosen !== 'string') return;
      const { appSettings, handleSettingsChange } = useSettingsStore.getState();
      if (!appSettings) return;
      await handleSettingsChange({
        ...appSettings,
        lightroomPathMappings: { ...appSettings.lightroomPathMappings, [folder.catalogPath]: chosen },
      });
      onRelinked();
    } catch (err) {
      console.error('Failed to relink a catalog folder:', err);
      toast.error(String(err));
    }
  };

  return (
    <div data-testid="catalog-folders">
      <Text variant={TextVariants.small} color={TextColors.primary} weight={TextWeights.semibold}>
        {t('modals.lightroomImport.rootFolders')}
      </Text>
      <Text variant={TextVariants.small} className="mb-2">
        {t('modals.lightroomImport.rootFoldersHint')}
      </Text>
      <ul className="max-h-48 overflow-y-auto custom-scrollbar space-y-1.5">
        {folders.map((folder) => (
          <li key={folder.catalogPath} className="bg-bg-primary rounded-md px-3 py-2 flex items-center gap-2.5">
            {folder.found ? (
              <CheckCircle2 size={15} className="text-green-400 shrink-0" />
            ) : (
              <CircleAlert size={15} className="text-yellow-400 shrink-0" />
            )}
            <div className="flex-1 min-w-0">
              <Text variant={TextVariants.small} color={TextColors.primary} className="break-all">
                {folder.catalogPath}
              </Text>
              <Text variant={TextVariants.small} className="break-all">
                {folder.found ? `→ ${folder.path}` : t('modals.lightroomImport.notFound')}
                {` · ${t('library.importCatalog.counts.images')}: ${folder.photos.toLocaleString()}`}
              </Text>
            </div>
            <button
              className="px-2.5 py-1 rounded-md bg-surface text-text-secondary hover:bg-card-active transition-colors flex items-center gap-1.5 text-sm shrink-0 disabled:opacity-50"
              disabled={disabled}
              onClick={() => void relink(folder)}
            >
              <FolderSearch size={14} />
              {t('modals.lightroomImport.relink')}
            </button>
          </li>
        ))}
      </ul>
      {isLightroomSynced && folders.some((folder) => folder.relinked) && (
        <Text variant={TextVariants.small} className="mt-2">
          {t('library.importCatalog.relinkedNotSent')}
        </Text>
      )}
    </div>
  );
}
