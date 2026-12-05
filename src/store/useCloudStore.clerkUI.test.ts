// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ui } from '@clerk/ui';
import { loadClerkUIScript } from '@clerk/shared/loadClerkJsScript';
import { mockCommand } from '../test/tauriMock';
import { Invokes } from '../types/invokes';
import { useSettingsStore } from './useSettingsStore';

const uiCtorWhenClerkStarted: unknown[] = [];
const initClerk = vi.fn(async () => {
  uiCtorWhenClerkStarted.push((globalThis as Record<string, unknown>).__internal_ClerkUICtor);
  return { addListener: () => {}, user: null, publishableKey: 'pk' };
});

vi.mock('tauri-plugin-clerk', () => ({ initClerk: () => initClerk() }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('@tauri-apps/plugin-http', () => ({ fetch: vi.fn() }));

const { useCloudStore } = await import('./useCloudStore');
const initialCloud = useCloudStore.getState();
const initialSettings = useSettingsStore.getState();
// A production key for clerk.getrapidraw.com; only its host is used here.
const publishableKey = `pk_live_${btoa('clerk.getrapidraw.com$')}`;

beforeEach(() => {
  uiCtorWhenClerkStarted.length = 0;
  delete (globalThis as Record<string, unknown>).__internal_ClerkUICtor;
  document.body.innerHTML = '';
  mockCommand(Invokes.LockTerminalForCloudSession, () => {});
  useSettingsStore.setState({ appSettings: { aiProvider: 'cloud' }, persistedAiProvider: 'cloud' } as never);
});

afterEach(() => {
  useCloudStore.setState(initialCloud, true);
  useSettingsStore.setState(initialSettings, true);
});

describe('Cloud sign-in uses the Clerk UI shipped with the app (#697)', () => {
  it('puts the bundled Clerk UI in place before Clerk starts', async () => {
    await useCloudStore.getState().initAuth();

    expect(uiCtorWhenClerkStarted).toEqual([ui.ClerkUI]);
    expect(useCloudStore.getState().authStatus).toBe('ready');
  });

  it("makes tauri-plugin-clerk's loader skip the remote UI script", async () => {
    // Without the bundled UI, the loader that tauri-plugin-clerk calls injects Clerk's remote script.
    await expect(loadClerkUIScript({ publishableKey, scriptLoadTimeout: 20 })).rejects.toThrow();
    const remote = document.querySelector<HTMLScriptElement>('script[src]');
    expect(remote?.src).toMatch(/^https:\/\/clerk\.getrapidraw\.com\/npm\/@clerk\/ui@1\//);
    remote?.remove();

    await useCloudStore.getState().initAuth();
    await expect(loadClerkUIScript({ publishableKey })).resolves.toBeNull();
    expect(document.querySelector('script')).toBeNull();
  });
});
