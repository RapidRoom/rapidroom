import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';
import { Check, FileEdit, Trash2 } from 'lucide-react';
import CollapsibleSection from '../../ui/CollapsibleSection';
import RenameFolderModal from '../../modals/RenameFolderModal';
import Text from '../../ui/Text';
import { ToolbarMenuItem } from '../../panel/editor/ToolbarMenu';
import { SectionAction } from '../../panel/right/NavigatorParts';
import { useContextMenu } from '../../../context/ContextMenuContext';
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
  const [naming, setNaming] = useState<{ id?: string; name: string } | null>(null);
  const { snapshots, writable, warning, compacted } = useSavedHistoryStore(
    useShallow((state) => (state.path === path ? state : NO_SAVED_HISTORY)),
  );

  const confirmDelete = (id: string) =>
    useUIStore.getState().setUI({
      confirmModalState: {
        isOpen: true,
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
      {
        label: t('history.rename'),
        icon: FileEdit,
        disabled: !writable,
        onClick: () => setNaming({ id, name }),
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
      <CollapsibleSection
        title={`${t('history.title')} ${t('history.snapshots')}`}
        isOpen={isOpen}
        onToggle={() => setIsOpen((open) => !open)}
        canToggleVisibility={false}
        isContentVisible
        actions={
          writable && snapshots.length < MAX_SNAPSHOTS ? (
            <SectionAction label={t('history.addSnapshot')} onClick={() => setNaming({ name: '' })} />
          ) : undefined
        }
      >
        {warning && <Text color={TextColors.error}>{warning}</Text>}
        {snapshots.length === 0 ? (
          <Text color={TextColors.secondary}>{t('editor.snapshots.empty')}</Text>
        ) : (
          <div className="-mx-3 flex flex-col">
            {[...snapshots].reverse().map((snapshot) => (
              <ToolbarMenuItem
                key={snapshot.id}
                detail={formatHistoryTime(snapshot.createdAt, i18n.language)}
                isDimmed={!writable}
                isSelected={false}
                label={snapshot.name}
                onClick={writable ? () => restoreHistorySnapshot(snapshot.id) : undefined}
                onContextMenu={(event) => contextMenu(event, snapshot.id, snapshot.name)}
                onKeyDown={(event) => {
                  if (event.key === 'F2' && writable) {
                    event.preventDefault();
                    setNaming({ id: snapshot.id, name: snapshot.name });
                  } else if (event.key !== 'Tab') event.currentTarget.blur();
                }}
                tooltip={snapshot.name}
              />
            ))}
          </div>
        )}
        {compacted > 0 && <Text color={TextColors.secondary}>{t('history.compacted', { count: compacted })}</Text>}
      </CollapsibleSection>
      <RenameFolderModal
        isOpen={naming !== null}
        currentName={naming?.name ?? ''}
        onClose={() => setNaming(null)}
        title={t(naming?.id ? 'history.rename' : 'history.addSnapshot')}
        placeholder={t('history.snapshotName')}
        buttonText={t('history.save')}
        onSave={(name) => (naming?.id ? renameHistorySnapshot(naming.id, name) : createHistorySnapshot(name))}
      />
    </>
  );
}
