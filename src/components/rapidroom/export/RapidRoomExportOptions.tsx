import { useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import Dropdown from '../../ui/Dropdown';
import InstagramFraming from '../../ui/InstagramFraming';
import PanelSection from '../../ui/PanelSection';
import Switch from '../../ui/Switch';
import Text from '../../ui/Text';
import { InstagramFrame, InstagramRatio, OutputSharpening, SharpenAmount, SharpenTarget } from '../../../types/export';
import { TextVariants } from '../../../types/typography';
import type { PrintProfileOptions } from '../../../utils/rapidroom/printProfile';
import PrintProfileControl from '../print/PrintProfileControl';

export interface RapidRoomExportOptionsProps {
  instagramExportRequest: number | null;
  instagramRatio: InstagramRatio | null;
  instagramFolder: string;
  hasCustomInstagramFolder: boolean;
  showInstagramFraming: boolean;
  setShowInstagramFraming: (updater: (visible: boolean) => boolean) => void;
  chooseInstagramFolder: () => Promise<void>;
  resetInstagramFolder: () => void;
  onInstagramFrame: (path: string, frame: InstagramFrame) => void;
  disableInstagram: () => void;
  pathsToExport: string[];
  isAndroid: boolean;
  isExporting: boolean;
  isFramingActive: boolean;
  printProfile: PrintProfileOptions | null;
  setPrintProfile: (value: PrintProfileOptions | null) => void;
  printProfileGeneration: number;
}

export default function RapidRoomExportOptions({
  instagramExportRequest,
  instagramRatio,
  instagramFolder,
  hasCustomInstagramFolder,
  showInstagramFraming,
  setShowInstagramFraming,
  chooseInstagramFolder,
  resetInstagramFolder,
  onInstagramFrame,
  disableInstagram,
  pathsToExport,
  isAndroid,
  isExporting,
  isFramingActive,
  printProfile,
  setPrintProfile,
  printProfileGeneration,
}: RapidRoomExportOptionsProps) {
  const { t } = useTranslation();

  return (
    <>
      {instagramExportRequest !== null && <p role="status">{t('export.instagram.loading')}</p>}
      {instagramRatio && (
        <PanelSection title={t('export.instagram.title')}>
          {!isAndroid && (
            <div className="mb-3 space-y-2 text-xs">
              <p className="break-all" data-instagram-output-folder>
                {instagramFolder || t('export.instagram.defaultFolder')}
              </p>
              <div className="flex gap-3">
                <button
                  type="button"
                  className="underline"
                  disabled={isExporting}
                  onClick={() => void chooseInstagramFolder()}
                >
                  {t('export.instagram.chooseFolder')}
                </button>
                {hasCustomInstagramFolder && (
                  <button type="button" className="underline" disabled={isExporting} onClick={resetInstagramFolder}>
                    {t('export.instagram.useDatedFolder')}
                  </button>
                )}
              </div>
            </div>
          )}
          <button
            type="button"
            className="text-xs underline"
            aria-expanded={showInstagramFraming}
            disabled={isExporting}
            onClick={() => setShowInstagramFraming((visible) => !visible)}
          >
            {t('export.instagram.adjustFrame')}
          </button>
          {showInstagramFraming && (
            <InstagramFraming
              paths={pathsToExport}
              ratio={instagramRatio}
              active={isFramingActive}
              disabled={isExporting}
              onFrame={onInstagramFrame}
            />
          )}
          <button type="button" className="text-xs underline mt-2" disabled={isExporting} onClick={disableInstagram}>
            {t('export.instagram.disable')}
          </button>
        </PanelSection>
      )}
      <PanelSection title={t('printProof.exportTitle')}>
        <PrintProfileControl
          value={printProfile}
          onChange={setPrintProfile}
          disabled={isExporting}
          selectionGeneration={printProfileGeneration}
        />
      </PanelSection>
    </>
  );
}

export interface RapidRoomOutputSharpeningProps {
  outputSharpening: OutputSharpening | null;
  setOutputSharpening: (value: OutputSharpening | null) => void;
  disabled: boolean;
}

export function RapidRoomOutputSharpening({
  outputSharpening,
  setOutputSharpening,
  disabled,
}: RapidRoomOutputSharpeningProps) {
  const { t } = useTranslation();

  const sharpenTargetOptions = useMemo(
    () => [
      { label: t('export.sharpening.targets.screen'), value: SharpenTarget.Screen },
      { label: t('export.sharpening.targets.print'), value: SharpenTarget.Print },
    ],
    [t],
  );

  const sharpenAmountOptions = useMemo(
    () => [
      { label: t('export.sharpening.amounts.low'), value: SharpenAmount.Low },
      { label: t('export.sharpening.amounts.standard'), value: SharpenAmount.Standard },
      { label: t('export.sharpening.amounts.high'), value: SharpenAmount.High },
    ],
    [t],
  );

  return (
    <>
      <Switch
        label={t('export.sharpening.outputSharpening')}
        checked={outputSharpening !== null}
        onChange={(checked: boolean) =>
          setOutputSharpening(checked ? { target: SharpenTarget.Screen, amount: SharpenAmount.Standard } : null)
        }
        disabled={disabled}
        trackClassName="bg-surface"
      />
      {outputSharpening && (
        <div className="space-y-4 pl-2 border-l-2 border-surface">
          <div className="flex items-center gap-2">
            <Text variant={TextVariants.label} className="w-20 shrink-0">
              {t('export.sharpening.target')}
            </Text>
            <Dropdown
              options={sharpenTargetOptions}
              value={outputSharpening.target}
              onChange={(target: SharpenTarget) => setOutputSharpening({ ...outputSharpening, target })}
              disabled={disabled}
              className="w-full"
            />
          </div>
          <div className="flex items-center gap-2">
            <Text variant={TextVariants.label} className="w-20 shrink-0">
              {t('export.sharpening.amount')}
            </Text>
            <Dropdown
              options={sharpenAmountOptions}
              value={outputSharpening.amount}
              onChange={(amount: SharpenAmount) => setOutputSharpening({ ...outputSharpening, amount })}
              disabled={disabled}
              className="w-full"
            />
          </div>
        </div>
      )}
    </>
  );
}

export interface RapidRoomExportPrivacyProps {
  stripPrivateMetadata: boolean;
  setStripPrivateMetadata: (value: boolean) => void;
  disabled: boolean;
}

export function RapidRoomExportPrivacy({
  stripPrivateMetadata,
  setStripPrivateMetadata,
  disabled,
}: RapidRoomExportPrivacyProps) {
  const { t } = useTranslation();

  return (
    <Switch
      label={t('export.metadata.removePrivateMetadata')}
      tooltip={t('export.metadata.removePrivateMetadataTooltip')}
      checked={stripPrivateMetadata}
      onChange={setStripPrivateMetadata}
      disabled={disabled}
      trackClassName="bg-surface"
    />
  );
}
