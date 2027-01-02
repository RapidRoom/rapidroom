import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { Check, FileEdit, Trash2 } from 'lucide-react';
import RenameFolderModal from '../../modals/RenameFolderModal';
import Text from '../../ui/Text';
import CompareStepButton, { compareStepOption } from '../CompareStepButton';
import { ToolbarMenuItem } from '../../panel/editor/ToolbarMenu';
import { SectionAction, SectionBody, SectionHeader } from '../../panel/right/NavigatorParts';
import { useContextMenu } from '../../../context/ContextMenuContext';
import { compareWithSavedSnapshot, useChosenStep } from '../../../store/useCompareStep';
import { useUIStore } from '../../../store/useUIStore';
import { TextColors } from '../../../types/typography';
import { OPTION_SEPARATOR, type Option } from '../../../types/ui';
import { formatHistoryTime } from '../../../utils/editHistory';
import {
  MAX_SNAPSHOTS,
  createHistorySnapshot,
  deleteHistorySnapshot,
  renameHistorySnapshot,
  restoreHistorySnapshot,
  useSavedHistoryStore,
} from '../../../utils/savedHistory';

const NO_SAVED_HISTORY = { snapshots: [], writable: false, warning: null, compacted: 0 };

export default function PortableSnapshotsSection({ path }: { path: string }) {
  const { t, i18n } = useTranslation();
  const { showContextMenu } = useContextMenu();
  const [isOpen, setIsOpen] = useState(true);
  const [naming, setNaming] = useState<{ path: string; id?: string; name: string } | null>(null);
  // Another photo can open by itself while the name is typed. The name isn't meant for that one.
  if (naming && naming.path !== path) setNaming(null);
  const { snapshots, writable, warning, compacted } = useSavedHistoryStore(
    useShallow((state) => (state.path === path ? state : NO_SAVED_HISTORY)),
  );

  const chosen = useChosenStep();
  const isChosen = (id: string) => chosen.kind === 'saved' && chosen.sourceId === id;
  const compareProps = (id: string) => ({
    isComparing: chosen.isOpen && isChosen(id),
    isSnapshot: true,
    onCompare: () => compareWithSavedSnapshot(path, id),
  });

  const confirmDelete = (id: string) =>
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
        confirmOnEnter: false,
        title: t('history.delete'),
        message: t('history.confirmDelete'),
        confirmText: t('history.delete'),
        confirmVariant: 'destructive',
        onConfirm: () => deleteHistorySnapshot(id),
      },
    });

  const contextMenu = (event: React.MouseEvent, id: string, name: string) => {
    event.preventDefault();
    event.stopPropagation();
    const options: Option[] = [
      {
        label: t('editor.snapshots.apply'),
        icon: Check,
        disabled: !writable,
        onClick: () => restoreHistorySnapshot(id),
      },
      compareStepOption(t, compareProps(id)),
      {
        label: t('history.rename'),
        icon: FileEdit,
        disabled: !writable,
        onClick: () => setNaming({ path, id, name }),
      },
      { type: OPTION_SEPARATOR },
      {
        label: t('history.delete'),
        icon: Trash2,
        disabled: !writable,
        isDestructive: true,
        onClick: () => confirmDelete(id),
      },
    ];
    showContextMenu(event.clientX, event.clientY, options);
  };

  return (
    <>
      <SectionHeader
        title={`${t('history.title')} ${t('history.snapshots')}`}
        isOpen={isOpen}
        onToggle={() => setIsOpen((open) => !open)}
        action={
          writable && snapshots.length < MAX_SNAPSHOTS ? (
            <SectionAction label={t('history.addSnapshot')} onClick={() => setNaming({ path, name: '' })} />
          ) : undefined
        }
      />
      <SectionBody isOpen={isOpen}>
        {warning && (
          <Text color={TextColors.error} className="px-1">
            {warning}
          </Text>
        )}
        {snapshots.length === 0 ? (
          <Text color={TextColors.secondary} className="px-1">
            {t('editor.snapshots.empty')}
          </Text>
        ) : (
          <div className="-mx-1 flex flex-col">
            {[...snapshots].reverse().map((snapshot) => (
              <div key={snapshot.id} className="group/step flex items-center pr-1">
                <ToolbarMenuItem
                  className="min-w-0 flex-1"
                  detail={formatHistoryTime(snapshot.createdAt, i18n.language)}
                  isDimmed={!writable}
                  isSelected={false}
                  label={snapshot.name}
                  onClick={writable ? () => restoreHistorySnapshot(snapshot.id) : undefined}
                  onContextMenu={(event) => contextMenu(event, snapshot.id, snapshot.name)}
                  onKeyDown={(event) => {
                    if (event.key === 'F2' && writable) {
                      event.preventDefault();
                      setNaming({ path, id: snapshot.id, name: snapshot.name });
                    } else if (event.key !== 'Tab') event.currentTarget.blur();
                  }}
                  tooltip={snapshot.name}
                />
                <CompareStepButton {...compareProps(snapshot.id)} isChosen={isChosen(snapshot.id)} />
              </div>
            ))}
          </div>
        )}
        {compacted > 0 && (
          <Text color={TextColors.secondary} className="px-1">
            {t('history.compacted', { count: compacted })}
          </Text>
        )}
      </SectionBody>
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
    </>
  );
}
