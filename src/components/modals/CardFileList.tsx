// The files of a memory card in the import dialog, as a grid of pictures or a compact list
// (issue #1091). Only the rows in view exist: a card can hold thousands of files.
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import clsx from 'clsx';
import { Film, Image as ImageIcon } from 'lucide-react';
import { CardPreviews } from '../../utils/rapidroom/cardPreviews';
import type { CardPhoto } from '../../utils/importPresets';

export type CardListView = 'grid' | 'list';

const VIEW_HEIGHT = 420;
/** What the dialog has left for the list in a low window. */
const LOW_WINDOW = 'max(160px, calc(90vh - 264px))';
const LIST_ROW = 28;
const GRID_ROW = 132;
const GRID_CELL_MIN = 132;
const ROWS_AHEAD = 1;

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

interface CardFileListProps {
  archived: Map<string, string | null>;
  disabled: boolean;
  files: CardPhoto[];
  /** Photos that are in the library but lack their second copy. */
  lacking: ReadonlySet<string>;
  onToggle(path: string): void;
  selected: Set<string>;
  view: CardListView;
}

interface CardFileProps {
  archivedAs?: string | null;
  checked: boolean;
  disabled: boolean;
  file: CardPhoto;
  lacksCopy: boolean;
  onToggle(path: string): void;
}

function Picture({ file, previews }: { file: CardPhoto; previews: CardPreviews }) {
  const [url, setUrl] = useState(() => previews.get(file.path));
  useEffect(() => previews.request(file.path, setUrl), [file.path, previews]);
  const Icon = file.kind === 'video' ? Film : ImageIcon;
  return (
    <div className="h-[92px] w-full flex items-center justify-center overflow-hidden">
      {url ? (
        <img alt="" className="max-h-full max-w-full object-contain" draggable={false} src={url} />
      ) : (
        <Icon aria-hidden className={clsx('text-text-secondary', url === undefined && 'opacity-30')} size={22} />
      )}
    </div>
  );
}

function CardFile({
  archivedAs,
  checked,
  disabled,
  file,
  lacksCopy,
  onToggle,
  previews,
}: CardFileProps & { previews?: CardPreviews }) {
  const { t } = useTranslation();
  const name = fileName(file.path);
  const checkbox = (
    <input
      aria-label={name}
      checked={checked}
      disabled={disabled}
      onChange={() => onToggle(file.path)}
      type="checkbox"
    />
  );
  const clip = file.kind === 'video' && (
    <Film aria-label={t('modals.cardImport.video')} className="shrink-0 text-text-secondary" role="img" size={14} />
  );
  const imported = archivedAs && (
    <span
      className="shrink-0 text-xs text-text-secondary"
      title={t('modals.cardImport.alreadyImportedTooltip', { path: archivedAs })}
    >
      {t(lacksCopy ? 'modals.cardImport.secondCopy.oneOfTwo' : 'modals.cardImport.alreadyImported')}
    </span>
  );

  if (previews) {
    return (
      <label
        className={clsx(
          'flex h-full flex-col rounded-md p-1 transition-colors hover:bg-surface',
          checked && 'bg-surface',
          !checked && archivedAs && 'opacity-50',
        )}
        title={file.path}
      >
        <Picture file={file} key={file.path} previews={previews} />
        <span className="flex items-center gap-1.5 px-0.5 pt-1 text-xs">
          {checkbox}
          <span className="flex-1 truncate">{name}</span>
          {clip}
          {imported}
        </span>
      </label>
    );
  }
  return (
    <label
      className={clsx(
        'flex h-full items-center gap-2 border-b border-surface px-2',
        !checked && archivedAs && 'opacity-50',
      )}
    >
      {checkbox}
      <span className="flex-1 truncate" title={file.path}>
        {name}
      </span>
      {clip}
      {imported}
    </label>
  );
}

export default function CardFileList({
  archived,
  disabled,
  files,
  lacking,
  onToggle,
  selected,
  view,
}: CardFileListProps) {
  const box = useRef<HTMLDivElement>(null);
  const [top, setTop] = useState(0);
  const [width, setWidth] = useState(0);
  const [previews, setPreviews] = useState<CardPreviews | null>(null);

  useEffect(() => {
    const opened = new CardPreviews();
    setPreviews(opened);
    return () => opened.close();
  }, []);

  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    const measure = () => setWidth(element.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const isGrid = view === 'grid';
  const columns = isGrid ? Math.max(1, Math.floor(width / GRID_CELL_MIN)) : 1;
  const rowHeight = isGrid ? GRID_ROW : LIST_ROW;
  const rows = Math.ceil(files.length / columns);
  // Fewer files or another view: the browser moves the scroll position only after this.
  const shownTop = Math.min(top, Math.max(0, rows * rowHeight - VIEW_HEIGHT));
  const first = Math.max(0, Math.floor(shownTop / rowHeight) - ROWS_AHEAD) * columns;
  const last = (Math.ceil((shownTop + VIEW_HEIGHT) / rowHeight) + ROWS_AHEAD) * columns;

  return (
    <div
      className="overflow-y-auto rounded-md bg-bg-primary"
      onScroll={(event) => setTop(event.currentTarget.scrollTop)}
      ref={box}
      style={{ height: VIEW_HEIGHT, maxHeight: LOW_WINDOW }}
    >
      <ul className="relative" style={{ height: rows * rowHeight }}>
        {files.slice(first, last).map((file, index) => {
          const at = first + index;
          return (
            <li
              aria-posinset={at + 1}
              aria-setsize={files.length}
              className="absolute"
              key={file.path}
              style={{
                height: rowHeight,
                left: `${((at % columns) * 100) / columns}%`,
                top: Math.floor(at / columns) * rowHeight,
                width: `${100 / columns}%`,
              }}
            >
              <CardFile
                archivedAs={archived.get(file.path)}
                checked={selected.has(file.path)}
                disabled={disabled}
                file={file}
                lacksCopy={lacking.has(file.path)}
                onToggle={onToggle}
                previews={isGrid ? (previews ?? undefined) : undefined}
              />
            </li>
          );
        })}
      </ul>
    </div>
  );
}
