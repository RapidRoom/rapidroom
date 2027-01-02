import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import clsx from 'clsx';
import { Image as ImageIcon } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { MAX_HDR_PHOTOS, queueHdrMerges, readBracketFacts, type BracketFacts } from '../../store/rapidroomHdrQueue';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useModalGate } from '../../store/useUIStore';
import { Invokes } from '../../types/invokes';
import type { HdrSettings, ImageFile } from '../../types/library';
import { TextColors, TextVariants } from '../../types/typography';
import { closeHdrBrackets, useHdrBracketRequest } from '../../utils/rapidroom/hdrBracketRequest';
import { findHdrBrackets, type HdrBracket } from '../../utils/rapidroom/hdrBrackets';
import { rememberedHdrSettings } from '../../utils/rapidroom/hdrSettings';
import { requestThumbnails } from '../../utils/thumbnails';
import Button from '../ui/Button';
import Switch from '../ui/Switch';
import Text from '../ui/Text';
import { CalmSpinner } from '../modals/ProcessingProgressBar';
import { HdrDeghostLevel } from './HdrMergeOptions';

type Bracket = HdrBracket & BracketFacts;

interface Found {
  brackets: Bracket[];
  unread: number;
}

const canMerge = ({ paths }: Bracket) => paths.length <= MAX_HDR_PHOTOS;
const nameOf = (path: string) => path.split(/[\\/]/).at(-1);

const findIn = async (photos: ImageFile[]): Promise<Found> => {
  const exif = await invoke<Record<string, Record<string, string>>>(Invokes.ReadExifForPaths, {
    paths: photos.map(({ path }) => path),
  });
  const { brackets, unread } = findHdrBrackets(
    photos.map(({ path, stack }) => ({ path, stack, exif: exif[path] ?? null })),
  );
  const facts = brackets.length > 0 ? await readBracketFacts(brackets.map(({ paths }) => paths)) : [];
  return { brackets: brackets.map((bracket, index) => ({ ...bracket, ...facts[index] })), unread };
};

interface BracketRowProps {
  bracket: Bracket;
  isChecked: boolean;
  onChange(bracket: Bracket, isChecked: boolean): void;
}

/** A folder can hold thousands: only the rows in view ask for thumbnails, and a new thumbnail draws only its own row. */
const BracketRow = memo(function BracketRow({ bracket, isChecked, onChange }: BracketRowProps) {
  const { t, i18n } = useTranslation();
  const { doubt, isMerged, merged, paths, stops } = bracket;
  const row = useRef<HTMLLabelElement>(null);
  const [isInView, setIsInView] = useState(false);
  const thumbnails = useProcessStore(useShallow((state) => paths.map((path) => state.thumbnails[path])));
  useEffect(() => {
    const observer = new IntersectionObserver((entries) => setIsInView(entries.at(-1)!.isIntersecting), {
      rootMargin: '200px',
    });
    if (row.current) observer.observe(row.current);
    return () => observer.disconnect();
  }, []);
  useEffect(() => (isInView ? requestThumbnails(paths) : undefined), [isInView, paths]);
  const format = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1, signDisplay: 'exceptZero' });
  const isPossible = canMerge(bracket);
  const note = !isPossible
    ? t('modals.hdrBrackets.tooMany', { number: MAX_HDR_PHOTOS })
    : merged
      ? t('modals.hdrBrackets.alreadyMerged', { name: merged })
      : isMerged
        ? t('modals.hdrBrackets.alreadyMergedStack')
        : doubt && t(`modals.hdrBrackets.doubts.${doubt}`);
  return (
    <label
      ref={row}
      className={clsx(
        'flex items-center gap-3 rounded-md p-2 hover:bg-card-active',
        isPossible ? 'cursor-pointer' : 'opacity-60',
      )}
    >
      <input
        type="checkbox"
        checked={isChecked}
        disabled={!isPossible}
        onChange={(event) => onChange(bracket, event.target.checked)}
      />
      <div className="flex flex-wrap gap-1 flex-1 min-w-0">
        {paths.map((path, index) => (
          <div
            key={path}
            className="w-14 h-10 bg-bg-tertiary rounded-sm overflow-hidden shrink-0 flex items-center justify-center"
            data-tooltip={nameOf(path)}
          >
            {thumbnails[index] ? (
              <img src={thumbnails[index]} alt="" className="w-full h-full object-cover" />
            ) : (
              <ImageIcon size={14} className="text-text-secondary" />
            )}
          </div>
        ))}
      </div>
      <div className="w-56 shrink-0">
        <Text variant={TextVariants.small} color={TextColors.primary} className="truncate">
          {nameOf(paths[0])}
        </Text>
        <Text variant={TextVariants.small} color={TextColors.secondary}>
          {t('library.jobs.images', { count: paths.length })} · {stops.map((stop) => format.format(stop)).join(' / ')}{' '}
          EV
        </Text>
        {note && (
          <Text variant={TextVariants.small} color={TextColors.accent}>
            {note}
          </Text>
        )}
      </div>
    </label>
  );
});

