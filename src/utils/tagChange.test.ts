import { describe, expect, it, vi } from 'vitest';
import { toast } from 'react-toastify';
import { applyTagChange, keywordAddNeeded, reportFailedTagWrites } from './tagChange';

vi.mock('react-toastify', () => ({ toast: { error: vi.fn() } }));

describe('applyTagChange', () => {
  it('adds once, keeps color labels, and sorts', () => {
    expect(applyTagChange(['user:b', 'color:red'], { add: 'user:a' })).toEqual(['color:red', 'user:a', 'user:b']);
    expect(applyTagChange(['user:a'], { add: 'user:a' })).toEqual(['user:a']);
  });
  it('removes only that keyword and returns null when nothing is left', () => {
    expect(applyTagChange(['user:a', 'user:b'], { remove: 'user:a' })).toEqual(['user:b']);
    expect(applyTagChange(['user:a'], { remove: 'user:a' })).toBeNull();
    expect(applyTagChange(undefined, { add: 'user:a' })).toEqual(['user:a']);
  });
});

describe('reportFailedTagWrites', () => {
  it('returns the failed paths and tells the user', () => {
    expect(reportFailedTagWrites(['/b.raw'], 3)).toEqual(['/b.raw']);
    expect(toast.error).toHaveBeenCalledWith('Failed to save the keyword on 1 of 3 photos');
  });
  it('accepts an old backend that returns nothing', () => {
    vi.mocked(toast.error).mockClear();
    expect(reportFailedTagWrites(undefined, 2)).toEqual([]);
    expect(toast.error).not.toHaveBeenCalled();
  });
});

describe('keywordAddNeeded', () => {
  const shown = [{ tag: 'beach' }];
  it('skips only when the single photo written already has the keyword', () => {
    expect(keywordAddNeeded(['/a.raw'], shown, 'beach')).toBe(false);
    expect(keywordAddNeeded(['/a.raw'], shown, 'sunset')).toBe(true);
  });
  it('still writes when group members or other selected photos would be written too', () => {
    expect(keywordAddNeeded(['/a.raw', '/a.jpg'], shown, 'beach')).toBe(true);
  });
});
