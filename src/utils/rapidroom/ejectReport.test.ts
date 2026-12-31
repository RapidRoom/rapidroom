import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('i18next', () => ({ t: (key: string) => key }));
vi.mock('react-toastify', () => ({
  toast: { success: vi.fn(), warning: vi.fn(), info: vi.fn(), error: vi.fn() },
}));

import { toast } from 'react-toastify';
import { showEjectReport } from './ejectReport';

beforeEach(() => vi.clearAllMocks());

describe('showEjectReport', () => {
  it('says the card can be taken out only when it can', () => {
    for (const outcome of ['ejected', 'unmounted'] as const) showEjectReport({ card: 'SONY', outcome });
    expect(toast.success).toHaveBeenCalledTimes(2);

    vi.clearAllMocks();
    showEjectReport({ card: 'SONY', outcome: 'driveInUse' });
    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.warning).toHaveBeenCalledWith('modals.cardImport.eject.driveInUse', { autoClose: false });
  });
});
