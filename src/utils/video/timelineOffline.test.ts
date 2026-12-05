import { describe, expect, it } from 'vitest';
import type { ClipItem, MediaInfo } from '../../types/video';
import { addMedia, placeItem, slipLinked, trimItem } from './edit';
import { createClipItem, createProject, locateItem, mediaDurationTicks, settingsFor } from './model';
import { frameTicks, secondsToTicks } from './time';

const info = (duration: number): MediaInfo =>
  ({ duration, width: 1920, height: 1080, fps: 30, hasVideo: true, hasAudio: false, isStill: false }) as MediaInfo;

const settings = settingsFor(undefined);
const frame = frameTicks(settings.fps);

describe('clips whose media is offline (no probe info)', () => {
  const offline = () => mediaDurationTicks(undefined, 'video');

  const clipProject = () => {
    const [withMedia, media] = addMedia(createProject('p', settings), '/gone/a.mp4', 'video');
    const clip: ClipItem = {
      ...createClipItem(media, info(4), settings, null),
      sourceIn: secondsToTicks(2),
      duration: secondsToTicks(2),
    };
    return { project: placeItem(withMedia, clip), clip };
  };

  it('has no known length', () => {
    expect(mediaDurationTicks(undefined, 'video')).toBe(Number.POSITIVE_INFINITY);
    expect(mediaDurationTicks(undefined, 'audio')).toBe(Number.POSITIVE_INFINITY);
    expect(mediaDurationTicks(info(4), 'video')).toBe(secondsToTicks(4));
  });

  it('trims the end by exactly the requested frames', () => {
    const { project, clip } = clipProject();
    const trimmed = trimItem(project, clip.id, 'end', clip.start + clip.duration - frame, offline);
    expect(locateItem(trimmed, clip.id)?.item.duration).toBe(clip.duration - frame);
  });

  it('keeps the in-point when slipping', () => {
    const { project, clip } = clipProject();
    const slipped = slipLinked(project, clip.id, frame, offline);
    expect((locateItem(slipped, clip.id)?.item as ClipItem).sourceIn).toBe(clip.sourceIn);
  });
});
