// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { ReactElement } from 'react';
import { afterEach, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import '../../i18n';
import { useNavigatorStore } from '../../store/useNavigatorStore';
import { announceChangedPlaces } from './changedPlaces';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

vi.mock('react-toastify', () => ({ toast: { info: vi.fn(), warn: vi.fn() } }));

afterEach(() => vi.clearAllMocks());

it('says nothing after an import without renumbered photos', () => {
  announceChangedPlaces();
  announceChangedPlaces(0, []);
  expect(toast.info).not.toHaveBeenCalled();
  expect(toast.warn).not.toHaveBeenCalled();
});

it('counts the edits that followed', () => {
  announceChangedPlaces(3, []);
  expect(vi.mocked(toast.info).mock.calls[0][0]).toBe('Photos that changed places: 3 keep their edit, 0 unclear');
});

it('opens the photos whose edit can be that of another one', async () => {
  const openPaths = vi.fn();
  useNavigatorStore.setState({
    actions: { openPaths, openView: vi.fn(), openFolder: vi.fn(), refreshTrees: vi.fn() },
  });
  announceChangedPlaces(3, ['/p/4.arw']);
  const container = document.createElement('div');
  const root = createRoot(container);
  await act(async () => root.render(vi.mocked(toast.warn).mock.calls[0][0] as ReactElement));
  expect(container.textContent).toContain('3 keep their edit, 1 unclear');
  await act(async () => container.querySelector('button')!.click());
  expect(openPaths).toHaveBeenCalledWith('paths:unclearEdits', "Edit may be another photo's", ['/p/4.arw']);
  await act(async () => root.unmount());
});
