import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import {
  ArrowDown,
  ArrowUp,
  CheckCircle,
  Copy,
  FolderPlus,
  Image as ImageIcon,
  Loader2,
  Lock,
  X,
  XCircle,
} from 'lucide-react';
import clsx from 'clsx';
import { Invokes } from '../../types/invokes';
import Button from '../ui/Button';
import Dropdown from '../ui/Dropdown';
import SegmentedControl from '../ui/SegmentedControl';
import Text from '../ui/Text';
import { TextColors, TextVariants } from '../../types/typography';
import { useProcessStore } from '../../store/useProcessStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useModalGate } from '../../store/useUIStore';
import { formatBytes } from '../../utils/formatBytes';
import {
  ALL_KEEP_RULE_IDS,
  chooseKeeper,
  defaultRule,
  extrasToReject,
  isWorked,
  KeepRule,
  KeepRuleId,
  KeepRuleSettings,
  normalizeKeepRules,
  reclaimableBytes,
} from '../../utils/duplicateKeepRules';
import { unreadPaths, valuesRead } from '../../utils/rapidroom/pendingValues';

const TASK_ID = 'duplicates';
const EMPTY_THUMBNAILS: Record<string, string> = {};

interface DuplicateFile {
  path: string;
  size: number;
  modified: number;
  sidecarBytes: number;
}

export interface DuplicateGroup {
  hash: string;
  size: number;
  files: DuplicateFile[];
}

interface DuplicateScan {
  groups: DuplicateGroup[];
  scanned: number;
  failed: string[];
}

interface ScanProgress {
  stage: 'size' | 'head' | 'full' | 'sidecars';
  current: number;
  total: number;
}

interface DuplicatesModalProps {
  isOpen: boolean;
  onClose(): void;
  imagePaths: string[];
  /** Flags the given paths as rejected. Nothing else. */
  onMarkRejected(paths: string[]): void;
}

const splitPath = (path: string) => {
  const index = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  return { folder: index >= 0 ? path.slice(0, index) : '', name: path.slice(index + 1) };
};

