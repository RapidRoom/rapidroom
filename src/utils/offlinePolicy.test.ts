// @vitest-environment jsdom
import { describe, expect, it, vi } from 'vitest';
import { Invokes } from '../types/invokes';
import { useLibraryStore } from '../store/useLibraryStore';
import { guardOfflineCommand, OFFLINE_BLOCKED_COMMANDS, offlineCommandReason } from './offlinePolicy';

vi.mock('react-toastify', () => ({ toast: { warning: vi.fn() } }));
vi.mock('i18next', () => ({ default: { t: vi.fn((key: string) => key) } }));

describe('offline command policy', () => {
  it.each(OFFLINE_BLOCKED_COMMANDS)('blocks %s with a reason offline', (command) => {
    expect(offlineCommandReason(command, true)).toBeTruthy();
    expect(offlineCommandReason(command, false)).toBeNull();
  });

  it.each([
    Invokes.ListImagesInDir,
    Invokes.ListImagesRecursive,
    Invokes.GetCachedThumbnails,
    Invokes.GetFolderTree,
    Invokes.GetPinnedFolderTrees,
  ])('allows read-only browsing command %s', (command) => {
    expect(offlineCommandReason(command, true)).toBeNull();
  });

  it('checks the active folder before running a command', () => {
    useLibraryStore.setState({ offlineFolder: { path: '/offline', snapshotAt: 10 } });
    expect(guardOfflineCommand(Invokes.ExportImages)).toBe(false);
    useLibraryStore.setState({ offlineFolder: null });
    expect(guardOfflineCommand(Invokes.ExportImages)).toBe(true);
  });
});
