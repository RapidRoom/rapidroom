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
import { showTransferSummary } from './fileTransfers';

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
