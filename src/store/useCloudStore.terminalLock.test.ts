import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke, mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { useSettingsStore } from './useSettingsStore';

const calls: string[] = [];
const initClerk = vi.fn(async () => {
  calls.push('initClerk');
  return { addListener: () => {}, user: null, publishableKey: 'pk' };
});

vi.mock('tauri-plugin-clerk', () => ({ initClerk: () => initClerk() }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('@tauri-apps/plugin-http', () => ({ fetch: vi.fn() }));

const { useCloudStore } = await import('./useCloudStore');
const initialCloud = useCloudStore.getState();
const initialSettings = useSettingsStore.getState();

beforeEach(() => {
  calls.length = 0;
  initClerk.mockClear();
  useSettingsStore.setState({ appSettings: { aiProvider: 'cloud' }, persistedAiProvider: 'cloud' } as never);
});

afterEach(() => {
  useCloudStore.setState(initialCloud, true);
  useSettingsStore.setState(initialSettings, true);
});

describe('Cloud sign-in and the terminal (#680)', () => {
  it('locks the terminal in the backend before Clerk loads its remote script', async () => {
    mockCommand(Invokes.LockTerminalForCloudSession, () => {
      calls.push('lock');
    });

    await useCloudStore.getState().initAuth();

    expect(calls).toEqual(['lock', 'initClerk']);
    expect(useCloudStore.getState().authStatus).toBe('ready');
  });

  it('does not load Clerk when the terminal could not be locked', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    mockCommand(Invokes.LockTerminalForCloudSession, () => {
      throw new Error('backend unavailable');
    });

    await useCloudStore.getState().initAuth();

    expect(invoke).toHaveBeenCalledWith(Invokes.LockTerminalForCloudSession);
    expect(initClerk).not.toHaveBeenCalled();
    expect(useCloudStore.getState().authStatus).toBe('unavailable');
  });

  it('touches neither the terminal nor Clerk when Cloud AI is off', async () => {
    useSettingsStore.setState({ appSettings: { aiProvider: 'local' }, persistedAiProvider: 'local' } as never);

    await useCloudStore.getState().initAuth();

    expect(invoke).not.toHaveBeenCalled();
    expect(initClerk).not.toHaveBeenCalled();
  });
});
