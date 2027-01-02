import { describe, expect, it } from 'vitest';
import { SortDirection, type FolderNode } from '../../../types/library';
import { sortFolderTree } from '../right/FolderTree';
import { groupImagesByFolder } from '../../../utils/rapidroom/folderGroups';

describe('folders with numbers in their names', () => {
  const names = ['10', '2', '1'];

  it('are counted up in the folder tree', () => {
    const nodes = names.map((name) => ({ name, path: `/p/${name}`, children: [] }) as unknown as FolderNode);
    const sorted = (order: SortDirection) => sortFolderTree(nodes, { key: 'name', order }).map((node) => node.name);
    expect(sorted(SortDirection.Ascending)).toEqual(['1', '2', '10']);
    expect(sorted(SortDirection.Descending)).toEqual(['10', '2', '1']);
  });

  it('are counted up in the folder groups of the library', () => {
    const images = names.map((name) => ({ path: `/p/${name}/a.jpg` }));
    expect(groupImagesByFolder(images, '/p').map((group) => group.path)).toEqual(['/p/1', '/p/2', '/p/10']);
  });
});
