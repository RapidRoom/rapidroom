export const CULLING_PANE_LIMIT = 6;

export const cullingPanePaths = (selectedPaths: string[]) => selectedPaths.slice(-CULLING_PANE_LIMIT);
