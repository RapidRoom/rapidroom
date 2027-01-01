import { vi } from 'vitest';

/** How many list entries are searched or copied while `run` runs: a list search for each photo shows up as n * n. */
export const listWork = async (run: () => unknown) => {
  let work = 0;
  const list = Array.prototype;
  const spies = (['includes', 'find', 'some'] as const).map((name) => {
    const original = list[name] as (...args: unknown[]) => unknown;
    return vi.spyOn(list, name).mockImplementation(function (this: unknown[], ...args: unknown[]) {
      work += this.length;
      return original.apply(this, args) as never;
    });
  });
  const entries = list[Symbol.iterator];
  list[Symbol.iterator] = function (this: unknown[]) {
    work += this.length;
    return entries.call(this);
  };
  try {
    await run();
  } finally {
    list[Symbol.iterator] = entries;
    spies.forEach((spy) => spy.mockRestore());
  }
  return work;
};
