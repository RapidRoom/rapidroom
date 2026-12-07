export interface PendingRestartSettings {
  processingBackend: string;
  linuxGpuOptimization: boolean;
  useWgpuRenderer: boolean;
  thumbnailWorkerThreads: number;
}

export function syncProcessingSettings<T extends PendingRestartSettings>(
  saved: T,
  current: T,
  restartRequired: boolean,
): T {
  if (!restartRequired) return saved;
  return {
    ...saved,
    processingBackend: current.processingBackend,
    linuxGpuOptimization: current.linuxGpuOptimization,
    useWgpuRenderer: current.useWgpuRenderer,
    thumbnailWorkerThreads: current.thumbnailWorkerThreads,
  };
}
