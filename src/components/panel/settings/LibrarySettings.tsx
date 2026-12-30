import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import { Download, Import, Upload } from 'lucide-react';
import Button from '../../ui/Button';
import { loadKeywordTree, useOrganizeStore } from '../../../store/useOrganizeStore';
import { Invokes } from '../../../types/invokes';
import SettingItem from './SettingItem';
import LightroomSettings from './LightroomSettings';

export default function LibrarySettings() {
  const { t } = useTranslation();

  return (
    <div className="space-y-5">
      <SettingItem
        inline
        label={t('library.importCatalog.heading')}
        description={t('settings.library.importDescription')}
      >
        <Button
          className="bg-bg-primary text-text-primary shrink-0"
          onClick={() => useOrganizeStore.getState().setOrganize({ catalogImport: { app: 'lightroom', path: '' } })}
        >
          <Import size={15} />
          {t('library.importCatalog.import')}
        </Button>
      </SettingItem>

      <LightroomSettings />
    </div>
  );
}

const KEYWORD_LIST_EXTENSIONS = ['txt'];

export function KeywordListSettings() {
  const { t } = useTranslation();

  const importList = async () => {
    const path = await openDialog({
      multiple: false,
      directory: false,
      filters: [{ name: t('settings.tagging.listFile'), extensions: KEYWORD_LIST_EXTENSIONS }],
    });
    if (typeof path !== 'string') return;
    try {
      const count = await invoke<number>(Invokes.KeywordImportList, { path });
      await loadKeywordTree();
      toast.success(t('settings.tagging.listImported', { count }));
    } catch (err) {
      toast.error(String(err));
    }
  };

  const exportList = async () => {
    const path = await saveDialog({
      defaultPath: 'keywords.txt',
      filters: [{ name: t('settings.tagging.listFile'), extensions: KEYWORD_LIST_EXTENSIONS }],
    });
    if (!path) return;
    try {
      await invoke(Invokes.KeywordExportList, { path });
      toast.success(t('settings.tagging.listExported'));
    } catch (err) {
      toast.error(String(err));
    }
  };

  return (
    <SettingItem inline label={t('settings.tagging.keywordList')} description={t('settings.tagging.keywordListDesc')}>
      <div className="flex gap-2 shrink-0">
        <Button className="bg-bg-primary text-text-primary" onClick={() => void importList()}>
          <Download size={15} />
          {t('settings.tagging.importList')}
        </Button>
        <Button className="bg-bg-primary text-text-primary" onClick={() => void exportList()}>
          <Upload size={15} />
          {t('settings.tagging.exportList')}
        </Button>
      </div>
    </SettingItem>
  );
}
