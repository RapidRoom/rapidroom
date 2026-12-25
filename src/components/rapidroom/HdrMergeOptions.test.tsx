// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { closeMergeModal, openMergeModal, useUIStore } from '../../store/useUIStore';
import { resetTauriMock } from '../../test/tauriMock';
import { DEFAULT_MERGE_SETTINGS, type HdrSettings, type MergePreview } from '../../types/library';
import { rememberHdrSettings } from '../../utils/rapidroom/hdrSettings';
import MergeModal from '../modals/MergeModal';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'en' } }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof ResizeObserver;

const PREVIEW: MergePreview = {
  base64: 'data:image/jpeg;base64,RESULT',
  bracket: [
    { path: '/bracket/dark.arw', ev: -2 },
    { path: '/bracket/middle.arw', ev: 0 },
  ],
  excludedCount: 0,
  height: 10,
  imageCount: 2,
  overlayBase64: 'data:image/jpeg;base64,GHOSTS',
  projection: null,
  unalignedCount: 0,
  width: 10,
};

let container: HTMLDivElement;
let root: Root;
const onSettingsChange = vi.fn();

beforeEach(() => {
  resetTauriMock();
  localStorage.clear();
  vi.useFakeTimers();
  onSettingsChange.mockReset();
  container = document.body.appendChild(document.createElement('div'));
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  closeMergeModal();
  vi.useRealTimers();
});

async function show(preview: Partial<MergePreview> = {}) {
  openMergeModal('hdr', ['/bracket/middle.arw', '/bracket/dark.arw']);
  const state = { ...useUIStore.getState().mergeModalState, preview: { ...PREVIEW, ...preview } };
  await act(async () =>
    root.render(
      <MergeModal
        loadingImageUrl={null}
        onClose={() => {}}
        onOpenFile={() => {}}
        onSave={async () => null}
        onSettingsChange={onSettingsChange}
        onStart={() => {}}
        state={state}
      />,
    ),
  );
  await act(async () => vi.advanceTimersByTime(20));
}

const button = (text: string) =>
  Array.from(document.querySelectorAll('button')).find((b) => b.textContent?.includes(text));
const click = async (element: Element | null | undefined) => {
  await act(async () => (element as HTMLElement).click());
  await act(async () => vi.advanceTimersByTime(300));
};
const picture = () => container.querySelector('img')?.getAttribute('src');

it('sends the chosen strength and reference photo to the merge', async () => {
  await show();
  await click(button('deghostHigh'));
  expect(onSettingsChange).toHaveBeenLastCalledWith({ autoCrop: true, deghost: 'high', reference: null });
  await click(button('referenceAuto'));
  await click(button('dark.arw (−2 EV)'));
  expect(onSettingsChange).toHaveBeenLastCalledWith({
    autoCrop: true,
    deghost: 'high',
    reference: '/bracket/dark.arw',
  });
});

it('shows the ghost areas while the switch is on', async () => {
  await show();
  expect(picture()).toBe(PREVIEW.base64);
  await click(container.querySelector('input[type="checkbox"]'));
  expect(picture()).toBe(PREVIEW.overlayBase64);
});

it('has no deghosting for photos that are not raws', async () => {
  await show({ bracket: [], overlayBase64: null });
  expect(container.textContent).not.toContain('modals.hdr.deghost');
  expect(container.textContent).toContain('modals.merge.autoCrop');
});

it('starts the next merge with the last strength, but with the automatic reference', () => {
  rememberHdrSettings({ autoCrop: false, deghost: 'low', reference: '/bracket/dark.arw' });
  openMergeModal('hdr', []);
  expect(useUIStore.getState().mergeModalState.settings).toEqual({
    autoCrop: false,
    deghost: 'low',
    reference: null,
  } satisfies HdrSettings);
  localStorage.setItem('rapidroom.hdrMerge', '{"deghost":"extreme"}');
  openMergeModal('hdr', []);
  expect(useUIStore.getState().mergeModalState.settings).toEqual(DEFAULT_MERGE_SETTINGS.hdr);
});
