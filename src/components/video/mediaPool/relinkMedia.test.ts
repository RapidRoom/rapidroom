import { describe, expect, it } from 'vitest';
import type { MediaInfo } from '../../../types/video';
import { addMedia, placeItem } from '../../../utils/video/edit';
import {
  allItems,
  allTimelines,
  createClipItem,
  createProject,
  mediaOf,
  settingsFor,
} from '../../../utils/video/model';
import { relinkMedia } from './media';

const info = { duration: 3, width: 1920, height: 1080, fps: 30, hasVideo: true } as MediaInfo;
const settings = settingsFor(undefined);

describe('locating a missing clip with a file the project already has', () => {
  it('points the clips of every timeline at that file', () => {
    const [withLost, lost] = addMedia(createProject('p', settings), '/gone/a.mp4', 'video');
    const [withBoth, kept] = addMedia(withLost, '/v/a.mp4', 'video');
    const used = placeItem(withBoth, createClipItem(lost, info, settings, null, true), 1, true);
    const { videoTracks, audioTracks } = used;
    const project = { ...used, sequences: { nested: { videoTracks, audioTracks, markers: [], captions: null } } };

    const located = relinkMedia(project, lost.id, '/v/a.mp4');

    const clips = allTimelines(located).flatMap(allItems);
    expect(clips).toHaveLength(2);
    for (const clip of clips) expect('media' in clip && mediaOf(located, clip.media)?.id).toBe(kept.id);
  });
});
