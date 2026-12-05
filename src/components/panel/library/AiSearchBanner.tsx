import { Sparkles, X } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useLibraryStore } from '../../../store/useLibraryStore';
import { clearSimilaritySearch } from '../../../utils/aiSearch';
import Text from '../../ui/Text';
import { TextColors, TextVariants } from '../../../types/typography';

const fileName = (path: string) => path.split('?vc=')[0].split(/[\\/]/).pop() || path;

/** Says which AI search the grid shows and clears it. */
export default function AiSearchBanner() {
  const { t, i18n } = useTranslation();
  const search = useLibraryStore((state) => state.similaritySearch);
  if (!search) return null;

  return (
    <div className="mx-4 mb-2 flex items-center gap-3 rounded-md bg-surface px-3 py-2" role="status">
      <Sparkles size={16} className="shrink-0 text-accent" />
      <Text className="min-w-0 truncate" color={TextColors.primary}>
        {search.kind === 'image'
          ? t('library.aiSearch.similarBanner', { name: fileName(search.query) })
          : search.weak
            ? t('library.aiSearch.noCloseMatches', { query: search.query })
            : t('library.aiSearch.textBanner', { query: search.query })}
      </Text>
      {search.kind === 'text' && !i18n.language.startsWith('en') && (
        <Text className="shrink-0" variant={TextVariants.small} color={TextColors.secondary}>
          {t('library.aiSearch.englishHint')}
        </Text>
      )}
      {search.indexed < search.total && (
        <Text className="shrink-0" variant={TextVariants.small} color={TextColors.secondary}>
          {t('library.aiSearch.indexed', { indexed: search.indexed, total: search.total })}
        </Text>
      )}
      <button
        type="button"
        className="ml-auto flex shrink-0 items-center gap-1 rounded-sm px-2 py-1 text-text-secondary hover:bg-card-active hover:text-text-primary"
        onClick={clearSimilaritySearch}
      >
        <X size={14} />
        <Text variant={TextVariants.small}>{t('library.aiSearch.clear')}</Text>
      </button>
    </div>
  );
}
