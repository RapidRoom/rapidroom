import { ArrowLeft, ImageOff } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { TextColors, TextVariants, TextWeights } from '../../types/typography';
import { useFailedPhoto } from '../../utils/rapidroom/failedPhoto';
import Text from '../ui/Text';

/** In the editor's place for a photo that can't be opened: the filmstrip and the arrow keys go on. */
export default function FailedPhotoView({ onBackToLibrary }: { onBackToLibrary(): void }) {
  const { t } = useTranslation();
  const failed = useFailedPhoto((state) => state.failed);
  if (!failed) return null;
  return (
    <div
      data-testid="editor-failed-photo"
      data-failed-path={failed.path}
      className="flex-1 min-h-0 flex flex-col bg-bg-secondary rounded-lg"
    >
      <div className="shrink-0 px-3 h-12 flex items-center">
        <button
          className="bg-surface text-text-primary p-2 rounded-full hover:bg-card-active transition-colors"
          onClick={onBackToLibrary}
          data-tooltip={t('editor.toolbar.tooltips.backToLibrary')}
          aria-label={t('editor.toolbar.tooltips.backToLibrary')}
          data-bench-id="back-to-library"
        >
          <ArrowLeft size={20} />
        </button>
      </div>
      <div role="alert" className="flex-1 min-h-0 flex flex-col items-center justify-center gap-4 p-6 text-center">
        <ImageOff size={48} className="text-text-secondary" />
        <Text
          variant={TextVariants.heading}
          color={TextColors.secondary}
          weight={TextWeights.normal}
          className="wrap-anywhere"
        >
          {failed.message}
        </Text>
      </div>
    </div>
  );
}
