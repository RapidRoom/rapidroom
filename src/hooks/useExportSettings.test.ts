// @vitest-environment jsdom
import { createElement } from 'react';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it } from 'vitest';
import { resetExportSessionSettings, useExportSettings } from './useExportSettings';
import { ExportPreset, SharpenAmount, SharpenTarget } from '../types/export';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

async function mountSettings() {
  resetExportSessionSettings();
  const result: { current: ReturnType<typeof useExportSettings> | null } = { current: null };
  function Harness() {
    result.current = useExportSettings();
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => {
    root.render(createElement(Harness));
  });
  return result as { current: ReturnType<typeof useExportSettings> };
}

describe('useExportSettings output sharpening', () => {
  it('is off by default', async () => {
    const settings = await mountSettings();
    expect(settings.current.outputSharpening).toBeNull();
    expect(settings.current.currentSettingsObject.outputSharpening).toBeNull();
  });

  it('round-trips through a preset, and older presets turn it off', async () => {
    const settings = await mountSettings();
    const sharpening = { target: SharpenTarget.Print, amount: SharpenAmount.High };
    await act(async () => {
      settings.current.setOutputSharpening(sharpening);
    });
    const saved = { ...settings.current.currentSettingsObject, id: 'p', name: 'P' } as ExportPreset;
    expect(saved.outputSharpening).toEqual(sharpening);

    const { outputSharpening: _omitted, ...older } = saved;
    await act(async () => {
      settings.current.handleApplyPreset(older as ExportPreset);
    });
    expect(settings.current.outputSharpening).toBeNull();

    await act(async () => {
      settings.current.handleApplyPreset(saved);
    });
    expect(settings.current.outputSharpening).toEqual(sharpening);
  });
});

describe('useExportSettings print resolution', () => {
  it('defaults to 96 and preserves named and last-used preset values', async () => {
    const settings = await mountSettings();
    expect(settings.current.dpi).toBe(96);
    await act(async () => settings.current.setDpi(240));
    const saved = { ...settings.current.currentSettingsObject, id: 'print', name: 'Print' } as ExportPreset;
    expect(saved.dpi).toBe(240);
    await act(async () =>
      settings.current.handleApplyPreset({ ...saved, id: '__last_used__', dpi: 600 } as ExportPreset),
    );
    expect(settings.current.dpi).toBe(600);
    await act(async () => settings.current.handleApplyPreset(saved));
    expect(settings.current.dpi).toBe(240);
    const { dpi: _omitted, ...legacy } = saved;
    await act(async () => settings.current.handleApplyPreset(legacy as ExportPreset));
    expect(settings.current.dpi).toBe(96);
  });

  it('recovers from invalid stored preset values', async () => {
    const settings = await mountSettings();
    const preset = { ...settings.current.currentSettingsObject, id: 'print', name: 'Print' } as ExportPreset;
    for (const dpi of [0, -1, 300.5, 65536, NaN]) {
      await act(async () => settings.current.handleApplyPreset({ ...preset, dpi }));
      expect(settings.current.dpi).toBe(96);
    }
  });
});

describe('useExportSettings private metadata', () => {
  it('defaults to on and preserves explicit and legacy preset values', async () => {
    const settings = await mountSettings();
    expect(settings.current.stripPrivateMetadata).toBe(true);
    expect(settings.current.currentSettingsObject.stripPrivateMetadata).toBe(true);

    const saved = { ...settings.current.currentSettingsObject, id: 'share', name: 'Share' } as ExportPreset;
    expect(saved.stripPrivateMetadata).toBe(true);

    const { stripPrivateMetadata: _omitted, ...legacy } = saved;
    await act(async () => settings.current.handleApplyPreset(legacy as ExportPreset));
    expect(settings.current.stripPrivateMetadata).toBe(false);

    await act(async () => settings.current.handleApplyPreset(saved));
    expect(settings.current.stripPrivateMetadata).toBe(true);

    await act(async () => settings.current.handleApplyPreset({ ...saved, stripPrivateMetadata: false }));
    expect(settings.current.stripPrivateMetadata).toBe(false);
  });
});
