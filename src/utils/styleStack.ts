import type { Preset } from '../types/editor';
import { COPYABLE_ADJUSTMENT_KEYS, normalizeLoadedAdjustments, type Adjustments } from './adjustments';
import { sameAdjustmentValue } from './editHistory';
import { withPhotoValues, type PresetPhoto } from './rapidroom/lightroomNumbers';
import { eyesOf, mergeEyes } from './rapidroom/sectionEyes';
import { mixPresetAdjustments } from './presetAmount';

export const STYLE_STACK_LIMIT = 3;
const STYLE_STACK_LIMIT_MESSAGE = 'Up to 3 Styles. Remove one first.';

export interface StyleEntry {
  presetId: string;
  name: string;
  amount: number;
  adjustments: Partial<Adjustments>;
  bakedIn?: boolean;
}

type Segment = string | { id: string; fallback: unknown };
export interface ManualOverride {
  path: Segment[];
  value?: unknown;
  remove?: boolean;
  order?: string[];
}

export interface StyleStack {
  version: 1;
  base: Adjustments;
  entries: StyleEntry[];
  overrides: ManualOverride[];
  result: Adjustments;
}

/** A saved stack in today's shape. One from before `lensNoZoomOut` has the lens framing of its photo. */
export const loadStyleStack = (saved: StyleStack, photo: Adjustments): StyleStack => {
  const load = (adjustments: Adjustments): Adjustments =>
    normalizeLoadedAdjustments({
      ...adjustments,
      lensNoZoomOut: adjustments.lensNoZoomOut ?? photo.lensNoZoomOut,
    });
  const stack = { ...saved, base: load(saved.base), result: load(saved.result) };
  // Before #1340 a Style left a section off that was switched off: the picture stays as it was saved.
  const isSet = (tool: string) => stack.overrides.some(({ path }) => isEye(path, tool));
  const shown = stack.entries.reduce(
    (tools, entry) =>
      entry.bakedIn || !entry.amount ? tools : mergeEyes({ activeTools: tools }, eyesOf(entry.adjustments)),
    stack.base.activeTools,
  );
  const off = Object.keys(stack.result.activeTools).filter(
    (tool) => stack.result.activeTools[tool] === false && shown[tool] !== false && !isSet(tool),
  );
  const overrides = off.map((tool) => ({ path: ['activeTools', tool], value: false }));
  return off.length ? { ...stack, overrides: [...stack.overrides, ...overrides] } : stack;
};

const isEye = ([key, tool]: Segment[], ...tools: string[]) => key === 'activeTools' && tools.includes(String(tool));

const object = (v: unknown): v is Record<string, unknown> => !!v && typeof v === 'object' && !Array.isArray(v);
const identified = (v: unknown[]): v is Array<Record<string, unknown> & { id: string }> =>
  v.every((item): item is Record<string, unknown> & { id: string } => object(item) && typeof item.id === 'string') &&
  new Set(v.map((item) => item.id)).size === v.length;

function differences(before: unknown, after: unknown, path: Segment[] = []): ManualOverride[] {
  if (sameAdjustmentValue(before, after)) return [];
  if (Array.isArray(before) && Array.isArray(after) && identified(before) && identified(after)) {
    const old = new Map(before.map((item) => [item.id, item]));
    const next = new Map(after.map((item) => [item.id, item]));
    // Masks and their components use IDs, so deleting a preceding Style cannot
    // redirect an edit to a different mask. An edited removed beam becomes user-owned.
    return [
      ...before
        .filter((item) => !next.has(item.id))
        .map((item) => ({ path: [...path, { id: item.id, fallback: item }], remove: true })),
      ...after.flatMap((item) => differences(old.get(item.id), item, [...path, { id: item.id, fallback: item }])),
      ...(before.map((item) => item.id).join('\0') !== after.map((item) => item.id).join('\0')
        ? [{ path, order: after.map((item) => item.id) }]
        : []),
    ];
  }
  if (object(before) && object(after)) {
    return [...new Set([...Object.keys(before), ...Object.keys(after)])].flatMap((key) =>
      Object.hasOwn(after, key)
        ? differences(before[key], after[key], [...path, key])
        : [{ path: [...path, key], remove: true }],
    );
  }
  return [{ path, value: after }];
}

