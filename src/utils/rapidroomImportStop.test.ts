// @vitest-environment jsdom
// The summary of a card import that stopped early (issue #646).
import { act, type ReactElement, type ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it, vi } from 'vitest';

const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock('react-toastify', () => ({ toast }));
vi.mock('i18next', () => ({
  default: {
    language: 'en',
    t: (key: string, values?: Record<string, unknown>) => `${key} ${JSON.stringify(values ?? {})}`,
  },
}));

import { useProcessStore } from '../store/useProcessStore';
import { showStoppedImport, showTransferSummary } from './fileTransfers';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe('showTransferSummary for a stopped card import', () => {
  it.each(['cardRemoved', 'destinationFull', 'destinationMissing'] as const)(
    'says %s, how many got in and which photos are missing',
    async (reason) => {
      toast.error.mockClear();
      showTransferSummary(
        {
          completed: 1,
          renamed: 0,
          identicalSkipped: 1,
          failed: 2,
          errors: [],
          created: [],
          stopped: {
            reason,
            imported: 2,
            total: 4,
            missing: ['/run/media/u/CARD/DCIM/100MSDCF/C.ARW', '/run/media/u/CARD/DCIM/101MSDCF/D.ARW'],
          },
        },
        'import',
      );

      const container = document.createElement('div');
      const root = createRoot(container);
      await act(async () => root.render(toast.error.mock.calls[0][0] as ReactNode));
      expect(container.textContent).toContain(`modals.cardImport.${reason} {"imported":2,"total":4}`);
      expect([...container.querySelectorAll('li')].map((li) => li.textContent)).toEqual(['C.ARW', 'D.ARW']);
      await act(async () => root.unmount());
    },
  );
});

it('keeps the summary open when a folder on the card was not read', () => {
  const summary = { completed: 4, renamed: 0, identicalSkipped: 0, failed: 0, errors: [], created: [] };
  useProcessStore.getState().setImportState({ stays: { proxies: 0, others: [], unreadable: ['DCIM/101MSDCF'] } });
  showTransferSummary(summary, 'import');
  const [content, options] = toast.warning.mock.calls[0];
  expect((content as ReactElement<{ children: string }>).props.children).toContain('DCIM/101MSDCF');
  expect(options).toEqual({ autoClose: false });
  expect(toast.success).not.toHaveBeenCalled();
});

// Issue #1230: the import itself never counts as failed because of the second drive.
it('names the photos on one of two drives and still calls the import a success', async () => {
  useProcessStore.getState().setImportState({ stays: undefined });
  toast.warning.mockClear();
  toast.success.mockClear();
  const summary = { completed: 3, renamed: 0, identicalSkipped: 0, failed: 0, errors: [], created: [] };
  const secondCopy = { folder: '/backup', checked: 3, total: 3, missing: [], errors: [], originalsKept: 0 };
  showTransferSummary({ ...summary, secondCopy }, 'import');
  expect(toast.warning).not.toHaveBeenCalled();
  const [content] = toast.success.mock.calls[0];
  expect((content as ReactElement<{ children: string }>).props.children).toContain('secondCopy.done {"checked":3');

  const missing = ['/card/DCIM/B.ARW', '/card/DCIM/C.ARW'];
  const failed = { ...secondCopy, checked: 1, reason: 'full' as const, missing, originalsKept: 2 };
  showTransferSummary({ ...summary, secondCopy: failed }, 'import');
  expect(toast.success).toHaveBeenCalledTimes(2);
  expect(toast.error).not.toHaveBeenCalledWith(expect.stringContaining('secondCopy'), expect.anything());
  const container = document.createElement('div');
  const root = createRoot(container);
  await act(async () => root.render(toast.warning.mock.calls[0][0] as ReactNode));
  expect(container.textContent).toContain('secondCopy.result {"missing":2,"total":3}');
  expect(container.textContent).toContain('secondCopy.stopped.full');
  expect(container.textContent).toContain('secondCopy.originalsKept');
  expect([...container.querySelectorAll('li')].map((li) => li.textContent)).toEqual(['B.ARW', 'C.ARW']);
  await act(async () => root.unmount());
});

it('tells of a pulled card before the second copies are made, in one message', () => {
  toast.error.mockClear();
  useProcessStore.getState().setImportState({ stays: undefined });
  const stopped = { reason: 'cardRemoved' as const, imported: 1, total: 2, missing: ['/card/DCIM/B.ARW'] };
  showStoppedImport(stopped);
  const summary = { completed: 1, renamed: 0, identicalSkipped: 0, failed: 1, errors: [], created: [], stopped };
  showTransferSummary(summary, 'import');
  const [early, late] = toast.error.mock.calls.map(([, options]) => options.toastId);
  expect(early).toBeTruthy();
  expect(late).toBe(early);
});
