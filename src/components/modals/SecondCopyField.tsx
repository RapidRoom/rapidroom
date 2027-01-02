// "Make a Second Copy To" in the card import (issue #1230). Off until someone turns it on; the switch and
// the folder are remembered, like the one for ejecting the card.
import { useEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { TextColors, TextVariants } from '../../types/typography';
import { isInside, type ImportCheck } from '../../utils/importPresets';

interface SecondFolder {
  problem: 'onCard' | 'inDestination' | 'missing' | 'notWritable' | null;
  sameDrive: boolean;
}

const NONE: ImportCheck[] = [];
const LOOK_AGAIN_MS = 3000;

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
  /** Photos that are not on both places: in the library only (`archivedAs`), or in the second folder only. */
  const [toAdd, setToAdd] = useState(NONE);
  const lacking = useMemo(() => new Set(toAdd.filter((photo) => photo.archivedAs).map((photo) => photo.path)), [toAdd]);
  const [checking, setChecking] = useState(false);
  /** Whether `toAdd` holds all of them. */
  const [known, setKnown] = useState(false);
  const [error, setError] = useState('');
  const [again, setAgain] = useState(0);
  const isMissing = looked?.problem === 'missing';
  const inLibrary = useLibraryStore((s) => on && s.rootPaths.some((root) => isInside(folder, root)));

  // Whoever reads that the folder isn't there plugs the drive in now.
  useEffect(() => {
    if (!isMissing) return;
    const timer = setTimeout(() => setAgain((count) => count + 1), LOOK_AGAIN_MS);
    return () => clearTimeout(timer);
  }, [isMissing, again, answer]);

  useEffect(() => {
    if (!question) return;
    let live = true;
    invoke<SecondFolder>(Invokes.LookAtSecondFolder, { folder, destination, card })
      .then((looked) => live && setAnswer({ question, looked }))
      .catch((err) => console.error('Looking at the folder for the second copy:', err));
    return () => {
      live = false;
    };
  }, [question, again]);

  // Photos that are in the library but not in the second folder. Without the folder nothing can be said.
  const imported = useMemo(() => checks.filter((check) => check.archivedAs), [checks]);
  const isThere = !!looked && !looked.problem;
  useEffect(() => {
    setToAdd(NONE);
    setKnown(false);
    setError('');
    if (!isThere || imported.length === 0) return;
    let live = true;
    const checkId = nextCheckId();
    setChecking(true);
    invoke<ImportCheck[]>(Invokes.CheckSecondCopies, { photos: imported, destination, folder, checkId })
      .then((photos) => {
        if (!live) return;
        setToAdd(photos);
        setKnown(true);
      })
      .catch((err) => live && setError(String(err)))
      .finally(() => live && setChecking(false));
    return () => {
      live = false;
      setChecking(false);
      void invoke(Invokes.CancelImportCheck, { checkId });
    };
  }, [isThere, imported, destination, folder]);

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
    toAdd,
    lacking,
    checking,
    error,
    inLibrary,
    /** For a photo that is in the library: whether it may be on one drive only. */
    mayLack: (path: string) => on && (!known || toAdd.some((photo) => photo.path === path)),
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
        : [
            second.inLibrary && t('modals.cardImport.secondCopy.inLibrary'),
            sameDrive && t('modals.cardImport.secondCopy.sameDrive'),
          ]
            .filter(Boolean)
            .join(' ');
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
