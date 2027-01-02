// @vitest-environment jsdom
import { createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import shipped from '../../../src-tauri/resources/styles/styles-v1.json';
import { useEditorActions } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useUIStore } from '../../store/useUIStore';
import { photoEditHistory } from '../../store/videoIntegration';
import { invoke, mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { Preset, SelectedImage } from '../../types/editor';
import { Mask, SubMaskMode } from '../../types/masks';
import type { AppSettings } from '../../types/settings';
import {
  INITIAL_ADJUSTMENTS,
  normalizeLoadedAdjustments,
  PasteMode,
  type Adjustments,
  type AiPatch,
} from '../adjustments';
import { loadAppliedPreset, useAppliedPresetStore, waitForAppliedPresetWrites } from '../appliedPreset';
import '../presetApplication';
import { changeStyleStack, keepManualStyleEdits, withoutStyles, type StyleStack } from '../styleStack';
import { CLONE_HEAL_SPOTS, type CopiedSpots } from './copiedSpots';
import { moveWithEdits } from './moveWithEdits';
import { APPLIED_STYLES, changeStyles, DEFAULT_COPIED, styleStepsBetween, stylesToPaste } from './pasteStyles';

const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>('node:crypto');
const util = await vi.importActual<{ TextEncoder: typeof TextEncoder }>('node:util');
Object.defineProperty(globalThis, 'crypto', { value: webcrypto, configurable: true });
Object.defineProperty(globalThis, 'TextEncoder', { value: util.TextEncoder, configurable: true });
vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), { dismiss: vi.fn(), error: vi.fn(), info: vi.fn(), warn: vi.fn() }),
}));

const size = { width: 6000, height: 4000 };
const looks = shipped.presets.map(({ preset }) => preset as unknown as Preset);
const photo = (edits: Partial<Adjustments> = {}) =>
  normalizeLoadedAdjustments({ ...structuredClone(INITIAL_ADJUSTMENTS), ...edits });

type Applied = [Preset, number];
const byHand = (own: Adjustments, styles: Applied[]) =>
  styles.reduce<StyleStack | null>(
    (stack, [preset, amount]) => changeStyleStack(stack, stack?.result ?? own, { preset, amount }, size),
    null,
  );
const plain = (value: unknown) => JSON.parse(JSON.stringify(value));
/** Mask ids differ when the photo has masks of the same Style already. */
const listOf = (stack: StyleStack | null) => stack?.entries.map(({ presetId, amount }) => [presetId, amount]);

function paste(
  source: StyleStack | null,
  target: { adjustments: Adjustments; stack: StyleStack | null },
  { mode = PasteMode.Merge, included = DEFAULT_COPIED, from = source?.result ?? photo() } = {},
) {
  const change = stylesToPaste(source, from, photo(), mode, included);
  if (!change) return null;
  return changeStyles({ ...target, pasted: { ...target.adjustments, ...change.patch }, size }, change);
}

/** A small repeatable random number generator. */
const randomFrom = (seed: number) => () => {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  return seed / 2 ** 32;
};

