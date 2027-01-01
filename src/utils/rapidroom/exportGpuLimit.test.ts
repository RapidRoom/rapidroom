import { afterEach, describe, expect, it, vi } from 'vitest';
import i18n from 'i18next';
import '../../i18n';
import { Invokes } from '../../types/invokes';
import { ExportColorSpace, type ExportSettings } from '../../types/export';
import { confirmExportGpuLimit, formatExportGpuLimitWarning, type ExportClampPreflight } from './exportGpuLimit';

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  confirm: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ confirm: mocks.confirm }));

const enT = i18n.getFixedT('en');

const baseSettings: ExportSettings = {
  filenameTemplate: '{original_filename}_edited',
  jpegQuality: 90,
  tiffBitDepth: 16,
  jxlBitDepth: 8,
  colorSpace: ExportColorSpace.Srgb,
  hdr: false,
  hdrHeadroom: 2,
  keepMetadata: true,
  preserveTimestamps: false,
  resize: null,
  border: null,
  pad: null,
  stripGps: false,
  watermark: null,
};

afterEach(() => {
  vi.clearAllMocks();
});

describe('formatExportGpuLimitWarning', () => {
  it('returns null when nothing is clamped or max texture dimension is non-positive', () => {
    expect(formatExportGpuLimitWarning({ maxTextureDimension: 16384, clamped: [] }, enT, 1, 'en-US')).toBeNull();
    expect(
      formatExportGpuLimitWarning(
        {
          maxTextureDimension: 0,
          clamped: [
            {
              path: '/pano.tiff',
              requestedWidth: 24000,
              requestedHeight: 8000,
              actualWidth: 16384,
              actualHeight: 5461,
              maxTextureDimension: 0,
            },
          ],
        },
        enT,
        1,
        'en-US',
      ),
    ).toBeNull();
  });

  it('formats a clear warning for a single clamped photo', () => {
    const preflight: ExportClampPreflight = {
      maxTextureDimension: 16384,
      clamped: [
        {
          path: '/pano.tiff',
          requestedWidth: 24000,
          requestedHeight: 8000,
          actualWidth: 16384,
          actualHeight: 5461,
          maxTextureDimension: 16384,
        },
      ],
    };
    expect(formatExportGpuLimitWarning(preflight, enT, 1, 'en-US')).toBe(
      'This photo is larger than your graphics card can export (max 16,384 px per side). It will be exported at 16,384 × 5,461.',
    );
    expect(formatExportGpuLimitWarning(preflight, enT, 3, 'en-US')).toBe(
      '1 photo is larger than your graphics card can export (max 16,384 px per side). It will be exported at 16,384 × 5,461.',
    );
  });

  it('formats batch warnings for matching and mixed clamped sizes using the real device limit', () => {
    const sameSize: ExportClampPreflight = {
      maxTextureDimension: 16384,
      clamped: [
        {
          path: '/pano1.tiff',
          requestedWidth: 24000,
          requestedHeight: 8000,
          actualWidth: 16384,
          actualHeight: 5461,
          maxTextureDimension: 16384,
        },
        {
          path: '/pano2.tiff',
          requestedWidth: 24000,
          requestedHeight: 8000,
          actualWidth: 16384,
          actualHeight: 5461,
          maxTextureDimension: 16384,
        },
      ],
    };
    expect(formatExportGpuLimitWarning(sameSize, enT, 2, 'en-US')).toBe(
      '2 photos are larger than your graphics card can export (max 16,384 px per side). They will be exported at 16,384 × 5,461.',
    );

    const mixedSize: ExportClampPreflight = {
      maxTextureDimension: 8192,
      clamped: [
        {
          path: '/pano1.tiff',
          requestedWidth: 12000,
          requestedHeight: 4000,
          actualWidth: 8192,
          actualHeight: 2731,
          maxTextureDimension: 8192,
        },
        {
          path: '/pano2.tiff',
          requestedWidth: 4000,
          requestedHeight: 12000,
          actualWidth: 2731,
          actualHeight: 8192,
          maxTextureDimension: 8192,
        },
      ],
    };
    expect(formatExportGpuLimitWarning(mixedSize, enT, 2, 'en-US')).toBe(
      '2 photos are larger than your graphics card can export (max 8,192 px per side). They will be scaled down to fit (for example, 8,192 × 2,731).',
    );
  });
});

describe('confirmExportGpuLimit', () => {
  it('skips backend check for cube LUT and Instagram exports', async () => {
    expect(
      await confirmExportGpuLimit({
        paths: ['/pano.tiff'],
        exportSettings: baseSettings,
        outputFormat: 'cube',
        currentEditPath: null,
        currentEditAdjustments: null,
        t: enT,
        locale: 'en-US',
      }),
    ).toBe(true);
    expect(
      await confirmExportGpuLimit({
        paths: ['/pano.tiff'],
        exportSettings: { ...baseSettings, instagram: { ratio: '4:5', framesByPath: {} } },
        outputFormat: 'jpg',
        currentEditPath: null,
        currentEditAdjustments: null,
        t: enT,
        locale: 'en-US',
      }),
    ).toBe(true);
    expect(mocks.invoke).not.toHaveBeenCalled();
    expect(mocks.confirm).not.toHaveBeenCalled();
  });

  it('prompts with a warning dialog when clamped and honors user choice', async () => {
    mocks.invoke.mockResolvedValue({
      maxTextureDimension: 16384,
      clamped: [
        {
          path: '/pano.tiff',
          requestedWidth: 24000,
          requestedHeight: 8000,
          actualWidth: 16384,
          actualHeight: 5461,
          maxTextureDimension: 16384,
        },
      ],
    });
    mocks.confirm.mockResolvedValueOnce(false).mockResolvedValueOnce(true);

    const cancelled = await confirmExportGpuLimit({
      paths: ['/pano.tiff'],
      exportSettings: baseSettings,
      outputFormat: 'tiff',
      currentEditPath: '/pano.tiff',
      currentEditAdjustments: {},
      t: enT,
      locale: 'en-US',
    });
    expect(cancelled).toBe(false);
    expect(mocks.invoke).toHaveBeenCalledWith(
      Invokes.CheckExportGpuLimit,
      expect.objectContaining({ paths: ['/pano.tiff'], outputFormat: 'tiff' }),
    );
    expect(mocks.confirm).toHaveBeenCalledWith(
      'This photo is larger than your graphics card can export (max 16,384 px per side). It will be exported at 16,384 × 5,461.',
      {
        title: 'Export will be scaled down',
        kind: 'warning',
        okLabel: 'Export anyway',
        cancelLabel: 'Cancel',
      },
    );

    const continued = await confirmExportGpuLimit({
      paths: ['/pano.tiff'],
      exportSettings: baseSettings,
      outputFormat: 'tiff',
      currentEditPath: '/pano.tiff',
      currentEditAdjustments: {},
      t: enT,
      locale: 'en-US',
    });
    expect(continued).toBe(true);
  });

  it('does not block export if the preflight check fails', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
    mocks.invoke.mockRejectedValue(new Error('gpu unavailable'));
    expect(
      await confirmExportGpuLimit({
        paths: ['/pano.tiff'],
        exportSettings: baseSettings,
        outputFormat: 'tiff',
        currentEditPath: null,
        currentEditAdjustments: null,
        t: enT,
        locale: 'en-US',
      }),
    ).toBe(true);
    expect(mocks.confirm).not.toHaveBeenCalled();
    warn.mockRestore();
  });
});
