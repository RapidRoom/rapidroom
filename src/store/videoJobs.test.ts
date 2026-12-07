import { expect, it, vi } from 'vitest';
import { jobStatusFeed } from './videoJobs';

it('keeps the last known states and contains a failed refresh', async () => {
  const initial: { states: Record<string, { state: string }> } = {
    states: { '/video.mp4': { state: 'ready' } },
  };
  let state = initial;
  const error = vi.spyOn(console, 'error').mockImplementation(() => {});
  try {
    const feed = jobStatusFeed(
      'proxy',
      {
        getState: () => state,
        setState: (next) => {
          state = next;
        },
      },
      async () => {
        throw new Error('backend unavailable');
      },
    );
    await expect(feed.refresh()).resolves.toBeUndefined();
    expect(state).toBe(initial);
    expect(error).toHaveBeenCalledOnce();
  } finally {
    error.mockRestore();
  }
});
