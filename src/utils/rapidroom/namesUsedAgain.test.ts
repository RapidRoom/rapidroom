import { beforeEach, describe, expect, it } from 'vitest';
import { useEditorStore } from '../../store/useEditorStore';
import { startRename } from '../../test/renames';
import { mockCommand, resetTauriMock } from '../../test/tauriMock';
import { Invokes } from '../../types/invokes';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../adjustments';
import { debouncedSave, holdEditorSaves } from '../editorAutosave';
import { followPhoto, holdPhotoWrites, queuePhotoWrite, type FollowedPhoto } from '../photoWriteQueue';

const A = '/a.jpg';
const B = '/b.jpg';
const MOVED = '/other/b.jpg';
const later = () => new Promise((resolve) => setTimeout(resolve, 20));
let written: string[];
const mark = (path: string, text: string) => queuePhotoWrite(path, async (now) => void written.push(`${text} ${now}`));

beforeEach(() => {
  resetTauriMock();
  debouncedSave.cancel();
  useEditorStore.setState({ selectedImage: null });
  written = [];
});

describe('a photo gets the name of one that is being deleted or moved, before that command has ended', () => {
  it.each([
    ['deleted', null, ['A /b.jpg']],
    ['moved', MOVED, ['B /other/b.jpg', 'A /b.jpg']],
  ])('%s: what was given to each of the two reaches that photo only', async (_, place, expected) => {
    const endFirst = startRename({ [B]: place });
    const endRename = startRename({ [A]: B });
    const followed: FollowedPhoto[] = [{ path: A }, { path: B }];
    const stops = followed.map(followPhoto);
    void mark(B, 'B');
    void mark(A, 'A');
    endRename();
    await later();
    expect(written).toEqual([]);
    endFirst();
    await later();
    expect(written.sort()).toEqual([...expected].sort());
    expect(followed.map(({ path }) => path)).toEqual([B, place]);
    stops.forEach((stop) => stop());
  });

  it('a mark given under the new name while the delete still runs stays', async () => {
    const endDelete = startRename({ [B]: null });
    startRename({ [A]: B })();
    void mark(B, 'A');
    endDelete();
    await later();
    expect(written).toEqual(['A /b.jpg']);
  });

  it('a rename that waited for the delete does not take the other photo', async () => {
    const endDelete = startRename({ [B]: null });
    const next = holdPhotoWrites((path) => path === B, [B]);
    startRename({ [A]: B })();
    endDelete();
    await expect(next.settled).rejects.toThrow('just renamed');
    next.release((path) => path);
  });

  it('an edit of the Editor that waits reaches the renamed photo', async () => {
    const saved: unknown[] = [];
    mockCommand(Invokes.SaveMetadataAndUpdateThumbnail, (args) => {
      saved.push([args?.path, (args?.adjustments as Adjustments).exposure]);
      return null;
    });
    const releaseDelete = await holdEditorSaves(null, [B]);
    const releaseRename = await holdEditorSaves(null, [A]);
    debouncedSave(A, { ...INITIAL_ADJUSTMENTS, exposure: 1 });
    const follow = (path: string) => (path === A ? B : path);
    releaseRename.giveNames(follow, [B]);
    releaseRename(follow, [B]);
    releaseDelete((path) => (path === B ? null : path));
    await later();
    expect(saved).toEqual([[B, 1]]);
  });
});
