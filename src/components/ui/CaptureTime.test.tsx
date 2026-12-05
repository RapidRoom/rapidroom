// @vitest-environment jsdom
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import CaptureTime from './CaptureTime';
import { useSettingsStore } from '../../store/useSettingsStore';
import { Invokes } from '../../types/invokes';
import { type AppSettings } from '../../types/settings';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string>) => [key, ...Object.values(values ?? {})].join(' '),
  }),
}));
Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
const initialSettings = useSettingsStore.getState();
const container = document.createElement('div');
document.body.append(container);
let root = createRoot(container);
const exif = { DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' };

afterEach(async () => {
  await act(async () => root.unmount());
  root = createRoot(container);
  useSettingsStore.setState(initialSettings, true);
  invoke.mockReset();
});

async function enterHours(value: string) {
  const input = document.querySelector<HTMLInputElement>('input[aria-label="captureTime.hours"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

it('persists a display-only folder shift using the latest settings and resets only that folder', async () => {
  invoke.mockResolvedValue(undefined);
  useSettingsStore.setState({
    appSettings: { folderCaptureTimeShiftMinutes: { '/other': 30 }, language: 'en' } as unknown as AppSettings,
  });
  await act(async () => root.render(<CaptureTime path="/trip/a.jpg" exif={exif} editable />));
  expect(container.textContent).toContain('2026-10-19 23:30:00 UTC-10:00');
  await act(async () => container.querySelector('button')!.click());
  await enterHours('19');
  await act(async () =>
    useSettingsStore.setState({ appSettings: { ...useSettingsStore.getState().appSettings!, language: 'ja' } }),
  );
  await act(async () =>
    document.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })),
  );
  expect(invoke).toHaveBeenCalledExactlyOnceWith(Invokes.SaveSettings, {
    settings: { language: 'ja', folderCaptureTimeShiftMinutes: { '/other': 30, '/trip': 1140 } },
  });
  expect(container.textContent).toContain('2026-10-20 18:30:00');
  expect(container.textContent).toContain('captureTime.shifted +19:00');
  expect(container.textContent).toContain('captureTime.cameraZone UTC-10:00');
  expect(exif).toEqual({ DateTimeOriginal: '2026:10:19 23:30:00', OffsetTimeOriginal: '-10:00' });
  await act(async () => container.querySelector('button')!.click());
  await enterHours('0');
  await act(async () =>
    document.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })),
  );
  expect(useSettingsStore.getState().appSettings?.folderCaptureTimeShiftMinutes).toEqual({ '/other': 30 });
  expect(container.textContent).toContain('2026-10-19 23:30:00 UTC-10:00');
});

it('closes the editor on folder navigation without saving the previous folder shift', async () => {
  useSettingsStore.setState({ appSettings: {} as AppSettings });
  await act(async () => root.render(<CaptureTime path="/old/a.jpg" exif={exif} editable />));
  await act(async () => container.querySelector('button')!.click());
  await enterHours('19');
  await act(async () => root.render(<CaptureTime path="/new/b.jpg" exif={exif} editable />));
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
});

it.each(['different folder', 'cancel and reopen same folder'])(
  'keeps a newer dialog draft after a pending old save completes: %s',
  async (mode) => {
    let resolveSave!: () => void;
    invoke.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          resolveSave = resolve;
        }),
    );
    useSettingsStore.setState({ appSettings: {} as AppSettings });
    await act(async () => root.render(<CaptureTime path="/old/a.jpg" exif={exif} editable />));
    await act(async () => container.querySelector('button')!.click());
    await enterHours('19');
    await act(async () =>
      document.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })),
    );
    expect(document.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(true);
    if (mode === 'different folder') {
      await act(async () => root.render(<CaptureTime path="/new/b.jpg" exif={exif} editable />));
    } else {
      await act(async () =>
        document.querySelector<HTMLButtonElement>('[role="dialog"] button[type="button"]')!.click(),
      );
    }
    await act(async () => container.querySelector('button')!.click());
    await enterHours('2');
    await act(async () => resolveSave());
    expect(document.querySelector<HTMLInputElement>('[role="dialog"] input')?.value).toBe('2');
    expect(document.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(false);
    expect(invoke).toHaveBeenCalledOnce();
  },
);

it('saves and clears a sidecar-only photo date when EXIF is missing', async () => {
  useSettingsStore.setState({ appSettings: {} as AppSettings });
  invoke.mockResolvedValueOnce({ value: '2025-01-02T03:04:05', paths: ['/scans/a.tif'] });
  await act(async () => root.render(<CaptureTime path="/scans/a.tif" exif={null} editable />));
  const edit = [...document.querySelectorAll<HTMLButtonElement>('button')].find((button) =>
    button.textContent?.includes('captureTime.photoOverride'),
  )!;
  await act(async () => edit.click());
  const input = document.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, '2025-01-02T03:04:05');
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
  await act(async () =>
    document.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })),
  );
  expect(invoke).toHaveBeenCalledWith(Invokes.SetCaptureTimeOverride, {
    path: '/scans/a.tif',
    captureTimeOverride: '2025-01-02T03:04:05',
  });
  expect(container.textContent).toContain('2025-01-02 03:04:05');
  await act(async () => edit.click());
  const clear = [...document.querySelectorAll<HTMLButtonElement>('button')].find((button) =>
    button.textContent?.includes('captureTime.clearOverride'),
  )!;
  invoke.mockResolvedValueOnce({ value: null, paths: ['/scans/a.tif'] });
  await act(async () => clear.click());
  expect(invoke).toHaveBeenLastCalledWith(Invokes.SetCaptureTimeOverride, {
    path: '/scans/a.tif',
    captureTimeOverride: null,
  });
  expect(container.textContent).toContain('-');
});
