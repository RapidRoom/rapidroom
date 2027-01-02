// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import type { Preset, SelectedImage } from '../../types/editor';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS, normalizeLoadedAdjustments, PasteMode, type Adjustments } from '../adjustments';
import { useAppliedPresetStore } from '../appliedPreset';
import { mixPresetAdjustments } from '../presetAmount';
import { commitPresetApplication, preparePresetApplication, previewPreset } from '../presetApplication';
import { applyStyleEntries, changeStyleStack, type StyleStack } from '../styleStack';
import { applyStyleToSelection } from './batchStyles';
import { forMask, forPhoto, withoutNeutral, type PresetPhoto } from './lightroomNumbers';
import { stylesToPaste } from './pasteStyles';
import { applyTetherPreset } from './tetherPreset';
import { getRelativeWhiteBalance } from '../whiteBalance';

const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>('node:crypto');
const util = await vi.importActual<{ TextEncoder: typeof TextEncoder }>('node:util');
Object.defineProperty(globalThis, 'crypto', { value: webcrypto, configurable: true });
Object.defineProperty(globalThis, 'TextEncoder', { value: util.TextEncoder, configurable: true });

const whiteBalance = { temperature: 6500, tint: 12 };
/** As rapidroom_lightroom_numbers.rs saves it. */
const lightroom: Preset = {
  id: 'lightroom',
  name: 'From Lightroom',
  presetType: 'style',
  adjustments: {
    exposure: 3,
    contrast: 20,
    dehaze: -40,
    temperature: 30,
    tint: 12,
    grainAmount: 20,
    lightroomNumbers: {
      settings: { Exposure2012: '+3.00', Contrast2012: '+20', Dehaze: '-40', Temperature: '6500', Tint: '+12' },
      photo: {
        raw: {
          values: { exposure: 2.4, contrast: 20, dehaze: -10, temperature: 0, tint: 0, whiteBalance },
          amounts: {
            exposure: [
              [0, 0],
              [165, 3.96],
              [170, 4],
              [200, 4],
            ],
          },
        },
        jpeg: {
          values: { exposure: 3, contrast: 24, dehaze: -40, toneMapper: 'basic' },
          amounts: {
            contrast: [
              [0, 0],
              [50, 10],
              [100, 24],
              [200, 60],
            ],
          },
        },
        other: { values: { exposure: 3, contrast: 20, dehaze: -40 } },
      },
    },
  },
};
const numbers = lightroom.adjustments.lightroomNumbers;
const asShot = { temperature: 5000, tint: 0 };
const size = { width: 600, height: 400 };
const raw: PresetPhoto = { ...size, path: '/p/a.arw', isRaw: true, asShotWhiteBalance: asShot };
const jpeg: PresetPhoto = { ...size, path: '/p/a.JPG?vc=abc123', isRaw: false };
const photo = () => normalizeLoadedAdjustments(structuredClone(INITIAL_ADJUSTMENTS));

const open = (image: PresetPhoto, adjustments = photo()) => {
  useEditorStore.setState({ selectedImage: { ...image, isReady: true } as SelectedImage, adjustments });
  useEditorStore.getState().resetHistory(adjustments);
};

beforeEach(() => {
  resetTauriMock();
  useAppliedPresetStore.setState({ records: {} });
  useSettingsStore.setState({
    supportedTypes: { raw: ['arw', 'dng'], nonRaw: ['jpg', 'tif'], video: [], audio: [] } as never,
  });
  mockCommand('load_applied_preset', () => null);
});

describe('the numbers of a Lightroom preset', () => {
  it('become the values for the kind of photo', () => {
    const { lightroomNumbers: _, ...own } = lightroom.adjustments;
    expect(forPhoto(lightroom.adjustments, raw)).toEqual({ grainAmount: 20, ...numbers.photo.raw.values });
    expect(forPhoto(lightroom.adjustments, jpeg)).toEqual({ grainAmount: 20, ...numbers.photo.jpeg.values });
    expect(forPhoto(lightroom.adjustments, { path: '/p/a.tif' })).toEqual({
      exposure: 3,
      contrast: 20,
      dehaze: -40,
      grainAmount: 20,
    });
    expect(forPhoto(own, raw)).toBe(own);
  });

  it('are made weaker and stronger themselves by the Amount', () => {
    const at = (image: PresetPhoto, amount: number, before = photo()) =>
      mixPresetAdjustments(lightroom, amount, before, image);
    expect(at(raw, 50).exposure).toBeCloseTo(1.2);
    // Lightroom stops at 5 EV.
    expect(at(raw, 200).exposure).toBeCloseTo(4);
    expect(at(jpeg, 50).contrast).toBeCloseTo(10);
    expect(at(jpeg, 75).contrast).toBeCloseTo(17);
    expect(at(jpeg, 200).contrast).toBeCloseTo(60);
    expect(at(jpeg, 50, { ...photo(), contrast: 10 }).contrast).toBeCloseTo(15);
  });

  it('mix the white balance of a raw with its own one, also as a Style', () => {
    const half = changeStyleStack(null, photo(), { preset: lightroom, amount: 50 }, raw).result;
    expect(half.whiteBalance?.temperature).toBeGreaterThan(5000);
    expect(half.whiteBalance?.temperature).toBeLessThan(6500);
    expect(half.whiteBalance).toEqual(mixPresetAdjustments(lightroom, 50, photo(), raw).whiteBalance);
  });
});

