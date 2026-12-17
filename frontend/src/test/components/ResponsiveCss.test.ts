import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, it, expect } from 'vitest';

/**
 * The responsive half of index.css.
 *
 * vitest does not load the stylesheet into jsdom, so no component test can see which media
 * query applies at 375px. This reads the file as text and pins the decisions the layout
 * depends on: there is exactly one narrow and one wide breakpoint, both are screen-only
 * (print.css keeps owning paper), and the shell rules that stop the narrow layout from
 * widening the page are inside the narrow query. The unscoped base grid, dialog and
 * form-grid rules are asserted against the comment-stripped file, and the statement table
 * scroller against the `@media screen` block so print keeps its wrapper unscrolled.
 */
const css = readFileSync(resolve(__dirname, '../../index.css'), 'utf8');
const declarations = css.replace(/\/\*[\s\S]*?\*\//g, '');

function blockAt(source: string, openBrace: number): string {
  let depth = 0;
  for (let i = openBrace; i < source.length; i += 1) {
    if (source[i] === '{') depth += 1;
    else if (source[i] === '}') {
      depth -= 1;
      if (depth === 0) return source.slice(openBrace + 1, i);
    }
  }
  throw new Error('unclosed CSS block');
}

function mediaBlock(prelude: string): string {
  const needle = `@media ${prelude} {`;
  const start = declarations.indexOf(needle);
  if (start === -1) throw new Error(`no @media ${prelude} block`);
  if (declarations.indexOf(needle, start + needle.length) !== -1) {
    throw new Error(`@media ${prelude} is defined more than once`);
  }
  return blockAt(declarations, start + needle.length - 1);
}

describe('responsive breakpoints in index.css', () => {
  it('defines one narrow and one wide breakpoint, both screen-only', () => {
    const widthPreludes = Array.from(declarations.matchAll(/@media\s*([^{]+)\{/g))
      .map((m) => m[1].trim())
      .filter((prelude) => /(min|max)-width/.test(prelude));
    expect(widthPreludes).toHaveLength(2);
    expect(widthPreludes).toEqual([
      'screen and (min-width: 1024px)',
      'screen and (max-width: 767px)',
    ]);
  });

  it('stacks the shell into one column and drops the fixed desktop padding at 375px', () => {
    const narrow = mediaBlock('screen and (max-width: 767px)');
    expect(narrow).toMatch(
      /\.app-container,\s*\.app-container--nav-collapsed\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\)/,
    );
    expect(narrow).toMatch(
      /\.sidebar,\s*\.app-container--nav-collapsed \.sidebar\s*\{[^}]*position:\s*static;[^}]*height:\s*auto/,
    );
    expect(narrow).toMatch(
      /\.main-content,\s*\.app-container--nav-collapsed \.main-content\s*\{[^}]*padding:\s*20px 16px 32px/,
    );
  });

  it('lets the narrow nav wrap instead of forcing a 260px or 64px desktop rail', () => {
    const narrow = mediaBlock('screen and (max-width: 767px)');
    expect(narrow).toMatch(
      /\.nav-menu\s*\{[^}]*flex-direction:\s*row;[^}]*flex-wrap:\s*wrap/,
    );
    expect(narrow).toMatch(/\.nav-toggle\s*\{[^}]*display:\s*none/);
    expect(narrow).toMatch(
      /\.nav-label,\s*\.app-container--nav-collapsed \.nav-label\s*\{[^}]*clip-path:\s*none/,
    );
  });

  it('keeps the two-column charts for the wide breakpoint and stacks them by default', () => {
    expect(declarations).toMatch(
      /\.dashboard-charts,\s*\.analytics-grid\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1fr\)/,
    );
    const wide = mediaBlock('screen and (min-width: 1024px)');
    expect(wide).toMatch(
      /\.dashboard-charts\s*\{[^}]*grid-template-columns:\s*minmax\(0, 2fr\) minmax\(0, 1fr\)/,
    );
    expect(wide).toMatch(
      /\.analytics-grid\s*\{[^}]*grid-template-columns:\s*minmax\(0, 1\.2fr\) minmax\(0, 1fr\)/,
    );
  });

  it('bounds dialogs to the viewport and keeps wide tables inside their own scroller', () => {
    expect(declarations).toMatch(
      /\.modal-card\s*\{[^}]*max-width:\s*calc\(100vw - 32px\)/,
    );
    expect(declarations).toMatch(/\.modal-card\s*\{[^}]*max-height:\s*90vh/);
    expect(declarations).toMatch(/\.modal-card\s*\{[^}]*overflow-y:\s*auto/);
    expect(mediaBlock('screen')).toMatch(
      /\.statement-table-container\s*\{[^}]*overflow-x:\s*auto/,
    );
    const narrow = mediaBlock('screen and (max-width: 767px)');
    expect(narrow).toMatch(
      /\.modal-form-grid\s*\{[^}]*grid-template-columns:\s*1fr/,
    );
    expect(narrow).toMatch(
      /\.form-control\s*\{[^}]*min-width:\s*0;[^}]*max-width:\s*100%/,
    );
    expect(narrow).toMatch(/\.btn\s*\{[^}]*max-width:\s*100%/);
  });

  it('does not use !important to win over the desktop rules', () => {
    expect(declarations).not.toContain('!important');
  });
});
