import { beforeEach, describe, expect, it, vi } from 'vitest';

const invoke = vi.fn();
let finishSave: (value: null) => void = () => undefined;

vi.mock('@tauri-apps/api/core', () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock('i18next', () => ({ t: (key: string) => key }));
vi.mock('react-toastify', () => ({ toast: { isActive: () => false, loading: vi.fn(), update: vi.fn() } }));
vi.mock('../../components/rapidroom/export/useRapidRoomExportPanel', () => ({
  captureClickedEditorEdit: () => ({ path: '/photos/a.arw', adjustments: {} }),
  flushAndResolveCurrentEdit: () => new Promise((resolve) => (finishSave = resolve)),
}));
vi.mock('../../store/videoIntegration', () => ({ isPhotoFile: () => true }));
vi.mock('../offlinePolicy', () => ({ guardOfflineCommand: () => true }));

import { toast } from 'react-toastify';
import { copyPicture } from './copyPicture';

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue('copied');
});

describe('copyPicture', () => {
  it('lets the later photo win while the open one still waits for its save', async () => {
    // The open photo has to be saved first; the other one, from the filmstrip, does not.
    const open = copyPicture('/photos/a.arw');
    const other = copyPicture('/photos/b.arw');
    await other;
    finishSave(null);
    await open;

    expect(invoke.mock.calls.map(([, args]) => args.path)).toEqual(['/photos/b.arw']);
    expect(toast.update).toHaveBeenLastCalledWith(
      'copy-picture',
      expect.objectContaining({ render: 'copyPicture.done' }),
    );
  });

  it('does not say copied when no window was active as the picture was ready', async () => {
    invoke.mockResolvedValue('notActive');
    await copyPicture('/photos/b.arw');

    expect(toast.update).toHaveBeenLastCalledWith(
      'copy-picture',
      expect.objectContaining({ render: 'copyPicture.notActive', type: 'warning', autoClose: false }),
    );
  });
});