describe('a temperature without a tint', () => {
  const { whiteBalance: _, ...values } = numbers.photo.raw.values;
  const kelvin: Preset = {
    ...lightroom,
    adjustments: {
      ...lightroom.adjustments,
      lightroomNumbers: {
        ...numbers,
        photo: {
          ...numbers.photo,
          raw: { values: { ...values, temperature: 30, tint: 0 }, whiteBalance: { temperature: 4000 } },
        },
      },
    },
  };
  const on = (image: PresetPhoto, edits: Partial<Adjustments> = {}, amount = 100) =>
    changeStyleStack(null, { ...photo(), ...edits }, { preset: kelvin, amount }, image).result;

  it('is set, and the tint stays as the photo has it', () => {
    const image = { ...raw, asShotWhiteBalance: { temperature: 5000, tint: 7 } };
    expect(on(image)).toMatchObject({ temperature: 0, tint: 0, whiteBalance: { temperature: 4000, tint: 7 } });
    expect(on(image, { temperature: 10, tint: 4 }).whiteBalance).toEqual({ temperature: 4000, tint: 13 });
    const own = { whiteBalance: { temperature: 3000, tint: -5 } };
    expect(on(image, own).whiteBalance).toEqual({ temperature: 4000, tint: -5 });
    expect(on(image, {}, 50).whiteBalance?.temperature).toBeCloseTo(1e6 / 225);
  });

  it('is a distance where the white balance of the photo is not known', () => {
    expect(on({ ...raw, asShotWhiteBalance: undefined }).temperature).toBe(30);
    expect(on(jpeg)).toMatchObject({ temperature: 0, tint: 0 });
  });

  it('reads the white balance from the file for a photo that is not open', async () => {
    const asked = vi.fn();
    mockCommand('read_batch_style_photo', (args) => {
      asked(args!.needsWhiteBalance);
      return { saved: '{}', adjustments: null, record: null, size: null, asShot: { temperature: 5000, tint: 7 } };
    });
    const sent = vi.fn();
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => void sent(args!.adjustments));
    await applyTetherPreset('/p/a.arw', kelvin, 'Tethering');
    expect(asked).toHaveBeenCalledExactlyOnceWith(true);
    expect(sent.mock.calls[0][0]).toMatchObject({ temperature: 0, whiteBalance: { temperature: 4000, tint: 7 } });
  });

  it('is kept by a Tool', () => {
    expect(withoutNeutral(kelvin.adjustments).lightroomNumbers.photo.raw.whiteBalance).toEqual({ temperature: 4000 });
  });
});

it('the Amount of an own Style makes its white balance weaker and stronger too', async () => {
  const own: Preset = { id: 'own', name: 'Own', presetType: 'style', adjustments: { contrast: 20, whiteBalance } };
  const at = (amount: number, image: PresetPhoto, before = photo()) =>
    changeStyleStack(null, before, { preset: own, amount }, image).result.whiteBalance!;
  expect(at(100, raw)).toEqual(whiteBalance);
  const kelvin = 1e6 / ((1e6 / 5000 + 1e6 / 6500) / 2);
  expect(at(50, raw).temperature).toBeCloseTo(kelvin);
  expect(at(50, raw).tint).toBeCloseTo(6);
  expect(at(150, raw).tint).toBeCloseTo(18);
  const cold = { ...photo(), whiteBalance: { temperature: 4000, tint: 4 } };
  expect(at(50, raw, cold).tint).toBeCloseTo(8);
  expect(at(50, jpeg)).toEqual(whiteBalance);

  const written = vi.fn();
  const asked = vi.fn();
  mockCommand('read_batch_style_photo', (args) => {
    asked(args!.needsWhiteBalance);
    return { saved: '{}', adjustments: photo(), record: null, size: null, asShot, cameraModel: null };
  });
  mockCommand('write_batch_style_photos', (args) => {
    const [{ path, next }] = args!.edits as { path: string; next: string }[];
    written(JSON.parse(next).adjustments.whiteBalance.temperature);
    return { succeeded: [path], failed: [] };
  });
  for (const amount of [100, 50])
    await applyStyleToSelection([{ path: raw.path! }] as never, own, 'Style', {
      amount,
      signal: new AbortController().signal,
      progress: () => {},
      confirm: () => Promise.resolve(true),
    });
  expect(asked.mock.calls).toEqual([[false], [true]]);
  expect(written.mock.calls[0][0]).toBe(6500);
  expect(written.mock.calls[1][0]).toBeCloseTo(kelvin);
});

