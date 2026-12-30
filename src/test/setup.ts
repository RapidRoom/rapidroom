import { afterEach, beforeEach, vi } from 'vitest';
import { mockCommand, resetTauriMock } from './tauriMock';
import { Invokes } from '../types/invokes';

if (typeof globalThis.ResizeObserver === 'undefined') {
  globalThis.ResizeObserver = class ResizeObserver {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}

vi.mock('@tauri-apps/api/core', async (importOriginal) => {
  const mock = await import('./tauriMock');
  return {
    ...(await importOriginal<typeof import('@tauri-apps/api/core')>()),
    invoke: mock.invoke,
    convertFileSrc: mock.convertFileSrc,
    Channel: mock.Channel,
  };
});

vi.mock('@tauri-apps/api/event', async (importOriginal) => {
  const mock = await import('./tauriMock');
  return {
    ...(await importOriginal<typeof import('@tauri-apps/api/event')>()),
    listen: mock.listen,
    once: mock.once,
    emit: mock.emit,
  };
});

// Upstream's develop defaults: photos without custom defaults resolve to the factory recipe.
beforeEach(() => {
  mockCommand(Invokes.GetDefaultAdjustments, () => ({
    adjustments: { baselineExposure: true, cameraExposureCompensation: true, compactCameraExposure: true },
    camera: null,
    source: 'factory',
  }));
});

afterEach(() => {
  resetTauriMock();
});
