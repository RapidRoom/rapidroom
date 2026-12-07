// Affected-area preview, adapted from tybiboune/RapidRAW@77872db12e
// (`CyberTimon/RapidRAW#2059`). Holding Alt on a tone, Colour Mixer or Colour
// Grading control shows where that control acts. The choice travels with one
// preview request and is not an adjustment, so it cannot reach history,
// sidecars, exports or caches.
//
// Alt still means fine adjustment (Shift does too). Ctrl+Alt and Meta+Alt stay
// with shortcuts and AltGr. The view appears as soon as Alt is held over a
// marked control, so it does not need the Alt+drag gesture many Linux window
// managers use to move a window. Slider reset stays a label click or double-click.

export type InfluenceKind = 'hsl' | 'tone' | 'grading';

export interface InfluenceTarget {
  kind: InfluenceKind;
  // hsl: band * 3 + slider (0 hue, 1 saturation, 2 luminance); tone: 0 highlights,
  // 1 shadows, 2 whites, 3 blacks; grading: 0 shadows, 1 midtones, 2 highlights
  index: number;
  label: string;
}

export const TONE_INFLUENCE = { highlights: 0, shadows: 1, whites: 2, blacks: 3 } as const;
export const GRADING_INFLUENCE = { shadows: 0, midtones: 1, highlights: 2 } as const;
export const HSL_INFLUENCE_PROPERTIES = ['hue', 'saturation', 'luminance'] as const;

const ATTRIBUTE = 'data-influence';
const LABEL_ATTRIBUTE = 'data-influence-label';

export const influenceAttributes = (target?: InfluenceTarget | null): Record<string, string> =>
  target ? { [ATTRIBUTE]: `${target.kind}:${target.index}`, [LABEL_ATTRIBUTE]: target.label } : {};

export const influenceTargetOf = (element: EventTarget | null): InfluenceTarget | null => {
  if (!(element instanceof Element)) return null;
  const host = element.closest(`[${ATTRIBUTE}]`);
  const [kind, indexText] = host?.getAttribute(ATTRIBUTE)?.split(':') ?? [];
  const index = Number(indexText);
  if ((kind !== 'hsl' && kind !== 'tone' && kind !== 'grading') || !Number.isInteger(index)) return null;
  return { kind, index, label: host?.getAttribute(LABEL_ATTRIBUTE) ?? '' };
};

export const sameInfluence = (a: InfluenceTarget | null, b: InfluenceTarget | null) =>
  a === b || (!!a && !!b && a.kind === b.kind && a.index === b.index && a.label === b.label);

type ModifierEvent = { altKey: boolean; ctrlKey: boolean; metaKey: boolean };

// Shift may be held: it is the other fine-adjustment modifier and does not own Alt.
export const altShowsInfluence = (event: ModifierEvent) => event.altKey && !event.ctrlKey && !event.metaKey;