function BracketsDialog({ photos }: { photos: ImageFile[] }) {
  const { t } = useTranslation();
  const [found, setFound] = useState<Found | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [checked, setChecked] = useState<ReadonlySet<Bracket>>(new Set());
  const [settings, setSettings] = useState<HdrSettings>(rememberedHdrSettings);
  const isStacking = useLibraryStore((state) => state.stackMergedResults);
  useModalGate(true, closeHdrBrackets);

  useEffect(() => {
    let isCurrent = true;
    findIn(photos).then(
      (result) => {
        if (!isCurrent) return;
        setFound(result);
        // What is in doubt or done already waits for the user's tick.
        setChecked(
          new Set(
            result.brackets.filter(
              (bracket) => canMerge(bracket) && !bracket.doubt && !bracket.isMerged && !bracket.merged,
            ),
          ),
        );
      },
      (err) => isCurrent && setError(String(err)),
    );
    return () => {
      isCurrent = false;
    };
  }, [photos]);

  const possible = useMemo(() => found?.brackets.filter(canMerge) ?? [], [found]);
  const toggle = useCallback(
    (bracket: Bracket, isChecked: boolean) =>
      setChecked((current) => {
        const next = new Set(current);
        if (isChecked) next.add(bracket);
        else next.delete(bracket);
        return next;
      }),
    [],
  );
  const start = async () => {
    const chosen = possible.filter((bracket) => checked.has(bracket));
    if (await queueHdrMerges(chosen, settings)) closeHdrBrackets();
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="merge-brackets-title"
      className="bg-surface rounded-lg shadow-xl p-6 w-full max-w-3xl mx-4"
      onClick={(event) => event.stopPropagation()}
    >
      <Text as="h2" id="merge-brackets-title" variant={TextVariants.title} className="mb-1">
        {t('modals.hdrBrackets.title')}
      </Text>
      {!found && !error && (
        <div className="flex items-center gap-3 min-h-32 justify-center">
          <CalmSpinner className="text-accent" size={24} />
          <Text>{t('modals.hdrBrackets.searching')}</Text>
        </div>
      )}
      {error && (
        <Text role="alert" color={TextColors.error} className="my-6">
          {error}
        </Text>
      )}
      {found && (
        <>
          <Text variant={TextVariants.small} color={TextColors.secondary} className="mb-3">
            {[
              t('library.jobs.images', { count: photos.length }),
              t('modals.hdrBrackets.found', { number: found.brackets.length }),
              found.unread > 0 && t('modals.hdrBrackets.unread', { number: found.unread }),
            ]
              .filter(Boolean)
              .join(' · ')}
          </Text>
          {found.brackets.length === 0 ? (
            <Text className="my-6">{t('modals.hdrBrackets.explanation')}</Text>
          ) : (
            <>
              <label className="flex items-center gap-3 px-2 pb-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={checked.size > 0 && checked.size === possible.length}
                  ref={(input) => {
                    if (input) input.indeterminate = checked.size > 0 && checked.size < possible.length;
                  }}
                  onChange={(event) => setChecked(new Set(event.target.checked ? possible : []))}
                />
                <Text variant={TextVariants.label}>{t('library.header.selectAll')}</Text>
              </label>
              <div className="bg-bg-primary rounded-lg p-1 max-h-[45vh] overflow-y-auto custom-scrollbar">
                {found.brackets.map((bracket) => (
                  <BracketRow
                    key={bracket.paths[0]}
                    bracket={bracket}
                    isChecked={checked.has(bracket)}
                    onChange={toggle}
                  />
                ))}
              </div>
              <div className="grid grid-cols-1 md:grid-cols-2 gap-x-8 gap-y-3 mt-4">
                <HdrDeghostLevel
                  value={settings.deghost}
                  onChange={(deghost) => setSettings((current) => ({ ...current, deghost }))}
                />
                <div className="flex flex-col gap-3">
                  <Switch
                    label={t('modals.merge.autoCrop')}
                    tooltip={t('modals.merge.autoCropHint')}
                    checked={settings.autoCrop}
                    onChange={(autoCrop) => setSettings((current) => ({ ...current, autoCrop }))}
                  />
                  <Switch
                    label={t('stacks.mergedResults')}
                    checked={isStacking}
                    onChange={(stackMergedResults) => useLibraryStore.getState().setLibrary({ stackMergedResults })}
                  />
                </div>
              </div>
            </>
          )}
        </>
      )}
      <div className="flex justify-end gap-3 mt-6">
        <button
          className="px-4 py-2 rounded-md text-text-secondary hover:bg-card-active transition-colors"
          onClick={closeHdrBrackets}
        >
          {found && found.brackets.length === 0 ? t('modals.merge.close') : t('modals.merge.cancel')}
        </button>
        {possible.length > 0 && (
          <Button onClick={() => void start()} disabled={checked.size === 0}>
            {t('contextMenus.merge.title')} ({checked.size})
          </Button>
        )}
      </div>
    </div>
  );
}

export default function MergeBracketsModal() {
  const photos = useHdrBracketRequest((state) => state.photos);
  if (!photos) return null;
  return (
    <div
      className="fixed inset-0 flex items-center justify-center z-50 bg-black/30 backdrop-blur-xs has-[[data-calm-spinner]]:bg-black/55 has-[[data-calm-spinner]]:backdrop-blur-none"
      onClick={closeHdrBrackets}
    >
      <BracketsDialog photos={photos} />
    </div>
  );
}
