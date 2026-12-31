import { describe, expect, it } from 'vitest';
import { compilePills } from '../libraryFilter';
import { queryToRule, ruleToQuery } from '../smartRules';

describe('location filter', () => {
  it('asks the library index, which alone knows the location', () => {
    const { server, client, infos } = compilePills(['gps:yes']);
    expect(server).toEqual(['gps:yes']);
    expect(client).toEqual([]);
    expect(infos[0].conditions).toMatchObject([{ field: 'gps', op: 'is', value: 'yes' }]);
  });

  it('can be built and read back as a smart album rule', () => {
    for (const query of ['gps:yes', 'gps:no']) {
      const rule = queryToRule(query);
      expect(rule?.children).toMatchObject([{ field: 'gps', op: 'is' }]);
      expect(ruleToQuery(rule!)).toBe(query);
    }
  });
});
