// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { useSettingsStore } from '../../../store/useSettingsStore';
import { ExifOverlay, ThumbnailAspectRatio, type AppSettings } from '../../../types/settings';
import { Thumbnail } from './LibraryItems';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const PATH = '/photos/IMG_0001.ARW';
const initialSettings = useSettingsStore.getState();
const initialLibrary = useLibraryStore.getState();
const shortDate = (year: number, month: number, day: number) =>
  new Date(year, month - 1, day).toLocaleDateString(undefined, { dateStyle: 'short' });
let root: Root;
let host: HTMLDivElement;

beforeAll(() => {
  globalThis.ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver;
});
beforeEach(() => {
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  useLibraryStore.setState({ exifByPath: { [PATH]: { DateTimeOriginal: '2026:10:19 23:30:00', FNumber: '2.8' } } });
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  useSettingsStore.setState(initialSettings, true);
  useLibraryStore.setState(initialLibrary, true);
});

const shownDate = (settings: Partial<AppSettings>, captureTimeOverride: string | null = null) => {
  useSettingsStore.setState({ appSettings: { exifOverlay: ExifOverlay.Always, ...settings } as AppSettings });
  const none = vi.fn();
  act(() =>
    root.render(
      createElement(Thumbnail, {
        path: PATH,
        rating: 0,
        flag: null,
        tags: [],
        aspectRatio: ThumbnailAspectRatio.Cover,
        captureTimeOverride,
        onContextMenu: none,
        onImageClick: none,
        onImageDoubleClick: none,
        onLoad: none,
      }),
    ),
  );
  return host.querySelector('[data-tooltip="library.sort.dateTaken"]')?.textContent;
};

it('shows the capture date on a thumbnail once it is switched on', () => {
  expect(shownDate({})).toBeUndefined();
  expect(shownDate({ exifOverlayDate: true })).toBe(shortDate(2026, 10, 19));
});

it('shows the corrected date of a photo or its folder', () => {
  const shifted = { exifOverlayDate: true, folderCaptureTimeShiftMinutes: { '/photos': 60 } };
  expect(shownDate(shifted)).toBe(shortDate(2026, 10, 20));
  expect(shownDate(shifted, '2025-01-02T08:00:00')).toBe(shortDate(2025, 1, 2));
});