function applyOverride(value: unknown, override: ManualOverride, index = 0): unknown {
  if (index === override.path.length) {
    if (override.order && Array.isArray(value)) {
      const order = override.order;
      const rank = (item: unknown) =>
        object(item) && typeof item.id === 'string' && order.includes(item.id) ? order.indexOf(item.id) : order.length;
      return [...value].sort((a, b) => rank(a) - rank(b));
    }
    return override.value;
  }
  const segment = override.path[index];
  const last = index === override.path.length - 1;
  if (typeof segment !== 'string') {
    const items = Array.isArray(value) ? [...value] : [];
    const found = items.findIndex((item) => object(item) && item.id === segment.id);
    if (last && override.remove) return items.filter((_, i) => i !== found);
    const next = applyOverride(found < 0 ? segment.fallback : items[found], override, index + 1);
    if (found < 0) items.push(next);
    else items[found] = next;
    return items;
  }
  const entries = new Map(Object.entries(object(value) ? value : {}));
  if (last && override.remove) entries.delete(segment);
  else entries.set(segment, applyOverride(entries.get(segment), override, index + 1));
  return Object.fromEntries(entries);
}

const pathKey = (path: Segment[]) => JSON.stringify(path.map((s) => (typeof s === 'string' ? s : { id: s.id })));

export function keepManualStyleEdits(stack: StyleStack, current: Adjustments): StyleStack {
  const changes = differences(stack.result, current);
  if (!changes.length) return stack;
  let overrides = stack.overrides;
  for (const change of changes) {
    const key = pathKey(change.path);
    // Coalesce slider drags and discard older descendants of a replacement.
    overrides = [
      ...overrides.filter((old) => {
        const oldKey = pathKey(old.path);
        return (
          !(oldKey === key && !!old.order === !!change.order) &&
          !(
            !change.order &&
            old.path.length > change.path.length &&
            pathKey(old.path.slice(0, change.path.length)) === key
          )
        );
      }),
      change,
    ];
  }
  return { ...stack, overrides, result: current };
}

function composeStyleStack(stack: StyleStack, size: PresetPhoto): Adjustments {
  let result = stack.base;
  for (const entry of stack.entries) {
    if (entry.bakedIn) continue;
    const mixed = mixPresetAdjustments(
      { presetType: 'style', adjustments: entry.adjustments },
      entry.amount,
      result,
      size,
    );
    const next = { ...result, ...mixed };
    if (entry.amount === 0 && entry.adjustments.masks?.length) {
      // Keep zero-opacity mask geometry while the Style is present, so a
      // manually moved beam fades all the way to zero rather than reappearing
      // from its saved fallback when the mixer omits an Amount0 addition.
      const full = mixPresetAdjustments({ presetType: 'style', adjustments: entry.adjustments }, 100, result, size);
      next.masks = [
        ...result.masks,
        ...(full.masks ?? []).slice(result.masks.length).map((mask) => ({ ...mask, opacity: 0 })),
      ];
    }
    if (next.masks !== result.masks) {
      const normalized = normalizeLoadedAdjustments(next).masks as Adjustments['masks'];
      next.masks = next.masks.map((mask, index) => (result.masks.includes(mask) ? mask : normalized[index]));
    }
    result = next;
  }
  for (const override of stack.overrides) result = applyOverride(result, override) as Adjustments;
  return result;
}

