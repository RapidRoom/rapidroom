import { expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

import { invoke } from '@tauri-apps/api/core';
import { proxyStatus } from './proxyStatus';

it('does not turn a failed proxy-status request into an empty result', async () => {
  vi.mocked(invoke).mockRejectedValueOnce(new Error('backend unavailable'));
  await expect(proxyStatus(['/video.mp4'])).rejects.toThrow('backend unavailable');
});
