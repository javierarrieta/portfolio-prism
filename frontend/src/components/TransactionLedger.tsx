import { Trash2, TrendingUp } from 'lucide-react';
import type { Asset, Transaction } from '../types';
import { formatCurrency } from '../utils/formatters';
import { formatDateTime } from '../utils/dates';

interface Props {
  transactions: Transaction[];
  assets: Asset[];
  onDeleteTransaction: (txId: number) => Promise<void>;
  onSelectSell: (txId: number) => void;
}

export default function TransactionLedger({ transactions, assets, onDeleteTransaction, onSelectSell }: Props) {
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
              <th>Action</th>
            </tr>
          </thead>
          <tbody>
            {transactions.map((tx) => {
              const asset = assets.find(a => a.id === tx.asset_id);
              const isSplit = tx.type === 'SPLIT';
              const isSell = tx.type === 'SELL';
              const cost = tx.quantity * tx.price;
              const total = isSplit ? null : (tx.type === 'BUY' ? (cost + tx.fee) : (cost - tx.fee));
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
                  <td className="num">{isSplit ? `${tx.quantity} : ${tx.price}` : tx.quantity.toLocaleString(undefined, { maximumFractionDigits: 6 })}</td>
                  <td className="num">{isSplit ? '—' : formatCurrency(tx.price, asset?.currency || 'USD')}</td>
                  <td className="num">{isSplit ? '—' : formatCurrency(tx.fee, asset?.currency || 'USD')}</td>
                  <td className="num" style={{ fontWeight: 600 }}>{isSplit ? '—' : formatCurrency(total as number, asset?.currency || 'USD')}</td>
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