export function changeStyleStack(
  previous: StyleStack | null,
  current: Adjustments,
  change: { preset: Preset; amount: number } | { remove: string },
  size: PresetPhoto,
): StyleStack {
  const stack = previous
    ? keepManualStyleEdits(previous, current)
    : { version: 1 as const, base: current, entries: [], overrides: [], result: current };
  let entries = [...stack.entries];
  if ('remove' in change) {
    if (!entries.some((entry) => entry.presetId === change.remove)) throw new Error('Style is not applied');
    entries = entries.filter((entry) => entry.presetId !== change.remove);
  } else {
    const { preset, amount } = change;
    if (!Number.isInteger(amount) || amount < 0 || amount > 200)
      throw new Error('Amount must be an integer from 0 to 200');
    const index = entries.findIndex((entry) => entry.presetId === preset.id);
    if (index < 0 && entries.length === STYLE_STACK_LIMIT) throw new Error(STYLE_STACK_LIMIT_MESSAGE);
    if (index >= 0 && entries[index].bakedIn)
      throw new Error('This earlier Style is baked in; its Amount cannot be changed.');
    const adjustments =
      index < 0 ? structuredClone(withPhotoValues(preset.adjustments, size)) : entries[index].adjustments;
    if (index < 0 && adjustments.masks?.length) {
      // Reserve each recipe's mask IDs once. Copied presets can share template
      // IDs; removing an earlier Style must never rename a later edited mask.
      const used = new Set(current.masks.flatMap((mask) => [mask.id, ...mask.subMasks.map((sub) => sub.id)]));
      const reserve = (id: string) => {
        const base =
          (typeof id === 'string' ? id : 'style-mask').replace(/[^A-Za-z0-9_:.-]/g, '_').slice(0, 128) || 'style-mask';
        let candidate = base;
        for (let suffix = 1; used.has(candidate); suffix++) {
          const tail = ':' + suffix;
          candidate = base.slice(0, 128 - tail.length) + tail;
        }
        used.add(candidate);
        return candidate;
      };
      adjustments.masks = adjustments.masks.map((mask) => ({
        ...mask,
        id: reserve(mask.id),
        subMasks: mask.subMasks.map((sub) => ({ ...sub, id: reserve(sub.id) })),
      }));
    }
    const entry =
      index < 0
        ? { presetId: preset.id, name: preset.name, amount, adjustments }
        : { ...entries[index], name: preset.name, amount };
    if (index < 0) entries.push(entry);
    else entries[index] = entry;
  }
  // A Style that is added switches on the sections it sets, also one that was switched off above the others.
  const isNew = 'preset' in change && change.amount > 0 && entries.length > stack.entries.length;
  const eyes = isNew ? Object.keys(eyesOf(entries.at(-1)!.adjustments)) : [];
  const kept = stack.overrides.filter(({ path }) => !isEye(path, ...eyes));
  const overrides = kept.map((override) => {
    let value: unknown = current;
    const path = override.path.map((segment) => {
      if (typeof segment === 'string') {
        value = object(value) ? value[segment] : undefined;
        return segment;
      }
      const found = Array.isArray(value) ? value.find((item) => object(item) && item.id === segment.id) : undefined;
      value = found ?? segment.fallback;
      return found ? { ...segment, fallback: found } : segment;
    });
    return { ...override, path };
  });
  const next = { ...stack, entries, overrides };
  return { ...next, result: composeStyleStack(next, size) };
}

export function migrateAppliedStyle(
  record: { id: string; name: string; amount: number },
  current: Adjustments,
): StyleStack {
  return {
    version: 1,
    base: current,
    entries: [{ presetId: record.id, name: record.name, amount: record.amount, adjustments: {}, bakedIn: true }],
    overrides: [],
    result: current,
  };
}

const isMaskOfStyles = (entries: StyleEntry[]) => {
  const ids = new Set(entries.flatMap(({ adjustments }) => adjustments.masks?.map((mask) => mask.id) ?? []));
  return ({ path: [key, mask] }: ManualOverride) => key === 'masks' && object(mask) && ids.has(mask.id);
};

/** The photo's own edits, as if it had no Styles. Changes to a Style's own masks belong to that Style. */
export function withoutStyles(stack: StyleStack): Adjustments {
  const isStyleMask = isMaskOfStyles(stack.entries);
  const overrides = stack.overrides.filter((override) => !isStyleMask(override));
  return composeStyleStack({ ...stack, entries: [], overrides }, { width: 0, height: 0 });
}

/** What the user changed on top of the Styles, without their own masks: those are no Style's. */
export function editsAboveStyles({ entries, overrides }: Pick<StyleStack, 'entries' | 'overrides'>): ManualOverride[] {
  const isStyleMask = isMaskOfStyles(entries);
  return overrides.filter((override) => override.path[0] !== 'masks' || !!override.order || isStyleMask(override));
}

