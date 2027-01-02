import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { ChevronLeft, ChevronRight, Loader2, Maximize, Pause, Play, Repeat, Star, X } from 'lucide-react';
import { motion, useReducedMotion } from 'framer-motion';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { useShownRatings } from '../../../hooks/rapidroom/useShownRatings';
import { useShortcuts } from '../../../hooks/useShortcuts';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { useProcessStore } from '../../../store/useProcessStore';
import { useUIStore } from '../../../store/useUIStore';
import { COLOR_LABELS } from '../../../utils/adjustments';
import FlagBadges from './FlagBadges';
import { executeAppAction } from '../../../utils/appActions';
import { cullingPreviewKey } from '../../../utils/cullingPreviewQueue';
import type { RequestThumbnails } from '../../../utils/thumbnails';
import {
  PRESENTATION_FADE_MS,
  PRESENTATION_HUD_MS,
  PRESENTATION_INTERVALS,
  presentationIndex,
  schedulePresentationStep,
  stepPresentation,
  togglePresentationPlayback,
  type LibraryPresentation as Session,
} from '../../../utils/libraryPresentation';

type Slide = { path: string; src: string };

// The auto-hiding HUD and two-layer preview fade were adapted from RapidReady (from rapidready@013c5bfc), MIT.
export default function LibraryPresentation({
  session,
  requestThumbnails,
}: {
  session: Session;
  requestThumbnails: RequestThumbnails;
}) {
  const { t } = useTranslation();
  const shortcut = useShortcuts();
  const dialog = useRef<HTMLDialogElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const hideHud = useRef<number>(0);
  const [hudVisible, setHudVisible] = useState(true);
  const [failedSource, setFailedSource] = useState<string | null>(null);
  const [slides, setSlides] = useState<{ current: Slide | null; outgoing: Slide | null }>({
    current: null,
    outgoing: null,
  });
  const reducedMotion = useReducedMotion();
  const folder = useLibraryStore((state) => state.currentFolderPath);
  const album = useLibraryStore((state) => state.activeAlbumId);
  const scope = useRef({ folder, album });
  const isAndroid = useSettingsStore((state) => state.osPlatform === 'android');

  const { paths, index, loop, playing, seconds } = session;
  const path = paths[index];
  const photo = useLibraryStore((state) => state.imageList.find((item) => item.path === path));
  const rating = useShownRatings()[path] ?? 0;
  const color = COLOR_LABELS.find(({ name }) => photo?.tags?.includes(`color:${name}`));
  const nearby = useMemo(
    () =>
      [
        ...new Set(
          [0, 1, 2, -1].map((offset) => (offset === 0 ? index : presentationIndex(index, paths.length, offset, loop))),
        ),
      ]
        .filter((entry): entry is number => entry !== null)
        .map((entry) => paths[entry]),
    [paths, index, loop],
  );
  const urls = useProcessStore(
    useShallow((store) =>
      nearby.flatMap((item) => {
        const medium = store.mediumThumbnails[item];
        const small = store.thumbnails[item];
        const preview = store.previews[item];
        return [
          preview?.thumbKey === cullingPreviewKey(medium || small || '') ? preview.url : '',
          medium || '',
          small || '',
        ];
      }),
    ),
  );
  const sourceKey = JSON.stringify(urls.slice(0, 3));

  const updateSession = useCallback(
    (update: (current: Session) => Session) => {
      useUIStore.getState().setUI((state) => {
        const current = state.libraryPresentation;
        if (current?.paths !== paths) return state;
        const next = update(current);
        return next === current ? state : { libraryPresentation: next };
      });
    },
    [paths],
  );

  const close = useCallback(() => useUIStore.getState().setUI({ libraryPresentation: null }), []);
  const revealHud = useCallback(() => {
    setHudVisible(true);
    window.clearTimeout(hideHud.current);
    hideHud.current = window.setTimeout(() => setHudVisible(false), PRESENTATION_HUD_MS);
  }, []);

  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    stage.current?.focus();
    return () => element.close();
  }, []);

  useEffect(() => {
    revealHud();
    return () => window.clearTimeout(hideHud.current);
  }, [revealHud]);

  useEffect(() => {
    if (folder !== scope.current.folder || album !== scope.current.album) close();
  }, [folder, album, close]);

  useEffect(() => requestThumbnails(nearby), [nearby, requestThumbnails]);

  useEffect(() => {
    const nextSources = new Set<string>();
    for (let offset = 3; offset < urls.length; offset += 3) {
      const src = urls[offset] || urls[offset + 1] || urls[offset + 2];
      if (src) nextSources.add(src);
    }
    const images = [...nextSources].map((src) => {
      const image = new Image();
      image.src = src;
      void image.decode().catch(() => undefined);
      return image;
    });
    // Keep the decoded neighbours alive until the prefetch window moves.
    return () => images.forEach((image) => image.removeAttribute('src'));
  }, [urls]);

  useEffect(() => {
    const candidates: string[] = JSON.parse(sourceKey);
    let cancelled = false;
    void (async () => {
      const sources = [...new Set(candidates.filter(Boolean))];
      for (const src of sources) {
        const image = new Image();
        image.src = src;
        try {
          await image.decode();
        } catch {
          if (cancelled) return;
          continue;
        }
        if (cancelled) return;
        setSlides(({ current, outgoing }) => {
          if (current?.path === path && current.src === src) return { current, outgoing };
          return { current: { path, src }, outgoing: current?.path === path || reducedMotion ? null : current };
        });
        updateSession((current) => (current.index === index ? { ...current, readyPath: path } : current));
        return;
      }
      if (!cancelled && sources.length > 0) setFailedSource(`${path}:${sourceKey}`);
    })();
    return () => {
      cancelled = true;
    };
  }, [path, index, sourceKey, reducedMotion, updateSession]);

  const current = slides.current;
  const failed = failedSource === `${path}:${sourceKey}` && current?.path !== path;
  const settled = session.readyPath === path || failed;
  const loading = !failed && current?.path !== path && !urls.slice(0, 3).some(Boolean);

  useEffect(() => {
    if (!playing || !settled) return;
    return schedulePresentationStep(seconds, () =>
      updateSession((current) => {
        if (!current.playing || current.index !== index || current.seconds !== seconds || current.loop !== loop) {
          return current;
        }
        const next = stepPresentation(current, 1);
        return next === current ? { ...current, playing: false } : next;
      }),
    );
  }, [index, playing, seconds, loop, settled, updateSession]);

  const refocus = () => stage.current?.focus();
  const move = (direction: number) => updateSession((current) => stepPresentation(current, direction));
  const button =
    'grid h-10 w-10 shrink-0 place-items-center rounded hover:bg-white/20 focus-visible:outline focus-visible:outline-white disabled:opacity-40';
  const imageClass = 'pointer-events-none absolute inset-0 h-full w-full select-none object-contain';
  const label = path.split(/[\\/]/).pop()?.split('?vc=')[0] ?? path;

  return createPortal(
    <dialog
      ref={dialog}
      aria-label={t('library.presentation.title')}
      className="fixed inset-0 m-0 h-full max-h-none w-full max-w-none overflow-hidden border-0 bg-black p-0 text-white"
      onCancel={(event) => {
        event.preventDefault();
        close();
      }}
      onPointerMove={revealHud}
      onPointerDown={revealHud}
      onKeyDown={revealHud}
    >
      <div ref={stage} tabIndex={-1} className="absolute inset-0 outline-none">
        {slides.outgoing && !failed && (
          <img alt="" draggable={false} className={imageClass} src={slides.outgoing.src} />
        )}
        {current && !failed && (
          <motion.img
            key={current.path + current.src}
            initial={slides.outgoing ? { opacity: 0 } : false}
            animate={{ opacity: 1 }}
            transition={{ duration: PRESENTATION_FADE_MS / 1000, ease: 'easeInOut' }}
            onAnimationComplete={() =>
              setSlides((shown) => (shown.current === current && shown.outgoing ? { current, outgoing: null } : shown))
            }
            alt={current.path === path ? label : ''}
            draggable={false}
            className={imageClass}
            src={current.src}
          />
        )}
        {loading && (
          <div className="absolute inset-0 grid place-items-center" role="status" aria-busy="true">
            <Loader2 size={32} className="animate-spin motion-reduce:animate-none" aria-hidden="true" />
          </div>
        )}
        {failed && (
          <p className="absolute inset-0 grid place-items-center" role="status">
            {t('library.presentation.previewUnavailable')}
          </p>
        )}
      </div>
      <div
        className={`absolute inset-x-0 bottom-6 mx-auto flex w-max max-w-full flex-wrap items-center justify-center gap-1 rounded-lg bg-black/80 p-2 transition-opacity motion-reduce:transition-none has-[:focus-visible]:pointer-events-auto has-[:focus-visible]:opacity-100 ${hudVisible ? 'opacity-100' : 'pointer-events-none opacity-0'}`}
      >
        <button
          type="button"
          className={button}
          aria-label={t('library.presentation.previous')}
          {...shortcut('preview_prev')}
          onClick={() => {
            move(-1);
            refocus();
          }}
          disabled={presentationIndex(index, paths.length, -1, loop) === null}
        >
          <ChevronLeft size={22} />
        </button>
        <button
          type="button"
          className={button}
          aria-label={t(playing ? 'library.presentation.pause' : 'library.presentation.play')}
          {...shortcut('cycle_zoom')}
          onClick={() => {
            updateSession(togglePresentationPlayback);
            refocus();
          }}
          disabled={paths.length < 2}
        >
          {playing ? <Pause size={20} /> : <Play size={20} />}
        </button>
        <button
          type="button"
          className={button}
          aria-label={t('library.presentation.next')}
          {...shortcut('preview_next')}
          onClick={() => {
            move(1);
            refocus();
          }}
          disabled={presentationIndex(index, paths.length, 1, loop) === null}
        >
          <ChevronRight size={22} />
        </button>
        <select
          className="h-10 rounded bg-neutral-900 px-2 text-sm"
          aria-label={t('library.presentation.interval')}
          value={seconds}
          onChange={(event) => {
            const value = PRESENTATION_INTERVALS.find((item) => item === Number(event.target.value));
            if (value) updateSession((current) => ({ ...current, seconds: value }));
            refocus();
          }}
        >
          {PRESENTATION_INTERVALS.map((value) => (
            <option key={value} value={value}>
              {t('library.presentation.seconds', { seconds: value })}
            </option>
          ))}
        </select>
        <button
          type="button"
          className={`${button} ${loop ? 'bg-white/25' : ''}`}
          aria-pressed={loop}
          aria-label={t('library.presentation.loop')}
          onClick={() => {
            updateSession((current) => ({ ...current, loop: !current.loop }));
            refocus();
          }}
        >
          <Repeat size={20} />
        </button>
        <span className="flex items-center gap-2 px-2 text-sm tabular-nums">
          {index + 1} / {paths.length}
          {rating > 0 && (
            <span className="flex items-center gap-1">
              {rating}
              <Star size={13} fill="currentColor" />
            </span>
          )}
          {color && (
            <span aria-hidden="true" className="h-2.5 w-2.5 rounded-full" style={{ backgroundColor: color.color }} />
          )}
          <FlagBadges flag={photo?.flag ?? null} hasPrecedingBadge={false} />
        </span>
        {!isAndroid && (
          <button
            type="button"
            className={button}
            aria-label={t('settings.keybinds.actions.toggle_window_fullscreen')}
            {...shortcut('toggle_window_fullscreen')}
            onClick={() => {
              executeAppAction('toggle_window_fullscreen');
              refocus();
            }}
          >
            <Maximize size={20} />
          </button>
        )}
        <button
          type="button"
          className={button}
          aria-label={t('library.presentation.close')}
          {...shortcut('toggle_fullscreen')}
          onClick={close}
        >
          <X size={22} />
        </button>
      </div>
    </dialog>,
    document.body,
  );
}
