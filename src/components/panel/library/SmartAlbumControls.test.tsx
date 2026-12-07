// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import { useLibraryStore } from '../../../store/useLibraryStore';
import SmartAlbumControls from './SmartAlbumControls';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const { save } = vi.hoisted(() => ({ save: vi.fn(async () => null) }));
vi.mock('../../../utils/smartAlbums', () => ({ saveCurrentFiltersAsSmartAlbum: save }));
vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('react-toastify', () => ({ toast: { error: vi.fn() } }));
vi.mock('../../modals/CreateFolderModal', () => ({
  default: ({ isOpen, onSave }: { isOpen: boolean; onSave(name: string): void }) =>
    isOpen ? createElement('button', { onClick: () => onSave('Trip stars') }, 'Confirm smart album') : null,
}));

const initialLibrary = useLibraryStore.getState();
afterEach(() => {
  document.body.innerHTML = '';
  useLibraryStore.setState(initialLibrary, true);
  save.mockClear();
});

it('saves the named smart album for the open folder', async () => {
  useLibraryStore.setState({ currentFolderPath: '/photos/trip', activeAlbumId: null });
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  await act(async () => root.render(createElement(SmartAlbumControls)));

  const button = container.querySelector<HTMLButtonElement>('button[aria-label="library.smartAlbums.saveCurrent"]')!;
  expect(button.disabled).toBe(false);
  await act(async () => button.click());
  const confirm = Array.from(container.querySelectorAll('button')).find(
    (element) => element.textContent === 'Confirm smart album',
  )!;
  await act(async () => confirm.click());

  expect(save).toHaveBeenCalledWith('Trip stars', '/photos/trip');
  await act(async () => root.unmount());
});

it('does not offer folder scopes for an album view', async () => {
  useLibraryStore.setState({ currentFolderPath: 'Album: Manual', activeAlbumId: 'manual' });
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  await act(async () => root.render(createElement(SmartAlbumControls)));

  const button = container.querySelector<HTMLButtonElement>('button[aria-label="library.smartAlbums.saveCurrent"]')!;
  expect(button.disabled).toBe(true);
  await act(async () => root.unmount());
});
