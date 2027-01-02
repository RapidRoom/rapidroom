import { useEffect, useMemo, useRef, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import clsx from 'clsx';
import { Image as ImageIcon } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { List, type RowComponentProps } from 'react-window';
import { toast } from 'react-toastify';
import { useProcessStore } from '../../store/useProcessStore';
import { TextColors, TextVariants } from '../../types/typography';
import { Invokes } from '../../types/invokes';
import { invoke } from '@tauri-apps/api/core';
import { errorText } from '../../utils/errors';
import { CardPreviews } from '../../utils/rapidroom/cardPreviews';
import { formatCoordinates } from '../../utils/rapidroom/parseLocation';
import { chosenSince } from '../../utils/rapidroom/pendingValues';
import { placePhotos } from '../../utils/rapidroom/photoLocations';
import {
  correctionFromPair,
  formatCorrection,
  guessCorrection,
  knownPoints,
  parseCorrection,
  proposePlaces,
  reasonToKeep,
  type KnownPoint,
  type PhotoMoment,
  type Proposal,
} from '../../utils/rapidroom/placeMatching';
import {
  asPoint,
  closeSetLocationFrom,
  openFolderPhotos,
  pointsOfPhotos,
  readGpx,
  readMoments,
  useSetLocationFrom,
} from '../../utils/rapidroom/setLocationFrom';
import Button from '../ui/Button';
import Text from '../ui/Text';
import LibraryModalFrame from './LibraryModalFrame';
import { CalmSpinner } from './ProcessingProgressBar';

const ROW_HEIGHT = 44;
const LIST_HEIGHT = 308;
const DEFAULT_GAP_MINUTES = 30;
const LONGEST_GAP_MINUTES = 24 * 60;
const PHONE_PHOTOS = ['heic', 'heif', 'hif', 'jpg', 'jpeg', 'dng', 'avif', 'png', 'webp', 'tif', 'tiff'];

type SourceKind = 'thisFolder' | 'folder' | 'photos' | 'gpx';

interface Source {
  kind: SourceKind;
  points: KnownPoint[];
  /** For a comparison of two photos; a track has none. */
  photos: PhotoMoment[];
  without: number;
  away: number;
}

const fileName = (path: string) => path.split('?vc=')[0].split(/[\\/]/).pop() ?? path;

const extensions = (names: string[]) => names.flatMap((name) => [name, name.toUpperCase()]);

const useTexts = () => {
  const { i18n } = useTranslation();
  return useMemo(() => {
    const time = new Intl.DateTimeFormat(i18n.language, { dateStyle: 'medium', timeStyle: 'medium', timeZone: 'UTC' });
    const unit = (name: 'minute' | 'hour' | 'day', value: number) =>
      new Intl.NumberFormat(i18n.language, { style: 'unit', unit: name, maximumFractionDigits: 0 }).format(value);
    return {
      clock: (seconds: number | null) => (seconds === null ? '–' : time.format(seconds * 1000)),
      gap: (seconds: number) => {
        const minutes = Math.round(seconds / 60);
        if (minutes < 120) return unit('minute', minutes);
        return minutes < 48 * 60 ? unit('hour', minutes / 60) : unit('day', minutes / 1440);
      },
    };
  }, [i18n.language]);
};

function Picture({ path, previews }: { path: string; previews: CardPreviews }) {
  const thumbnail = useProcessStore((state) => state.thumbnails[path]);
  const [url, setUrl] = useState(() => previews.get(path));
  useEffect(() => (thumbnail ? undefined : previews.request(path, setUrl)), [path, previews, thumbnail]);
  const shown = thumbnail ?? url;
  return (
    <span className="flex h-9 w-12 shrink-0 items-center justify-center overflow-hidden rounded-sm bg-bg-primary">
      {shown ? (
        <img alt="" className="max-h-full max-w-full object-contain" draggable={false} src={shown} />
      ) : (
        <ImageIcon aria-hidden className="text-text-secondary opacity-50" size={16} />
      )}
    </span>
  );
}

/** What the user ticked or not. A tick is for the place that was shown then. */
type Ticks = Record<string, { isOn: boolean; place: string }>;

const isTicked = ({ gps, isUnsure, path, without }: Proposal, ticks: Ticks) => {
  if (without || !gps) return false;
  const tick = ticks[path];
  return !tick || (tick.isOn && tick.place !== formatCoordinates(gps)) ? !isUnsure : tick.isOn;
};

interface ProposalRowProps {
  correction: number;
  moments: PhotoMoment[];
  onTick(proposal: Proposal, isOn: boolean): void;
  previews: CardPreviews;
  proposals: Proposal[];
  ticks: Ticks;
}

function ProposalRow({
  correction,
  index,
  moments,
  onTick,
  previews,
  proposals,
  style,
  ticks,
}: RowComponentProps<ProposalRowProps>) {
  const { t } = useTranslation();
  const texts = useTexts();
  const { clock, path } = moments[index];
  const proposal = proposals[index];
  const { gps, isBetween, isUnsure, seconds, without } = proposal;
  const gap = seconds === null || !Number.isFinite(seconds) ? null : texts.gap(seconds);
  const away = gap && t('photoLocation.from.gapAway', { gap });
  return (
    <div className="flex items-center gap-2 border-b border-surface px-2 text-xs" style={style}>
      <input
        aria-label={fileName(path)}
        checked={isTicked(proposal, ticks)}
        className={clsx('shrink-0', without && 'invisible')}
        disabled={without !== null}
        onChange={(event) => onTick(proposal, event.target.checked)}
        type="checkbox"
      />
      <Picture key={path} path={path} previews={previews} />
      <span className="min-w-0 flex-1">
        <span className="block truncate text-text-primary" title={path}>
          {fileName(path)}
        </span>
        <span className="block truncate text-text-secondary">
          {texts.clock(clock === null ? null : clock + correction)}
        </span>
      </span>
      <span className={clsx('shrink-0 text-right', without && 'text-text-secondary')}>
        {gps && !without && <span className="block text-text-primary">{formatCoordinates(gps)}</span>}
        {without && (
          <span className="block">
            {t(without === 'isRemoved' ? 'photoLocation.removed' : `photoLocation.from.without.${without}`)}
          </span>
        )}
        {(!without || without === 'tooFar') && away && (
          <span className="block text-text-secondary">
            {isBetween && !isUnsure ? `${away}, ${t('photoLocation.from.between')}` : away}
            {isUnsure && <span className="text-accent"> · {t('photoLocation.from.unsure')}</span>}
          </span>
        )}
      </span>
    </div>
  );
}

interface PairRowProps {
  chosen: string | null;
  onChoose(path: string): void;
  photos: PhotoMoment[];
  previews: CardPreviews;
}

function PairRow({ chosen, index, onChoose, photos, previews, style }: RowComponentProps<PairRowProps>) {
  const texts = useTexts();
  const { clock, path } = photos[index];
  return (
    <div style={style}>
      <button
        aria-pressed={chosen === path}
        className={clsx(
          'flex h-full w-full items-center gap-2 border-b border-surface px-2 text-left text-xs',
          chosen === path ? 'bg-accent/30' : 'hover:bg-bg-primary',
        )}
        onClick={() => onChoose(path)}
        type="button"
      >
        <Picture key={path} path={path} previews={previews} />
        <span className="min-w-0 flex-1">
          <span className="block truncate text-text-primary" title={path}>
            {fileName(path)}
          </span>
          <span className="block truncate text-text-secondary">{texts.clock(clock)}</span>
        </span>
      </button>
    </div>
  );
}

const inOrder = (moments: PhotoMoment[]) =>
  [...moments].sort((a, b) => (a.clock ?? Infinity) - (b.clock ?? Infinity) || a.path.localeCompare(b.path));

function SetLocationFrom({ paths }: { paths: string[] }) {
  // A rename started before the window opened can still end while it is open.
  const [now] = useState(chosenSince);
  const { t } = useTranslation();
  const [moments, setMoments] = useState<PhotoMoment[] | null>(null);
  const [source, setSource] = useState<Source | null>(null);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [error, setError] = useState('');
  const [gapText, setGapText] = useState(String(DEFAULT_GAP_MINUTES));
  const [correctionText, setCorrectionText] = useState('');
  const [replace, setReplace] = useState(false);
  const [ticks, setTicks] = useState<Ticks>({});
  const [pair, setPair] = useState<{ camera: string | null; phone: string | null } | null>(null);
  const [previews, setPreviews] = useState<CardPreviews | null>(null);
  const run = useRef(0);

  const load = async (read: (isStopped: () => boolean) => Promise<Source | null>) => {
    const id = ++run.current;
    const isStopped = () => run.current !== id;
    setError('');
    setSource(null);
    setPair(null);
    setProgress({ done: 0, total: 0 });
    try {
      const found = await read(isStopped);
      if (!isStopped()) setSource(found);
    } catch (err) {
      if (!isStopped()) setError(errorText(err));
    } finally {
      if (!isStopped()) setProgress(null);
    }
  };

  const loadPhotos = (kind: SourceKind, list: () => string[] | Promise<string[]>) =>
    load(async (isStopped) => {
      const names = await list();
      const read = await readMoments(names, true, isStopped, (done, total) => {
        if (!isStopped()) setProgress({ done, total });
      });
      if (!read) return null;
      const photos = inOrder(pointsOfPhotos(read));
      const away = read.filter((moment) => moment.isAway).length;
      return { kind, photos, points: photos.map(asPoint), without: read.length - photos.length - away, away };
    });

  useEffect(() => {
    const shown = new CardPreviews();
    setPreviews(shown);
    let isGone = false;
    readMoments(paths, false, () => isGone)
      .then((read) => read && setMoments(inOrder(read)))
      .catch((err) => !isGone && setError(errorText(err)));
    void loadPhotos('thisFolder', openFolderPhotos);
    return () => {
      isGone = true;
      run.current++;
      shown.close();
    };
  }, []);

  const choose = async (kind: SourceKind) => {
    if (kind === 'thisFolder') return loadPhotos(kind, openFolderPhotos);
    if (kind === 'folder') {
      const folder = await open({ directory: true, multiple: false });
      if (typeof folder === 'string')
        await loadPhotos(kind, () => invoke<string[]>(Invokes.ListPhotosBelow, { folder }));
      return;
    }
    const isGpx = kind === 'gpx';
    const files = await open({
      multiple: true,
      filters: [
        isGpx
          ? { name: 'GPX', extensions: extensions(['gpx']) }
          : { name: t('photoLocation.from.photos'), extensions: extensions(PHONE_PHOTOS) },
      ],
    });
    if (!Array.isArray(files) || files.length === 0) return;
    if (!isGpx) return loadPhotos(kind, () => files);
    await load(async () => {
      const { leftOut, points } = await readGpx(files);
      return { kind, points, photos: [], without: leftOut, away: 0 };
    });
  };

  const gapMinutes = Number(gapText);
  const isGapValid = gapText.trim() !== '' && gapMinutes >= 0 && gapMinutes <= LONGEST_GAP_MINUTES;
  const correction = parseCorrection(correctionText);
  const known = useMemo(() => knownPoints(source?.points ?? []), [source]);
  const sources = useMemo(() => new Set(source?.photos.map(({ path }) => path)), [source]);
  const longestGap = gapMinutes * 60;
  const isReady = moments !== null && !!source && source.points.length > 0 && isGapValid && correction !== null;
  const proposals = useMemo(
    () => (isReady ? proposePlaces(moments, known, { longestGap, correction, replace, sources }) : []),
    [isReady, moments, known, longestGap, correction, replace, sources],
  );
  const guess = useMemo(() => {
    if (!isReady || correction !== 0) return null;
    const asked = moments.filter((moment) => !reasonToKeep(moment, { replace, sources }));
    const guessed = guessCorrection(asked, known, longestGap);
    if (guessed === null) return null;
    const placed = proposePlaces(asked, known, { longestGap, correction: guessed, replace, sources });
    return {
      correction: guessed,
      number: placed.filter(({ isUnsure, without }) => !without && !isUnsure).length,
      total: asked.length,
    };
  }, [isReady, moments, known, longestGap, correction, replace, sources]);
  const placed = proposals.filter((proposal) => isTicked(proposal, ticks));
  const unsure = proposals.filter(({ isUnsure }) => isUnsure).length;
  const onTick = ({ gps, path }: Proposal, isOn: boolean) =>
    setTicks((old) => ({ ...old, [path]: { isOn, place: formatCoordinates(gps!) } }));
  const assumed = (['exact', 'sameClock', 'thisComputer'] as const)
    .map((basis) => ({ basis, number: proposals.filter((proposal) => proposal.basis === basis).length }))
    .filter(({ number }) => number > 0);

  const cameraPhotos = (moments ?? []).filter((moment) => !sources.has(moment.path) && moment.clock !== null);
  const pairCorrection = useMemo(() => {
    const camera = cameraPhotos.find(({ path }) => path === pair?.camera);
    const phone = source?.photos.find(({ path }) => path === pair?.phone);
    return camera && phone ? correctionFromPair(camera, phone, known) : null;
  }, [pair, moments, source, known]);

  const apply = () => {
    closeSetLocationFrom();
    try {
      const names = now(placed.map(({ path }) => path));
      const shown = new Map(moments!.map(({ gps, isRemoved, path }) => [path, { gps, removed: isRemoved }]));
      void placePhotos(
        new Map(placed.map(({ gps, path }, index) => [names[index], { gps: gps!, seen: shown.get(path)! }])),
      );
    } catch (error) {
      toast.error(String(error));
    }
  };

  const fieldClass = (isValid: boolean) =>
    clsx(
      'rounded-md border bg-bg-primary px-2 py-1 text-sm text-text-primary',
      isValid ? 'border-surface focus:border-accent' : 'border-red-500',
    );
  const smallButton = 'bg-surface! text-text-primary! px-3! py-1.5! text-sm! border border-border-color';
  const none = source && source.points.length === 0;

  return (
    <LibraryModalFrame
      footer={
        pair ? (
          <>
            <Button className="bg-surface text-text-primary" onClick={() => setPair(null)}>
              {t('photoLocation.from.back')}
            </Button>
            <Button
              disabled={pairCorrection === null}
              onClick={() => {
                setCorrectionText(formatCorrection(pairCorrection!));
                setPair(null);
              }}
            >
              {t('photoLocation.from.use', { correction: formatCorrection(pairCorrection ?? 0) })}
            </Button>
          </>
        ) : (
          <>
            <Button className="bg-surface text-text-primary" onClick={closeSetLocationFrom}>
              {t('stacks.cancel')}
            </Button>
            <Button disabled={placed.length === 0} onClick={apply}>
              {t('photoLocation.from.apply', { number: placed.length })}
            </Button>
          </>
        )
      }
      isOpen
      onClose={closeSetLocationFrom}
      title={t('photoLocation.from.title')}
      widthClassName="max-w-3xl"
    >
      {pair && previews && source ? (
        <div className="space-y-3">
          <Text variant={TextVariants.small}>{t('photoLocation.from.pairHint')}</Text>
          <div className="grid grid-cols-2 gap-3">
            {(
              [
                ['camera', cameraPhotos],
                ['phone', source.photos],
              ] as const
            ).map(([side, photos]) => (
              <List
                className="rounded-md border border-surface"
                key={side}
                rowComponent={PairRow}
                rowCount={photos.length}
                rowHeight={ROW_HEIGHT}
                rowProps={{
                  chosen: pair[side],
                  onChoose: (path: string) => setPair({ ...pair, [side]: path }),
                  photos,
                  previews,
                }}
                style={{ height: LIST_HEIGHT }}
              />
            ))}
          </div>
        </div>
      ) : (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center gap-2">
            <Text variant={TextVariants.label}>{t('photoLocation.from.source')}</Text>
            {(['thisFolder', 'folder', 'photos', 'gpx'] as const).map((kind) => (
              <Button
                aria-pressed={source?.kind === kind}
                className={clsx(smallButton, source?.kind === kind && 'border-accent!')}
                disabled={progress !== null}
                key={kind}
                onClick={() => void choose(kind)}
              >
                {t(`photoLocation.from.${kind}`)}
              </Button>
            ))}
          </div>
          <div className="min-h-5" role="status">
            {progress && (
              <Text className="flex items-center gap-2" variant={TextVariants.small}>
                <CalmSpinner size={14} />
                {t('photoLocation.from.reading', progress)}
              </Text>
            )}
            {source && !none && (
              <Text variant={TextVariants.small}>
                {t(source.kind === 'gpx' ? 'photoLocation.from.foundPoints' : 'photoLocation.from.foundPhotos', {
                  found: source.points.length,
                  without: source.without,
                })}
              </Text>
            )}
            {none && (
              <Text variant={TextVariants.small}>
                {t(source.kind === 'gpx' ? 'photoLocation.from.noneGpx' : 'photoLocation.from.nonePhotos')}
              </Text>
            )}
            {!!source?.away && (
              <Text color={TextColors.error} variant={TextVariants.small}>
                {t('photoLocation.from.unread', { number: source.away })}
              </Text>
            )}
          </div>
          {error && (
            <Text color={TextColors.error} role="alert" variant={TextVariants.small}>
              {error}
            </Text>
          )}
          <div className="flex flex-wrap items-center gap-x-5 gap-y-2 text-sm">
            <label className="flex items-center gap-2">
              {t('photoLocation.from.gap')}
              <input
                className={clsx(fieldClass(isGapValid), 'w-20 text-right')}
                max={LONGEST_GAP_MINUTES}
                min={0}
                onChange={(event) => setGapText(event.target.value)}
                type="number"
                value={gapText}
              />
              {t('photoLocation.from.minutes')}
            </label>
            <label className="flex items-center gap-2" data-tooltip={t('photoLocation.from.correctionHint')}>
              {t('photoLocation.from.correction')}
              <input
                aria-invalid={correction === null}
                className={clsx(fieldClass(correction !== null), 'w-24 text-right')}
                onChange={(event) => setCorrectionText(event.target.value)}
                placeholder="+0:00"
                type="text"
                value={correctionText}
              />
            </label>
            <Button
              className={smallButton}
              disabled={cameraPhotos.length === 0 || !source?.photos.length}
              onClick={() => setPair({ camera: null, phone: null })}
            >
              {t('photoLocation.from.twoPhotos')}
            </Button>
            <label className="flex items-center gap-2">
              <input checked={replace} onChange={(event) => setReplace(event.target.checked)} type="checkbox" />
              {t('photoLocation.from.replace')}
            </label>
          </div>
          {assumed.map(({ basis, number }) => (
            <Text key={basis} variant={TextVariants.small}>
              {t(`photoLocation.from.basis.${basis}`, {
                number,
                zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
              })}
            </Text>
          ))}
          {unsure > 0 && (
            <Text className="text-accent!" variant={TextVariants.small}>
              {t('photoLocation.from.unsureHint', { number: unsure })}
            </Text>
          )}
          {guess && (
            <div className="flex items-center gap-3 rounded-md border border-accent px-3 py-2">
              <Text className="flex-1" variant={TextVariants.small}>
                {t('photoLocation.from.guess', { ...guess, correction: formatCorrection(guess.correction) })}
              </Text>
              <Button className={smallButton} onClick={() => setCorrectionText(formatCorrection(guess.correction))}>
                {t('photoLocation.from.use', { correction: formatCorrection(guess.correction) })}
              </Button>
            </div>
          )}
          {isReady && previews && (
            <List
              className="rounded-md border border-surface"
              rowComponent={ProposalRow}
              rowCount={moments.length}
              rowHeight={ROW_HEIGHT}
              rowProps={{ correction, moments, onTick, previews, proposals, ticks }}
              style={{ height: Math.min(moments.length * ROW_HEIGHT + 2, LIST_HEIGHT) }}
            />
          )}
        </div>
      )}
    </LibraryModalFrame>
  );
}

/** "Set Location From…": places for camera photos from phone photos or a GPX track (#1225). */
export default function SetLocationFromModal() {
  const paths = useSetLocationFrom((state) => state.paths);
  return paths && <SetLocationFrom key={paths.join('\n')} paths={paths} />;
}