describe('pasting a list of Styles', () => {
  it('gives what the same Styles and Amounts give by hand, and the photo its own edits back', () => {
    for (let seed = 1; seed <= 60; seed++) {
      const random = randomFrom(seed);
      const some = (count: number): Applied[] => {
        const left = [...looks];
        return Array.from({ length: count }, () => [
          left.splice(Math.floor(random() * left.length), 1)[0],
          Math.floor(random() * 201),
        ]);
      };
      const own = photo({ exposure: random() * 2 - 1, contrast: Math.round(random() * 60), saturation: 12 });
      const styles = some(1 + Math.floor(random() * 3));
      const old = byHand(own, some(Math.floor(random() * 4)));
      const next = paste(byHand(photo(), styles), { adjustments: old?.result ?? own, stack: old })!;
      const expected = byHand(own, styles)!;
      expect(listOf(next.stack)).toEqual(listOf(expected));
      expect(plain(next.adjustments)).toEqual(plain(expected.result));

      let stack = next.stack!;
      for (const [preset] of styles) stack = changeStyleStack(stack, stack.result, { remove: preset.id }, size);
      expect(plain(stack.result)).toEqual(plain(own));
    }
  });

  const [soft, hard]: Preset[] = [
    { id: 'soft', name: 'Soft', adjustments: { contrast: -20, clarity: -10 } },
    { id: 'hard', name: 'Hard', adjustments: { contrast: 40 } },
  ];

  it('takes the other edits along, those under the Styles and those on top of them', () => {
    const styled = byHand(photo({ exposure: 1 }), [[hard, 50]])!;
    const source = keepManualStyleEdits(styled, { ...styled.result, contrast: 5, shadows: 30 });
    const target = photo({ saturation: 7, contrast: 3 });
    const next = paste(source, { adjustments: target, stack: null })!;
    expect(next.adjustments).toMatchObject({ exposure: 1, contrast: 5, shadows: 30, saturation: 7 });
    const removed = changeStyleStack(next.stack, next.adjustments, { remove: 'hard' }, size);
    expect(removed.result).toMatchObject({ exposure: 1, contrast: 5, shadows: 30, saturation: 7 });
  });

  it('takes the eyes along, also one over values that only a Style sets (#1340)', () => {
    const dark: Preset = { id: 'dark', name: 'Dark', adjustments: { vignetteAmount: -40, hue: 5 } };
    const styled = byHand(photo({ clarity: 10, activeTools: { presence: false } }), [[dark, 100]])!;
    const activeTools = { ...styled.result.activeTools, vignette: false, grain: false };
    const source = keepManualStyleEdits(styled, { ...styled.result, activeTools });
    const target = photo({ grainAmount: 9, contrast: 3, activeTools: { basic: false, hue: false, vignette: true } });
    const next = paste(source, { adjustments: target, stack: null })!;
    expect(next.adjustments).toMatchObject({ vignetteAmount: -40, hue: 5, clarity: 10 });
    const off = Object.entries(next.adjustments.activeTools).filter(([, isOn]) => !isOn);
    expect(off.map(([tool]) => tool).sort()).toEqual(['basic', 'presence', 'vignette']);
  });

  it('merges the eyes of an Auto Sync step with those after its Styles (#1340)', () => {
    const own = photo({ activeTools: { basic: false, presence: false, grain: false } });
    const steps = [{ preset: hard, amount: 100 }];
    const patch = { clarity: 7, activeTools: { presence: true } };
    const pasted = { ...own, ...patch };
    const next = changeStyles({ adjustments: own, stack: null, pasted, size }, { steps, patch });
    expect(next.adjustments).toMatchObject({ contrast: 40, clarity: 7 });
    expect(next.adjustments.activeTools).toEqual({ basic: true, presence: true, grain: false });
  });

  it('takes only the Styles when only they are chosen', () => {
    const source = byHand(photo({ exposure: 1 }), [[hard, 50]])!;
    const next = paste(source, { adjustments: photo(), stack: null }, { included: [APPLIED_STYLES] })!;
    expect(next.adjustments).toMatchObject({ exposure: 0, contrast: 20 });
  });

  it('is the same when repeated', () => {
    const source = byHand(
      photo({ exposure: 1 }),
      looks.slice(0, 3).map((look): Applied => [look, 130]),
    );
    const once = paste(source, { adjustments: photo(), stack: null })!;
    expect(plain(paste(source, once)!.adjustments)).toEqual(plain(once.adjustments));
  });

  it('keeps the edits of a Style\u2019s mask when the copied photo is among the targets', () => {
    const forest = looks.find((look) => look.id === 'rapidroom-style:forest-gothic')!;
    const styled = byHand(photo(), [[forest, 100]])!;
    const edited = structuredClone(styled.result);
    edited.masks[0].opacity = 33;
    const source = keepManualStyleEdits(styled, edited);
    const included = DEFAULT_COPIED.filter((key) => key !== 'masks');
    const next = paste(source, { adjustments: edited, stack: source }, { included })!;
    expect(plain(next.adjustments)).toEqual(plain(edited));
    expect(paste(source, { adjustments: photo(), stack: null })!.adjustments.masks[0].opacity).toBe(33);
    const other = paste(source, { adjustments: photo(), stack: null }, { included })!;
    expect(other.adjustments.masks[0].opacity).toBe(styled.result.masks[0].opacity);
  });

  it('leaves the list alone when nothing is to come, and empties it only in Replace mode', () => {
    const target = byHand(photo({ exposure: 1 }), [[hard, 100]])!;
    const styled = { adjustments: target.result, stack: target };
    expect(paste(null, styled)).toBeNull();
    expect(paste(target, styled, { included: ['exposure'] })).toBeNull();
    const cleared = paste(null, styled, { mode: PasteMode.Replace, included: ['exposure', APPLIED_STYLES] })!;
    expect(cleared.stack).toBeNull();
    expect(cleared.adjustments).toMatchObject({ exposure: 0, contrast: 0 });
  });

  it('repeats Auto Sync steps on the other photo with its own edits and list', () => {
    const own = photo({ contrast: 10 });
    const [none, one] = [null, byHand(photo(), [[hard, 100]])];
    const halved = changeStyleStack(one, one!.result, { preset: hard, amount: 50 }, size);
    let state: ReturnType<typeof changeStyles> = { adjustments: byHand(own, [[soft, 100]])!.result, stack: null };
    state.stack = byHand(own, [[soft, 100]]);
    const expected = [
      [none, one, 40],
      [one, halved, 10],
      [halved, none, -20],
    ] as const;
    for (const [from, to, contrast] of expected) {
      state = changeStyles({ ...state, pasted: null, size }, { steps: styleStepsBetween(from, to)!, patch: {} });
      expect(state.adjustments.contrast).toBe(contrast);
      expect(listOf(state.stack)?.[0]).toEqual(['soft', 100]);
    }
    expect(withoutStyles(state.stack!).contrast).toBe(10);
    expect(styleStepsBetween(one, one)).toBeNull();
  });
});

