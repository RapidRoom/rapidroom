import { describe, expect, it } from 'vitest';
import type { AudioItem, ClipItem, MediaInfo } from '../../types/video';
import { addMedia, placeItem, rippleDelete } from './edit';
import { createAudioItem, createClipItem, createProject, locateItem, settingsFor } from './model';
import { secondsToTicks } from './time';

const info = (duration: number): MediaInfo =>
  ({ duration, width: 1920, height: 1080, fps: 30, hasVideo: true, hasAudio: false, isStill: false }) as MediaInfo;

const settings = settingsFor(undefined);

describe('rippleDelete with linked items on other tracks', () => {
  it('moves a linked pair together', () => {
    const [withMedia, media] = addMedia(createProject('p', settings), '/a.mp4', 'video');
    const at = secondsToTicks(10);
    const link = 'pair';
    const overlay: ClipItem = { ...createClipItem(media, info(3), settings, null, true), start: at, link };
    const detached: AudioItem = { ...createAudioItem(media, info(3), at, settings), link };
    const sting: AudioItem = { ...createAudioItem(media, info(5), 0, settings), id: 'sting' };
    let project = placeItem(withMedia, { ...overlay }, 1, true);
    project = placeItem(project, sting, 0);
    project = placeItem(project, detached, 0);
    const result = rippleDelete(project, ['sting']);
    const video = locateItem(result, overlay.id)?.item;
    const audio = locateItem(result, detached.id)?.item;
    expect(audio?.start).toBe(video?.start);
    expect(audio?.start).toBe(at - sting.duration);
  });
});
