import { useEffect, useRef, useState } from 'react';
import { AlertTriangle, Download, Info, Loader2, X } from 'lucide-react';
import { formatCurrency, formatPercent, formatQuantity, columnScale, moneyDigits } from '../utils/formatters';
import { normalizeSellPnl } from '../utils/decimal';
import { sellPnlFilename, sellPnlToCsv } from '../utils/sellPnlCsv';
import { downloadCsv } from '../utils/download';
import { apiFetch, API_BASE } from '../utils/apiFetch';
import type { SellPnlBreakdown, LotMatch } from '../types';
import { formatDate, formatDateTime } from '../utils/dates';

interface Props {
  transactionId: number;
  strategy: string;
  thresholdDays: number;
  onClose: () => void;
}

const pnlColor = (v: number) => (v >= 0 ? 'var(--color-success)' : 'var(--color-danger)');
// `formatQuantity`, not `toLocaleString(undefined, …)`: an inherited locale prints `1.234,5`
// for a German reader and `1,234.5` here, on a figure the same user reconciles against the
// CSV. `formatters.ts` states the reason; this file had drifted from it.
// A request that neither resolves nor fails would otherwise leave the spinner up
// forever, with the retry button unreachable behind it. Exported so the test cannot
// drift from the value it is meant to pin.
export const REQUEST_TIMEOUT_MS = 15_000;

// A 404 means the sell is gone -- deleted in another tab, or the id is stale.
// Retrying cannot fix that, so it gets its own state instead of a Retry button
// that would fail again forever.
type Failure = 'retryable' | 'gone';

const FOCUSABLE = 'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])';

