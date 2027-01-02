// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { MediaInfo } from '../types/video';
import { moveByDate } from '../utils/rapidroom/dateFolderSteps';
import { addMedia, insertMainClips } from '../utils/video/edit';
import { createClipItem, createProject, settingsFor } from '../utils/video/model';
import { openProjectFile, useVideoStore } from './useVideoStore';

const initialVideoState = useVideoStore.getState();
const settings = settingsFor(undefined);
const info = { duration: 4, width: 1920, height: 1080, fps: 30, hasVideo: true, isStill: false } as MediaInfo;

const projectWith = (name: string, path: string) => {
  const [withMedia, media] = addMedia(createProject(name, settings), path, 'video');
  return insertMainClips(withMedia, [createClipItem(media, info, settings, null)], 0);
};

beforeEach(() => {
  vi.useFakeTimers();
  mockCommand(Invokes.VideoSetProject, () => 1);
  for (const command of [
    Invokes.VideoRenderFrame,
    Invokes.VideoSaveProject,
    Invokes.VideoProjectSaved,
    Invokes.VideoPrepare,
  ])
    mockCommand(command, () => undefined);
  mockCommand(Invokes.VideoProbe, () => info);
});
afterEach(() => {
  vi.useRealTimers();
  useVideoStore.setState(initialVideoState, true);
});

// #1304: the next change in the project would write the old paths over those that the move corrected.
it('moves the photos of the open project to their date folders', async () => {
  const project = projectWith('A', '/lib/2026-01-01/a.ARW');
  useVideoStore.setState({ project, past: [], session: { kind: 'project', path: '/p/A.rrproj', draft: false } });
  const moved = { '/lib/2026-01-01/a.ARW': '/lib/2026-01-02/a.ARW' };
  mockCommand(Invokes.MovePhotosToDateFolders, () => ({ moved, error: null }));
  const move = { photos: Object.keys(moved), destination: '/lib/2026-01-02', captureDate: '2026-01-02', files: [] };

  const moving = moveByDate({ moves: [move], skipped: [], foldersToCreate: [] }, ['/lib']);
  await vi.advanceTimersByTimeAsync(2000);
  expect((await moving).moved).toEqual(moved);
  expect(useVideoStore.getState().project?.media.map(({ path }) => path)).toEqual(['/lib/2026-01-02/a.ARW']);
});

// #1307
it('looks for missing clips again when the project is opened again', async () => {
  let isDriveThere = false;
  mockCommand(Invokes.VideoProbe, () => {
    if (!isDriveThere) throw new Error('No such file');
    return info;
  });
  mockCommand(Invokes.VideoLoadProject, (args) => projectWith('A', `/drive/${String(args?.path).slice(3, 4)}.mp4`));
  const open = async (path: string) => {
    const opening = openProjectFile(path);
    await vi.advanceTimersByTimeAsync(2000);
    await opening;
  };
  await open('/p/A.rrproj');
  expect(useVideoStore.getState().offline).toEqual({ '/drive/A.mp4': true });

  isDriveThere = true;
  await open('/p/B.rrproj');
  await open('/p/A.rrproj');
  expect(useVideoStore.getState().media['/drive/A.mp4']).toEqual(info);
  expect(useVideoStore.getState().offline).toEqual({});
});
