import { describe, expect, it } from 'vitest';
import type { AudioItem, ClipItem, MediaInfo, TimelineItem, VideoProject } from '../../types/video';
import { addMedia, insertFreeze, insertMainClips, placeItem, splitAll, splitItem } from './edit';
import { createAudioItem, createClipItem, createProject, locateItem, settingsFor } from './model';
import { fromFrame, secondsToTicks } from './time';

const info = (duration: number): MediaInfo =>
  ({ duration, width: 1920, height: 1080, fps: 30, hasVideo: true, hasAudio: false, isStill: false }) as MediaInfo;

const settings = settingsFor(undefined);
const frames = (count: number) => fromFrame(count, settings.fps);

const allItems = (project: VideoProject): Array<TimelineItem> => [
  ...project.videoTracks.flatMap((track) => track.items as Array<TimelineItem>),
  ...project.audioTracks.flatMap((track) => track.items as Array<TimelineItem>),
];

// A, then B with a 13-frame transition in and its audio detached onto A1.
const withTransition = () => {
  const [withMedia, media] = addMedia(createProject('p', settings), '/a.mp4', 'video');
  const a = createClipItem(media, info(3), settings, null);
  const b: ClipItem = {
    ...createClipItem(media, info(3), settings, null),
    transitionIn: { kind: 'dissolve', duration: frames(13) },
    link: 'pair',
  };
  let project: VideoProject = insertMainClips(withMedia, [a, b], 0);
  const placedB = locateItem(project, b.id)!.item as ClipItem;
  const audio: AudioItem = { ...createAudioItem(media, info(3), placedB.start, settings), link: 'pair' };
  project = placeItem(project, audio, 0);
  return { project, b: placedB, audio };
};

describe('splitting a clip with a transition in, whose audio is detached', () => {
  it('cuts the linked audio at the same point as the picture', () => {
    const { project, b, audio } = withTransition();
    const split = splitItem(project, b.id, b.start + frames(11));
    const video = locateItem(split, b.id)!.item;
    const sound = locateItem(split, audio.id)!.item;
    expect(sound.start).toBe(video.start);
    expect(sound.duration).toBe(video.duration);
    const tails = allItems(split).filter(
      (item) => item.id !== b.id && item.id !== audio.id && item.link && item.link !== 'pair',
    );
    expect(tails).toHaveLength(2);
    expect(tails[0].start).toBe(tails[1].start);
    expect(tails[0].duration).toBe(tails[1].duration);
    expect(tails[0].link).toBe(tails[1].link);
  });

  it('keeps picture and sound together through a freeze frame', () => {
    const { project, b, audio } = withTransition();
    const [frozen] = insertFreeze(project, b.id, b.start + frames(4), secondsToTicks(2), { width: 1920, height: 1080 });
    const video = locateItem(frozen, b.id)!.item;
    const sound = locateItem(frozen, audio.id)!.item;
    expect(sound.start).toBe(video.start);
    expect(sound.duration).toBe(video.duration);
    // Every remaining linked group has a partner for each of its members.
    const groups = new Map<string, number>();
    allItems(frozen).forEach((item) => item.link && groups.set(item.link, (groups.get(item.link) ?? 0) + 1));
    expect([...groups.values()].every((count) => count >= 2)).toBe(true);
  });

  it('splits a linked pair once when both halves are in the cut list', () => {
    const { project, b, audio } = withTransition();
    // 20 frames in: the head is long enough to slide right of where the cut was asked for.
    const split = splitAll(project, b.start + frames(20));
    expect(split.audioTracks[0].items).toHaveLength(2);
    expect(split.videoTracks[0].items).toHaveLength(3);
    const video = locateItem(split, b.id)!.item;
    expect(locateItem(split, audio.id)!.item.duration).toBe(video.duration);
  });
});
