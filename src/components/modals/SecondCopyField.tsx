// "Make a Second Copy To" in the card import (issue #1230). Off until someone turns it on; the switch and
// the folder are remembered, like the one for ejecting the card.
import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { TextColors, TextVariants } from '../../types/typography';
import type { ImportCheck } from '../../utils/importPresets';

interface SecondFolder {
  problem: 'onCard' | 'inDestination' | 'missing' | 'notWritable' | null;
  sameDrive: boolean;
}

const NONE: ReadonlySet<string> = new Set();

/** `checks` are the photos of the card with where they are in the library, `nextCheckId` numbers the check. */
export function useSecondCopy(
  card: string | null,
  destination: string,
  checks: ImportCheck[],
  nextCheckId: () => number,
) {
  const saved = useSettingsStore((s) => s.appSettings?.importSecondCopy);
  const folder = saved?.folder ?? '';
  const on = saved?.on === true && !!folder;
  const question = on && card && destination ? JSON.stringify([folder, destination, card]) : '';
  const [answer, setAnswer] = useState<{ question: string; looked: SecondFolder } | null>(null);
  const looked = question && answer?.question === question ? answer.looked : null;
  const [lacking, setLacking] = useState(NONE);
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    if (!question) return;
    let live = true;
    invoke<SecondFolder>(Invokes.LookAtSecondFolder, { folder, destination, card })
      .then((looked) => live && setAnswer({ question, looked }))
      .catch((err) => console.error('Looking at the folder for the second copy:', err));
    return () => {
      live = false;
    };
  }, [question]);

  // Photos that are in the library but not in the second folder. Without the folder nothing can be said.
  const imported = useMemo(() => checks.filter((check) => check.archivedAs), [checks]);
  const isThere = !!looked && !looked.problem;
  useEffect(() => {
    setLacking(NONE);
    if (!isThere || imported.length === 0) return;
    let live = true;
    const checkId = nextCheckId();
    setChecking(true);
    invoke<string[]>(Invokes.CheckSecondCopies, { photos: imported, folder, checkId })
      .then((paths) => live && setLacking(new Set(paths)))
      .catch((err) => live && console.error('Looking for second copies:', err))
      .finally(() => live && setChecking(false));
    return () => {
      live = false;
      setChecking(false);
      void invoke(Invokes.CancelImportCheck, { checkId });
    };
  }, [isThere, imported, folder]);

  const save = (importSecondCopy: { on: boolean; folder: string }) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (appSettings) void handleSettingsChange({ ...appSettings, importSecondCopy });
  };
  const choose = async () => {
    const chosen = await open({ directory: true, multiple: false, defaultPath: folder || undefined });
    if (typeof chosen === 'string' && chosen) save({ on: true, folder: chosen });
  };
  return {
    on,
    folder,
    looked,
    lacking,
    checking,
    /** Another folder has to be chosen first. A drive that is away never blocks the import. */
    blocked: looked?.problem === 'onCard' || looked?.problem === 'inDestination',
    choose,
    setOn: (next: boolean) => (next && !folder ? void choose() : save({ on: next, folder })),
  };
}

export default function SecondCopyField({
  second,
  buttonClass,
}: {
  second: ReturnType<typeof useSecondCopy>;
  buttonClass: string;
}) {
  const { t } = useTranslation();
  const { problem, sameDrive } = second.looked ?? {};
  const note =
    problem === 'onCard'
      ? t('modals.cardImport.destinationOnCard')
      : problem
        ? t(`modals.cardImport.secondCopy.${problem}`)
        : sameDrive
          ? t('modals.cardImport.secondCopy.sameDrive')
          : '';
  return (
    <div className="mt-3">
      <Switch checked={second.on} label={t('modals.cardImport.secondCopy.label')} onChange={second.setOn} />
      {second.on && (
        <div className="flex gap-2 items-center mt-1">
          <span className="flex-1 truncate text-text-secondary" title={second.folder}>
            {second.folder}
          </span>
          <button
            aria-label={`${t('modals.cardImport.secondCopy.label')}: ${t('modals.cardImport.chooseDestination')}`}
            className={buttonClass}
            onClick={() => void second.choose()}
          >
            {t('modals.cardImport.chooseDestination')}
          </button>
        </div>
      )}
      {note && (
        <Text
          variant={TextVariants.small}
          className="mt-1"
          color={problem ? TextColors.error : undefined}
          data-testid="second-copy-note"
        >
          {note}
        </Text>
      )}
    </div>
  );
}
