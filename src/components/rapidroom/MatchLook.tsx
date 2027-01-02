import { useEffect, useMemo } from 'react';
import clsx from 'clsx';
import { FolderOpen, Loader2, X } from 'lucide-react';
import { open } from '@tauri-apps/plugin-dialog';
import { List, type RowComponentProps } from 'react-window';
import { useTranslation } from 'react-i18next';
import { useEditorActions } from '../../hooks/useEditorActions';
import { useEditorStore } from '../../store/useEditorStore';
import { useLibraryStore } from '../../store/useLibraryStore';
import { useProcessStore } from '../../store/useProcessStore';
import { useSettingsStore } from '../../store/useSettingsStore';
import { baseName } from '../../utils/libraryOps';
import { cancelMatchLook, matchLookOf, setMatchLookAmount, useMatchLook } from '../../utils/rapidroom/matchLook';
import { requestThumbnails } from '../../utils/thumbnails';
import LibraryModalFrame from '../modals/LibraryModalFrame';
import Button from '../ui/Button';
import Slider from '../ui/Slider';

const COLUMNS = 5;
const ROW_HEIGHT = 112;

interface RowProps {
  rows: string[][];
  onPick(path: string): void;
}

function PictureRow({ index, style, rows, onPick }: RowComponentProps<RowProps>) {
  const paths = rows[index];
  const thumbnails = useProcessStore((state) => state.thumbnails);
  useEffect(() => requestThumbnails(paths), [paths]);
  return (
    <div style={style} className="grid grid-cols-5 gap-2 pb-2 pr-2">
      {paths.map((path) => (
        <button
          key={path}
          type="button"
          aria-label={baseName(path)}
          data-tooltip={baseName(path)}
          className="h-full min-w-0 overflow-hidden rounded-md bg-bg-primary hover:ring-2 hover:ring-accent focus-visible:ring-2 focus-visible:ring-accent outline-hidden"
          onClick={() => onPick(path)}
        >
          {thumbnails[path] && <img alt="" className="h-full w-full object-cover" src={thumbnails[path]} />}
        </button>
      ))}
    </div>
  );
}

/** Match Look…: choose the picture whose light and colour the open photo gets. */
export function MatchLookPicker() {
  const { t } = useTranslation();
  const { setAdjustments } = useEditorActions();
  const isPicking = useMatchLook((state) => state.isPicking);
  const openPath = useEditorStore((state) => state.selectedImage?.path);
  const imageList = useLibraryStore((state) => state.imageList);
  const close = () => useMatchLook.setState({ isPicking: false });
  const pick = (path: string) => void matchLookOf(path, setAdjustments);

  const rows = useMemo(() => {
    if (!isPicking) return [];
    const paths = imageList
      .filter((image) => !image.is_video && !image.is_video_project && !image.is_offline && image.path !== openPath)
      .map((image) => image.path);
    return Array.from({ length: Math.ceil(paths.length / COLUMNS) }, (_, i) =>
      paths.slice(i * COLUMNS, (i + 1) * COLUMNS),
    );
  }, [isPicking, imageList, openPath]);

  const chooseFile = async () => {
    const types = useSettingsStore.getState().supportedTypes;
    const extensions = [...(types?.nonRaw ?? []), ...(types?.raw ?? [])];
    const file = await open({
      multiple: false,
      filters: [
        {
          name: t('ui.imagePicker.filterLabel'),
          extensions: [...new Set(extensions.flatMap((ext) => [ext.toLowerCase(), ext.toUpperCase()]))],
        },
      ],
    });
    if (typeof file === 'string') pick(file);
  };

  return (
    <LibraryModalFrame
      isOpen={isPicking}
      onClose={close}
      title={t('matchLook.title')}
      widthClassName="max-w-2xl"
      footer={
        <>
          <Button className="bg-surface text-text-primary" onClick={close}>
            {t('modals.culling.cancel')}
          </Button>
          <Button onClick={() => void chooseFile()}>
            <FolderOpen size={16} />
            {t('matchLook.chooseFile')}
          </Button>
        </>
      }
    >
      <p className="mb-3 text-sm text-text-secondary">{t('matchLook.hint')}</p>
      {rows.length > 0 && (
        <List
          className="custom-scrollbar"
          rowComponent={PictureRow}
          rowCount={rows.length}
          rowHeight={ROW_HEIGHT}
          rowProps={{ rows, onPick: pick }}
          style={{ height: Math.min(rows.length * ROW_HEIGHT, 4 * ROW_HEIGHT) }}
        />
      )}
    </LibraryModalFrame>
  );
}

/** Above the sliders, from the moment a picture is chosen until the next change of the edit. */
export function MatchLookAmount({ onDragStateChange }: { onDragStateChange?(isDragging: boolean): void }) {
  const { t } = useTranslation();
  const { setAdjustments } = useEditorActions();
  const { applied, working: running } = useMatchLook();
  const openPath = useEditorStore((state) => state.selectedImage?.path);
  const working = running?.path === openPath ? running : null;
  const reference = working?.reference ?? applied?.reference;
  if (!reference) return null;
  return (
    <div className="shrink-0 border-b border-surface px-3 py-2">
      <div className="flex items-center gap-2 text-sm text-text-secondary">
        {working && <Loader2 size={14} className="shrink-0 animate-spin" />}
        <button
          type="button"
          className={clsx('min-w-0 truncate text-left', !working && 'hover:text-text-primary')}
          data-tooltip={working ? undefined : t('matchLook.another')}
          disabled={!!working}
          onClick={() => useMatchLook.setState({ isPicking: true })}
        >
          {working ? t('matchLook.working') : t('matchLook.applied', { name: baseName(reference.split('?vc=')[0]) })}
        </button>
        {working ? (
          <button
            type="button"
            className="ml-auto shrink-0 rounded-sm px-1.5 hover:bg-surface hover:text-text-primary"
            onClick={cancelMatchLook}
          >
            {t('modals.culling.cancel')}
          </button>
        ) : (
          <button
            type="button"
            aria-label={t('modals.culling.close')}
            className="ml-auto shrink-0 rounded-full p-1 hover:bg-surface hover:text-text-primary"
            data-tooltip={t('modals.culling.close')}
            onClick={() => useMatchLook.setState({ applied: null })}
          >
            <X size={14} />
          </button>
        )}
      </div>
      {applied && !working && (
        <Slider
          defaultValue={100}
          label={t('editor.presets.amount')}
          max={100}
          min={0}
          onChange={(event) => setMatchLookAmount(Number(event.target.value), setAdjustments)}
          onDragStateChange={onDragStateChange}
          step={1}
          value={applied.amount}
        />
      )}
    </div>
  );
}
