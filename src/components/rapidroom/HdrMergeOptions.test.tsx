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
  canDeghost: true,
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

async function show(preview: Partial<MergePreview> | null = {}, isProcessing = false) {
  openMergeModal('hdr', ['/bracket/middle.arw', '/bracket/dark.arw']);
  const base = useUIStore.getState().mergeModalState;
  const state = { ...base, isProcessing, preview: preview ? { ...PREVIEW, ...preview } : null };
  await act(async () =>
    root.render(
      <MergeModal
        loadingImageUrl={null}
        onCancelSave={() => {}}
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

it('sends the chosen strength to the merge', async () => {
  await show();
  await click(button('deghostHigh'));
  expect(onSettingsChange).toHaveBeenLastCalledWith({ autoCrop: true, deghost: 'high' });
});

it('shows the ghost areas while the switch is on', async () => {
  await show();
  expect(picture()).toBe(PREVIEW.base64);
  await click(container.querySelector('input[type="checkbox"]'));
  expect(picture()).toBe(PREVIEW.overlayBase64);
});

it('has no deghosting for photos that are not raws', async () => {
  await show({ canDeghost: false, overlayBase64: null });
  expect(container.textContent).not.toContain('modals.hdr.deghost');
  expect(container.textContent).toContain('modals.merge.autoCrop');
});

it('starts the next merge with the last ghost level and with auto crop on', () => {
  rememberHdrSettings({ autoCrop: false, deghost: 'low' });
  openMergeModal('hdr', []);
  expect(useUIStore.getState().mergeModalState.settings).toEqual({
    autoCrop: true,
    deghost: 'low',
  } satisfies HdrSettings);
  localStorage.setItem('rapidroom.hdrMerge', '{"deghost":"extreme"}');
  openMergeModal('hdr', []);
  expect(useUIStore.getState().mergeModalState.settings).toEqual(DEFAULT_MERGE_SETTINGS.hdr);
});

it('drops backdrop blur and uses the calm progress bar while processing', async () => {
  await show(null, true);
  expect(container.firstElementChild?.className).not.toContain('backdrop-blur');
  expect(container.querySelector('[data-calm-progress]')?.getAttribute('data-calm-progress')).toBe('running');
});
