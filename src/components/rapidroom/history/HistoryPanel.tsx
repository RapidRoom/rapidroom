import { useContext, useRef, useState, type KeyboardEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { compareWithHistoryStep, compareWithSavedSnapshot, useChosenStep } from '../../../store/useCompareStep';
import { debouncedSetHistory, useEditorStore } from '../../../store/useEditorStore';
import { DockHeaderContext } from '../../panel/DockHeaderContext';
import RenameFolderModal from '../../modals/RenameFolderModal';
import SnapshotsSection from '../../panel/right/SnapshotsSection';
import {
  MAX_SNAPSHOTS,
  createHistorySnapshot,
  deleteHistorySnapshot,
  renameHistorySnapshot,
  restoreHistorySnapshot,
  useSavedHistoryStore,
} from '../../../utils/savedHistory';
import { displayHistoryLabel } from '../../../utils/rapidroom/historyLabel';
import CompareStepButton, { compareStepOption } from '../CompareStepButton';

/** The dockable History panel (#306): newest step first, named snapshots above. */
export default function HistoryPanel() {
  const { t } = useTranslation();
  const selectedImage = useEditorStore((state) => state.selectedImage);
  const history = useEditorStore((state) => state.history);
  const historyDetails = useEditorStore((state) => state.historyDetails);
  const historyIndex = useEditorStore((state) => state.historyIndex);
  const saved = useSavedHistoryStore();
  const chosen = useChosenStep();
  const { showContextMenu } = useContextMenu();
  const header = useContext(DockHeaderContext);
  const rows = useRef<HTMLDivElement>(null);
  const [naming, setNaming] = useState<{ path: string; id?: string; name: string } | null>(null);
  const [snapshotsOpen, setSnapshotsOpen] = useState(true);
  const [deleting, setDeleting] = useState<{ path: string; id: string } | null>(null);
  const path = selectedImage?.path ?? '';
  // Another photo can open by itself, and the name was not meant for it.
  if (naming && naming.path !== path) setNaming(null);
  if (deleting && deleting.path !== path) setDeleting(null);
  const selected = !!selectedImage?.isReady && saved.path === selectedImage.path;
  const editable = selected && saved.writable;
  const later = history.length - historyIndex - 1;
  const time = (timestamp?: number | null) => (timestamp ? new Date(timestamp).toLocaleString() : '—');
  const actor = (value?: string) =>
    value === 'assistant'
      ? 'AI'
      : value === 'imported'
        ? 'LR'
        : value === 'system'
          ? t('history.system')
          : t('history.user');

  function navigate(event: KeyboardEvent<HTMLDivElement>) {
    if (!(event.target instanceof HTMLButtonElement) || !event.target.hasAttribute('data-history-row')) return;
    if (event.key === 'Delete' || event.key === 'Enter') {
      event.stopPropagation();
      if (event.key === 'Delete') event.preventDefault();
      return;
    }
    const buttons = [...(rows.current?.querySelectorAll<HTMLButtonElement>('[data-history-row]') ?? [])];
    const index = buttons.indexOf(event.target);
    const destination =
      event.key === 'Home'
        ? 0
        : event.key === 'End'
          ? buttons.length - 1
          : event.key === 'ArrowDown'
            ? Math.min(buttons.length - 1, index + 1)
            : event.key === 'ArrowUp'
              ? Math.max(0, index - 1)
              : -1;
    if (destination >= 0) {
      event.preventDefault();
      event.stopPropagation();
      buttons[destination]?.focus();
    }
  }

  return (
    <section className="flex flex-col h-full min-h-0 text-text-primary" aria-label={t('history.title')}>
      <div className="flex items-center gap-2 p-3 border-b border-surface">
        <h2 className="font-semibold flex-1">{t('history.title')}</h2>
        <button
          className="rounded px-2 py-1 hover:bg-surface disabled:opacity-40"
          disabled={!editable || saved.snapshots.length >= MAX_SNAPSHOTS}
          onClick={() => {
            debouncedSetHistory.flush();
            setNaming({ path, name: '' });
          }}
        >
          {t('history.addSnapshot')}
        </button>
        {header && (
          <button onClick={header.onToggle} aria-label={t('history.close')}>
            ×
          </button>
        )}
      </div>
      {saved.warning && (
        <p role="alert" className="m-3 text-sm text-amber-400">
          {saved.warning}
        </p>
      )}
      {!selected ? (
        <p className="p-3 text-text-secondary">{t('history.selectPhoto')}</p>
      ) : (
        <div ref={rows} className="overflow-auto custom-scrollbar flex-1" onKeyDown={navigate}>
          {selectedImage && (
            <SnapshotsSection
              path={selectedImage.path}
              isOpen={snapshotsOpen}
              onToggle={() => setSnapshotsOpen((open) => !open)}
            />
          )}
          <h3 className="px-3 pt-3 text-xs text-text-secondary uppercase">{`${t('history.title')} ${t('history.snapshots')}`}</h3>
          {[...saved.snapshots].reverse().map((snapshot) => (
            <div key={snapshot.id} className="group/step flex items-center gap-1 px-2">
              <button
                data-history-row
                className="flex-1 text-left rounded p-2 hover:bg-surface min-w-0"
                title={time(snapshot.createdAt)}
                disabled={!editable}
                onClick={() => restoreHistorySnapshot(snapshot.id)}
                onKeyDown={(event) => {
                  if (event.key === 'Delete' && editable) {
                    event.preventDefault();
                    event.stopPropagation();
                    setDeleting({ path, id: snapshot.id });
                  }
                }}
              >
                <span aria-hidden>{'◈ '}</span>
                {snapshot.name}
              </button>
              <CompareStepButton
                isChosen={chosen.kind === 'saved' && chosen.sourceId === snapshot.id}
                isComparing={chosen.isOpen && chosen.kind === 'saved' && chosen.sourceId === snapshot.id}
                isSnapshot
                onCompare={() => compareWithSavedSnapshot(selectedImage.path, snapshot.id)}
              />
              <details className="relative">
                <summary aria-label={t('history.snapshotActions')} className="cursor-pointer p-2">
                  {'⋯'}
                </summary>
                <div className="absolute right-0 z-10 bg-surface shadow-lg rounded p-1">
                  <button
                    className="block p-2"
                    disabled={!editable}
                    onClick={() => setNaming({ path, id: snapshot.id, name: snapshot.name })}
                  >
                    {t('history.rename')}
                  </button>
                  <button
                    className="block p-2"
                    disabled={!editable}
                    onClick={() => setDeleting({ path, id: snapshot.id })}
                  >
                    {t('history.delete')}
                  </button>
                </div>
              </details>
            </div>
          ))}
          <h3 className="px-3 py-2 text-xs text-text-secondary uppercase">{t('history.steps')}</h3>
          {history
            .map((_, index) => index)
            .reverse()
            .map((index) => {
              const details = historyDetails[index];
              const current = index === historyIndex;
              const imported = details?.actor === 'imported';
              const compareProps = {
                isComparing: chosen.isOpen && chosen.historyIndex === index,
                onCompare: () => compareWithHistoryStep(index),
              };
              return (
                <div
                  key={details?.id ?? index}
                  className={`group/step flex items-center pr-2 hover:bg-surface ${current ? 'bg-surface' : ''}`}
                >
                  <button
                    data-history-row
                    aria-current={current ? 'step' : undefined}
                    className={`min-w-0 flex-1 grid ${details?.display ? 'grid-cols-[1rem_minmax(0,1fr)_3.5rem_3.5rem_1.5rem]' : 'grid-cols-[1rem_minmax(0,1fr)_0_0_1.5rem]'} items-start gap-2 text-left px-3 py-2`}
                    title={`${actor(details?.actor)} · ${time(details?.timestamp)} · ${details ? displayHistoryLabel(details.label) : t('history.initial')}`}
                    onClick={() => {
                      if (imported) return;
                      debouncedSetHistory.flush();
                      const latest = useEditorStore.getState();
                      const target = details?.id
                        ? latest.historyDetails.findIndex((step) => step?.id === details.id)
                        : index;
                      latest.goToHistoryIndex(target);
                    }}
                    onContextMenu={(event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      if (!imported)
                        showContextMenu(event.clientX, event.clientY, [compareStepOption(t, compareProps)]);
                    }}
                  >
                    <span aria-hidden>{current ? '●' : imported ? '◇' : '○'}</span>
                    <span className="min-w-0 break-words text-sm">
                      {details ? displayHistoryLabel(details.display?.name ?? details.label) : t('history.initial')}
                      <span className="block text-xs text-text-secondary">{time(details?.timestamp)}</span>
                    </span>
                    <span className="text-right tabular-nums text-sm text-text-secondary">
                      {details?.display?.delta}
                    </span>
                    <span className="text-right tabular-nums text-sm">{details?.display?.value}</span>
                    <span className="text-xs text-text-secondary">
                      {details?.actor === 'assistant' ? 'AI' : imported ? 'LR' : ''}
                    </span>
                  </button>
                  {!imported && <CompareStepButton {...compareProps} isChosen={chosen.historyIndex === index} />}
                </div>
              );
            })}
          {later > 0 && <p className="p-3 text-xs text-text-secondary">{t('history.branch', { count: later })}</p>}
          {saved.compacted > 0 && (
            <p className="p-3 text-xs text-text-secondary">{t('history.compacted', { count: saved.compacted })}</p>
          )}
        </div>
      )}
      <RenameFolderModal
        isOpen={naming !== null}
        currentName={naming?.name ?? ''}
        onClose={() => setNaming(null)}
        title={t(naming?.id ? 'history.rename' : 'history.addSnapshot')}
        placeholder={t('history.snapshotName')}
        buttonText={t('history.save')}
        onSave={(name) => {
          if (naming?.id) renameHistorySnapshot(naming.id, name);
          else if (naming) createHistorySnapshot(name);
        }}
      />
      {deleting && (
        <div
          role="alertdialog"
          aria-modal="true"
          aria-label={t('history.delete')}
          className="fixed inset-0 z-50 bg-black/30 flex items-center justify-center"
          onKeyDown={(event) => {
            event.stopPropagation();
            if (event.key === 'Escape') setDeleting(null);
          }}
        >
          <div className="bg-surface p-6 rounded shadow-xl">
            <p>{t('history.confirmDelete')}</p>
            <div className="flex gap-3 mt-4">
              <button autoFocus onClick={() => setDeleting(null)}>
                {t('history.cancel')}
              </button>
              <button
                onClick={() => {
                  deleteHistorySnapshot(deleting.id);
                  setDeleting(null);
                }}
              >
                {t('history.delete')}
              </button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}
