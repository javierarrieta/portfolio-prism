/**
 * The window a dated tax report is asked about, and the query string that describes it.
 *
 * A module of its own rather than part of `components/ReportControls.tsx`, which exports
 * components: `react-refresh/only-export-components` is an error in this repo's lint config
 * and names this remedy itself. `src/utils/` is where this app already keeps shared pure
 * helpers (`formatters.ts`, `decimal.ts`, `csvParser.ts`).
 */

export interface ReportWindow { from: string; to: string }

// `isoDate` lives in `./dates` now, next to the display helpers that share its UTC rule, and
// is re-exported here because `ReportControls` and its test already import it from this module.
import { isoDate } from './dates';
export { isoDate };
import type { ReportRowKind } from '../types';

/**
 * The default window: the current year to date. Not January 1 to December 31 -- a December
 * 31 `to` is a future date for most of the year and the route answers 422, so the default
 * would be an error rather than a default.
 */
export function currentYearToDate(today: Date = new Date()): ReportWindow {
  return { from: `${today.getUTCFullYear()}-01-01`, to: isoDate(today) };
}

export interface ReportPreset {
  label: string;
  window: ReportWindow;
  /** False for a quarter that has not begun: there is nothing in it to report. */
  available: boolean;
  /** True when the quarter ran past today and `window.to` was pulled back to it. */
  clamped: boolean;
}

/**
 * Four quarters plus the current year to date.
 *
 * Every window ends on or before `today`. A `to` in the future is a hard 422
 * (`backend_rust/src/api_routes/analytics.rs:669`), so a quarter still in progress is
 * clamped to today rather than filled through its own end date -- a button whose only
 * possible outcome is an error is worse than a button that answers the question the user is
 * actually asking. The clamp is not silent: the date inputs render the same state the click
 * sets, so `To` beside the button shows the clamped date. A quarter that has not begun is
 * `available: false`; it keeps its nominal range and is disabled, with a `title` saying so.
 */
export function quarterPresets(today: Date): ReportPreset[] {
  const year = today.getUTCFullYear();
  const todayIso = isoDate(today);
  const quarters: ReportWindow[] = [
    { from: `${year}-01-01`, to: `${year}-03-31` },
    { from: `${year}-04-01`, to: `${year}-06-30` },
    { from: `${year}-07-01`, to: `${year}-09-30` },
    { from: `${year}-10-01`, to: `${year}-12-31` },
  ];
  return [
    ...quarters.map((window, i) => {
      const available = window.from <= todayIso;
      const clamped = available && window.to > todayIso;
      return {
        label: `Q${i + 1}`,
        window: clamped ? { from: window.from, to: todayIso } : window,
        available,
        clamped,
      };
    }),
    { label: 'This year to date', window: currentYearToDate(today), available: true, clamped: false },
  ];
}

/**
 * The query the download link and the probe share, so the file cannot describe a different
 * window from the one on screen. An empty input omits its parameter rather than inventing a
 * date: `from` absent means inception and `to` absent means today, and inventing either
 * silently changes the number.
 *
 * `kinds` is always sent, even when it is the server's default: the selection is what makes
 * an `OPEN_LOT`-less file readable, and a request that leaves it out cannot be told from one
 * that asked for the realized kinds. The tokens are the wire tokens, comma-separated like
 * the parameter the route parses, and their order is the server's canonical order.
 *
 * The path is the server's, without the `/api` prefix: the caller adds `API_BASE`, which is
 * the one place the prefix is written down (`utils/api.ts`).
 */
export function buildReportQuery(
  portfolioId: number,
  window: ReportWindow,
  strategy: string,
  thresholdDays: number,
  kinds: readonly ReportRowKind[],
): string {
  const qs = new URLSearchParams();
  if (window.from) qs.set('from', window.from);
  if (window.to) qs.set('to', window.to);
  qs.set('strategy', strategy);
  qs.set('threshold_days', String(thresholdDays));
  qs.set('kinds', kinds.join(','));
  return `/portfolios/${portfolioId}/tax-summary?${qs.toString()}`;
}

/**
 * The kinds the tab asks for when the user has not chosen: the realized pair. An open lot is
 * not a closed position, so it is opt-in — `OPEN_LOT_KINDS` is what the toggle adds.
 */
export const REALIZED_KINDS = ['SOLD_LOT', 'UNMATCHED'] as const;
export const ALL_KINDS = ['SOLD_LOT', 'OPEN_LOT', 'UNMATCHED'] as const;
