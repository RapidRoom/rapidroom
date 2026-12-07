// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import type { ClipItem, MediaInfo } from '../types/video';
import { addMedia, insertMainClips } from '../utils/video/edit';
import { createClipItem, createProject, settingsFor } from '../utils/video/model';
import { fromFrame, toFrame } from '../utils/video/time';
import { splitAllAtPlayhead, trimSelectionToPlayhead } from './videoEditing';
import { splitAtPlayhead, useVideoStore } from './useVideoStore';

const initialVideoState = useVideoStore.getState();
afterEach(() => useVideoStore.setState(initialVideoState, true));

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

const play = () => {
  const [withMedia, media] = addMedia(createProject('p', settings), '/a.mp4', 'video');
  const clip: ClipItem = createClipItem(media, info, settings, null);
  const project = insertMainClips(withMedia, [clip], 0);
  // Mid-playback the playhead is an arbitrary tick count, a third of a frame past frame 20.
  const playhead = fromFrame(20, settings.fps) + Math.round(fromFrame(1, settings.fps) / 3);
  useVideoStore.setState({ project, playhead, isPlaying: true, selection: [clip.id] });
  return clip;
};

const onGrid = () =>
  useVideoStore
    .getState()
    .project!.videoTracks.flatMap((track) => track.items)
    .every(
      (item) =>
        fromFrame(toFrame(item.start, settings.fps), settings.fps) === item.start &&
        fromFrame(toFrame(item.duration, settings.fps), settings.fps) === item.duration,
    );

describe('cutting at the playhead while playing', () => {
  it('splits on a frame', () => {
    play();
    splitAtPlayhead();
    expect(useVideoStore.getState().project!.videoTracks[0].items).toHaveLength(2);
    expect(onGrid()).toBe(true);
  });

  it('splits every clip on a frame', () => {
    play();
    splitAllAtPlayhead();
    expect(useVideoStore.getState().project!.videoTracks[0].items).toHaveLength(2);
    expect(onGrid()).toBe(true);
  });

  it('trims to a frame', () => {
    play();
    trimSelectionToPlayhead('end');
    expect(useVideoStore.getState().project!.videoTracks[0].items[0].duration).toBe(fromFrame(20, settings.fps));
    expect(onGrid()).toBe(true);
  });
});