describe('Copy and Paste with the keys', () => {
  type Saved = { adjustments: Adjustments | null; appliedPreset: { stack: StyleStack } | null };
  const disk = new Map<string, Saved>();
  const [b, c] = ['/b.jpg', '/c.jpg'];
  let open = '';
  let opened = 0;
  const style: Preset = { id: 'warm', name: 'Warm', adjustments: { contrast: 40 } };
  const written = (path: string) => [
    disk.get(path)!.adjustments!.contrast,
    disk.get(path)!.appliedPreset?.stack.entries.map(({ amount }) => amount),
  ];
  let actions: ReturnType<typeof useEditorActions>;

  const settle = async () => {
    await vi.waitFor(() => expect(invoke.mock.calls.some(([name]) => name === 'count_batch_edits')).toBe(true));
    await waitForAppliedPresetWrites();
  };
  const openPhoto = async (stack: StyleStack | null) => {
    open = `/open${++opened}.jpg`;
    const adjustments = stack?.result ?? photo({ contrast: 4 });
    disk.set(open, { adjustments, appliedPreset: stack && { stack } });
    useAppliedPresetStore.setState({ records: {} });
    const image = { path: open, isReady: true, ...size } as SelectedImage;
    useEditorStore.setState({ selectedImage: image, adjustments });
    useEditorStore.getState().resetHistory(adjustments, open);
    await loadAppliedPreset(open);
  };

  beforeEach(async () => {
    resetTauriMock();
    disk.clear();
    mockCommand('load_metadata', (args) => ({ adjustments: disk.get(String(args!.path))?.adjustments ?? null }));
    mockCommand('load_applied_preset', (args) => disk.get(String(args!.path))?.appliedPreset ?? null);
    mockCommand('save_applied_preset', (args) => {
      const saved = disk.get(String(args!.path))!;
      disk.set(String(args!.path), {
        adjustments: (args!.adjustments as Adjustments) ?? saved.adjustments,
        appliedPreset: args!.record as Saved['appliedPreset'],
      });
    });
    mockCommand('read_batch_style_photo', (args) => {
      const saved = disk.get(String(args!.path)) ?? { adjustments: null, appliedPreset: null };
      return {
        saved: JSON.stringify(saved),
        adjustments: saved.adjustments,
        pasted: args!.patch
          ? {
              ...saved.adjustments,
              ...(args!.patch as object),
              ...(!!args!.spots && {
                aiPatches: [
                  ...(saved.adjustments?.aiPatches ?? []),
                  ...(args!.spots as CopiedSpots).patches.map((patch) => ({ ...patch, id: `${patch.id}-new` })),
                ],
              }),
            }
          : null,
        record: saved.appliedPreset,
        size: null,
        cameraModel: null,
      };
    });
    mockCommand('write_batch_style_photos', (args) => {
      const edits = args!.edits as { path: string; next: string }[];
      edits.forEach(({ path, next }) => disk.set(path, JSON.parse(next)));
      return { succeeded: edits.map(({ path }) => path), failed: [] };
    });
    mockCommand('save_metadata_and_update_thumbnail', (args) => {
      const path = String(args!.path);
      disk.set(path, { ...disk.get(path)!, adjustments: args!.adjustments as Adjustments });
    });
    mockCommand('apply_adjustments_to_paths', (args) => ({ succeeded: args!.paths, failed: [] }));
    mockCommand('get_default_adjustments', () => ({ adjustments: {}, camera: null, source: 'factory' }));
    mockCommand('get_default_raw_lens_adjustments', () => ({}));
    mockCommand('queue_ai_jobs', () => null);
    mockCommand('count_batch_edits', () => ({ count: 1 }));
    useSettingsStore.setState({
      appSettings: {
        copyPasteSettings: { mode: PasteMode.Merge, includedAdjustments: DEFAULT_COPIED },
      } as unknown as AppSettings,
    });
    useLibraryStore.setState({ multiSelectedPaths: [], libraryActivePath: null, imageList: [] });
    createRoot(document.createElement('div')).render(
      createElement(() => {
        actions = useEditorActions();
        return null;
      }),
    );
    await vi.waitFor(() => expect(actions).toBeDefined());
  });

  it('takes the Styles from the open photo to photos on the disk', async () => {
    await openPhoto(byHand(photo(), [[style, 150]]));
    const own = photo({ contrast: 10 });
    const old = byHand(own, [[{ ...style, id: 'old', adjustments: { contrast: -30 } }, 100]])!;
    disk.set(c, { adjustments: old.result, appliedPreset: { stack: old } });
    await actions.handleCopyAdjustments();
    actions.handlePasteAdjustments([b, c]);
    await settle();
    expect(written(b)).toEqual([60, [150]]);
    expect(written(c)).toEqual([55, [150]]);
    expect(withoutStyles(disk.get(c)!.appliedPreset!.stack).contrast).toBe(10);
  });

  it.each([true, false])(
    'TRIAL keeps the Styles when another photo is opened during the copy (source open: %s)',
    async (isOpen) => {
      const source = byHand(photo(), [[style, 150]])!;
      await openPhoto(isOpen ? source : null);
      disk.set(b, { adjustments: source.result, appliedPreset: { stack: source } });
      disk.set(c, { adjustments: photo({ contrast: 10 }), appliedPreset: null });
      const copy = actions.handleCopyAdjustments(isOpen ? undefined : b);
      await openPhoto(null);
      actions.handlePasteAdjustments([c]);
      await copy;
      await settle();
      expect(written(c)).toEqual([55, [150]]);
    },
  );

  it('takes them from the disk to the open photo as one step', async () => {
    await openPhoto(null);
    const source = byHand(photo(), [[style, 50]])!;
    disk.set(b, { adjustments: source.result, appliedPreset: { stack: source } });
    await actions.handleCopyAdjustments(b);
    actions.handlePasteAdjustments([open, c]);
    await settle();
    expect(written(open)).toEqual([22, [50]]);
    expect(written(c)).toEqual([20, [50]]);
    useEditorStore.getState().undo();
    await waitForAppliedPresetWrites();
    expect(useEditorStore.getState().adjustments.contrast).toBe(4);
    expect(disk.get(open)!.appliedPreset).toBeNull();
  });

  const spot = (id: string, type = Mask.Heal): AiPatch => ({
    id,
    invert: false,
    name: id,
    patchData: type === Mask.Heal ? null : { color: 'pixels' },
    prompt: '',
    subMasks: [
      {
        id: `${id}-mask`,
        type,
        mode: SubMaskMode.Additive,
        visible: true,
        opacity: 100,
        invert: false,
        parameters: {},
      },
    ],
    visible: true,
  });
  const spotsOf = (adjustments?: Adjustments | null) => adjustments?.aiPatches.map(({ id }) => id);
  const include = (includedAdjustments: string[]) =>
    useSettingsStore.setState({
      appSettings: { copyPasteSettings: { mode: PasteMode.Merge, includedAdjustments } } as unknown as AppSettings,
    });

  it('adds clone and heal spots to those of each photo, also the open one, when their switch is on (#1152)', async () => {
    mockCommand('copy_spots', (args) => ({ patches: (args!.adjustments as Adjustments).aiPatches }));
    await openPhoto(null);
    useEditorStore.getState().setEditor({ adjustments: photo({ contrast: 4, aiPatches: [spot('own')] }) });
    useEditorStore.getState().resetHistory(useEditorStore.getState().adjustments, open);
    disk.set(open, { adjustments: useEditorStore.getState().adjustments, appliedPreset: null });
    disk.set(b, {
      adjustments: photo({ contrast: 30, aiPatches: [spot('dust'), spot('erased', Mask.QuickEraser)] }),
      appliedPreset: null,
    });
    disk.set(c, { adjustments: photo(), appliedPreset: null });
    await actions.handleCopyAdjustments(b);

    include([...DEFAULT_COPIED, CLONE_HEAL_SPOTS]);
    actions.handlePasteAdjustments([open, c]);
    await settle();
    expect(spotsOf(disk.get(c)!.adjustments)).toEqual(['dust-new']);
    expect(disk.get(c)!.adjustments!.contrast).toBe(30);
    expect(spotsOf(useEditorStore.getState().adjustments)).toEqual(['own', 'dust-new']);
    expect(useEditorStore.getState().adjustments.contrast).toBe(30);
    useEditorStore.getState().undo();
    expect(spotsOf(useEditorStore.getState().adjustments)).toEqual(['own']);
    expect(useEditorStore.getState().adjustments.contrast).toBe(4);
  });

  it('leaves the spots out when their switch is off, and copies only them when nothing else is on (#1152)', async () => {
    mockCommand('copy_spots', (args) => ({ patches: (args!.adjustments as Adjustments).aiPatches }));
    await openPhoto(null);
    disk.set(b, { adjustments: photo({ contrast: 30, aiPatches: [spot('dust')] }), appliedPreset: null });
    disk.set(c, { adjustments: photo(), appliedPreset: null });
    await actions.handleCopyAdjustments(b);
    actions.handlePasteAdjustments([c]);
    await settle();
    expect(invoke).not.toHaveBeenCalledWith('read_batch_style_photo', expect.anything());

    include([CLONE_HEAL_SPOTS]);
    actions.handlePasteAdjustments([c]);
    await vi.waitFor(() => expect(spotsOf(disk.get(c)!.adjustments)).toEqual(['dust-new']));
    expect(disk.get(c)!.adjustments!.contrast).toBe(0);
  });

  it('does not bring back a spot that was deleted while the paste read the open photo (R20)', async () => {
    mockCommand('copy_spots', (args) => ({ patches: (args!.adjustments as Adjustments).aiPatches }));
    await openPhoto(null);
    useEditorStore.getState().setEditor({ adjustments: photo({ aiPatches: [spot('own')] }) });
    useEditorStore.getState().resetHistory(useEditorStore.getState().adjustments, open);
    disk.set(open, { adjustments: useEditorStore.getState().adjustments, appliedPreset: null });
    disk.set(b, { adjustments: photo({ aiPatches: [spot('dust')] }), appliedPreset: null });
    disk.set(c, { adjustments: photo(), appliedPreset: null });
    await actions.handleCopyAdjustments(b);
    include([CLONE_HEAL_SPOTS]);
    mockCommand('read_batch_style_photo', (args) => {
      const { adjustments } = disk.get(String(args!.path))!;
      const patches = (args!.spots as CopiedSpots).patches.map((patch) => ({ ...patch, id: `${patch.id}-new` }));
      // The answer of the backend is on its way when the user deletes a spot.
      if (args!.path === open) actions.setAdjustments((now: Adjustments) => ({ ...now, aiPatches: [] }));
      const pasted = { ...adjustments, aiPatches: [...adjustments!.aiPatches, ...patches] };
      return { saved: '{}', adjustments, pasted, record: null, size: null, cameraModel: null };
    });
    actions.handlePasteAdjustments([open, c]);
    await settle();
    expect(spotsOf(useEditorStore.getState().adjustments)).toEqual(['dust-new']);
  });

  it.each([false, true])('takes an overwritten Style off the list, with spots: %s (R20)', async (withSpots) => {
    mockCommand('copy_spots', (args) => ({ patches: (args!.adjustments as Adjustments).aiPatches }));
    await openPhoto(null);
    const own = photo();
    const warm = { id: 'warm', name: 'Warm', adjustments: { contrast: 10 } } as unknown as Preset;
    const stack = changeStyleStack(null, own, { preset: warm, amount: 100 }, { width: 100, height: 100 });
    const { rememberStyleSnapshot, styleSnapshot } = await import('../appliedPreset');
    rememberStyleSnapshot(open, stack.result, stack);
    useEditorStore.getState().setEditor({ adjustments: stack.result });
    useEditorStore.getState().resetHistory(stack.result, open);
    disk.set(open, { adjustments: stack.result, appliedPreset: null });
    disk.set(b, { adjustments: photo({ contrast: 30, aiPatches: [spot('dust')] }), appliedPreset: null });
    await actions.handleCopyAdjustments(b);
    include([...DEFAULT_COPIED, ...(withSpots ? [CLONE_HEAL_SPOTS] : [])]);
    actions.handlePasteAdjustments([open]);
    await vi.waitFor(() => expect(useEditorStore.getState().adjustments.contrast).toBe(30));
    await waitForAppliedPresetWrites();
    expect(styleSnapshot(open, useEditorStore.getState().adjustments)?.entries ?? []).toEqual([]);
  });

  it.each(['stays open', 'is left', 'is moved again'])(
    'waits for a move of the open photo, which %s, and pastes to it at its new place (#1013)',
    async (then) => {
      await openPhoto(null);
      const source = byHand(photo(), [[style, 50]])!;
      disk.set(b, { adjustments: source.result, appliedPreset: { stack: source } });
      await actions.handleCopyAdjustments(b);
      const [old, moved, last] = [open, `/moved${open}`, `/last${open}`];
      const show = (path: string, isReady: boolean) =>
        useEditorStore.setState({ selectedImage: { path, isReady, ...size } as SelectedImage });
      let arrive = () => {};
      const move = (from: string, to: string) =>
        moveWithEdits(
          [from],
          async () => {
            await new Promise<void>((done) => (arrive = done));
            disk.set(to, disk.get(from)!);
            disk.delete(from);
          },
          () => ({ [from]: to }),
        );
      useUIStore.setState({
        activeView: 'editor',
        imageSelectHandler: async (path: string) => show(then === 'is left' ? '/other.jpg' : path, false),
      } as never);
      const first = move(old, moved);
      await vi.waitFor(() => expect(arrive.length).toBe(1));
      actions.handlePasteAdjustments([old, c]);
      await new Promise((resume) => setTimeout(resume, 30));
      expect(invoke).not.toHaveBeenCalledWith('read_batch_style_photo', expect.objectContaining({ path: old }));
      arrive();
      await first;
      let place = moved;
      if (then === 'is moved again') {
        arrive = () => {};
        const second = move(moved, (place = last));
        await vi.waitFor(() => expect(arrive.length).toBe(1));
        arrive();
        await second;
      }
      if (then !== 'is left') show(place, true);
      await settle();
      expect(written(place)).toEqual([22, [50]]);
      expect(written(c)).toEqual([20, [50]]);
      expect([...disk.keys()].sort()).toEqual([b, c, place].sort());
      expect(useEditorStore.getState().adjustments.contrast).toBe(then === 'is left' ? 4 : 22);
    },
  );

  it('drops a paste in the Editor that is undone before it is a step there, and keeps the step before it', async () => {
    // No batch, so `settle` has nothing to wait for.
    const rest = () => new Promise((resolve) => setTimeout(resolve, 100));
    useUIStore.setState({ activeView: 'editor' });
    await openPhoto(null);
    const source = byHand(photo(), [[style, 50]])!;
    disk.set(b, { adjustments: source.result, appliedPreset: { stack: source } });
    await actions.handleCopyAdjustments(b);
    actions.setAdjustments((before) => ({ ...before, saturation: 7 }));
    useProcessStore.setState({ isPasted: false });
    actions.handlePasteAdjustments([open]);
    photoEditHistory().undo();
    await rest();
    expect(useEditorStore.getState().adjustments).toMatchObject({ saturation: 7, contrast: 4 });
    expect(useProcessStore.getState().isPasted).toBe(false);
    actions.handlePasteAdjustments([open]);
    await rest();
    expect(useEditorStore.getState().adjustments).toMatchObject({ saturation: 7, contrast: 22 });
    photoEditHistory().undo();
    expect(useEditorStore.getState().adjustments).toMatchObject({ saturation: 7, contrast: 4 });
    useUIStore.setState({ activeView: 'library' });
  });

  it.each([true, false])(
    'writes a paste to a photo that is left at once only without an undo (undo: %s)',
    async (isUndone) => {
      useUIStore.setState({ activeView: 'editor' });
      await openPhoto(null);
      const source = byHand(photo(), [[style, 50]])!;
      disk.set(b, { adjustments: source.result, appliedPreset: { stack: source } });
      await actions.handleCopyAdjustments(b);
      actions.handlePasteAdjustments([open]);
      useEditorStore.setState({ selectedImage: { path: c, isReady: true, ...size } as SelectedImage });
      if (isUndone) photoEditHistory().undo();
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(disk.get(open)!.adjustments!.contrast).toBe(isUndone ? 4 : 22);
      useUIStore.setState({ activeView: 'library' });
    },
  );

  it('takes a Style that a paste without the list wrote over off the open photo', async () => {
    await openPhoto(byHand(photo(), [[style, 100]]));
    disk.set(b, { adjustments: photo({ contrast: 7 }), appliedPreset: null });
    await actions.handleCopyAdjustments(b);
    actions.handlePasteAdjustments([open, c]);
    await settle();
    expect(written(open)).toEqual([7, undefined]);
    expect(useEditorStore.getState().adjustments.contrast).toBe(7);
    expect(invoke).toHaveBeenCalledWith('apply_adjustments_to_paths', expect.objectContaining({ dropsStyles: true }));
  });
});
