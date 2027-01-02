import { invoke } from '@tauri-apps/api/core';
import { waitForImageReady, type BatchSidecarResult } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import type { Preset } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { captureAdjustments, lensKeys } from '../adjustmentCapture';
import {
  COPYABLE_ADJUSTMENT_KEYS,
  CURVE_ADJUSTMENT_KEYS,
  normalizeLoadedAdjustments,
  PasteMode,
  type Adjustments,
} from '../adjustments';
import {
  loadAppliedPreset,
  rememberStyleSnapshot,
  styleSnapshot,
  unsavedAppliedPreset,
  useAppliedPresetStore,
  waitForAppliedPresetWrites,
  type AppliedPreset,
} from '../appliedPreset';
import { sameAdjustmentValue } from '../editHistory';
import { readSavedPhoto, waitForPendingEditorSaves } from '../editorAutosave';
import { globalImageCache } from '../ImageLRUCache';
import { withAnchors } from '../maskUtils';
import {
  applyStyleEntries,
  changeStyleStack,
  dropOverwrittenStyles,
  editsAboveStyles,
  keepManualStyleEdits,
  loadStyleStack,
  withoutStyles,
  type ManualOverride,
  type StyleEntry,
  type StyleStack,
} from '../styleStack';
import { reportUnsavedPaste, unsavedEdits } from './unsavedPhotos';
import { onlyNewSpots, withNewSpots, type CopiedSpots } from './copiedSpots';
import { joinBatchEdit, sendBatchEdit, type BatchEdit } from './batchEdits';
import { needsOwnWhiteBalance, withPhotoValues, type PresetPhoto } from './lightroomNumbers';
import { eyesOf, mergeEyes, withEyes } from './sectionEyes';
import { CHUNK_SIZE, hasRelativeMasks, readStylePhoto, styleState, writeChunk, type StyleEdit } from './batchStyles';

// #379: Copy & Paste and Auto Sync of a photo's list of applied Styles. The other photo gets the Styles
// themselves, with their Amounts, on top of its own edits, not the values they made of the first photo.

/** The list's name in the Copy & Paste settings, next to the keys of the adjustments. */
export const APPLIED_STYLES = 'appliedStyles';
export const DEFAULT_COPIED = [...COPYABLE_ADJUSTMENT_KEYS, APPLIED_STYLES];

/** Replaces the photo's list, or repeats steps like those in the Editor on it. `patch` and `spots` are for its own edits. */
export type StylesChange = { patch: Partial<Adjustments>; spots?: CopiedSpots } & (
  { entries: StyleEntry[]; edits: ManualOverride[] } | { steps: StyleStep[] }
);
type StyleStep = { remove: string } | { preset: Preset; amount: number };

const entriesOf = (stack: StyleStack | null | undefined) => stack?.entries ?? [];

/** The Styles on a photo with these saved or shown adjustments. */
export async function readStyles(path: string, adjustments: Adjustments): Promise<StyleStack | null> {
  const isOpen = useEditorStore.getState().selectedImage?.path === path;
  const known = isOpen ? styleSnapshot(path, adjustments) : undefined;
  if (known !== undefined) return known;
  const { records } = useAppliedPresetStore.getState();
  const read = () => invoke<AppliedPreset | null>('load_applied_preset', { path });
  const kept = isOpen && Object.hasOwn(records, path) ? records[path] : unsavedAppliedPreset(path);
  const record = kept === undefined ? await readSavedPhoto(path, read) : kept;
  if (!record?.stack) return null;
  return keepManualStyleEdits(loadStyleStack(record.stack, adjustments), adjustments);
}

/** Settings that are spread over several keys: one of them says nothing without the others. */
const LINKED_KEYS = [
  CURVE_ADJUSTMENT_KEYS,
  ['whiteBalance', 'temperature', 'tint'],
  ['exposure', 'baselineExposure', 'cameraExposureCompensation'],
  lensKeys,
];