const AI_RESULTS = new Set(['maskDataBase64', 'mask_data_base64', 'aiSource', 'strokes']);

/**
 * Applies another photo's Styles, with their own saved values and Amounts, on top of this photo's
 * `own` edits, and then `edits`: what the other photo has on top of its Styles. `kept` are this photo's.
 */
export function applyStyleEntries(
  own: Adjustments,
  entries: StyleEntry[],
  edits: ManualOverride[],
  size: PresetPhoto,
  kept: ManualOverride[] = [],
): StyleStack | null {
  let stack: StyleStack | null = null;
  const ids = new Map<string, string>();
  for (const { presetId, name, amount, adjustments } of entries) {
    if (adjustments.masks?.some((mask) => mask.relativeToImage) && !(size.width > 0 && size.height > 0))
      throw new Error('Photo dimensions could not be read');
    stack = changeStyleStack(
      stack,
      stack?.result ?? own,
      { preset: { id: presetId, name, adjustments }, amount },
      size,
    );
    const masks = stack.entries.at(-1)!.adjustments.masks;
    adjustments.masks?.forEach((mask, index) => {
      ids.set(mask.id, masks![index].id);
      mask.subMasks.forEach((sub, subIndex) => ids.set(sub.id, masks![index].subMasks[subIndex].id));
    });
  }
  if (!stack || !(edits.length + kept.length)) return stack;
  // An AI mask made for the other photo is made again for this one.
  const adopt = <T>(value: T): T =>
    value === undefined
      ? value
      : JSON.parse(
          JSON.stringify(value, (key, child) =>
            AI_RESULTS.has(key) ? undefined : key === 'id' ? (ids.get(child) ?? child) : child,
          ),
        );
  const valueAt = (path: Segment[]) =>
    path.reduce<unknown>((value, segment) => {
      if (typeof segment === 'string') return object(value) ? value[segment] : undefined;
      return Array.isArray(value) ? value.find((item) => object(item) && item.id === segment.id) : undefined;
    }, own);
  const overrides = edits.flatMap((edit): ManualOverride[] => {
    if (edit.path[0] === 'activeTools') return [edit];
    // These values came with the photo's own edits, already fitted to this photo.
    if (edit.path[0] !== 'masks')
      return [edit.remove || edit.order ? edit : { ...edit, value: valueAt(edit.path) ?? edit.value }];
    const last = edit.path.at(-1);
    if (typeof last === 'string' && AI_RESULTS.has(last)) return [];
    const path = edit.path.map((part) => (typeof part === 'string' ? part : adopt(part)));
    return [{ ...edit, path, value: adopt(edit.value), order: edit.order?.map((id) => ids.get(id) ?? id) }];
  });
  const next = { ...stack, overrides: [...(JSON.parse(JSON.stringify(overrides)) as ManualOverride[]), ...kept] };
  return { ...next, result: composeStyleStack(next, size) };
}

/**
 * After a paste of `written` that left the photo with `result`: a Style that has no value of its own
 * left goes. The same as `without_overwritten_styles` in preset_application.rs, for the open photo.
 */
export function dropOverwrittenStyles(
  stack: StyleStack,
  written: Partial<Adjustments>,
  result: Adjustments,
): StyleStack | null {
  const isWritten = (key: string) => Object.hasOwn(written, key);
  const entries = stack.entries.filter(({ adjustments }) => {
    const keys = Object.keys(adjustments).filter((key) => COPYABLE_ADJUSTMENT_KEYS.includes(key));
    return !keys.length || !keys.every(isWritten);
  });
  if (!entries.length) return null;
  if (entries.length === stack.entries.length) return keepManualStyleEdits(stack, result);
  const own = Object.keys(written).filter(
    (key) => key !== 'activeTools' && !entries.some(({ adjustments }) => Object.hasOwn(adjustments, key)),
  );
  const values = Object.fromEntries(own.map((key) => [key, result[key]]));
  return keepManualStyleEdits(
    {
      ...stack,
      entries,
      base: { ...stack.base, ...values },
      result: { ...stack.result, ...values },
      overrides: stack.overrides.filter(({ path: [key] }) => typeof key !== 'string' || !own.includes(key)),
    },
    result,
  );
}
