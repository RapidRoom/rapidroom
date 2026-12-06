import { useState } from 'react';
import { Save } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { toast } from 'react-toastify';
import CreateFolderModal from '../../modals/CreateFolderModal';
import Button from '../../ui/Button';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { saveCurrentFiltersAsSmartAlbum } from '../../../utils/smartAlbums';

export default function SmartAlbumControls() {
  const { t } = useTranslation();
  const currentFolderPath = useLibraryStore((state) => state.currentFolderPath);
  const activeAlbumId = useLibraryStore((state) => state.activeAlbumId);
  const [scopePath, setScopePath] = useState<string | null>(null);
  const [isSaving, setIsSaving] = useState(false);
  const canSave = Boolean(currentFolderPath && !activeAlbumId && !currentFolderPath.startsWith('Album: '));

  const save = async (name: string) => {
    if (!scopePath) return;
    setIsSaving(true);
    try {
      await saveCurrentFiltersAsSmartAlbum(name, scopePath);
    } catch (error) {
      toast.error(t('library.smartAlbums.saveFailed', { error: String(error) }));
    } finally {
      setIsSaving(false);
    }
  };

  return (
    <>
      <Button
        aria-label={t('library.smartAlbums.saveCurrent')}
        className="h-12 w-12 bg-surface text-text-primary shadow-none p-0 flex items-center justify-center"
        data-tooltip={t(canSave ? 'library.smartAlbums.saveCurrent' : 'library.smartAlbums.saveUnavailable')}
        disabled={!canSave || isSaving}
        onClick={() => currentFolderPath && setScopePath(currentFolderPath)}
      >
        <Save className="w-5 h-5" />
      </Button>
      <CreateFolderModal
        isOpen={scopePath !== null}
        onClose={() => setScopePath(null)}
        onSave={(name) => void save(name)}
        title={t('library.smartAlbums.createTitle')}
        placeholder={t('library.smartAlbums.namePlaceholder')}
        buttonText={t('library.smartAlbums.createButton')}
      />
    </>
  );
}
