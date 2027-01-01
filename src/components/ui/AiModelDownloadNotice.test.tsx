// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, expect, it, vi } from 'vitest';
import AiModelDownloadNotice from './AiModelDownloadNotice';
import { JobKind, useProcessStore } from '../../store/useProcessStore';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string, values?: { size: string }) => (values ? `${key} ${values.size}` : key) }),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => useProcessStore.setState({ jobs: {} }));

it('says how large a model is and that it is downloaded once', async () => {
  const jobId = useProcessStore.getState().startJob(JobKind.ModelDownload, { detail: 'Inpainting Model' });
  const container = document.createElement('div');
  const root = createRoot(container);
  await act(async () => root.render(<AiModelDownloadNotice label="Downloading: " model="Inpainting" />));
  expect(container.textContent).toBe('Downloading: Inpainting Model');

  await act(async () => useProcessStore.getState().updateJob(jobId, { progress: { current: 0, total: 204_632_164 } }));
  expect(container.textContent).toContain('library.jobs.modelDownloadOnce 195 export.bytes.mb');
  await act(async () => root.unmount());
});
