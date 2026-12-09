import { describe, expect, it } from 'vitest';
import { TICKS_PER_SECOND } from '../../types/video';
import { DEFAULT_FPS, parseTimecode } from './time';

describe('parseTimecode', () => {
  it('parses ordinary timecodes', () => {
    expect(parseTimecode('00:00:01:00', DEFAULT_FPS)).toBe(TICKS_PER_SECOND);
  });

  it('rejects values that cannot be represented as safe integer ticks', () => {
    expect(parseTimecode('99999999999:00:00:00', DEFAULT_FPS)).toBeNull();
    expect(parseTimecode(`${'9'.repeat(400)}:00:00:00`, DEFAULT_FPS)).toBeNull();
  });
});
