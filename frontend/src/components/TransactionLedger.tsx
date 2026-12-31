import { Trash2, TrendingUp } from 'lucide-react';
import type { Asset, Transaction } from '../types';
import { formatCurrency, formatQuantity, columnScale, moneyDigits } from '../utils/formatters';
import { formatDateTime } from '../utils/dates';

interface Props {
  transactions: Transaction[];
  assets: Asset[];
  onDeleteTransaction: (txId: number) => Promise<void>;
  onSelectSell: (txId: number) => void;
}

export default function TransactionLedger({ transactions, assets, onDeleteTransaction, onSelectSell }: Props) {
  // Built once, then measured, then printed. Two things come out of that: the figure columns
  // get a scale settled from all of their rows (see `columnScale`), and `total` exists in one
  // place instead of being recomputed where it is displayed.
  //
  // The scales are keyed by currency because this table's money is priced in each row's
  // *asset* currency, not one portfolio currency: a portfolio holding both USD and BTC
  // assets must not let a BTC lot's eight decimals decide how a USD fee prints.
  const rows = transactions.map((tx) => {
    const asset = assets.find(a => a.id === tx.asset_id);
    const isSplit = tx.type === 'SPLIT';
    const currency = asset?.currency || 'USD';
    const cost = tx.quantity * tx.price;
    return {
      tx,
      asset,
      isSplit,
      currency,
      price: isSplit ? null : tx.price,
      fee: isSplit ? null : tx.fee,
      total: isSplit ? null : (tx.type === 'BUY' ? cost + tx.fee : cost - tx.fee),
    };
  });
  const digitsByCurrency = (pick: (r: (typeof rows)[number]) => number | null) => {
    const grouped = new Map<string, (number | null)[]>();
    for (const r of rows) {
      const list = grouped.get(r.currency) ?? [];
      list.push(pick(r));
      grouped.set(r.currency, list);
    }
    return new Map([...grouped].map(([c, vs]) => [c, moneyDigits(c, vs)]));
  };
  const priceDigits = digitsByCurrency((r) => r.price);
  const feeDigits = digitsByCurrency((r) => r.fee);
  const totalDigits = digitsByCurrency((r) => r.total);
  // Unlike money, the Quantity column is one unit-count column across every asset, so it takes
  // one scale from all rows rather than a scale per currency. A high-precision crypto holding
  // therefore widens ordinary share counts in the same column; that is the intended
  // column-scale trade, and money stays keyed by currency above.
  const quantityScale = columnScale(rows.map((r) => r.tx.quantity));

  return (
    <div className="glass-card" style={{ padding: '24px' }}>
      <h3 style={{ marginBottom: '20px' }}>Transaction History</h3>
      {transactions.length === 0 ? (
        <p style={{ color: 'var(--text-secondary)', textAlign: 'center', padding: '24px 0' }}>No transactions logged. Go to the "Holdings & Tax lots" tab to log buy/sell transactions.</p>
      ) : (
        <div className="data-table-container" style={{ marginBottom: 0 }}>
          <table className="data-table">
          <thead>
            <tr>
              <th>Date & Time</th>
              <th>Asset Symbol</th>
              <th>Type</th>
              <th className="num">Quantity</th>
              <th className="num">Price</th>
              <th className="num">Fee</th>
              <th className="num">Total Cost/Proceeds</th>
              <th>Origin</th>
              <th>Action</th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ tx, asset, isSplit, currency, price, fee, total }) => {
              const isSell = tx.type === 'SELL';
              return (
                // The row click is a mouse convenience. The TrendingUp button below is
                // the keyboard and screen-reader affordance -- it is a real button with an
                // accessible name. A tabIndex on the <tr> would add a second tab stop for
                // the same action and give the row ambiguous table semantics, so it stays
                // deliberately un-focusable.
                <tr
                  key={tx.id}
                  onClick={isSell ? () => onSelectSell(tx.id) : undefined}
                  style={isSell ? { cursor: 'pointer' } : undefined}
                >
                  <td>{formatDateTime(tx.date)}</td>
                  <td style={{ fontWeight: 600 }}>{asset ? asset.symbol : 'Unknown'}</td>
                  <td>
                    <span style={{ color: isSplit ? 'var(--text-secondary)' : (tx.type === 'BUY' ? 'var(--color-success)' : 'var(--color-danger)'), fontWeight: 700 }}>
                      {tx.type}
                    </span>
                  </td>
                  <td className="num">{isSplit ? `${tx.quantity} : ${tx.price}` : formatQuantity(tx.quantity, quantityScale)}</td>
                  <td className="num">{isSplit ? '—' : formatCurrency(price, currency, priceDigits.get(currency))}</td>
                  <td className="num">{isSplit ? '—' : formatCurrency(fee, currency, feeDigits.get(currency))}</td>
                  <td className="num" style={{ fontWeight: 600 }}>{isSplit ? '—' : formatCurrency(total as number, currency, totalDigits.get(currency))}</td>
                  <td>{`${tx.provenance_portfolio_name} (#${tx.provenance_portfolio_id})`}</td>
                  <td>
                    {isSell && (
                      <button
                        aria-label={`View realized P&L for ${asset ? asset.symbol : 'this holding'}`}
                        title="View realized P&L"
                        onClick={(e) => { e.stopPropagation(); onSelectSell(tx.id); }}
                        style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--color-primary)', marginRight: '4px' }}
                      >
                        <TrendingUp size={16} />
                      </button>
                    )}
                    <button
                      title="Delete transaction"
                      onClick={(e) => { e.stopPropagation(); void onDeleteTransaction(tx.id); }}
                      style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-muted)' }}
                    >
                      <Trash2 size={16} />
                    </button>
                  </td>
                </tr>
              );
            })}
          </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
