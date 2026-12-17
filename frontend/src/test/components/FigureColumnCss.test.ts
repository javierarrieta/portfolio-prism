import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it, expect } from 'vitest';

/**
 * The figure-column rule in `index.css`.
 *
 * vitest never loads the stylesheet into jsdom, so no component test can see that a `.num`
 * cell actually right-aligns. The three checks divide the job: the component tests pin which
 * columns carry the class, this pins that the class means what they assume it means, and
 * `e2e/sell-pnl.smoke.mjs` reads the computed style in a real browser.
 */
const css = readFileSync(resolve(__dirname, '../../index.css'), 'utf8');
const declarations = css.replace(/\/\*[\s\S]*?\*\//g, '');

describe('.data-table .num', () => {
  it('right-aligns the column and gives it the tabular face', () => {
    expect(declarations).toMatch(/\.data-table\s+\.num\s*\{[^}]*text-align:\s*right/);
    // Without the tabular face a right-aligned column still wobbles: a 1 is narrower than
    // an 8 in a proportional face, which is the whole defect in miniature.
    expect(declarations).toMatch(/\.data-table\s+\.num\s*\{[^}]*font-variant-numeric:\s*tabular-nums/);
  });

  it('beats the table\'s own left alignment on specificity, not on !important', () => {
    // `.data-table` sets `text-align: left` on the table and every cell inherits it. The
    // figure rule is (0,2,0) against that (0,1,0), so it wins outright. An `!important`
    // would win too, and would then beat any future rule that needs to put one column back.
    expect(declarations).toMatch(/\.data-table\s*\{[^}]*text-align:\s*left/);
    expect(declarations).not.toMatch(/\.data-table\s+\.num\s*\{[^}]*!important/);
  });

  it('applies to the header as well as the body', () => {
    // A right-aligned figure under a left-aligned heading is the half-fix: the heading is
    // what the reader scans to find the column in the first place. The rule is on the
    // descendant, not on `td` or `th`, so both are covered -- pinned here because that is
    // the half an author editing one cell at a time forgets. Test 1 above pins the two
    // declarations; this one pins the selector scope.
    expect(declarations).toMatch(/\.data-table\s+\.num\s*\{/);
    expect(declarations).not.toMatch(/\.data-table\s+(?:td|th)\.num\b/);
  });
});
