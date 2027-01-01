// @vitest-environment jsdom
import type { AppSettings } from '../../types/settings';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import Basic from './Basic';
import { INITIAL_ADJUSTMENTS } from '../../utils/adjustments';
import { useCameraProfiles } from '../../store/useCameraProfiles';
const translations = vi.hoisted(() => ({ t: (key: string) => key }));
vi.mock('react-i18next', () => ({ useTranslation: () => translations }));
(globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let node: HTMLDivElement;
let root: Root;
beforeEach(() => {
  node = document.createElement('div');
  document.body.append(node);
  root = createRoot(node);
});
afterEach(async () => {
  await act(async () => root.unmount());
  node.remove();
});
it('renders the familiar Tone slider order and preserves default workspace Brightness', async () => {
  await act(async () =>
    root.render(
      <Basic
        adjustments={INITIAL_ADJUSTMENTS}
        setAdjustments={() => {}}
        includeBrightness={false}
        appSettings={{ tonemapperOverrideEnabled: true } as AppSettings}
      />,
    ),
  );
  const ranges = [...node.querySelectorAll('input[type=range]')];
  expect(ranges).toHaveLength(6);
  const text = node.textContent!;
  const tone = ['exposure', 'contrast', 'highlights', 'shadows', 'whites', 'blacks'];
  expect(tone.map((key) => text.indexOf(`adjustments.basic.${key}`))).toEqual(
    [...tone.map((key) => text.indexOf(`adjustments.basic.${key}`))].sort((a, b) => a - b),
  );
  expect(text).not.toContain('adjustments.basic.brightness');
  expect(ranges[0].getAttribute('min')).toBe('-5');
  expect(ranges[0].getAttribute('max')).toBe('5');
  await act(async () =>
    root.render(
      <Basic
        adjustments={INITIAL_ADJUSTMENTS}
        setAdjustments={() => {}}
        appSettings={{ tonemapperOverrideEnabled: true } as AppSettings}
      />,
    ),
  );
  expect(node.querySelectorAll('input[type=range]')).toHaveLength(7);
  expect(node.textContent).toContain('adjustments.basic.brightness');
});
it('shows the Profile row on every raw, also on a merged one that can use no profile, and on nothing else', async () => {
  const row = async (props: { isRaw?: boolean; isForMask?: boolean }) => {
    await act(async () =>
      root.render(
        <Basic
          adjustments={INITIAL_ADJUSTMENTS}
          setAdjustments={() => {}}
          hasCameraMatch={false}
          cameraId={null}
          {...props}
        />,
      ),
    );
    return node.textContent!.includes('adjustments.basic.profile.label');
  };
  expect(await row({ isRaw: true })).toBe(true);
  expect(await row({ isRaw: true, isForMask: true })).toBe(false);
  expect(await row({ isRaw: false })).toBe(false);
});

it('leaves the tone mapper usable on a converted negative, where a profile has no effect', async () => {
  useCameraProfiles.setState({ entries: [{ name: 'Camera ST', digest: 'st', camera: 'a7c2' }] });
  const toneMapper = async (negativeConversionEnabled: boolean) => {
    await act(async () =>
      root.render(
        <Basic
          adjustments={{
            ...INITIAL_ADJUSTMENTS,
            cameraProfile: { name: 'Camera ST', digest: 'st' },
            negativeConversionEnabled,
          }}
          setAdjustments={() => {}}
          cameraId="a7c2"
          isRaw
        />,
      ),
    );
    return {
      hint: !!node.querySelector('[data-tooltip="adjustments.basic.profile.toneMapperDesc"]'),
      note: node.querySelector('[role=status]')?.textContent,
    };
  };
  expect(await toneMapper(false)).toEqual({ hint: true, note: undefined });
  expect(await toneMapper(true)).toEqual({ hint: false, note: 'adjustments.basic.profile.unusableDesc' });
});