describe('every way to use a Lightroom preset', () => {
  it.each([
    ['raw', raw, 'exposure', 2.4],
    ['JPEG', jpeg, 'contrast', 24],
  ])('gives a %s the same values', async (_kind, image, key, value) => {
    open(image);
    const current = useEditorStore.getState().adjustments;
    const hover = previewPreset(lightroom, current);
    const palette = { ...current, ...mixPresetAdjustments(lightroom, 100, current, image) };
    const plan = preparePresetApplication(lightroom, 100);
    const click = plan.application.result;
    expect(click[key]).toBe(value);
    expect(click.lightroomNumbers).toBeUndefined();
    expect(hover).toEqual(click);
    expect(palette).toEqual(click);
    expect(preparePresetApplication({ ...lightroom, presetType: 'tool' }, 100).application.result).toEqual(click);

    const write = vi.fn();
    const asked = vi.fn();
    mockCommand('read_batch_style_photo', (args) => {
      asked(args!.needsWhiteBalance);
      return { saved: '{}', adjustments: photo(), record: null, size: null, asShot, cameraModel: null };
    });
    mockCommand('write_batch_style_photos', (args) => {
      const [{ path, next }] = args!.edits as { path: string; next: string }[];
      write(JSON.parse(next));
      return { succeeded: [path], failed: [] };
    });
    for (const amount of [100, 50]) {
      await applyStyleToSelection([{ path: image.path! }] as never, lightroom, 'Style', {
        amount,
        signal: new AbortController().signal,
        progress: () => {},
        confirm: () => Promise.resolve(true),
      });
      const byHand = preparePresetApplication(lightroom, amount).application.result;
      expect(write.mock.lastCall![0].adjustments).toEqual(JSON.parse(JSON.stringify(byHand)));
    }
    expect(asked.mock.calls).toEqual([[true], [true]]);

    const tethered = vi.fn();
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => void tethered(args!.adjustments));
    await applyTetherPreset(image.path!.split('?')[0], lightroom, 'Tethering');
    const { activeTools: _, ...sent } = tethered.mock.calls[0][0];
    expect(click).toMatchObject(sent);
    expect(sent).toMatchObject({ [key]: value, grainAmount: 20 });
    expect(sent).not.toHaveProperty('lightroomNumbers');
  });

  it('goes back with Undo', () => {
    open(raw);
    const before = useEditorStore.getState().adjustments;
    commitPresetApplication(preparePresetApplication(lightroom, 100), (next) =>
      useEditorStore.getState().pushHistory(next),
    );
    expect(useEditorStore.getState().history).toHaveLength(2);
    useEditorStore.getState().undo();
    expect(useEditorStore.getState().adjustments).toEqual(before);
  });

  it('leaves a mask its distance from the white balance of the photo', () => {
    expect(forMask(lightroom.adjustments, raw)).toMatchObject({ exposure: 2.4, temperature: 30, tint: 12 });
    expect(forMask(lightroom.adjustments, raw)).not.toHaveProperty('whiteBalance');
    expect(forMask(lightroom.adjustments, jpeg)).toMatchObject({ exposure: 3, contrast: 24 });
  });
});

