// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { MediaInfo } from '../types/video';
import { INITIAL_ADJUSTMENTS, type Adjustments } from '../utils/adjustments';
import { addMedia, insertMainClips } from '../utils/video/edit';
import { projectChanges } from '../utils/video/history';
import { createClipItem, createProject, settingsFor } from '../utils/video/model';
import { openProjectFile, undoProject, useVideoStore } from './useVideoStore';

const initialVideoState = useVideoStore.getState();

afterEach(() => {
  vi.useRealTimers();
  useVideoStore.setState(initialVideoState, true);
});

it('keeps the lens framing of a look that undo brings back from before the wider crop', async () => {
  vi.useFakeTimers();
  const info = { duration: 4, width: 1920, height: 1080, fps: 30, hasVideo: true } as MediaInfo;
  const settings = settingsFor(undefined);
  const { lensNoZoomOut: _, ...lens } = {
    ...INITIAL_ADJUSTMENTS,
    lensCorrectionMode: 'auto',
    lensDistortionEnabled: true,
  };
  const [withMedia, media] = addMedia(createProject('A', settings), '/a.mp4', 'video');
  const clip = createClipItem(media, info, settings, null);
  const project = insertMainClips(withMedia, [clip], 0);
  const before = { ...project, version: 2, looks: { old: lens as Adjustments } };
  const after = { ...project, version: 2, looks: {} };

  mockCommand(Invokes.VideoLoadProject, () => after);
  mockCommand(Invokes.VideoHistoryLoad, () => ({
    cursor: 1,
    steps: [{ id: 's1', at: 1, label: 'Delete', changes: JSON.stringify(projectChanges(before, after)) }],
  }));
  mockCommand(Invokes.VideoHistorySave, () => undefined);
  mockCommand(Invokes.VideoSetProject, () => 1);
  mockCommand(Invokes.VideoRenderFrame, () => undefined);
  mockCommand(Invokes.VideoSaveProject, () => undefined);
  mockCommand(Invokes.VideoProjectSaved, () => undefined);
  mockCommand(Invokes.VideoProbe, () => info);
  mockCommand(Invokes.VideoPrepare, () => undefined);

  const opening = openProjectFile('/p/A.rrproj');
  await vi.advanceTimersByTimeAsync(2000);
  await opening;
  expect(useVideoStore.getState().past).toHaveLength(1);
  undoProject();
  expect(useVideoStore.getState().project?.looks.old.lensNoZoomOut).toBe(true);
});