/** What a paste with these settings does to the Styles of a photo; null when it leaves the list alone. */
export function stylesToPaste(
  stack: StyleStack | null,
  copied: Partial<Adjustments>,
  defaults: Adjustments,
  mode: PasteMode,
  included: string[],
): Extract<StylesChange, { entries: unknown }> | null {
  if (!included.includes(APPLIED_STYLES)) return null;
  // Older Styles that are baked in have no values to apply: theirs are among the photo's own edits.
  const entries = entriesOf(stack).filter((entry) => !entry.bakedIn);
  if (!entries.length && mode === PasteMode.Merge) return null;
  const keys = included.filter((key) => Object.hasOwn(copied, key));
  const changed = mode === PasteMode.Merge ? defaults : undefined;
  // Like an ordinary paste: a photo without a lens profile also clears the other photo's.
  const withLens = (patch: Partial<Adjustments>) =>
    Object.hasOwn(patch, 'lensMaker') && !patch.lensMaker ? { ...patch, lensDistortionParams: null } : patch;
  if (!stack || !entries.length)
    return { entries, edits: [], patch: withLens(captureAdjustments(copied, keys, changed)) };
  const own = withoutStyles(stack);
  const edits = editsAboveStyles(stack);
  const edited = new Set(edits.map(({ path }) => path[0]).filter((key) => key !== 'masks'));
  const above = keys.filter(
    (key) =>
      edited.has(key) ||
      LINKED_KEYS.some((linked) => linked.includes(key) && linked.some((other) => edited.has(other))),
  );
  const values = withLens({ ...captureAdjustments(own, keys, changed), ...captureAdjustments(own, above) });
  const patch = withEyes(values, own);
  // An eye can also hide values that only a Style sets.
  const eyes = new Set(
    [patch, ...entries.map(({ adjustments }) => adjustments)].flatMap((set) => Object.keys(eyesOf(set))),
  );
  const isPasted = ({ path: [key, part] }: ManualOverride) => {
    if (key === 'activeTools') return eyes.has(String(part));
    return key === 'masks' ? keys.includes(key) : Object.hasOwn(patch, String(key));
  };
  return { entries, edits: edits.filter(isPasted), patch };
}

/** The steps that lead from one list to the other; null when both hold the same Styles and Amounts. */
export function styleStepsBetween(from?: StyleStack | null, to?: StyleStack | null): StyleStep[] | null {
  const [before, after] = [entriesOf(from), entriesOf(to)];
  if (sameAdjustmentValue(before, after)) return null;
  const isIn = (entries: StyleEntry[], { presetId, amount }: StyleEntry, withAmount: boolean) =>
    entries.some((entry) => entry.presetId === presetId && (!withAmount || entry.amount === amount));
  return [
    ...before.filter((entry) => !isIn(after, entry, false)).map(({ presetId }) => ({ remove: presetId })),
    ...after
      .filter((entry) => !entry.bakedIn && !isIn(before, entry, true))
      .map(({ presetId, name, amount, adjustments }) => ({ preset: { id: presetId, name, adjustments }, amount })),
  ];
}

/** The backend settles these for each photo when any lens setting is pasted. */
const LENS_RESULTS = ['lensMaker', 'lensModel', 'lensDistortionParams', 'cameraLensCorrectionVersion'];

interface StyledPhoto {
  adjustments: Adjustments;
  stack: StyleStack | null;
  /** The adjustments after an ordinary paste of the patch. */
  pasted: Partial<Adjustments> | null | undefined;
  size: PresetPhoto;
}

