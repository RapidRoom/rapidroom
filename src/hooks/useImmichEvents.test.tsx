// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { toast } from 'react-toastify';
import { beforeEach, expect, it, vi } from 'vitest';
import { emit, resetTauriMock } from '../test/tauriMock';
import { useImmichEvents } from './useImmichEvents';

vi.mock('react-toastify', () => ({
  toast: Object.assign(vi.fn(), {
    isActive: vi.fn(() => false),
    dismiss: vi.fn(),
    error: vi.fn(),
    success: vi.fn(),
  }),
}));
vi.mock('react-i18next', () => {
  const t = (key: string, values?: object) => `${key} ${JSON.stringify(values ?? {})}`;
  return { useTranslation: () => ({ t }), initReactI18next: { type: '3rdParty', init: () => {} } };
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

beforeEach(() => {
  resetTauriMock();
  vi.clearAllMocks();
});

// #1413
it('names the photos that an album refused, and counts only the others as added', async () => {
  const Harness = () => {
    useImmichEvents(() => {});
    return null;
  };
  await act(async () => createRoot(document.createElement('div')).render(createElement(Harness)));
  await act(() => emit('immich-transfer', { state: 'done', added: 0, refused: ['/photos/IMG_1.ARW'], failed: 0 }));
  expect(toast.success).not.toHaveBeenCalled();
  expect(toast.error).toHaveBeenCalledExactlyOnceWith('immich.toasts.notTakenByAlbum {"names":"IMG_1.ARW"}');
});
