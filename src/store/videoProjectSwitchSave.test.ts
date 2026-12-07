// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import type { MediaInfo, VideoProject } from '../types/video';
import { addMedia, insertMainClips, updateItem } from '../utils/video/edit';
import { createClipItem, createProject, settingsFor } from '../utils/video/model';
import { editProject, openProjectFile, useVideoStore } from './useVideoStore';

const initialVideoState = useVideoStore.getState();
const settings = settingsFor(undefined);
const info = {
  duration: 4,
  width: 1920,
  height: 1080,
  fps: 30,
  hasVideo: true,
  hasAudio: false,
  isStill: false,
} as MediaInfo;

const projectNamed = (name: string) => {
  const [withMedia, media] = addMedia(createProject(name, settings), '/a.mp4', 'video');
  return insertMainClips(withMedia, [createClipItem(media, info, settings, null)], 0);
};

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  useVideoStore.setState(initialVideoState, true);
});

describe('opening another project', () => {
  it('saves an edit made to the open project just before the switch', async () => {
    const saved: Array<{ path: string; project: VideoProject | undefined }> = [];
    let revisionOf = 0;
    const byRevision = new Map<number, VideoProject>();
    const pending: { resolve?: (project: VideoProject) => void } = {};
    mockCommand(Invokes.VideoSetProject, (body) => {
      const bytes = body as unknown as Uint8Array;
      const headerLength = new DataView(bytes.buffer, bytes.byteOffset).getUint32(0, true);
      const rest = new TextDecoder().decode(bytes.subarray(4 + headerLength));
      byRevision.set(++revisionOf, JSON.parse(rest) as VideoProject);
      return revisionOf;
    });
    mockCommand(Invokes.VideoRenderFrame, () => undefined);
    mockCommand(Invokes.VideoSaveProject, (args) => {
      saved.push({ path: String(args?.path), project: byRevision.get(Number(args?.revision)) });
    });
    mockCommand(Invokes.VideoProjectSaved, () => undefined);
    mockCommand(Invokes.VideoProbe, () => info);
    mockCommand(Invokes.VideoPrepare, () => undefined);
    mockCommand(Invokes.VideoLoadProject, () => new Promise((resolve) => (pending.resolve = resolve)));

    const a = projectNamed('A');
    useVideoStore.setState({ project: a, session: { kind: 'project', path: '/p/A.rrproj', draft: false } });
    const opening = openProjectFile('/p/B.rrproj');
    await vi.advanceTimersByTimeAsync(0);
    const clip = a.videoTracks[0].items[0];
    editProject((current) => updateItem(current, clip.id, { fadeIn: 5 }), undefined, false);
    pending.resolve!(projectNamed('B'));
    await vi.advanceTimersByTimeAsync(2000);
    await opening;
    const forA = saved.filter((entry) => entry.path === '/p/A.rrproj');
    expect(forA.length).toBeGreaterThan(0);
    expect(forA.at(-1)!.project?.videoTracks[0].items[0]).toMatchObject({ fadeIn: 5 });
    expect(saved.filter((entry) => entry.path === '/p/B.rrproj').every((entry) => entry.project?.name === 'B')).toBe(
      true,
    );
  });
});
