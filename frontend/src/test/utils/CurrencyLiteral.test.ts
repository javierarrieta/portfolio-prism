import { readFileSync, readdirSync, statSync } from 'node:fs';
import { resolve, join } from 'node:path';
import { describe, it, expect } from 'vitest';

/**
 * A currency printed on screen is the portfolio's currency, or it is not printed at all.
 *
 * Issue #91 was a euro NAV and a dollar axis on one screen. `Dashboard` computed
 * `displayCurrency`, used it on all four metric cards and on the chart's tooltip, and then
 * drew the value axis with a hardcoded dollar. The fix was one line; this is the part that
 * keeps it dead.
 *
 * It is a scan, not a review note about one screen — the same shape as `DateFormat.test.ts`
 * and `FormControlStyles.test.ts`, for the reason AGENTS.md records: a gate is only as good
 * as the mutation that proves it can fail. The mutation that produced #91 is pinned below.
 */
const SRC = resolve(__dirname, '../..');

/**
 * `formatters.ts` is where the symbols live — it is the one file allowed to name one. Tests
 * are skipped by name as well as by directory, because a spec that pins the shape of a
 * currency string has to contain one, and it should not have to live in `test/` for the scan
 * to leave it alone.
 */
const SKIP = (f: string): boolean =>
  f.includes('/test/') || /\.test\.tsx?$/.test(f) || f.endsWith('utils/formatters.ts');

function tsxFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) return tsxFiles(p);
    return p.endsWith('.tsx') || p.endsWith('.ts') ? [p] : [];
  });
}

const BANNED: { name: string; re: RegExp }[] = [
  { name: 'a `$` glued to an interpolated number', re: /`\s*\$\$\{/ },
  { name: 'a currency symbol as a string literal', re: /['"`]\s*[$€£¥]\s*['"`]/ },
  { name: 'a currency symbol pasted in front of a value', re: /[$€£¥]\$\{/ },
];

const hits = tsxFiles(SRC)
  .filter((f) => !SKIP(f))
  .flatMap((f) => {
    const src = readFileSync(f, 'utf8');
    return src
      .split('\n')
      .map((line, i) => ({ line: i + 1, text: line }))
      .filter((l) => !l.text.trimStart().startsWith('*') && !l.text.trimStart().startsWith('//'))
      .flatMap((l) =>
        BANNED.filter((b) => b.re.test(l.text)).map(
          (b) => `${b.name}\n  ${f.replace(SRC + '/', '')}:${l.line}  ${l.text.trim()}`,
        ),
      );
  });

describe('nothing hardcodes a currency symbol outside the formatter', () => {
  it('finds the calls it claims to find', () => {
    // Not vacuous: the first is the exact expression the value axis shipped with (#91), and
    // the other two are how it comes back — a symbol literal, or a symbol pasted onto a
    // template before anyone remembers which currency the screen is in.
    expect(BANNED[0].re.test('tickFormatter={(val) => `$${val}`}')).toBe(true);
    expect(BANNED[1].re.test("const symbol = '$';")).toBe(true);
    expect(BANNED[2].re.test('return `$${total}`;')).toBe(true);
  });

  it('leaves no hardcoded currency in the app', () => {
    expect(
      hits,
      `These print a currency the portfolio never chose. Take it from the payload —\n` +
        `\`taxSummary.currency\` / \`portfolio.currency\` — and pass it to formatCurrency or\n` +
        `formatCurrencyCompact from src/utils/formatters.ts.\n\n${hits.join('\n')}`,
    ).toEqual([]);
  });
});