describe('a photo that does not say its white balance', () => {
  const reference = { temperature: 6504, tint: 10 };
  const merged: PresetPhoto = {
    ...raw,
    path: '/p/pano.dng',
    asShotWhiteBalance: reference,
    isWhiteBalanceAssumed: true,
  };
  const kelvin = (values: { temperature?: number; tint?: number }): Preset => ({
    ...lightroom,
    adjustments: {
      lightroomNumbers: {
        ...numbers,
        photo: {
          ...numbers.photo,
          raw:
            Object.keys(values).length === 2
              ? { values: { temperature: 0, tint: 0, whiteBalance: values } }
              : { values, whiteBalance: values },
        },
      },
    },
  });
  const on = (preset: Preset, image: PresetPhoto, edits: Partial<Adjustments> = {}) =>
    changeStyleStack(null, { ...photo(), ...edits }, { preset, amount: 100 }, image).result;

  it('takes the distance from 5,500 K', () => {
    expect(on(kelvin({ temperature: 5500, tint: 0 }), merged)).toMatchObject({
      temperature: 0,
      tint: 0,
      whiteBalance: null,
    });
    const warm = on(kelvin({ temperature: 4000, tint: 15 }), merged);
    expect(warm.temperature).toBeCloseTo((1e6 / 5500 - 250) / 1.5);
    expect(warm).toMatchObject({ tint: 10, whiteBalance: null });
    expect(on(kelvin({ temperature: 5500, tint: 0 }), raw).whiteBalance).toEqual({ temperature: 5500, tint: 0 });
  });

  it('keeps the value that the preset does not name', () => {
    const own = { whiteBalance: { temperature: 3000, tint: 25 } };
    const result = on(kelvin({ temperature: 5500 }), merged, own);
    expect(result).toMatchObject({ temperature: 0, tint: 10, whiteBalance: null });
    expect(on(kelvin({ tint: 15 }), merged, { temperature: 20 })).toMatchObject({ temperature: 20, tint: 10 });
  });

  it('mixes with a kelvin value that the photo already has', () => {
    const before = { ...photo(), whiteBalance: { temperature: 4000, tint: 25 } };
    const own = getRelativeWhiteBalance(reference, before);
    for (const amount of [1, 50, 100, 150]) {
      const part = amount / 100;
      const both = mixPresetAdjustments(kelvin({ temperature: 5500, tint: 0 }), amount, before, merged);
      expect(both.temperature).toBeCloseTo(own.temperature * (1 - part));
      expect(both.tint).toBeCloseTo(own.tint * (1 - part));
      const tint = mixPresetAdjustments(kelvin({ tint: 30 }), amount, before, merged);
      expect(tint.temperature).toBeCloseTo(own.temperature);
      expect(tint.tint).toBeCloseTo(own.tint + (20 - own.tint) * part);
    }
  });

  it('gets the same from a click, several photos, tethering and a mask', async () => {
    open(merged);
    const click = preparePresetApplication(lightroom, 100).application.result;
    expect(click.whiteBalance).toBeNull();
    expect(click.temperature).toBeCloseTo((1e6 / 5500 - 1e6 / 6500) / 1.5);
    mockCommand('read_batch_style_photo', () => ({
      saved: '{}',
      adjustments: photo(),
      record: null,
      size: null,
      asShot: reference,
      whiteBalanceAssumed: true,
      cameraModel: null,
    }));
    const written = vi.fn();
    mockCommand('write_batch_style_photos', (args) => {
      const [{ path, next }] = args!.edits as { path: string; next: string }[];
      written(JSON.parse(next).adjustments);
      return { succeeded: [path], failed: [] };
    });
    await applyStyleToSelection([{ path: merged.path! }] as never, lightroom, 'Style', {
      signal: new AbortController().signal,
      progress: () => {},
      confirm: () => Promise.resolve(true),
    });
    const tethered = vi.fn();
    mockCommand(Invokes.ApplyAdjustmentsToPaths, (args) => void tethered(args!.adjustments));
    await applyTetherPreset(merged.path!, lightroom, 'Tethering');
    const { temperature, tint } = click;
    for (const sent of [written, tethered])
      expect(sent.mock.calls[0][0]).toMatchObject({ temperature, tint, whiteBalance: null });
    expect(forMask(lightroom.adjustments, merged)).toMatchObject({ temperature, tint });
  });

  it('keeps a Style as it was applied, and pastes it as the other photo needs it', () => {
    const before = { ...merged, isWhiteBalanceAssumed: undefined };
    const stack = changeStyleStack(null, photo(), { preset: lightroom, amount: 100 }, before);
    expect(stack.result.whiteBalance).toEqual(whiteBalance);
    const grain: Preset = { id: 'grain', name: 'Grain', presetType: 'style', adjustments: { grainAmount: 40 } };
    const next = changeStyleStack(stack, stack.result, { preset: grain, amount: 100 }, merged);
    expect(next.result).toEqual({ ...stack.result, grainAmount: 40 });

    const there = on(lightroom, merged);
    const source = changeStyleStack(null, photo(), { preset: lightroom, amount: 100 }, raw);
    const pasted = applyStyleEntries(photo(), source.entries, [], merged)!;
    expect(pasted.result).toEqual(there);
    expect(applyStyleEntries(photo(), pasted.entries, [], raw)!.result).toEqual(source.result);
  });
});