export function changeStyles({ adjustments, stack, pasted, size }: StyledPhoto, change: StylesChange) {
  const isRepeated = 'steps' in change && entriesOf(stack).some((entry) => !entry.bakedIn && hasRelativeMasks(entry));
  if ((isRepeated || stylesNeedSize(change)) && !(size.width > 0 && size.height > 0))
    throw new Error('Photo dimensions could not be read');
  const withPatch = (own: Adjustments): Adjustments => {
    const keys = Object.keys(change.patch);
    if (!pasted || !hasOwnEdits(change)) return own;
    if (keys.some((key) => lensKeys.includes(key))) keys.push(...LENS_RESULTS);
    const values = normalizeLoadedAdjustments(pasted as Adjustments);
    const next = {
      ...own,
      ...Object.fromEntries(keys.filter((key) => key in values).map((key) => [key, values[key]])),
      // These eyes were merged with the photo's own, not with those after its Styles.
      activeTools: mergeEyes(own, change.patch.activeTools),
    };
    return change.spots ? withNewSpots(next, values) : next;
  };
  let next: StyleStack | null = stack?.entries.length ? keepManualStyleEdits(stack, adjustments) : null;
  let result: Adjustments;
  if ('entries' in change) {
    const own = withPatch(next ? withoutStyles(next) : adjustments);
    const isMask = ({ path }: ManualOverride) => path[0] === 'masks';
    // The same Styles again, as on the copied photo itself: its edits of their masks stay.
    const entries = change.entries.map((entry) => ({
      ...entry,
      adjustments: withPhotoValues(entry.adjustments, size),
    }));
    const isSame = !!next && sameAdjustmentValue(next.entries, entries) && !change.edits.some(isMask);
    const kept = isSame ? editsAboveStyles(next!).filter(isMask) : [];
    next = applyStyleEntries(own, change.entries, change.edits, size, kept);
    result = next?.result ?? own;
  } else {
    for (const step of change.steps) {
      if ('remove' in step && !next?.entries.some((entry) => entry.presetId === step.remove)) continue;
      next = changeStyleStack(next, next?.result ?? adjustments, step, size);
    }
    result = withPatch(next?.result ?? adjustments);
    if (next && change.spots) next = dropOverwrittenStyles(next, change.patch, result);
    else if (next) next = next.entries.length ? keepManualStyleEdits(next, result) : null;
  }
  // The Editor would add these too, which would make other adjustments of them than the list is for.
  result = withAnchors({ ...result });
  return { adjustments: result, stack: next && { ...next, result } };
}

const hasOwnEdits = ({ patch, spots }: StylesChange) => !!spots || Object.keys(patch).length > 0;

const stylesOf = (change: StylesChange): Pick<StyleEntry, 'adjustments' | 'amount'>[] =>
  'entries' in change
    ? change.entries
    : change.steps.flatMap((step) =>
        'preset' in step ? [{ adjustments: step.preset.adjustments, amount: step.amount }] : [],
      );

const stylesNeedSize = (change: StylesChange) => stylesOf(change).some(hasRelativeMasks);

const readFor = (path: string, change: StylesChange, needsSize: boolean) =>
  readStylePhoto(path, {
    needsSize,
    needsCamera: false,
    needsWhiteBalance: stylesOf(change).some((style) => needsOwnWhiteBalance(style, style.amount)),
    ...(hasOwnEdits(change) && { patch: change.patch }),
    ...(change.spots && { spots: change.spots }),
  });

const showChange = ({ path, after }: StyleEdit) => {
  globalImageCache.delete(path);
  const library = useLibraryStore.getState();
  if (library.libraryActivePath === path) library.setLibrary({ libraryActiveAdjustments: after.adjustments });
};

/** Like an ordinary paste: AI masks and effects are made for the photo they were pasted to. */
const queueAiWork = (paths: string[]) => {
  if (paths.length) void invoke(Invokes.QueueAiJobs, { paths }).catch(console.error);
};

/**
 * For photos that are not open. Each can be opened as soon as its own part is written. `start` is asked when
 * their turn comes: with false, they stay as they are.
 */
export async function sendStyles(
  paths: string[],
  change: StylesChange,
  edit: Pick<BatchEdit, 'id'> | null,
  onWritten?: () => Promise<unknown>,
  start = () => true,
): Promise<BatchSidecarResult> {
  const result: BatchSidecarResult = { succeeded: [], failed: [] };
  const needsSize = stylesNeedSize(change);
  let turn: Promise<unknown> = Promise.resolve();
  for (let i = 0; i < paths.length; i += CHUNK_SIZE) {
    const chunk = paths.slice(i, i + CHUNK_SIZE);
    const earlier = turn;
    // All take their place in the queue now, so that a later command comes after them.
    turn = sendBatchEdit(
      edit,
      chunk,
      async ({ paths: now, ...batch }) => {
        await earlier;
        if (!start()) return;
        const plan = async (path: string): Promise<StyleEdit | null> => {
          try {
            const { before, pasted, image } = await readFor(path, change, needsSize);
            const next = changeStyles({ ...before, pasted, size: image }, change);
            return { path, before, after: await styleState(next.adjustments, next.stack) };
          } catch (error) {
            result.failed.push({ path, error: String(error) });
            return null;
          }
        };
        const edits = (await Promise.all(now.map(plan))).filter((planned) => planned !== null);
        const done = result.succeeded.length;
        await writeChunk(edits, 'Paste / Sync (Library)', batch, result, showChange);
        queueAiWork(result.succeeded.slice(done));
        await onWritten?.();
      },
      true,
    ).catch((error) => {
      result.failed.push(...chunk.map((path) => ({ path, error: String(error) })));
    });
  }
  await turn;
  return result;
}

