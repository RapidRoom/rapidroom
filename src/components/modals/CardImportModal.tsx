// "Import from card" (issues #646 and #1091, ideas from RapidReady's import views by Ole N,
// on370/rapidready@013c5bfcb19d210d413a531bd241aac64afdafbf, MIT): lists the card's photos
// and clips, unticks the ones imported before, and imports the rest with a saved preset or one-off options.
// The copy itself is RapidRoom's verified, no-overwrite import (`import_files`).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { toast } from 'react-toastify';
import clsx from 'clsx';
import { LayoutGrid, List } from 'lucide-react';
import i18n from 'i18next';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import UndoToast from '../ui/UndoToast';
import CardFileList, { type CardListView } from './CardFileList';
import { TextColors, TextVariants } from '../../types/typography';
import { Invokes } from '../../types/invokes';
import SecondCopyField, { useSecondCopy } from './SecondCopyField';
import EjectCardSwitch, { useEjectCard } from './EjectCardSwitch';
import { Status } from '../../types/export';
import { FILENAME_VARIABLES } from '../../types/export';
import { useModalGate } from '../../store/useUIStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useCardImportStore, type CardInfo } from '../../store/useCardImportStore';
import { listen } from '../../hooks/useRapidRoomListeners';
import { staysOnCardLine, withLeftOut } from '../../utils/rapidroom/staysOnCard';
import {
  CARD_FILE_KINDS,
  DEFAULT_IMPORT_OPTIONS,
  defaultSelection,
  deletePreset,
  imageTypes,
  isInside,
  readPresets,
  savePreset,
  type CardContents,
  type CardFileKind,
  type ImportCheck,
  type ImportOptions,
} from '../../utils/importPresets';

type Phase = 'listing' | 'checking' | 'ready' | 'error';

const NOTHING: CardContents = { photos: [], stays: { proxies: 0, others: [], unreadable: [] } };

// Ids only grow, also across a reload of the window: the backend remembers the last one stopped.
let lastCheckId = 0;
const nextCheckId = () => (lastCheckId = Math.max(Date.now(), lastCheckId + 1));

/** Turns the card watcher on or off with the setting and offers an import when a card appears. */
function useCardDetection() {
  const enabled = useSettingsStore((s) => (s.appSettings ? s.appSettings.cardDetection !== false : null));
  useEffect(() => {
    if (enabled === null) return;
    invoke(Invokes.SetCardDetection, { enabled }).catch((err) => console.error('Card detection:', err));
  }, [enabled]);
  useEffect(() => {
    let active = true;
    const unlisten = listen<CardInfo>('card-inserted', (event) => {
      if (!active) return;
      const card = event.payload;
      const { cardPath, openFor } = useCardImportStore.getState();
      // The dialog still lists what was at this path before: another card, or this one put in again.
      if (cardPath === card.path) openFor(card.path);
      if (cardPath) return;
      toast(
        <UndoToast
          message={i18n.t('modals.cardImport.inserted', { name: card.name })}
          undoLabel={i18n.t('modals.cardImport.importAction')}
          onUndo={() => useCardImportStore.getState().openFor(card.path)}
        />,
        { autoClose: 15000 },
      );
    });
    return () => {
      active = false;
      void unlisten.then((fn) => fn());
    };
  }, []);
}