export default function SellPnlModal({ transactionId, strategy, thresholdDays, onClose }: Props) {
  const [data, setData] = useState<SellPnlBreakdown | null>(null);
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState<Failure | null>(null);
  const [retryKey, setRetryKey] = useState(0);
  const cardRef = useRef<HTMLDivElement>(null);

  // Escape is the only way out for a keyboard user who cannot reach the X, and the
  // backdrop is a mouse affordance.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') onClose(); };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  // Land focus inside the dialog so screen readers start there. This does not trap
  // Tab -- see the effect below.
  useEffect(() => {
    cardRef.current?.focus();
  }, []);

  // aria-modal="true" asserts to assistive tech that the rest of the page is inert,
  // but the browser still Tabs a sighted keyboard user straight into the page behind
  // the overlay. Without this the attribute is a claim the component does not keep.
  // Deliberately local to this modal: the five other modals in the app declare no
  // dialog semantics at all, so there is nothing here to share or generalise.
  useEffect(() => {
    const node = cardRef.current;
    if (!node) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Tab') return;
      const items = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE))
        .filter((el) => !el.hasAttribute('disabled'));
      if (items.length === 0) {
        e.preventDefault();
        node.focus();
        return;
      }
      const first = items[0];
      const last = items[items.length - 1];
      const active = document.activeElement;
      // The dialog itself holds focus on open, so Shift+Tab from it wraps to the end.
      if (e.shiftKey && (active === first || active === node)) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && active === last) {
        e.preventDefault();
        first.focus();
      }
    };
    node.addEventListener('keydown', onKey);
    return () => node.removeEventListener('keydown', onKey);
  }, []);

  // Keyed on strategy and threshold so the modal refetches when the Holdings tab
  // changes the matching method -- that is the point, not an accident to prune.
  // No setState in the effect body itself: react-hooks/set-state-in-effect rejects a
  // synchronous reset there, and the retry handler below does that reset instead.
  useEffect(() => {
    let cancelled = false;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), REQUEST_TIMEOUT_MS);
    apiFetch(`${API_BASE}/transactions/${transactionId}/pnl?strategy=${strategy}&threshold_days=${thresholdDays}`, { signal: controller.signal })
      .then((r) => {
        if (!r.ok) throw new Error(r.status === 404 ? 'gone' : `sell pnl request failed: ${r.status}`);
        return r.json();
      })
      .then((json) => {
        if (cancelled) return;
        clearTimeout(timer);
        setData(normalizeSellPnl(json));
        setLoading(false);
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        clearTimeout(timer);
        // An abort or a network failure stays retryable; only a server 404 is a dead end.
        setFailure(err instanceof Error && err.message === 'gone' ? 'gone' : 'retryable');
        setLoading(false);
      });
    return () => {
      cancelled = true;
      clearTimeout(timer);
      controller.abort();
    };
  }, [transactionId, strategy, thresholdDays, retryKey]);

  const retry = () => {
    setFailure(null);
    setLoading(true);
    setRetryKey((k) => k + 1);
  };

  const isHybrid = data?.strategy === 'HYBRID';
  const muted = { color: 'var(--text-muted)' };

  // Settled from every matched lot before any of them prints: a figure column's scale is a
  // property of the column, so it cannot be decided cell by cell. See `columnScale`.
  const lots = data?.matches ?? [];
  const lotQtyScale = columnScale(lots.flatMap((m) => [m.matched_qty, m.lot_qty_before_match]));
  // The header and unmatched banner are prose, not a table column, but they show the same
  // quantities and must not fall back to formatQuantity's 6-decimal default: a one-satoshi
  // sale would read "0 sold" and "0 of 0 units" while the lot rows below show the figure.
  const summaryQtyScale = columnScale([
    data?.sold_qty, data?.matched_qty, data?.unmatched_qty,
    ...lots.flatMap((m) => [m.matched_qty, m.lot_qty_before_match]),
  ]);
  const lotMoney = (pick: (m: LotMatch) => number) => moneyDigits(data?.currency, lots.map(pick));
  const buyPriceDigits = lotMoney((m) => m.buy_price);
  const costDigits = lotMoney((m) => m.cost_basis);
  const proceedsDigits = lotMoney((m) => m.proceeds);
  const pnlDigits = lotMoney((m) => m.pnl);

  return (
    <div
      onClick={(e) => { if (e.target === e.currentTarget) onClose(); }}
      style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0, background: 'rgba(0,0,0,0.6)', backdropFilter: 'blur(4px)', display: 'flex', justifyContent: 'center', alignItems: 'center', zIndex: 100 }}
    >
      <div className="glass-card modal-card" data-testid="sell-pnl-dialog" role="dialog" aria-modal="true" aria-label="Sell realized P&L breakdown" tabIndex={-1} ref={cardRef} style={{ width: 'min(1040px, 94vw)', background: '#121929' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', flexWrap: 'wrap', gap: '12px', marginBottom: '16px' }}>
          {data ? (
            <div>
              <h3 style={{ marginBottom: '4px' }}>Sell P&L — {data.symbol}</h3>
              <div style={{ ...muted, fontSize: '13px' }}>
                {formatDateTime(data.sell_date)} · {formatQuantity(data.sold_qty, summaryQtyScale)} sold @ {formatCurrency(data.price, data.asset_currency)}
                {data.fee !== 0 && ` · fee ${formatCurrency(data.fee, data.asset_currency)}`}
                {` · proceeds ${formatCurrency(data.proceeds, data.currency)}`}
              </div>
              {data.asset_currency !== data.currency && (
                <div data-testid="as-entered-currency" style={{ ...muted, fontSize: '12px' }}>
                  price and fee as entered in {data.asset_currency}
                </div>
              )}
            </div>
          ) : (
            <h3 style={{ marginBottom: '4px' }}>Sell P&amp;L</h3>
          )}
          {/* Download precedes Close in DOM order on purpose. The focus trap below reads
              focusable elements in document order, so this makes Download the first control
              and leaves Close the last; putting it after Close would move the wrap point. */}
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexShrink: 0 }}>
            <button
              className="btn btn-secondary"
              aria-label="Download CSV"
              // Nothing to export until a payload exists, and a failed or vanished sell has
              // no numbers to take away -- offering the button there would export a lie.
              // `loading` does not cover a refetch triggered by the strategy/threshold props
              // (the fetch effect cannot setState there), so during that window this exports
              // the previous payload. It is unreachable today only because the modal's own
              // backdrop covers the strategy selector -- if that overlay ever goes away, the
              // guard needs `loading` plus an in-flight flag, not `loading` alone.
              disabled={loading || failure !== null || data === null}
              onClick={() => { if (data) downloadCsv(sellPnlFilename(data), sellPnlToCsv(data)); }}
              style={{ display: 'inline-flex', alignItems: 'center', gap: '6px', whiteSpace: 'nowrap' }}
            >
              <Download size={14} /> Download CSV
            </button>
            <button aria-label="Close" onClick={onClose} style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-muted)' }}>
              <X size={18} />
            </button>
          </div>
        </div>

        {loading && (
          <div style={{ display: 'flex', alignItems: 'center', gap: '10px', color: 'var(--text-secondary)', padding: '24px 0' }}>
            <Loader2 size={18} className="animate-spin" /> Loading realized P&amp;L...
          </div>
        )}

        {failure === 'retryable' && !loading && (
          <div data-testid="modal-error" style={{ padding: '16px', border: '1px solid var(--color-danger)', borderRadius: '8px' }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', color: 'var(--color-danger)', marginBottom: '12px' }}>
              <AlertTriangle size={16} /> Could not load the realized P&amp;L breakdown.
            </div>
            <button className="btn btn-secondary" onClick={retry}>Retry</button>
          </div>
        )}

        {failure === 'gone' && !loading && (
          <div data-testid="modal-gone" style={{ padding: '16px', border: '1px solid var(--color-danger)', borderRadius: '8px' }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: '8px', color: 'var(--color-danger)' }}>
              <AlertTriangle size={16} /> That sell is no longer in this portfolio, so there is no breakdown to show.
            </div>
          </div>
        )}

        {data && !loading && !failure && (
          <>
            <div style={{ display: 'flex', alignItems: 'baseline', gap: '16px', marginBottom: '16px', flexWrap: 'wrap' }}>
              <div style={{ fontSize: '24px', fontWeight: 700, color: pnlColor(data.realized_pnl) }}>
                {formatCurrency(data.realized_pnl, data.currency)}
              </div>
              <span data-testid="roi" style={{ color: 'var(--text-secondary)' }}>
                {data.roi === null ? '—' : formatPercent(data.roi)}
              </span>
              <span data-testid="strategy-note" style={{ ...muted, fontSize: '13px' }}>
                {`realized · ${data.strategy}`}{isHybrid ? ` (threshold ${data.threshold_days}d)` : ''}
              </span>
            </div>

            {data.unmatched_qty > 0 && (
              <div data-testid="unmatched-banner" style={{ display: 'flex', gap: '8px', padding: '12px 16px', marginBottom: '16px', border: '1px solid var(--color-warning)', borderRadius: '8px', color: 'var(--color-warning)', fontSize: '13px' }}>
                <AlertTriangle size={16} style={{ flexShrink: 0 }} />
                <span>
                  {formatQuantity(data.unmatched_qty, summaryQtyScale)} of {formatQuantity(data.sold_qty, summaryQtyScale)} units had no buy lot on or before this date. Neither their cost basis nor their proceeds are included in this figure.
                </span>
              </div>
            )}

            {data.matches.length === 0 && (
              <div data-testid="no-lots-note" style={{ ...muted, padding: '12px 16px', marginBottom: '16px', border: '1px solid var(--border-color)', borderRadius: '8px', fontSize: '13px' }}>
                No buy lots were available to match on or before this date. Realized P&amp;L is {formatCurrency(data.realized_pnl, data.currency)} because nothing was matched.
              </div>
            )}

            {data.matches.length > 0 && (
              // The scroll lives here, on the table, not on the dialog. The card
              // sets overflowY for long lot lists, and CSS promotes a `visible`
              // overflow-x to `auto` whenever the other axis is not visible -- so
              // any table wider than the card would hand the whole dialog a
              // horizontal scrollbar. Containing the overflow here keeps that from
              // happening on viewports too narrow for the table to fit outright.
              <div className="data-table-container" style={{ margin: '0 0 16px' }}>
                <table className="data-table data-table--compact">
                  <thead>
                    <tr>
                      <th>Buy date</th>
                      <th className="num">Buy price</th>
                      <th className="num" style={{ whiteSpace: 'nowrap' }}>Qty from lot</th>
                      <th className="num">Cost basis</th>
                      <th className="num">Proceeds</th>
                      <th className="num">P&amp;L</th>
                      <th>Held</th>
                      {isHybrid && <th>Term</th>}
                    </tr>
                  </thead>
                  <tbody>
                    {/* Rendered in payload order: that is the engine's consumption order. */}
                    {data.matches.map((m) => (
                      <tr key={`${m.buy_transaction_id}-${m.buy_date}`}>
                        <td style={{ whiteSpace: 'nowrap' }}>{formatDate(m.buy_date)}</td>
                        <td className="num">{formatCurrency(m.buy_price, data.currency, buyPriceDigits)}</td>
                        <td className="num">{formatQuantity(m.matched_qty, lotQtyScale)}<span style={muted}> of {formatQuantity(m.lot_qty_before_match, lotQtyScale)}</span></td>
                        <td className="num">{formatCurrency(m.cost_basis, data.currency, costDigits)}</td>
                        <td className="num">{formatCurrency(m.proceeds, data.currency, proceedsDigits)}</td>
                        <td className="num" style={{ color: pnlColor(m.pnl) }}>{formatCurrency(m.pnl, data.currency, pnlDigits)}</td>
                        <td>{m.holding_days}d</td>
                        {isHybrid && <td>{m.term ?? '—'}</td>}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            <div style={{ ...muted, fontSize: '12px', display: 'flex', flexDirection: 'column', gap: '6px' }}>
              <span style={{ display: 'flex', gap: '6px' }}>
                <Info size={13} style={{ flexShrink: 0, marginTop: '2px' }} />
                Attribution follows the {data.strategy} method. A different method would consume different lots.
              </span>
              {data.split_applied && (
                <span data-testid="split-note" style={{ display: 'flex', gap: '6px' }}>
                  <Info size={13} style={{ flexShrink: 0, marginTop: '2px' }} />
                  Buy prices and unit costs are split-adjusted, not the prices as entered.
                </span>
              )}
              {data.fx_applied && (
                <span data-testid="fx-note" style={{ display: 'flex', gap: '6px' }}>
                  <Info size={13} style={{ flexShrink: 0, marginTop: '2px' }} />
                  Cost basis was converted at the {data.asset_currency}→{data.currency} rate recorded on or before each buy date; proceeds at the rate recorded on or before the sell date.
                </span>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}