const openImage = (path: string) => {
  const { selectedImage } = useEditorStore.getState();
  return selectedImage?.path === path && selectedImage.isReady ? selectedImage : null;
};

/** A turn among the photo's writes: after a rename or move of it, under its new name. Undefined when it was deleted. */
const inTurn = <T>(path: string, run: (now: string) => Promise<T>): Promise<T | undefined> =>
  sendBatchEdit<T | undefined>(null, [path], ({ paths: [now] }) => run(now), true);

/** For the photo in the Editor, as one step there. One that is not open any more gets it in its file. */
async function pasteStylesInEditor(
  path: string,
  change: StylesChange,
  edit: BatchEdit | null,
  apply: (next: Adjustments) => void,
  start?: () => boolean,
): Promise<BatchSidecarResult> {
  for (;;) {
    // Not in its turn, because opening a photo waits for that. After a rename, it opens under its new name.
    await waitForImageReady(path);
    const photo = await inTurn(path, async (now) => {
      try {
        if (!openImage(now)) return { path: now };
        const read = hasOwnEdits(change) ? await readFor(now, change, false) : null;
        await loadAppliedPreset(now);
        return { path: now, pasted: read && onlyNewSpots(read) };
      } catch (error) {
        return { path: now, error: String(error) };
      }
    });
    if (!photo) return { succeeded: [], failed: [] };
    if (photo.error !== undefined) return { succeeded: [], failed: [{ path: photo.path, error: photo.error }] };
    const wasRenamed = photo.path !== path;
    path = photo.path;
    const image = 'pasted' in photo ? openImage(path) : null;
    if (image) {
      if (start?.() === false) return { succeeded: [], failed: [] };
      const { adjustments } = useEditorStore.getState();
      const stack = styleSnapshot(path, adjustments) ?? null;
      const next = changeStyles({ adjustments, stack, pasted: photo.pasted, size: image }, change);
      rememberStyleSnapshot(path, adjustments, stack);
      rememberStyleSnapshot(path, next.adjustments, next.stack);
      joinBatchEdit(edit, () => apply(next.adjustments));
      await waitForAppliedPresetWrites(path);
      await waitForPendingEditorSaves();
      await inTurn(path, async (now) => queueAiWork([now]));
      return { succeeded: [path], failed: [] };
    }
    if (!wasRenamed || useEditorStore.getState().selectedImage?.path !== path)
      return sendStyles([path], change, edit, undefined, start);
  }
}

/**
 * Pastes to all the photos as one batch, and lists those that were left as they were. `start` is asked right
 * before the open photo changes: with false, it stays as it is.
 */
export async function pasteStyles(
  paths: string[],
  openPath: string | null,
  change: StylesChange,
  edit: BatchEdit | null,
  apply: (next: Adjustments) => void,
  start?: () => boolean,
): Promise<BatchSidecarResult> {
  const pasteOpen = (path: string) =>
    pasteStylesInEditor(path, change, edit, apply, start).catch((error): BatchSidecarResult => ({
      succeeded: [],
      failed: [{ path, error: String(error) }],
    }));
  const results = await Promise.all([
    ...(openPath ? [pasteOpen(openPath)] : []),
    sendStyles(
      paths.filter((path) => path !== openPath),
      change,
      edit,
    ),
  ]);
  const failed = results.flatMap((result) => result.failed);
  // A rename meanwhile gave the open photo another name.
  const { selectedImage, adjustments } = useEditorStore.getState();
  reportUnsavedPaste(unsavedEdits(failed), paths, selectedImage?.path ?? null, adjustments);
  return { succeeded: results.flatMap((result) => result.succeeded), failed };
}