export default function CardImportModal() {
  const { t } = useTranslation();
  const cardPath = useCardImportStore((s) => s.cardPath);
  const opened = useCardImportStore((s) => s.opened);
  const close = useCardImportStore((s) => s.close);
  useCardDetection();
  useModalGate(!!cardPath, close);

  const appSettings = useSettingsStore((s) => s.appSettings);
  const presets = useMemo(() => readPresets(appSettings?.importPresets), [appSettings?.importPresets]);
  const [presetName, setPresetName] = useState('');
  const [newPresetName, setNewPresetName] = useState('');
  const [options, setOptions] = useState<ImportOptions>(DEFAULT_IMPORT_OPTIONS);
  const [destination, setDestination] = useState('');
  const [listing, setListing] = useState({ card: '', ...NOTHING });
  const { photos, stays } = listing.card === cardPath ? listing : NOTHING;
  const [checkedCount, setCheckedCount] = useState(0);
  const [checks, setChecks] = useState<ImportCheck[]>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [hiddenKinds, setHiddenKinds] = useState<Set<CardFileKind>>(new Set());
  const [phase, setPhase] = useState<Phase>('listing');
  const [error, setError] = useState('');
  const [checkError, setCheckError] = useState('');
  const ejectSources = useMemo(() => (cardPath ? [cardPath] : []), [cardPath]);
  const eject = useEjectCard(ejectSources);
  const second = useSecondCopy(cardPath, destination, checks, nextCheckId);
  const { lacking, toAdd } = second;

  // A new card: start from the first preset, or the library folder unless it is on the card.
  useEffect(() => {
    if (!cardPath) {
      setListing({ card: '', ...NOTHING });
      setPhase('listing');
      return;
    }
    const first = presets[0];
    const current = useLibraryStore.getState().currentFolderPath ?? '';
    setPresetName(first?.name ?? '');
    setOptions(first ?? DEFAULT_IMPORT_OPTIONS);
    setDestination(first?.destination ?? (current && !isInside(current, cardPath) ? current : ''));
    setListing({ card: '', ...NOTHING });
    setChecks([]);
    setSelected(new Set());
    setHiddenKinds(new Set());
    setError('');
    setPhase('listing');
    let cancelled = false;
    invoke<CardContents>(Invokes.ListCardPhotos, { root: cardPath })
      .then((contents) => {
        if (cancelled) return;
        setListing({ card: cardPath, ...contents });
        setSelected(new Set(contents.photos.map((p) => p.path)));
        setPhase('checking');
      })
      .catch((err) => {
        if (cancelled) return;
        setError(String(err));
        setPhase('error');
      });
    return () => {
      cancelled = true;
    };
    // Presets are read once per card; later edits must not reset the user's choices.
  }, [cardPath, opened]);

  // Which photos were imported before, against the index and the chosen destination.
  useEffect(() => {
    if (!cardPath || phase === 'listing' || phase === 'error' || photos.length === 0) {
      if (phase === 'checking' && photos.length === 0 && listing.card === cardPath) setPhase('ready');
      return;
    }
    let cancelled = false;
    const checkId = nextCheckId();
    setPhase('checking');
    setCheckError('');
    setCheckedCount(0);
    // Until this check is through, nothing counts as imported and everything is ticked.
    setChecks([]);
    setSelected(new Set(photos.map((p) => p.path)));
    const unlisten = listen('import-check-progress', ({ payload }) => {
      if (!cancelled && payload.checkId === checkId) setCheckedCount(payload.current);
    });
    invoke<ImportCheck[]>(Invokes.CheckAlreadyImported, {
      paths: photos.map((p) => p.path),
      archiveFolder: destination || null,
      checkId,
    })
      .then((result) => {
        if (cancelled) return;
        setChecks(result);
        setSelected(defaultSelection(photos, result));
        setPhase('ready');
      })
      .catch((err) => {
        if (cancelled) return;
        console.error('Already-imported check failed:', err);
        setChecks([]);
        setCheckError(String(err));
        setPhase('ready');
      });
    // Closing the dialog, another card or destination, and starting the import all end up here.
    return () => {
      cancelled = true;
      void unlisten.then((fn) => fn());
      void invoke(Invokes.CancelImportCheck, { checkId });
    };
  }, [cardPath, photos, destination]);

  // Without a second copy, where a photo was imported to. With one, the folder for it doesn't count.
  const imported = useMemo(() => new Map(checks.map((c) => [c.path, c.archivedAs])), [checks]);
  const archived = useMemo(
    () => new Map([...imported, ...toAdd.map((p) => [p.path, p.archivedAs] as const)]),
    [imported, toAdd],
  );
  const importedNow = useRef(imported);
  importedNow.current = imported;
  // A photo that isn't on both places is ticked as long as a second copy is wanted; the other ticks stay.
  useEffect(() => {
    if (toAdd.length === 0) return;
    const paths = new Set(toAdd.map((p) => p.path));
    setSelected((prev) => new Set([...prev, ...paths]));
    return () =>
      setSelected((prev) => new Set([...prev].filter((path) => !paths.has(path) || !importedNow.current.get(path))));
  }, [toAdd]);
  const onBoth = useMemo(
    () => checks.filter((c) => archived.get(c.path) && !lacking.has(c.path)),
    [checks, archived, lacking],
  );
  const staysLine = staysOnCardLine(stays);
  const view: CardListView = appSettings?.cardImportView === 'list' ? 'list' : 'grid';
  const kindCounts = useMemo(
    () => CARD_FILE_KINDS.map((kind) => ({ kind, count: photos.filter((p) => p.kind === kind).length })),
    [photos],
  );
  const kinds = kindCounts.filter(({ count }) => count > 0);
  // Only what is listed is imported: a file type that is switched off stays on the card.
  const files = useMemo(() => photos.filter((p) => !hiddenKinds.has(p.kind)), [photos, hiddenKinds]);
  const chosen = useMemo(() => files.filter((p) => selected.has(p.path)), [files, selected]);
  const videoCount = kindCounts.find(({ kind }) => kind === 'video')?.count ?? 0;
  const importedCount = onBoth.length;
  const destinationOnCard = !!cardPath && !!destination && isInside(destination, cardPath);
  const canImport =
    (phase === 'ready' || phase === 'checking') &&
    !!destination &&
    !destinationOnCard &&
    !second.blocked &&
    chosen.length > 0 &&
    options.filenameTemplate.trim().length > 0;

  const savePresets = useCallback((next: ReturnType<typeof readPresets>) => {
    const { appSettings: current, handleSettingsChange } = useSettingsStore.getState();
    if (current) void handleSettingsChange({ ...current, importPresets: next });
  }, []);

  const choosePreset = (name: string) => {
    setPresetName(name);
    const preset = presets.find((p) => p.name === name);
    if (preset) {
      setOptions(preset);
      setDestination(preset.destination);
    }
  };

  const chooseDestination = async () => {
    const folder = await open({ directory: true, multiple: false, defaultPath: destination || undefined });
    if (typeof folder === 'string' && folder) setDestination(folder);
  };

  const handleSavePreset = () => {
    const name = newPresetName.trim();
    if (!name || !destination) return;
    savePresets(savePreset(presets, { ...options, name, destination }));
    setPresetName(name);
    setNewPresetName('');
    toast.success(t('modals.cardImport.presetSaved', { name }));
  };

  const handleImport = async () => {
    if (!canImport) return;
    const sourcePaths = chosen.map((p) => p.path);
    close();
    const taken = new Set(sourcePaths);
    const left = photos.filter((p) => !taken.has(p.path) && (!archived.get(p.path) || second.mayLack(p.path)));
    useProcessStore.getState().setImportState({ destination, stays: withLeftOut(stays, left) });
    try {
      await invoke(Invokes.ImportFiles, {
        destinationFolder: destination,
        settings: options,
        sourcePaths,
        cardFolder: cardPath,
        // Without a finished check, each photo is looked up just before its copy.
        skipImported: checks.length === 0,
        ejectCard: eject.wanted,
        secondCopy: second.on
          ? {
              folder: second.folder,
              onlySecond: Object.fromEntries(
                sourcePaths.filter((path) => lacking.has(path)).map((path) => [path, archived.get(path)]),
              ),
            }
          : null,
      });
    } catch (err) {
      useProcessStore.getState().setImportState({ status: Status.Error, errorMessage: String(err) });
      toast.error(t('modals.cardImport.failed', { error: String(err) }));
    }
  };

  const setView = (cardImportView: CardListView) => {
    const { appSettings: current, handleSettingsChange } = useSettingsStore.getState();
    if (current) void handleSettingsChange({ ...current, cardImportView });
  };

  /** Ticks or unticks what is listed; files of a hidden type keep their tick. */
  const tick = (paths: Iterable<string>) =>
    setSelected((prev) => {
      const next = new Set(prev);
      files.forEach((p) => next.delete(p.path));
      for (const path of paths) next.add(path);
      return next;
    });

  const toggleKind = (kind: CardFileKind) =>
    setHiddenKinds((prev) => {
      const next = new Set(prev);
      if (next.has(kind)) next.delete(kind);
      else next.add(kind);
      return next;
    });

  const toggle = (path: string) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });

  if (!cardPath) return null;

  const inputClass =
    'w-full bg-bg-primary border border-surface rounded-md p-2 text-sm text-text-primary focus:ring-accent focus:border-accent';
  const smallButton =
    'px-2 py-1 bg-surface text-text-secondary text-xs rounded-md hover:bg-card-active transition-colors disabled:opacity-50';

  const toolButton = 'px-2 py-1 text-xs rounded-md text-text-secondary hover:bg-card-active transition-colors';

  return (
    <div
      aria-modal="true"
      className="fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs"
      onClick={close}
      role="dialog"
    >
      <div
        className="bg-surface rounded-lg shadow-xl p-6 w-full max-w-2xl lg:max-w-5xl max-h-[90vh] flex flex-col"
        onClick={(e) => e.stopPropagation()}
      >
        <Text variant={TextVariants.title} className="mb-1">
          {t('modals.cardImport.title')}
        </Text>
        <Text variant={TextVariants.small} className="mb-4 break-all">
          {t('modals.cardImport.card', { path: cardPath })}
        </Text>

        <div className="grid gap-4 text-sm overflow-y-auto pr-1 lg:gap-x-6 lg:grid-cols-[minmax(0,1fr)_18rem] lg:grid-rows-[auto_auto_auto_1fr]">
          <div>
            <Text variant={TextVariants.heading} className="block mb-2">
              {t('modals.cardImport.preset')}
            </Text>
            <div className="flex gap-2">
              <select
                aria-label={t('modals.cardImport.preset')}
                className={inputClass}
                onChange={(e) => choosePreset(e.target.value)}
                value={presetName}
              >
                <option value="">{t('modals.cardImport.noPreset')}</option>
                {presets.map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.name}
                  </option>
                ))}
              </select>
              <button
                className={smallButton}
                disabled={!presetName}
                onClick={() => {
                  savePresets(deletePreset(presets, presetName));
                  setPresetName('');
                }}
              >
                {t('modals.cardImport.deletePreset')}
              </button>
            </div>
            <div className="flex gap-2 mt-2">
              <input
                className={inputClass}
                onChange={(e) => setNewPresetName(e.target.value)}
                placeholder={t('modals.cardImport.presetName')}
                type="text"
                value={newPresetName}
              />
              <button
                className={smallButton}
                disabled={!newPresetName.trim() || !destination}
                onClick={handleSavePreset}
              >
                {t('modals.cardImport.savePreset')}
              </button>
            </div>
          </div>

          <div>
            <Text variant={TextVariants.heading} className="block mb-2">
              {t('modals.cardImport.destination')}
            </Text>
            <div className="flex gap-2 items-center">
              <span className="flex-1 truncate text-text-secondary" title={destination}>
                {destination || t('modals.cardImport.noDestination')}
              </span>
              <button className={smallButton} onClick={() => void chooseDestination()}>
                {t('modals.cardImport.chooseDestination')}
              </button>
            </div>
            {destinationOnCard && (
              <Text variant={TextVariants.small} className="mt-1" color={TextColors.error}>
                {t('modals.cardImport.destinationOnCard')}
              </Text>
            )}
            <SecondCopyField buttonClass={smallButton} second={second} />
          </div>

          <div>
            <Text variant={TextVariants.heading} className="block mb-2">
              {t('modals.importSettings.fileNaming')}
            </Text>
            <input
              aria-label={t('modals.importSettings.fileNaming')}
              className={inputClass}
              onChange={(e) => setOptions({ ...options, filenameTemplate: e.target.value })}
              type="text"
              value={options.filenameTemplate}
            />
            <div className="flex flex-wrap gap-2 mt-2">
              {FILENAME_VARIABLES.map((variable) => (
                <button
                  className={smallButton}
                  key={variable}
                  onClick={() => setOptions({ ...options, filenameTemplate: options.filenameTemplate + variable })}
                >
                  {variable}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-2">
            <Switch
              checked={options.organizeByDate}
              label={t('modals.importSettings.organizeByDate')}
              onChange={(organizeByDate) => setOptions({ ...options, organizeByDate })}
            />
            {options.organizeByDate && (
              <input
                aria-label={t('modals.importSettings.dateFormat')}
                className={inputClass}
                onChange={(e) => setOptions({ ...options, dateFolderFormat: e.target.value })}
                placeholder={t('modals.importSettings.dateFormatPlaceholder')}
                type="text"
                value={options.dateFolderFormat}
              />
            )}
            <Switch
              checked={options.deleteAfterImport}
              label={t('modals.importSettings.deleteAfterImport')}
              onChange={(deleteAfterImport) => setOptions({ ...options, deleteAfterImport })}
            />
            {options.deleteAfterImport && (
              <Text variant={TextVariants.small}>{t('modals.importSettings.deleteWarning')}</Text>
            )}
            <EjectCardSwitch eject={eject} />
          </div>

          <div className="min-w-0 lg:col-start-1 lg:row-start-1 lg:row-span-4">
            <div className="flex items-center justify-between mb-2 gap-2">
              <Text variant={TextVariants.heading}>{t('modals.cardImport.photos')}</Text>
              <div className="flex gap-2">
                <button
                  className={smallButton}
                  disabled={phase !== 'ready'}
                  onClick={() => tick(files.map((p) => p.path))}
                >
                  {t('modals.cardImport.selectAll')}
                </button>
                <button className={smallButton} disabled={phase !== 'ready'} onClick={() => tick([])}>
                  {t('modals.copyPaste.selectNone')}
                </button>
                <button
                  className={smallButton}
                  disabled={phase !== 'ready'}
                  onClick={() => tick(defaultSelection(files, onBoth))}
                >
                  {t('modals.cardImport.selectNew')}
                </button>
              </div>
            </div>
            <Text variant={TextVariants.small} className="mb-2" data-testid="card-import-status">
              {phase === 'listing' && t('modals.cardImport.listing')}
              {phase === 'checking' && t('modals.cardImport.checking', { current: checkedCount, total: photos.length })}
              {phase === 'error' && t('modals.cardImport.failed', { error })}
              {phase === 'ready' &&
                (photos.length === 0
                  ? t('modals.cardImport.empty')
                  : t('modals.cardImport.summary', {
                      photos: photos.length - videoCount,
                      videos: videoCount,
                      imported: importedCount,
                      selected: chosen.length,
                    }))}
            </Text>
            {phase === 'ready' && (second.checking || lacking.size > 0) && (
              <Text variant={TextVariants.small} className="mb-2" data-testid="second-copy-status">
                {second.checking
                  ? t('modals.cardImport.secondCopy.checking')
                  : t('modals.cardImport.secondCopy.lacking', { total: lacking.size })}
              </Text>
            )}
            {phase === 'ready' && second.error && (
              <Text variant={TextVariants.small} className="mb-2" color={TextColors.error} role="alert">
                {`${t('modals.cardImport.secondCopy.label')}: ${second.error}`}
              </Text>
            )}
            {staysLine && (
              <Text
                variant={TextVariants.small}
                className="mb-2 break-words"
                color={stays.unreadable.length ? TextColors.error : undefined}
                data-testid="card-import-stays"
              >
                {staysLine}
              </Text>
            )}
            {phase === 'ready' && checkError && (
              <Text variant={TextVariants.small} className="mb-2" color={TextColors.error} role="alert">
                {t('modals.cardImport.checkFailed', { error: checkError })}
              </Text>
            )}
            <div className="flex items-center gap-1.5 mb-2">
              {kinds.length > 1 &&
                kinds.map(({ kind, count }) => (
                  <button
                    aria-pressed={!hiddenKinds.has(kind)}
                    className={clsx(toolButton, hiddenKinds.has(kind) ? 'opacity-50' : 'bg-card-active')}
                    key={kind}
                    onClick={() => toggleKind(kind)}
                  >
                    {kind === 'raw'
                      ? t('library.smartAlbum.values.raw')
                      : kind === 'image'
                        ? imageTypes(photos)
                        : t('modals.cardImport.video')}{' '}
                    {count}
                  </button>
                ))}
              <span className="flex-1" />
              {(['grid', 'list'] as const).map((option) => (
                <button
                  aria-label={t(`library.viewMode.${option}`)}
                  aria-pressed={view === option}
                  className={clsx(toolButton, view === option && 'bg-card-active')}
                  data-tooltip={t(`library.viewMode.${option}`)}
                  key={option}
                  onClick={() => setView(option)}
                >
                  {option === 'grid' ? <LayoutGrid size={14} /> : <List size={14} />}
                </button>
              ))}
            </div>
            <CardFileList
              archived={archived}
              disabled={phase !== 'ready'}
              files={files}
              key={opened}
              lacking={lacking}
              onToggle={toggle}
              selected={selected}
              view={view}
            />
          </div>
        </div>

        <div className="flex justify-end gap-3 mt-6">
          <button
            className="px-4 py-2 rounded-md text-text-secondary hover:bg-surface transition-colors"
            onClick={close}
          >
            {t('modals.importSettings.cancel')}
          </button>
          <button
            className="px-4 py-2 rounded-md bg-accent shadow-shiny text-button-text font-semibold hover:bg-accent-hover transition-colors disabled:opacity-50 disabled:cursor-not-allowed"
            disabled={!canImport}
            onClick={() => void handleImport()}
          >
            {t('modals.cardImport.importSelected')}
          </button>
        </div>
      </div>
    </div>
  );
}
