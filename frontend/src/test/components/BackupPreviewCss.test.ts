import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it, expect } from 'vitest';

/**
 * The CSS half of the Backup preview comparison.
 *
 * vitest does not load index.css into jsdom, so no component test can see a grid track.
 * The track floor decides both whether the two panes sit side by side and, when they do,
 * whether each panel is wide enough for the preview table's rightmost column (Flags) or
 * hides it behind `.plan-table-scroll`. Issue #114: measured in Chromium, the outer
 * preview table's min-content was 667px with the old 10px cell padding and 140px Flags
 * floor — so 420px (507px table) and even 560px (526px table) both clipped Flags. With
 * 8px cell padding and a 120px Flags floor the min-content is 619px, and the 704px
 * track gives each panel 653px of room plus slack, so the stacked panel at 1100px and
 * the collapsed-rail two-up split clear it. The 704px floor only needs 1424px of
 * container, which two-up gets with the rail collapsed (1454px grid); expanded, the
 * 1400px `.main-content` cap tops the grid out at 1254px, so the comparison is always
 * stacked there.
 *
 * Same idiom as PrintCss.test.ts and NavRailCss.test.ts: read the file, strip the
 * comments, match the declarations.
 */

const indexCss = readFileSync(resolve(__dirname, '../../index.css'), 'utf8');
const declarations = indexCss.replace(/\/\*[\s\S]*?\*\//g, '');

describe('the .plan-sides track floor', () => {
  it('keeps the container-driven auto-fit and the 704px floor, guarded by min()', () => {
    const rule = /\.plan-sides\s*\{([^}]*)\}/.exec(declarations);
    expect(rule).not.toBeNull();
    expect(rule![1]).toMatch(
      /grid-template-columns:\s*repeat\(auto-fit,\s*minmax\(min\(704px,\s*100%\),\s*1fr\)\)/,
    );
  });

  it('keeps the cell-padding and Flags-floor trims the 619px table min-content depends on', () => {
    // Measured, not taste: with 10px/140px the min-content was 667px and neither the
    // 1100px stacked panel (660px table) nor a two-up panel fit. Raising either back
    // silently reopens the #114 clipping.
    const cells = /\.plan-table th,\s*\.plan-table td\s*\{([^}]*)\}/.exec(declarations);
    expect(cells).not.toBeNull();
    expect(cells![1]).toMatch(/padding:\s*8px 8px/);
    expect(declarations).toMatch(/\.plan-assets-row\s*>\s*td\s*\{[^}]*padding:\s*4px 8px 12px/);
    expect(declarations).toMatch(/\.plan-cell-flags\s*\{[^}]*min-width:\s*120px/);
  });

  it('keeps the copy-mode modifier from reserving an empty track', () => {
    expect(declarations).toMatch(
      /\.plan-sides--one\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/,
    );
  });

  it('still lets a panel scroll its own table rather than widening the track', () => {
    // The floor cannot be a hard promise for a container narrower than 560px: `min-width: 0`
    // plus the scroll wrapper is what keeps a too-narrow panel inside the card instead of
    // pushing the whole restore card wider than the page.
    expect(declarations).toMatch(/\.plan-side-panel\s*\{[^}]*min-width:\s*0/);
    expect(declarations).toMatch(/\.plan-table-scroll\s*\{[^}]*overflow-x:\s*auto/);
  });
});
