import { useShallow } from 'zustand/react/shallow';
import { flushEditorLook, getVideo, redoProject, undoProject, useVideoStore } from '../../store/useVideoStore';
import {
  redoLibraryChange,
  undoLibraryChange,
  useLibraryHistory,
  type LibraryChange,
  type LibraryHistory,
} from '../libraryUndo';
import { redoSide, undoSide, type Timeline } from './historySides';
import { dropNewestWaiting, newestWaitingAt } from './pendingValues';
import { inPressOrder } from './waitingSteps';

// #1329: Ctrl+Z in a video project also takes back the stars, flags and labels given in its media list. Other steps
// of the Library stay out of its reach: a photo that the project does not show must not change.

type Video = ReturnType<typeof getVideo>;

/** Undefined outside a project; empty while it still opens. */
export const openProjectId = ({ session, project }: Pick<Video, 'session' | 'project'> = getVideo()) =>
  session?.kind === 'project' ? (project?.id ?? '') : undefined;

const editsOf = ({ past, future }: Pick<Video, 'past' | 'future'>): Timeline => ({
  current: past.at(-1)?.at ?? null,
  next: future.length > 0 ? (future.at(-1)!.undoneAt ?? 0) : null,
  newest: (future[0] ?? past.at(-1))?.at ?? 0,
});

const own = <T extends { change: LibraryChange }>(step: T | undefined, project: string) =>
  step?.change.project === project ? step : undefined;

const mediaSteps = ({ past, future }: LibraryHistory, project: string): Timeline => ({
  current: newestWaitingAt(project) ?? own(past.at(-1), project)?.at ?? null,
  next: own(future.at(-1), project)?.undoneAt ?? null,
  // Stars change nothing in the project, so what it can redo stays.
  newest: 0,
});

const sides = (project: string) => [editsOf(getVideo()), mediaSteps(useLibraryHistory.getState(), project)] as const;

export const undoInProject = inPressOrder(() => {
  flushEditorLook();
  const project = openProjectId();
  if (!project || undoSide(...sides(project)) !== 'library') return undoProject();
  if (newestWaitingAt(project) !== null) return dropNewestWaiting();
  void undoLibraryChange(useLibraryHistory.getState().past.at(-1)!.change);
}, true);

export const redoInProject = inPressOrder(() => {
  flushEditorLook();
  const project = openProjectId();
  if (!project || redoSide(...sides(project)) !== 'library') return redoProject();
  void redoLibraryChange(useLibraryHistory.getState().future.at(-1)!.change);
}, false);

const historyOf = (edits: Timeline, changes: Timeline) => ({
  canUndo: undoSide(edits, changes) !== null,
  canRedo: redoSide(edits, changes) !== null,
  undo: undoInProject,
  redo: redoInProject,
});

const NO_STEPS: Timeline = { current: null, next: null, newest: 0 };

export const projectEditHistory = () => {
  const project = openProjectId();
  return project === undefined ? null : historyOf(...sides(project));
};

export const useProjectEditHistory = () => {
  const project = useVideoStore(openProjectId);
  const edits = useVideoStore(useShallow(editsOf));
  const changes = useLibraryHistory(useShallow((state) => (project ? mediaSteps(state, project) : NO_STEPS)));
  return project === undefined ? null : historyOf(edits, changes);
};
