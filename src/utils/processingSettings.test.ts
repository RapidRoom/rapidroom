import { describe, expect, it } from 'vitest';
import { syncProcessingSettings } from './processingSettings';

const saved = {
  processingBackend: 'auto',
  linuxGpuOptimization: false,
  useWgpuRenderer: false,
  thumbnailWorkerThreads: 4,
  editorPreviewResolution: 1920,
};

describe('syncProcessingSettings', () => {
  it('uses saved processing settings when no restart is pending', () => {
    const current = { ...saved, processingBackend: 'vulkan', editorPreviewResolution: 1280 };
    expect(syncProcessingSettings(saved, current, false)).toEqual(saved);
  });

  it('keeps every pending restart setting while adopting other saved changes', () => {
    const current = {
      ...saved,
      processingBackend: 'vulkan',
      linuxGpuOptimization: true,
      useWgpuRenderer: true,
      thumbnailWorkerThreads: 8,
      editorPreviewResolution: 1280,
    };
    const next = { ...saved, editorPreviewResolution: 2560 };
    expect(syncProcessingSettings(next, current, true)).toEqual({
      ...next,
      processingBackend: 'vulkan',
      linuxGpuOptimization: true,
      useWgpuRenderer: true,
      thumbnailWorkerThreads: 8,
    });
  });
});
