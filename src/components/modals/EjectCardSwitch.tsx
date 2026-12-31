// "Eject the card after the import", shown only when the photos come from a removable drive.
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import Switch from '../ui/Switch';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';

export function useEjectCard(sources: string[]) {
  const [found, setFound] = useState<{ sources: string[]; card: string | null }>({ sources: [], card: null });
  const checked = useSettingsStore((s) => s.appSettings?.ejectCardAfterImport === true);

  useEffect(() => {
    if (sources.length === 0) return;
    let live = true;
    invoke<string | null>(Invokes.RemovableImportSource, { paths: sources })
      .then((card) => live && setFound({ sources, card }))
      .catch((err) => console.error('Looking for a removable drive:', err));
    return () => {
      live = false;
    };
  }, [sources]);

  // Never the answer for other files than these.
  const card = found.sources === sources ? found.card : null;
  const setChecked = (ejectCardAfterImport: boolean) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (appSettings) void handleSettingsChange({ ...appSettings, ejectCardAfterImport });
  };
  return { card, checked, setChecked, wanted: !!card && checked };
}

export default function EjectCardSwitch({ eject }: { eject: ReturnType<typeof useEjectCard> }) {
  const { t } = useTranslation();
  if (!eject.card) return null;
  return (
    <Switch
      checked={eject.checked}
      label={t('modals.importSettings.ejectCard', { card: eject.card })}
      onChange={eject.setChecked}
    />
  );
}
