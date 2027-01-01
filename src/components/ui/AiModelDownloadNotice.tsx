import { Loader2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Text from './Text';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { selectAiModelDownloadSize, selectAiModelDownloadStatus, useProcessStore } from '../../store/useProcessStore';
import { formatBytes } from '../../utils/formatBytes';

interface AiModelDownloadNoticeProps {
  label: string;
  model?: string;
}

export default function AiModelDownloadNotice({ label, model }: AiModelDownloadNoticeProps) {
  const { t } = useTranslation();
  const status = useProcessStore(selectAiModelDownloadStatus);
  const size = useProcessStore(selectAiModelDownloadSize);
  if (!status || (model && !status.includes(model))) return null;
  return (
    <Text
      as="div"
      variant={TextVariants.small}
      color={TextColors.accent}
      weight={TextWeights.medium}
      className="p-3 bg-card-active rounded-md border border-surface flex items-center gap-3"
    >
      <Loader2 size={16} className="animate-spin shrink-0" />
      <div className="leading-relaxed">
        <Text variant={TextVariants.small}>{label}</Text>
        <span>{status}</span>
        {size > 0 && (
          <Text as="div" variant={TextVariants.small} color={TextColors.secondary}>
            {t('library.jobs.modelDownloadOnce', { size: formatBytes(size, t, 0) })}
          </Text>
        )}
      </div>
    </Text>
  );
}
