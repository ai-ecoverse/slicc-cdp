import assert from 'node:assert/strict';
import test from 'node:test';
import { engine } from '@ai-ecoverse/slicc-browsers/engine';
import vectors from '@ai-ecoverse/slicc-browsers/engine-vectors.json' with { type: 'json' };
import { engine as standalone } from '../../packages/sliccy-browser/src/protected.js';

for (const [name, create] of Object.entries({ engine, standalone })) {
  test(`${name} agrees with every pinned engine vector`, (t) => {
    const judge = create();
    for (const { expected, rows } of vectors.errorRoots)
      for (const { id, targetId, frame, verified } of rows)
        assert.equal(judge.verifyErrorRoot(targetId, frame, expected), verified, id);
    for (const { id, page, error } of vectors.invalidPages)
      assert.throws(() => judge.page(page), { message: error }, id);
    for (const { id, op, expect, ...facts } of vectors.rows) {
      if ('page' in facts) facts.page = vectors.pages[facts.page];
      for (const key of ['addressed', 'context'])
        if (typeof facts[key] === 'string') facts[key] = vectors.proofs[facts[key]];
      let result;
      if (op === 'har') result = judge.har(facts.url, facts.ownerProtected);
      else if (op === 'capture') result = judge.capture(facts.frame);
      else if (op === 'page') result = judge.page(facts.page);
      else result = judge[op](facts);
      assert.deepEqual(result, expect, id);
    }
    t.diagnostic(
      `${vectors.rows.length} decisions; ${vectors.invalidPages.length} invalid pages; ${vectors.errorRoots.reduce((n, g) => n + g.rows.length, 0)} error roots`
    );
  });
}