export default function DuplicatesModal({ isOpen, onClose, imagePaths, onMarkRejected }: DuplicatesModalProps) {
  const { t } = useTranslation();
  const [isMounted, setIsMounted] = useState(false);
  const [show, setShow] = useState(false);
  const thumbnails = useProcessStore((s) => (isMounted ? s.thumbnails : EMPTY_THUMBNAILS));
  const savedRules = useSettingsStore((s) => s.appSettings?.duplicateKeepRules);
  const [stage, setStage] = useState<'settings' | 'progress' | 'results'>('settings');
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [scan, setScan] = useState<DuplicateScan | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [rules, setRules] = useState<KeepRuleSettings>(() => normalizeKeepRules(savedRules));
  const [keepers, setKeepers] = useState<string[]>([]);
  const [selected, setSelected] = useState<boolean[]>([]);
  const runId = useRef(0);

  const handleClose = () => {
    if (stage === 'progress') invoke(Invokes.CancelAiTask, { taskId: TASK_ID }).catch(console.error);
    runId.current += 1;
    onClose();
  };
  useModalGate(isOpen, handleClose);

  useEffect(() => {
    if (isOpen) {
      setIsMounted(true);
      setStage('settings');
      setProgress(null);
      setScan(null);
      setError(null);
      setRules(normalizeKeepRules(useSettingsStore.getState().appSettings?.duplicateKeepRules));
      const timer = setTimeout(() => setShow(true), 10);
      return () => clearTimeout(timer);
    }
    setShow(false);
    const timer = setTimeout(() => setIsMounted(false), 300);
    return () => clearTimeout(timer);
  }, [isOpen]);

  // A copy counts as worked on when it has edits, a rating, a pick, tags or a virtual copy.
  const workedLookup = () => {
    const { imageList, imageRatings } = useLibraryStore.getState();
    const byPath = new Map(imageList.map((image) => [image.path, image]));
    const withVirtualCopy = new Set(
      imageList.filter((image) => image.is_virtual_copy).map((image) => image.path.split('?vc=')[0]),
    );
    return {
      byPath,
      isWorkedPath: (path: string) => withVirtualCopy.has(path) || isWorked(byPath.get(path), imageRatings[path]),
    };
  };

  const pickKeepers = (groups: DuplicateGroup[], settings: KeepRuleSettings) => {
    const { byPath, isWorkedPath } = workedLookup();
    return groups.map((group) =>
      chooseKeeper(
        group.files.map((file) => {
          const image = byPath.get(file.path);
          return {
            path: file.path,
            modified: file.modified,
            isRaw: image?.is_raw ?? false,
            worked: isWorkedPath(file.path),
          };
        }),
        settings,
      ),
    );
  };

  const workedPaths = useMemo(() => {
    if (!scan) return new Set<string>();
    const { isWorkedPath } = workedLookup();
    return new Set(
      scan.groups.flatMap((group) => group.files.map((file) => file.path)).filter((path) => isWorkedPath(path)),
    );
  }, [scan]);

  const saveRules = (next: KeepRuleSettings) => {
    const { appSettings, handleSettingsChange } = useSettingsStore.getState();
    if (appSettings) handleSettingsChange({ ...appSettings, duplicateKeepRules: next });
  };

  const handleStart = async () => {
    const run = ++runId.current;
    saveRules(rules);
    setProgress(null);
    setError(null);
    setStage('progress');
    const names = await valuesRead(imagePaths, true);
    if (run !== runId.current) return;
    if (!names) {
      setStage('settings');
      return;
    }
    const unread = unreadPaths();
    const unlisten = await listen<ScanProgress>('duplicate-scan-progress', (event) => {
      if (run === runId.current) setProgress(event.payload);
    });
    try {
      const result = await invoke<DuplicateScan>(Invokes.FindDuplicateFiles, {
        paths: names.filter((path) => !unread.has(path)),
      });
      if (run !== runId.current) return;
      setScan(result);
      setKeepers(pickKeepers(result.groups, rules));
      // Two copies you both worked on need your eye: that group starts unticked.
      const { isWorkedPath } = workedLookup();
      setSelected(result.groups.map((group) => group.files.filter((file) => isWorkedPath(file.path)).length < 2));
      setStage('results');
    } catch (err) {
      if (run !== runId.current) return;
      setError(String(err));
      setStage('results');
    } finally {
      unlisten();
    }
  };

  const updateRules = (next: KeepRuleSettings) => {
    setRules(next);
    if (scan) setKeepers(pickKeepers(scan.groups, next));
  };

  const moveItem = <T,>(items: T[], index: number, delta: number) => {
    const next = [...items];
    const target = index + delta;
    if (target < 0 || target >= next.length) return items;
    [next[index], next[target]] = [next[target], next[index]];
    return next;
  };

  const addFolder = async () => {
    const folder = await open({ directory: true, multiple: false });
    if (typeof folder === 'string' && !rules.preferredFolders.includes(folder)) {
      updateRules({ ...rules, preferredFolders: [...rules.preferredFolders, folder] });
    }
  };

  const extras = scan ? extrasToReject(scan.groups, keepers, selected) : [];
  const reclaimable = scan
    ? scan.groups.reduce(
        (sum, group, index) => (selected[index] ? sum + reclaimableBytes(group.files, keepers[index]) : sum),
        0,
      )
    : 0;

  const unusedRules = ALL_KEEP_RULE_IDS.filter((id) => !rules.rules.some((rule) => rule.id === id));

  const renderRuleChoice = (rule: KeepRule, index: number) => {
    const set = (next: KeepRule) =>
      updateRules({ ...rules, rules: rules.rules.map((r, i) => (i === index ? next : r)) });
    if (rule.id === 'format') {
      return (
        <SegmentedControl
          options={[
            { id: 'raw', label: t('modals.duplicates.preferRaw') },
            { id: 'jpeg', label: t('modals.duplicates.preferJpeg') },
          ]}
          value={rule.prefer}
          onChange={(prefer: 'raw' | 'jpeg') => set({ id: 'format', prefer })}
          className="w-48"
        />
      );
    }
    if (rule.id === 'modified') {
      return (
        <SegmentedControl
          options={[
            { id: 'older', label: t('modals.duplicates.preferOlder') },
            { id: 'newer', label: t('modals.duplicates.preferNewer') },
          ]}
          value={rule.prefer}
          onChange={(prefer: 'older' | 'newer') => set({ id: 'modified', prefer })}
          className="w-48"
        />
      );
    }
    return null;
  };

  const iconButton = (label: string, onClick: () => void, Icon: typeof X, disabled = false) => (
    <button
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
      className="p-1 rounded-sm text-text-secondary hover:bg-card-active disabled:opacity-30"
    >
      <Icon size={14} />
    </button>
  );

  const renderRules = () => (
    <div className="space-y-2">
      <Text variant={TextVariants.label}>{t('modals.duplicates.keepRules')}</Text>
      <div className="flex items-center gap-2 bg-bg-primary rounded-md px-3 py-2">
        <Lock size={14} className="text-text-secondary shrink-0" />
        <Text variant={TextVariants.small}>{t('modals.duplicates.rule.worked')}</Text>
      </div>
      {rules.rules.map((rule, index) => (
        <div key={rule.id} className="bg-bg-primary rounded-md px-3 py-2 space-y-2">
          <div className="flex items-center gap-2">
            <Text variant={TextVariants.small} className="flex-1">
              {index + 2}. {t(`modals.duplicates.rule.${rule.id}`)}
            </Text>
            {renderRuleChoice(rule, index)}
            {iconButton(
              t('modals.duplicates.moveUp'),
              () => updateRules({ ...rules, rules: moveItem(rules.rules, index, -1) }),
              ArrowUp,
              index === 0,
            )}
            {iconButton(
              t('modals.duplicates.moveDown'),
              () => updateRules({ ...rules, rules: moveItem(rules.rules, index, 1) }),
              ArrowDown,
              index === rules.rules.length - 1,
            )}
            {iconButton(
              t('modals.duplicates.removeRule'),
              () => updateRules({ ...rules, rules: rules.rules.filter((_, i) => i !== index) }),
              X,
            )}
          </div>
          {rule.id === 'preferredFolder' && (
            <div className="pl-4 space-y-1">
              {rules.preferredFolders.length === 0 && (
                <Text variant={TextVariants.small} color={TextColors.secondary}>
                  {t('modals.duplicates.noPreferredFolders')}
                </Text>
              )}
              {rules.preferredFolders.map((folder, folderIndex) => (
                <div key={folder} className="flex items-center gap-2">
                  <Text variant={TextVariants.small} className="flex-1 truncate" title={folder}>
                    {folder}
                  </Text>
                  {iconButton(
                    t('modals.duplicates.moveUp'),
                    () =>
                      updateRules({ ...rules, preferredFolders: moveItem(rules.preferredFolders, folderIndex, -1) }),
                    ArrowUp,
                    folderIndex === 0,
                  )}
                  {iconButton(
                    t('modals.duplicates.removeFolder'),
                    () =>
                      updateRules({ ...rules, preferredFolders: rules.preferredFolders.filter((f) => f !== folder) }),
                    X,
                  )}
                </div>
              ))}
              <button
                onClick={() => void addFolder()}
                className="flex items-center gap-1 text-xs text-accent hover:underline"
              >
                <FolderPlus size={14} /> {t('modals.duplicates.addFolder')}
              </button>
            </div>
          )}
        </div>
      ))}
      {unusedRules.length > 0 && (
        <Dropdown<KeepRuleId>
          options={unusedRules.map((id) => ({ value: id, label: t(`modals.duplicates.rule.${id}`) }))}
          value={null}
          placeholder={t('modals.duplicates.addRule')}
          onChange={(id) => updateRules({ ...rules, rules: [...rules.rules, defaultRule(id)] })}
          className="w-full"
        />
      )}
      <Text variant={TextVariants.small} color={TextColors.secondary}>
        {t('modals.duplicates.tieBreak')}
      </Text>
    </div>
  );

  const renderSettings = () => (
    <>
      <div className="flex items-center justify-center mb-4">
        <Copy className="w-12 h-12 text-accent" />
      </div>
      <Text variant={TextVariants.title} className="mb-2 text-center">
        {t('modals.duplicates.title')}
      </Text>
      <Text variant={TextVariants.small} color={TextColors.secondary} className="mb-6 text-center">
        {t('modals.duplicates.scope', { total: imagePaths.length })}
      </Text>
      <div className="max-h-[50vh] overflow-y-auto pr-1">{renderRules()}</div>
      <Text variant={TextVariants.small} color={TextColors.secondary} className="mt-4">
        {t('modals.duplicates.marksOnly')}
      </Text>
      <div className="flex justify-end gap-3 mt-6">
        <button
          className="px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
          onClick={handleClose}
        >
          {t('modals.culling.cancel')}
        </button>
        <Button onClick={handleStart} disabled={imagePaths.length < 2}>
          {t('modals.duplicates.start')}
        </Button>
      </div>
    </>
  );

  const renderProgress = () => (
    <div className="flex flex-col items-center justify-center min-h-48 gap-3">
      <Loader2 className="w-16 h-16 text-accent animate-spin" />
      <Text>{t(`modals.duplicates.stage.${progress?.stage ?? 'size'}`)}</Text>
      {progress && progress.total > 0 && (
        <>
          <div className="w-full bg-bg-primary rounded-full h-2.5">
            <div
              className="bg-accent h-2.5 rounded-full transition-[width] duration-200"
              style={{ width: `${(progress.current / progress.total) * 100}%` }}
            />
          </div>
          <Text variant={TextVariants.small} color={TextColors.secondary}>
            {t('modals.culling.progressCount', { current: progress.current, total: progress.total })}
          </Text>
        </>
      )}
      <Text variant={TextVariants.small} color={TextColors.secondary}>
        {t('modals.duplicates.slowNote')}
      </Text>
      <button
        className="mt-2 px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
        onClick={handleClose}
      >
        {t('modals.culling.cancel')}
      </button>
    </div>
  );

  const renderGroup = (group: DuplicateGroup, index: number) => (
    <div key={group.hash} className="bg-surface rounded-lg p-3">
      <label className="flex items-center gap-2 mb-2 cursor-pointer">
        <input
          type="checkbox"
          checked={selected[index] ?? false}
          onChange={(e) => setSelected((prev) => prev.map((value, i) => (i === index ? e.target.checked : value)))}
        />
        <Text variant={TextVariants.label}>
          {t('modals.duplicates.groupHeader', { copies: group.files.length, size: formatBytes(group.size, t) })}
        </Text>
      </label>
      <div className="space-y-1">
        {group.files.map((file) => {
          const { folder, name } = splitPath(file.path);
          const isKeeper = keepers[index] === file.path;
          return (
            <label
              key={file.path}
              className={clsx(
                'flex items-center gap-3 rounded-md p-1.5 cursor-pointer',
                isKeeper ? 'bg-card-active' : 'hover:bg-bg-primary',
              )}
            >
              <input
                type="radio"
                name={`keeper-${group.hash}`}
                checked={isKeeper}
                onChange={() => setKeepers((prev) => prev.map((path, i) => (i === index ? file.path : path)))}
              />
              <div className="w-12 h-12 bg-bg-primary rounded-sm overflow-hidden shrink-0 flex items-center justify-center">
                {thumbnails[file.path] ? (
                  <img src={thumbnails[file.path]} alt="" className="w-full h-full object-cover" />
                ) : (
                  <ImageIcon size={18} className="text-text-secondary" />
                )}
              </div>
              <div className="min-w-0 flex-1">
                <Text variant={TextVariants.small} className="truncate" title={file.path}>
                  {name}
                </Text>
                <Text variant={TextVariants.small} color={TextColors.secondary} className="truncate" title={folder}>
                  {folder}
                </Text>
              </div>
              <div className="text-right shrink-0">
                <Text variant={TextVariants.small} color={isKeeper ? TextColors.accent : TextColors.secondary}>
                  {isKeeper ? t('modals.duplicates.keep') : t('modals.duplicates.extra')}
                </Text>
                {workedPaths.has(file.path) && (
                  <Text variant={TextVariants.small} color={TextColors.secondary}>
                    {t('modals.duplicates.worked')}
                  </Text>
                )}
                {file.modified > 0 && (
                  <Text variant={TextVariants.small} color={TextColors.secondary}>
                    {new Date(file.modified * 1000).toLocaleDateString()}
                  </Text>
                )}
              </div>
            </label>
          );
        })}
      </div>
    </div>
  );

  const renderResults = () => {
    if (error) {
      return (
        <div className="flex flex-col items-center justify-center min-h-48 gap-2">
          <XCircle className="w-16 h-16 text-red-500" />
          <Text variant={TextVariants.heading} className="mt-2 text-center">
            {t('modals.duplicates.failed')}
          </Text>
          <Text>{error}</Text>
          <div className="mt-4">
            <Button onClick={handleClose}>{t('modals.culling.close')}</Button>
          </div>
        </div>
      );
    }
    if (!scan) return null;
    const failedNote = scan.failed.length > 0 && (
      <Text variant={TextVariants.small} color={TextColors.secondary}>
        {t('modals.culling.failedNote', { count: scan.failed.length })}
      </Text>
    );
    if (scan.groups.length === 0) {
      return (
        <div className="flex flex-col items-center justify-center min-h-48 gap-2">
          <CheckCircle className="w-16 h-16 text-green-500" />
          <Text variant={TextVariants.heading} className="mt-2">
            {t('modals.duplicates.noneFound')}
          </Text>
          <Text>{t('modals.duplicates.noneFoundDesc', { total: scan.scanned })}</Text>
          {failedNote}
          <div className="mt-4">
            <Button onClick={handleClose}>{t('modals.culling.done')}</Button>
          </div>
        </div>
      );
    }
    return (
      <>
        <Text variant={TextVariants.title} className="mb-1">
          {t('modals.duplicates.resultsTitle', { groups: scan.groups.length })}
        </Text>
        <Text variant={TextVariants.small} color={TextColors.secondary} className="mb-3">
          {t('modals.duplicates.reclaimable', { size: formatBytes(reclaimable, t) })}
        </Text>
        <div className="grid grid-cols-1 md:grid-cols-[2fr_1fr] gap-3">
          <div className="bg-bg-primary rounded-lg p-2 h-[50vh] overflow-y-auto space-y-2">
            {scan.groups.map(renderGroup)}
          </div>
          <div className="h-[50vh] overflow-y-auto pr-1">{renderRules()}</div>
        </div>
        <div className="mt-2 space-y-1">
          {failedNote}
          <Text variant={TextVariants.small} color={TextColors.secondary}>
            {t('modals.duplicates.marksOnly')}
          </Text>
        </div>
        <div className="flex justify-end items-center gap-3 mt-4">
          <button
            className="px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
            onClick={handleClose}
          >
            {t('modals.culling.cancel')}
          </button>
          <Button
            onClick={() => {
              saveRules(rules);
              onMarkRejected(extras);
            }}
            disabled={extras.length === 0}
          >
            {t('modals.duplicates.markRejected', { extras: extras.length })}
          </Button>
        </div>
      </>
    );
  };

  if (!isMounted) return null;

  return (
    <div
      className={clsx(
        'fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs transition-opacity duration-300 ease-in-out',
        show ? 'opacity-100' : 'opacity-0',
      )}
      onClick={handleClose}
      role="dialog"
      aria-modal="true"
    >
      <div
        className={clsx(
          'bg-surface rounded-lg shadow-xl p-6 w-full transform transition-all duration-300 ease-out',
          stage === 'results' && scan && scan.groups.length > 0 ? 'max-w-5xl' : 'max-w-2xl',
          show ? 'scale-100 opacity-100 translate-y-0' : 'scale-95 opacity-0 -translate-y-4',
        )}
        onClick={(e) => e.stopPropagation()}
      >
        {stage === 'settings' && renderSettings()}
        {stage === 'progress' && renderProgress()}
        {stage === 'results' && renderResults()}
      </div>
    </div>
  );
}
