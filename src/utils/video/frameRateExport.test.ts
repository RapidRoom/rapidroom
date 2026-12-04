import { describe, expect, it } from 'vitest';
import type { AudioItem, ClipItem, FrameRate, MediaInfo, VideoProject } from '../../types/video';
import { addMedia, placeItem, tidy, withFrameRate } from './edit';
import { createAudioItem, createClipItem, createProject, itemEnd, mainTrack, settingsFor } from './model';
import { fromFrame, toFrame } from './time';

const info = (duration: number): MediaInfo =>
  ({ duration, width: 1920, height: 1080, fps: 60, hasVideo: true, hasAudio: false, isStill: false }) as MediaInfo;

const project60 = (clips: number, frames: number) => {
  const fps: FrameRate = { num: 60, den: 1 };
  const settings = { ...settingsFor(undefined), fps };
  let project: VideoProject = createProject('p', settings);
  const [withMain, main] = addMedia(project, '/main.mp4', 'video');
  const [withTitle, title] = addMedia(withMain, '/title.mp4', 'video');
  project = withTitle;
  const items = Array.from({ length: clips }, (_, index): ClipItem => {
    const clip = createClipItem(main, info(frames / 60), settings, null);
    return { ...clip, start: fromFrame(index * frames, fps), duration: fromFrame(frames, fps) };
  });
  const marker = { ...createClipItem(title, info(1), settings, null, true), start: items[clips - 1].start };
  project = { ...project, videoTracks: [{ ...project.videoTracks[0], items }, ...project.videoTracks.slice(1)] };
  return { project: placeItem(tidy(project), marker, 1, true), marker };
};

const half: FrameRate = { num: 30, den: 1 };

describe('export at another frame rate keeps the timeline in time', () => {
  it('does not let odd-length main clips accumulate', () => {
    const { project, marker } = project60(60, 121);
    const result = withFrameRate(project, half);
    const main = mainTrack(result).items;
    const last = main[main.length - 1];
    const before = project.videoTracks[0].items[59];
    const title = result.videoTracks[1].items[0];
    expect(title.id).toBe(marker.id);
    expect(Math.abs(toFrame(title.start - last.start, half))).toBe(0);
    expect(Math.abs(itemEnd(last) - before.start - before.duration)).toBeLessThan(fromFrame(1, half));
  });

  it('keeps every cut within half an output frame of where it was', () => {
    const { project } = project60(12, 121);
    const main = mainTrack(withFrameRate(project, { num: 24, den: 1 })).items;
    project.videoTracks[0].items.forEach((item, index) => {
      expect(Math.abs(main[index].start - item.start)).toBeLessThanOrEqual(fromFrame(1, { num: 48, den: 1 }));
    });
  });

  it('snaps the in-out range to the new grid', () => {
    const { project } = project60(4, 121);
    const range = { start: fromFrame(125, { num: 60, den: 1 }), end: fromFrame(241, { num: 60, den: 1 }) };
    const result = withFrameRate({ ...project, range }, half);
    expect(result.range).toEqual({ start: fromFrame(63, half), end: fromFrame(121, half) });
  });
});

describe('detached audio follows its clip when the rate changes', () => {
  it('keeps the same start and length across a transition overlap', () => {
    const fps: FrameRate = { num: 60, den: 1 };
    const settings = { ...settingsFor(undefined), fps };
    const [withMedia, media] = addMedia(createProject('p', settings), '/main.mp4', 'video');
    const length = fromFrame(61, fps);
    const clips = [0, 1, 2, 3].map((index): ClipItem => {
      const clip = createClipItem(media, info(61 / 60), settings, null);
      const transitionIn = index > 0 ? { kind: 'dissolve' as const, duration: fromFrame(13, fps) } : null;
      return { ...clip, start: index * length, duration: length, link: `link-${index}`, transitionIn };
    });
    const audio = clips.map((clip): AudioItem => ({
      ...createAudioItem(media, info(61 / 60), clip.start, settings),
      duration: clip.duration,
      link: clip.link,
    }));
    let project: VideoProject = {
      ...withMedia,
      videoTracks: [{ ...withMedia.videoTracks[0], items: clips }],
      audioTracks: [{ ...withMedia.audioTracks[0], items: audio }],
    };
    project = tidy(project);
    for (const to of [
      { num: 15, den: 1 },
      { num: 24000, den: 1001 },
      { num: 25, den: 1 },
    ]) {
      const result = withFrameRate(project, to);
      mainTrack(result).items.forEach((clip, index) => {
        const sound = result.audioTracks.flatMap((track) => track.items).find((item) => item.link === clip.link)!;
        expect([sound.start, sound.duration]).toEqual([clip.start, clip.duration]);
      });
    }
  });
});
