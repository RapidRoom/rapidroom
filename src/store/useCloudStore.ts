import { create } from 'zustand';
import type { Clerk } from '@clerk/clerk-js';
import { initClerk } from 'tauri-plugin-clerk';
import { invoke } from '@tauri-apps/api/core';
import { fetch } from '@tauri-apps/plugin-http';
import { platform } from '@tauri-apps/plugin-os';
import { useSettingsStore } from './useSettingsStore';
import { Invokes } from '../types/invokes';

export const isCloudAuthAllowed = () => {
  const { appSettings, persistedAiProvider } = useSettingsStore.getState();
  return appSettings?.aiProvider === 'cloud' && persistedAiProvider === 'cloud';
};

// tauri-plugin-clerk loads Clerk's sign-in UI as a script from Clerk's host into this webview, where it
// could call every app command (#697). Its loader skips the download when the UI constructor is already
// set, so hand it the copy that ships with the app. The CSP allows no remote script either way.
const loadBundledClerkUI = async () => {
  const { ui } = await import('@clerk/ui');
  Object.assign(globalThis, { __internal_ClerkUICtor: ui.ClerkUI });
};

export const CLOUD_API_BASE_URL = 'https://www.getrapidraw.com/api';

export interface CloudUsage {
  requests: number;
  limit: number;
  month: string;
}

type AuthStatus = 'idle' | 'loading' | 'ready' | 'unavailable' | 'unsupported';

interface CloudStoreState {
  authStatus: AuthStatus;
  clerk: Clerk | null;
  user: Clerk['user'] | null;
  initAuth: () => Promise<void>;
  getToken: () => Promise<string | null>;
  signOut: () => Promise<void>;

  cloudUsage: CloudUsage | null;
  isLoading: boolean;
  error: string | null;
  fetchUsage: () => Promise<void>;
  setCloudUsage: (usage: CloudUsage | null) => void;
}

export const useCloudStore = create<CloudStoreState>((set, get) => ({
  authStatus: 'idle',
  clerk: null,
  user: null,

  initAuth: async () => {
    if (!isCloudAuthAllowed()) return;
    const { authStatus } = get();
    if (authStatus === 'ready') {
      set({ user: get().clerk?.user ?? null });
      return;
    }
    if (authStatus === 'loading' || authStatus === 'unsupported') return;

    let os: string;
    try {
      os = platform();
    } catch (_error) {
      os = '';
    }
    if (os === 'android' || os === 'ios') {
      set({ authStatus: 'unsupported' });
      return;
    }

    set({ authStatus: 'loading' });
    try {
      // Close the terminal before Clerk loads (#680); if the backend can't, don't load Clerk at all.
      await invoke(Invokes.LockTerminalForCloudSession);
      await loadBundledClerkUI();
      const clerk = await initClerk({
        telemetry: false,
        routerPush: () => {},
        routerReplace: () => {},
      });
      clerk.addListener(({ user }) => {
        if (!isCloudAuthAllowed()) return;
        set({ user: user ?? null });
        if (!user) set({ cloudUsage: null });
      });
      set({ clerk, user: isCloudAuthAllowed() ? (clerk.user ?? null) : null, authStatus: 'ready' });
    } catch (e) {
      console.error('Clerk init failed:', e);
      set({ authStatus: 'unavailable' });
    }
  },

  getToken: async () => {
    if (!isCloudAuthAllowed()) return null;
    const token = await get().clerk?.session?.getToken();
    return isCloudAuthAllowed() ? (token ?? null) : null;
  },

  signOut: async () => {
    if (isCloudAuthAllowed()) await get().clerk?.signOut();
  },

  cloudUsage: null,
  isLoading: false,
  error: null,

  fetchUsage: async () => {
    if (!isCloudAuthAllowed()) return;
    try {
      set({ isLoading: true, error: null });
      const token = await get().getToken();
      if (!token || !isCloudAuthAllowed()) {
        set({ isLoading: false });
        return;
      }

      const res = await fetch(`${CLOUD_API_BASE_URL}/usage`, {
        headers: { Authorization: `Bearer ${token}` },
      });

      if (!res.ok) {
        throw new Error(`Failed to fetch usage: ${res.statusText}`);
      }

      const data: CloudUsage = await res.json();
      set({ cloudUsage: data, isLoading: false });
    } catch (err: any) {
      console.error('Failed to fetch cloud usage:', err);
      set({ error: err.message || 'Error fetching usage', isLoading: false });
    }
  },

  setCloudUsage: (cloudUsage) => set({ cloudUsage }),
}));