describe('a Style that a photo already has', () => {
  const applied = (preset: Preset, image: PresetPhoto): StyleStack =>
    changeStyleStack(null, photo(), { preset, amount: 100 }, image);
  const moved = (stack: StyleStack, amount: number, image: PresetPhoto) =>
    changeStyleStack(stack, stack.result, { preset: lightroom, amount }, image);

  it('keeps the values of the version that applied it when its Amount moves', () => {
    const { lightroomNumbers: _, ...adjustments } = lightroom.adjustments;
    const old = applied({ ...lightroom, adjustments }, raw);
    expect(old.result).toMatchObject({ exposure: 3, dehaze: -40, temperature: 30 });
    expect(moved(old, 90, raw).result.exposure).toBeCloseTo(2.7);
    expect(moved(moved(old, 90, raw), 100, raw).result).toEqual(old.result);
  });

  it('moves with the numbers of Lightroom when it came with them', () => {
    const stack = applied(lightroom, jpeg);
    expect(stack.entries[0].adjustments).toMatchObject({ contrast: 24, lightroomNumbers: numbers });
    expect(moved(stack, 50, jpeg).result.contrast).toBeCloseTo(10);
    expect(moved(moved(stack, 50, jpeg), 100, jpeg).result).toEqual(stack.result);
  });

  it('is worked out anew for the photo that it is pasted to', () => {
    const source = applied(lightroom, raw);
    const change = stylesToPaste(source, source.result, photo(), PasteMode.Merge, ['appliedStyles'])!;
    const pasted = applyStyleEntries(photo(), change.entries, change.edits, jpeg)!;
    expect(pasted.result).toEqual(applied(lightroom, jpeg).result);
    expect(applyStyleEntries(photo(), pasted.entries, [], raw)!.result).toEqual(source.result);
  });
});

it('a Tool from a Lightroom preset only loses what is neutral for every photo', () => {
  const adjustments: Partial<Adjustments> = {
    exposure: 0,
    contrast: 0,
    temperature: 0,
    tint: 0,
    blacks: -40,
    lightroomNumbers: {
      settings: {},
      photo: {
        raw: { values: { exposure: 0, contrast: 0, blacks: -40, temperature: 0, tint: 0, whiteBalance } },
        jpeg: { values: { exposure: 0, contrast: 7, blacks: -30 } },
      },
    },
  };
  const tool = withoutNeutral(adjustments);
  expect(Object.keys(tool)).toEqual(['contrast', 'temperature', 'tint', 'blacks', 'lightroomNumbers']);
  expect(tool.lightroomNumbers.photo.jpeg.values).toEqual({ contrast: 7, blacks: -30 });
  expect(tool.lightroomNumbers.photo.raw.values.whiteBalance).toEqual(whiteBalance);
  expect(withoutNeutral({ exposure: 0, dehaze: 5 })).toEqual({ dehaze: 5 });
});

it('a Tool keeps the tone mapper that the JPEG rules are made for', () => {
  const jpegValues = { blacks: -30, toneMapper: 'basic' as const };
  const tool = withoutNeutral({
    blacks: -40,
    lightroomNumbers: { settings: {}, photo: { jpeg: { values: jpegValues } } },
  });
  expect(tool.lightroomNumbers.photo.jpeg.values).toEqual(jpegValues);
});

it('a Style that only says As Shot shows, also where the white balance was switched off', () => {
  const values = { temperature: 0, tint: 0, whiteBalance: null };
  const asShotOnly: Preset = {
    id: 'as-shot',
    name: 'As Shot',
    adjustments: {
      lightroomNumbers: {
        settings: { WhiteBalance: 'As Shot' },
        photo: { raw: { values }, jpeg: { values }, other: { values } },
      },
    },
  };
  const first = changeStyleStack(null, photo(), { preset: lightroom, amount: 100 }, raw);
  const off = { ...first.result, activeTools: { ...first.result.activeTools, whiteBalance: false } };
  const { result } = changeStyleStack(first, off, { preset: asShotOnly, amount: 100 }, raw);
  expect(result.whiteBalance).toBeNull();
  expect(result.activeTools.whiteBalance).not.toBe(false);
});
