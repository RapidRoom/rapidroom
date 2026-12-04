import type { ImageFile } from '../types/library';
import { comboCandidates } from './keyboardUtils';

// Slideshow timings adapted from RapidReady (from rapidready@013c5bfc), MIT.
export const PRESENTATION_INTERVALS = [2, 3, 5, 10] as const;
export const PRESENTATION_HUD_MS = 2500;
export const PRESENTATION_FADE_MS = 350;

export interface LibraryPresentation {
  paths: string[];
  index: number;
  readyPath: string | null;
  playing: boolean;
  seconds: (typeof PRESENTATION_INTERVALS)[number];
  loop: boolean;
}

export const isPresentationImage = (image: ImageFile): boolean =>
  !image.is_video && !image.is_video_project && !image.is_cloud_placeholder;

export function startPresentation(images: readonly ImageFile[], activePath: string | null): LibraryPresentation | null {
  const paths = images.filter(isPresentationImage).map((image) => image.path);
  if (!paths.length) return null;
  return {
    paths,
    index: Math.max(0, paths.indexOf(activePath ?? '')),
    readyPath: null,
    playing: false,
    seconds: 3,
    loop: false,
  };
}

export function presentationIndex(index: number, length: number, direction: number, loop: boolean): number | null {
  const next = index + direction;
  if (length < 2) return null;
  if (next >= 0 && next < length) return next;
  return loop ? ((next % length) + length) % length : null;
}

export function stepPresentation(session: LibraryPresentation, direction: number): LibraryPresentation {
  const next = presentationIndex(session.index, session.paths.length, direction, session.loop);
  if (next === null) return { ...session, playing: false };
  return { ...session, index: next, readyPath: null };
}

export function togglePresentationPlayback(session: LibraryPresentation): LibraryPresentation {
  if (session.paths.length < 2) return session;
  if (!session.playing && session.index === session.paths.length - 1 && !session.loop) {
    return { ...session, playing: true, index: 0, readyPath: null };
  }
  return { ...session, playing: !session.playing };
}

export function schedulePresentationStep(seconds: LibraryPresentation['seconds'], advance: () => void): () => void {
  const timer = window.setTimeout(advance, seconds * 1000);
  return () => window.clearTimeout(timer);
}

const COLORS = ['red', 'yellow', 'green', 'blue'] as const;
const COLOR_KEYS = new Map(COLORS.map((color, index) => [`Digit${6 + index}`, `color_label_${color}`]));
const PRESENTATION_ACTIONS = new Set([
  'toggle_fullscreen',
  'toggle_window_fullscreen',
  'preview_prev',
  'preview_next',
  'cycle_zoom',
  'flag_pick',
  'flag_reject',
  'toggle_pick',
  'toggle_reject',
  'unflag',
  'color_label_none',
  'color_label_purple',
  ...COLOR_KEYS.values(),
  ...Array.from({ length: 6 }, (_, rating) => `rate_${rating}`),
]);

export function presentationAction(
  event: KeyboardEvent,
  bindings: ReadonlyMap<string, string>,
  customBindings: Record<string, string[]> | undefined,
  platform?: string,
): string | undefined {
  const combos = comboCandidates(event, platform).map((combo) => combo.join('+'));
  const bound = combos.map((combo) => bindings.get(combo)).find(Boolean);
  if (bound) return PRESENTATION_ACTIONS.has(bound) ? bound : undefined;
  // Keep the 6–9 defaults local to presentation. An active keymap or custom binding wins.
  const color = combos.map((combo) => COLOR_KEYS.get(combo)).find(Boolean);
  return color && customBindings?.[color] === undefined ? color : undefined;
}
