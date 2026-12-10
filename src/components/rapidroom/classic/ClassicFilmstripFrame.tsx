import type { ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import type { ImageFile } from '../../../types/library';
import { libraryName } from '../../../store/videoIntegration';

interface ClassicFilmstripFrameProps {
  children: ReactNode;
  imageList: ImageFile[];
  multiSelectedPaths: string[];
  selectedPath?: string;
}

/** Classic's filmstrip: a panel card with an info bar above the strip (photo count, selection, name). */
export default function ClassicFilmstripFrame({
  children,
  imageList,
  multiSelectedPaths,
  selectedPath,
}: ClassicFilmstripFrameProps) {
  const { t } = useTranslation();
  const selected = multiSelectedPaths.length || (selectedPath ? 1 : 0);
  const name = selectedPath ? libraryName(selectedPath) : '';
  return (
    <div className="classic-filmstrip">
      <div className="classic-filmstrip-bar" data-testid="classic-filmstrip-bar">
        <span>{t('lightroomWorkspace.filmstripPhotos', { total: imageList.length })}</span>
        <span aria-hidden="true">/</span>
        <span>{t('lightroomWorkspace.filmstripSelected', { selected })}</span>
        {name && (
          <>
            <span aria-hidden="true">/</span>
            <span className="classic-filmstrip-name">{name}</span>
          </>
        )}
      </div>
      <div className="classic-filmstrip-strip">{children}</div>
    </div>
  );
}
