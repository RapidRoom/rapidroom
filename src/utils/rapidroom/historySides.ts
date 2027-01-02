/** When the next step to undo was made, when the next one to redo was undone, and when the newest was made. */
export interface Timeline {
  current: number | null;
  next: number | null;
  newest: number;
}

export const undoSide = (edits: Timeline, changes: Timeline) => {
  if (changes.current !== null && (edits.current === null || changes.current >= edits.current)) return 'library';
  return edits.current !== null ? 'editor' : null;
};

export const redoSide = (edits: Timeline, changes: Timeline) => {
  const edit = edits.next !== null && edits.next >= changes.newest ? edits.next : null;
  const change = changes.next !== null && changes.next >= edits.newest ? changes.next : null;
  if (change !== null && (edit === null || change > edit)) return 'library';
  return edit !== null ? 'editor' : null;
};
