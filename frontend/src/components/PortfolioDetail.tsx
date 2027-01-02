import React, { useState, useRef } from 'react';
import { Plus, Trash2, ChevronDown, ChevronUp, Upload, RefreshCw, ArrowRightLeft } from 'lucide-react';
import { formatCurrency, formatPercent, formatQuantity, columnScale, moneyDigits } from '../utils/formatters';
import { 
  Portfolio, 
  TaxSummary, 
  Asset, 
  AssetTaxSummary,
  TaxLot,
  TransactionType, 
  AssetType
} from '../types';
import { isinProblem } from '../utils/isinValidator';
import { parseDecimal } from '../utils/csvValidator';
import { apiFetch } from '../utils/apiFetch';
import CsvImportModal from './CsvImportModal';
import { formatDate } from '../utils/dates';
import type { components } from '../types/api';

export interface CreateTxPayload {
  type: TransactionType;
  quantity: string;
  price: string;
  fee: string;
  date: string;
}

function detectCurrencyFromSymbol(symbol: string): string {
  const s = symbol.toUpperCase();
  if (s.endsWith('.DE') || s.endsWith('.F') || s.endsWith('.FR')) return 'EUR';
  if (s.endsWith('.L')) return 'GBP';
  if (s.endsWith('.T')) return 'JPY';
  if (s.endsWith('.HK')) return 'HKD';
  if (s.endsWith('.SX') || s.endsWith('.SW')) return 'CHF';
  if (s.endsWith('.TO')) return 'CAD';
  if (s.endsWith('.AX')) return 'AUD';
  if (s.endsWith('.K')) return 'KRW';
  if (s.includes('USD') || s.includes('BTC') || s.includes('ETH')) return 'USD';
  return 'USD';
}

/**
 * The route's own schema, imported rather than restated: a local copy drifted from the
 * generated one as soon as the body changed shape (`asset_type` is required-and-nullable here
 * versus optional-and-nullable there), and the two answers the route gives are exactly what
 * this module has to tell apart — one listing (the three fields set, `candidates` empty) or
 * several (`symbol`, `name` and `asset_type` null and `candidates` listing them).
 */
type LookupResult = components['schemas']['AssetLookupResult'];

/**
 * What a lookup did, which is three things and not two. `not-found` is a fact about the ISIN
 * (the route answered `404`); `failed` is a fact about the request (a dropped connection, a
 * `5xx`, a body that does not parse) and says nothing about the ISIN. Reporting one as the
 * other sends the user hunting for a typo that is not there.
 */
type LookupOutcome =
  | { kind: 'found'; body: LookupResult }
  | { kind: 'not-found' }
  | { kind: 'failed' };

async function lookupIsin(isin: string): Promise<LookupOutcome> {
  try {
    const res = await apiFetch(`/api/assets/lookup?isin=${isin.toUpperCase()}`);
    if (res.status === 404) return { kind: 'not-found' };
    if (!res.ok) return { kind: 'failed' };
    return { kind: 'found', body: await res.json() };
  } catch {
    return { kind: 'failed' };
  }
}

interface PortfolioDetailProps {
  portfolio: Portfolio;
  taxSummary: TaxSummary;
  onAddAsset: (assetData: Partial<Asset>) => Promise<void>;
  onDeleteAsset: (assetId: number, symbol: string, transactionIds: number[]) => Promise<void>;
  onMoveAsset: (assetId: number) => void;
  onDeletePortfolio: () => Promise<void>;
  onFetchPortfolioData: () => Promise<void>;
  onAddTransaction: (assetId: number, txData: CreateTxPayload) => Promise<void>;
  strategy: string;
  setStrategy: (strategy: string) => void;
  thresholdDays: number;
  setThresholdDays: (days: number) => void;
}

export default function PortfolioDetail({ 
  portfolio, 
  taxSummary, 
  onAddAsset, 
  onDeleteAsset,
  onMoveAsset,
  onDeletePortfolio,
  onFetchPortfolioData, 
  onAddTransaction, 
  strategy, 
  setStrategy, 
  thresholdDays, 
  setThresholdDays
}: PortfolioDetailProps) {
  const [expandedAsset, setExpandedAsset] = useState<string | null>(null);
  const [showAssetModal, setShowAssetModal] = useState(false);
  const [showTxModal, setShowTxModal] = useState(false);
  const [showDeleteConfirm, setShowDeleteConfirm] = useState(false);
    const [showImportModal, setShowImportModal] = useState(false);
  const [txError, setTxError] = useState<string | null>(null);
  
  // Forms State
  const [assetForm, setAssetForm] = useState<Partial<Asset>>({ symbol: '', name: '', asset_type: 'STOCK', sector: '', currency: 'USD', isin: '' });
  const [txForm, setTxForm] = useState({ asset_id: '', type: 'BUY' as TransactionType, quantity: '', price: '', fee: '0.0', date: new Date().toISOString().slice(0, 16) });
  const [lookupError, setLookupError] = useState<string | null>(null);
  const [isLookingUp, setIsLookingUp] = useState(false);
  const [syncingSplits, setSyncingSplits] = useState(false);
  const [splitSyncMsg, setSplitSyncMsg] = useState<string | null>(null);

  // Split sync used to happen as a side effect of loading the portfolio. It is an
  // explicit POST now, so the outcome has to be said out loud: "no new splits" and
  // "the provider was unreachable" look identical if you do not say which happened.
  const syncSplits = async () => {
    setSyncingSplits(true);
    setSplitSyncMsg(null);
    try {
      const res = await apiFetch(`/api/portfolios/${portfolio.id}/sync-splits`, { method: 'POST' });
      const body = await res.json().catch(() => ({} as Record<string, unknown>));
      if (!res.ok) {
        setSplitSyncMsg(typeof body.error === 'string' ? body.error : `Split sync failed (${res.status})`);
        return;
      }
      const inserted = Number(body.splits_inserted ?? 0);
      const failed = Array.isArray(body.failures) ? body.failures.length : 0;
      const tail = failed ? ` ${failed} asset(s) could not be synced.` : '';
      setSplitSyncMsg(
        inserted > 0
          ? `Recorded ${inserted} split${inserted === 1 ? '' : 's'}.${tail}`
          : `No new splits.${tail}`
      );
      // A new split changes cost basis everywhere on the page, so re-read rather than
      // patching the figures in place.
      if (inserted > 0) await onFetchPortfolioData();
    } catch {
      setSplitSyncMsg('Split sync failed: network error');
    } finally {
      setSyncingSplits(false);
    }
  };
  const lastLookedUpIsin = useRef('');
  
  const handleAssetSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!assetForm.symbol || !assetForm.name) return;
    await onAddAsset(assetForm);
    setAssetForm({ symbol: '', name: '', asset_type: 'STOCK', sector: '', currency: 'USD', isin: '' });
    setLookupError(null);
    lastLookedUpIsin.current = '';
    setShowAssetModal(false);
  };

  const handleIsinLookup = async (isin: string) => {
    const upper = isin.toUpperCase();
    const problem = isinProblem(upper);
    if (problem === 'shape') {
      setLookupError('ISIN must be 12 alphanumeric characters');
      return;
    }
    if (problem === 'checkDigit') {
      // Named separately because the API refuses this too — `is_valid_isin` answers a
      // wrong digit with a bare 400, which without this branch surfaces as
      // "ISIN not found" after a round trip to providers that cannot resolve it
      // either. The digit is computed locally, so the user learns which character is
      // wrong without leaving the form.
      setLookupError('ISIN check digit is invalid — one character is mistyped');
      return;
    }
    if (lastLookedUpIsin.current === upper) return;
    lastLookedUpIsin.current = upper;
    setIsLookingUp(true);
    setLookupError(null);
    const outcome = await lookupIsin(upper);
    const body = outcome.kind === 'found' ? outcome.body : null;
    const symbol = body?.symbol ?? null;
    // Tolerating an absent list costs one `??`: a frontend that shipped ahead of the backend
    // would otherwise throw on the very ISIN this change exists to answer.
    const candidates = body?.candidates ?? [];
    if (body && symbol) {
      const name = body.name ?? '';
      const assetType = (body.asset_type ?? 'STOCK') as AssetType;
      setAssetForm(prev => ({
        ...prev,
        symbol,
        name,
        asset_type: assetType,
        currency: portfolio.currency,
        isin: upper,
      }));
    } else {
      // Nothing was resolved for this ISIN, so no part of a previous lookup's listing may
      // survive it: submit is enabled by `symbol` and `name`, and `asset_type` is echoed into
      // tax summaries. A stale trio would save `IE00BK5BQT80` under `AAPL` as an `ETF` — a
      // wrong instrument, silently, which is the failure this change exists to remove. What
      // survives is `isin` (typing it triggered the lookup) and `currency` (the portfolio's,
      // which the user may also have chosen for themselves).
      setAssetForm(prev => ({ ...prev, symbol: '', name: '', asset_type: 'STOCK' }));
      if (candidates.length > 0) {
        // Several listings, and the API named them instead of picking one. Pre-filling any of
        // them would be a guess made here rather than by the API, so the form stays empty and
        // the message says why. A listing picker exists — `ListingPicker`, and the CSV
        // importer uses it — but this form does not carry one, so here the symbol has to be
        // typed in after reading the list.
        const shown = candidates.slice(0, 3).map(c => c.provider_symbol).join(', ');
        setLookupError(
          `This ISIN is listed ${candidates.length} times (${shown}${candidates.length > 3 ? ', …' : ''}) — a listing must be chosen, and this form has no listing picker: enter the symbol directly.`
        );
      } else if (outcome.kind === 'failed') {
        // A 5xx or a dropped connection, not a verdict on the ISIN.
        setLookupError('Lookup failed. You can enter the symbol directly.');
      } else {
        // `not-found`, and the one body this route cannot produce: `found` with neither a
        // symbol nor candidates. There is nothing to prefill either way.
        setLookupError('ISIN not found. You can enter a symbol directly.');
      }
    }
    setIsLookingUp(false);
  };

  const handleTxSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const isSplit = txForm.type === 'SPLIT';
    if (!txForm.asset_id) { setTxError('Select an asset'); return; }
    if (!txForm.quantity || !txForm.price) { setTxError('Quantity and price are required'); return; }

    // Money is canonicalized before it is sent, with the same function the CSV importer
    // uses. The API refuses a JSON number for these three fields (`strict_decimal_json`),
    // and it also refuses a decimal comma, an exponent, a leading `+` and more than twelve
    // fractional digits — so this form, which used to post the raw input of a text box,
    // turned a German-locale `1,5` or a pasted `1e3` into a 422 carrying serde's sentence.
    // Two write paths, one rule: `parseDecimal` is that rule.
    const canonical = (raw: string, what: string): string | null => {
      const value = parseDecimal(raw);
      if (value === null) {
        setTxError(`${what} must be a plain decimal such as 10 or 10.50 — got "${raw}"`);
      }
      return value;
    };
    const quantity = canonical(txForm.quantity, 'Quantity');
    if (quantity === null) return;
    const price = canonical(txForm.price, 'Price');
    if (price === null) return;
    const fee = canonical(isSplit ? '0' : txForm.fee || '0', 'Fee');
    if (fee === null) return;

    if (isSplit) {
      // `Number()` for the sign test only; the strings above are what get sent.
      if (!(Number(quantity) > 0) || !(Number(price) > 0)) {
        setTxError('Split ratio must be positive (shares after : shares before)');
        return;
      }
    }
    setTxError(null);
    const payload: CreateTxPayload = {
      type: txForm.type,
      quantity,
      price,
      fee,
      date: new Date(txForm.date).toISOString()
    };
    await onAddTransaction(Number(txForm.asset_id), payload);
    setTxForm({ asset_id: '', type: 'BUY', quantity: '', price: '', fee: '0.0', date: new Date().toISOString().slice(0, 16) });
    setTxError(null);
    setShowTxModal(false);
  };

  // Group assets for transaction modal dropdown
  const assets = portfolio.assets || [];
  const selectedTxAsset = assets.find(a => a.id === Number(txForm.asset_id));
  const txCurrency = selectedTxAsset?.currency || portfolio.currency || 'USD';

  // Figure-column scales for the holdings table, settled from every holding before any of
  // them prints. A column's scale is a property of the column, so it cannot be decided cell
  // by cell -- see `columnScale` in formatters.ts.
  const holdingCurrency = portfolio?.currency || 'USD';
  const holdings = taxSummary?.assets ?? [];
  const holdingMoney = (pick: (a: AssetTaxSummary) => number | null | undefined) =>
    moneyDigits(holdingCurrency, holdings.map(pick));
  const holdingsScale = columnScale(holdings.map((a) => a.current_shares));
  const avgCostDigits = holdingMoney((a) => a.average_cost);
  const priceDigits = holdingMoney((a) => a.current_price);
  const marketValueDigits = holdingMoney((a) => a.market_value);
  const realizedDigits = holdingMoney((a) => a.realized_pnl);
  const unrealizedDigits = holdingMoney((a) => a.unrealized_pnl);

  return (
    <div className="portfolio-detail-container">
      {/* Portfolio Info / Tax Selector */}
      <div className="glass-card" style={{ padding: '24px', marginBottom: '32px' }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '20px' }}>
          <div>
            <h2 style={{ fontSize: '1.5rem', marginBottom: '8px' }}>{portfolio.name}</h2>
            <p style={{ color: 'var(--text-secondary)' }}>{portfolio.description || 'No description provided.'}</p>
          </div>

          {/* Tax Strategy Selector */}
          <div className="tax-strategy-box">
            <div style={{ display: 'flex', flexDirection: 'column' }}>
              <label style={{ fontSize: '0.75rem', color: 'var(--text-secondary)', marginBottom: '4px', fontWeight: 600 }}>TAX ACCOUNTING METHOD</label>
              <select 
                // The visible label is not associated with this control, so a screen
                // reader announces the select with no name at all.
                aria-label="Tax accounting method"
                value={strategy} 
                onChange={(e) => setStrategy(e.target.value)} 
                className="form-control"
                style={{ background: 'transparent', border: 'none', padding: '0', cursor: 'pointer', fontWeight: 600, color: 'var(--color-primary)' }}
              >
                <option value="FIFO">FIFO (First-In, First-Out)</option>
                <option value="LIFO">LIFO (Last-In, First-Out)</option>
                <option value="HYBRID">HYBRID (Short-Term LIFO, Long-Term FIFO)</option>
              </select>
            </div>

            {strategy === 'HYBRID' && (
              <div style={{ display: 'flex', flexDirection: 'column', width: '80px', borderLeft: '1px solid var(--border-color)', paddingLeft: '16px' }}>
                <label style={{ fontSize: '0.75rem', color: 'var(--text-secondary)', marginBottom: '4px', fontWeight: 600 }}>THRESHOLD</label>
                <input 
                  type="number" 
                  value={thresholdDays} 
                  onChange={(e) => setThresholdDays(parseInt(e.target.value) || 30)} 
                  className="form-control"
                  style={{ background: 'transparent', border: 'none', padding: '0', fontWeight: 600, width: '100%' }}
                />
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Action Buttons Row */}
      <div className="detail-actions">
        <button onClick={() => setShowAssetModal(true)} className="btn btn-primary">
          <Plus size={16} /> Add Asset Symbol
        </button>
        {assets.length > 0 && (
          <button onClick={() => setShowTxModal(true)} className="btn btn-secondary">
            <Plus size={16} /> Log Transaction
          </button>
        )}
        <button onClick={() => setShowImportModal(true)} className="btn btn-primary">
          <Upload size={16} /> Import CSV
        </button>
        {assets.length > 0 && (
          <div style={{ display: 'flex', alignItems: 'center', gap: '10px', marginLeft: 'auto' }}>
            <span
              style={{
                fontSize: '0.75rem',
                color: portfolio.splits_last_synced_at ? 'var(--text-secondary)' : 'var(--color-warning)',
              }}
            >
              {portfolio.splits_last_synced_at
                ? `Splits last synced ${portfolio.splits_last_synced_at}`
                : 'Splits not yet synced for every asset'}
            </span>
            <button
              onClick={syncSplits}
              disabled={syncingSplits}
              className="btn btn-secondary"
              title="Look up stock splits for this portfolio's assets"
            >
              <RefreshCw size={16} style={syncingSplits ? { opacity: 0.6 } : undefined} />
              {syncingSplits ? ' Syncing…' : ' Sync splits'}
            </button>
            {splitSyncMsg && (
              <span style={{ fontSize: '0.75rem', color: 'var(--text-secondary)' }} role="status">
                {splitSyncMsg}
              </span>
            )}
          </div>
        )}
        {assets.length === 0 && (
          <>
            <button onClick={() => setShowDeleteConfirm(true)} className="btn btn-secondary" style={{ marginLeft: 'auto', color: 'var(--color-danger)', borderColor: 'var(--color-danger)' }}>
              <Trash2 size={16} /> Delete Portfolio
            </button>
            {showDeleteConfirm && (
              <div style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0, background: 'rgba(0,0,0,0.6)', backdropFilter: 'blur(4px)', display: 'flex', justifyContent: 'center', alignItems: 'center', zIndex: 100 }}>
                <div className="glass-card modal-card" style={{ width: '450px', background: '#121929' }}>
                  <h3 style={{ marginBottom: '12px', color: 'var(--color-danger)' }}>Delete Portfolio</h3>
                  <p style={{ color: 'var(--text-secondary)', marginBottom: '24px' }}>Are you sure you want to delete this portfolio? This action cannot be undone.</p>
                  <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '12px' }}>
                    <button onClick={() => setShowDeleteConfirm(false)} className="btn btn-secondary">Cancel</button>
                    <button onClick={() => { setShowDeleteConfirm(false); onDeletePortfolio(); }} className="btn btn-primary" style={{ background: 'var(--color-danger)', borderColor: 'var(--color-danger)' }}>Delete</button>
                  </div>
                </div>
              </div>
            )}
          </>
        )}
      </div>

      {/* Assets Table */}
      <div className="glass-card" style={{ padding: '24px', overflowX: 'auto' }}>
        <h3 style={{ marginBottom: '20px' }}>Holdings Breakdown</h3>
        {taxSummary.assets.length === 0 ? (
          <p style={{ color: 'var(--text-secondary)', textAlign: 'center', padding: '24px 0' }}>No assets registered yet. Click "Add Asset Symbol" to begin.</p>
        ) : (
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: '40px' }}></th>
                <th>Asset / Symbol</th>
                <th>Type</th>
                <th className="num">Holdings</th>
                <th className="num">Avg. Cost</th>
                <th className="num">Price</th>
                <th className="num">Market Value</th>
                <th className="num">Realized P&L</th>
                <th className="num">Unrealized P&L</th>
                <th className="num">Latent ROI</th>
                <th style={{ width: '60px' }}>Actions</th>
              </tr>
            </thead>
            <tbody>
              {taxSummary.assets.map((a) => {
                const isExpanded = expandedAsset === a.symbol;
                const assetModel = assets.find(am => am.symbol === a.symbol);
                const displayCurrency = portfolio?.currency || 'USD';
                // The lots table is one per asset, so its columns are that asset's lots and
                // its scales are computed here, for the same reason every other table
                // computes them: a column's scale comes from all of its rows.
                const lots = a.tax_lots ?? [];
                const lotMoney = (pick: (l: TaxLot) => number) => moneyDigits(displayCurrency, lots.map(pick));
                const lotBuyPriceDigits = lotMoney((l) => l.buy_price);
                const lotLatentDigits = lotMoney((l) => l.latent_gain_loss);
                const lotRemainingScale = columnScale(lots.map((l) => l.remaining_qty));
                const lotOriginalScale = columnScale(lots.map((l) => l.original_qty));
                return (
                  <React.Fragment key={a.symbol}>
                    <tr>
                      <td>
                        <button 
                          onClick={() => setExpandedAsset(isExpanded ? null : a.symbol)}
                          style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-secondary)' }}
                        >
                          {isExpanded ? <ChevronUp size={16} /> : <ChevronDown size={16} />}
                        </button>
                      </td>
                      <td>
                        <div style={{ fontWeight: 600 }}>{a.symbol}</div>
                        <div style={{ fontSize: '0.75rem', color: 'var(--text-secondary)' }}>{assetModel?.name || ''}</div>
                      </td>
                      <td>
                        <span className={`badge badge-${a.asset_type.toLowerCase() === 'crypto' ? 'crypto' : a.asset_type.toLowerCase() === 'etf' ? 'etf' : 'stock'}`}>
                          {a.asset_type}
                        </span>
                      </td>
                      <td className="num">{formatQuantity(a.current_shares, holdingsScale)}</td>
                      <td className="num">{formatCurrency(a.average_cost, displayCurrency, avgCostDigits)}</td>
                      <td className="num">{formatCurrency(a.current_price, displayCurrency, priceDigits)}</td>
                      <td className="num" style={{ fontWeight: 600 }}>{formatCurrency(a.market_value, displayCurrency, marketValueDigits)}</td>
                      <td className="num" style={{ color: a.realized_pnl >= 0 ? 'var(--color-success)' : 'var(--color-danger)' }}>
                        {formatCurrency(a.realized_pnl, displayCurrency, realizedDigits)}
                      </td>
                      <td className="num" style={{ color: a.unrealized_pnl >= 0 ? 'var(--color-success)' : 'var(--color-danger)' }}>
                        {formatCurrency(a.unrealized_pnl, displayCurrency, unrealizedDigits)}
                      </td>
                      <td className="num" style={{ fontWeight: 600, color: a.unrealized_roi >= 0 ? 'var(--color-success)' : 'var(--color-danger)' }}>
                        {formatPercent(a.unrealized_roi)}
                      </td>
                      <td>
                        {assetModel && (
                          <div style={{ display: 'flex', gap: '8px' }}>
                            <button
                              type="button"
                              title="Move Asset"
                              aria-label={`Move ${assetModel.symbol} to another portfolio`}
                              onClick={() => onMoveAsset(assetModel.id)}
                              style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-primary)' }}
                            >
                              <ArrowRightLeft size={16} />
                            </button>
                            <button
                              onClick={() => onDeleteAsset(
                                assetModel.id,
                                assetModel.symbol,
                                // The rows the human is about to authorize, taken from what this
                                // row is actually showing. The server re-checks the set and refuses
                                // if it has moved, so a stale list here costs a retry, not a
                                // surprise deletion.
                                (assetModel.transactions ?? []).map(t => t.id),
                              )}
                              style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-muted)' }}
                              title="Delete Asset"
                            >
                              <Trash2 size={16} />
                            </button>
                          </div>
                        )}
                      </td>
                    </tr>

                    {/* Expanded Tax Lots Row */}
                    {isExpanded && (
                      <tr>
                        <td colSpan={11} style={{ padding: '0 16px 24px 56px', background: 'rgba(255,255,255,0.01)' }}>
                          <div style={{ padding: '16px', background: 'rgba(10, 15, 28, 0.5)', borderRadius: '12px', border: '1px solid var(--border-color)' }}>
                            <h4 style={{ fontSize: '0.875rem', marginBottom: '12px', color: 'var(--color-primary)' }}>Tax Lots (Unrealized Profit Details)</h4>
                            {a.tax_lots.length === 0 ? (
                              <p style={{ fontSize: '0.875rem', color: 'var(--text-muted)' }}>No open tax lots for this asset (fully sold or no transactions).</p>
                            ) : (
                              <table className="data-table" style={{ fontSize: '0.875rem' }}>
                                <thead>
                                  <tr>
                                    <th>Buy Date</th>
                                    <th className="num">Buy Price</th>
                                    <th className="num">Remaining Qty</th>
                                    <th className="num">Original Qty</th>
                                    <th className="num">Latent Profit/Loss</th>
                                    <th className="num">Latent ROI</th>
                                  </tr>
                                </thead>
                                <tbody>
                                  {a.tax_lots.map((lot, index) => (
                                    <tr key={index}>
                                      <td>{formatDate(lot.buy_date)}</td>
                                      <td className="num">{formatCurrency(lot.buy_price, displayCurrency, lotBuyPriceDigits)}</td>
                                      <td className="num">{formatQuantity(lot.remaining_qty, lotRemainingScale)}</td>
                                      <td className="num">{formatQuantity(lot.original_qty, lotOriginalScale)}</td>
                                      <td className="num" style={{ color: lot.latent_gain_loss >= 0 ? 'var(--color-success)' : 'var(--color-danger)' }}>
                                        {formatCurrency(lot.latent_gain_loss, displayCurrency, lotLatentDigits)}
                                      </td>
                                      <td className="num" style={{ color: lot.latent_roi >= 0 ? 'var(--color-success)' : 'var(--color-danger)' }}>
                                        {formatPercent(lot.latent_roi)}
                                      </td>
                                    </tr>
                                  ))}
                                </tbody>
                              </table>
                            )}
                          </div>
                        </td>
                      </tr>
                    )}
                  </React.Fragment>
                );
              })}
            </tbody>
          </table>
        )}
      </div>

      {/* ADD ASSET MODAL */}
      {showAssetModal && (
        <div style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0, background: 'rgba(0,0,0,0.6)', backdropFilter: 'blur(4px)', display: 'flex', justifyContent: 'center', alignItems: 'center', zIndex: 100 }}>
          <div className="glass-card modal-card" style={{ width: '450px', background: '#121929' }}>
             <h3 style={{ marginBottom: '20px' }}>Register New Asset Symbol</h3>
             <form onSubmit={handleAssetSubmit}>
               <div className="form-group">
                 <label>ISIN (e.g. US0378331005)</label>
                 <input
                   type="text"
                   value={assetForm.isin || ''}
                   onChange={(e) => {
                      const val = e.target.value.toUpperCase();
                      setAssetForm(prev => ({ ...prev, isin: val }));
                      setLookupError(null);
                      if (val !== lastLookedUpIsin.current) {
                        lastLookedUpIsin.current = '';
                      }
                      if (val.length === 12) {
                        handleIsinLookup(val);
                      }
                    }}
                    onBlur={() => {
                      const val = assetForm.isin || '';
                      if (val.length === 12) {
                        handleIsinLookup(val);
                      }
                    }}
                   className="form-control"
                   placeholder="e.g. US0378331005"
                   maxLength={12}
                 />
                 {isLookingUp && <span style={{ fontSize: '0.75rem', color: 'var(--text-secondary)' }}>Looking up ISIN...</span>}
                 {lookupError && <span style={{ fontSize: '0.75rem', color: 'var(--color-danger)' }}>{lookupError}</span>}
               </div>
               <div className="form-group">
                 <label>Symbol (e.g. AAPL, BTC-USD, VOO)</label>
                 <input 
                   type="text" 
                   value={assetForm.symbol} 
                   onChange={(e) => {
                     const upper = e.target.value.toUpperCase();
                     const detected = detectCurrencyFromSymbol(upper);
                     setAssetForm(prev => ({ ...prev, symbol: upper, currency: detected }));
                   }}
                   className="form-control"
                   required 
                 />
               </div>
              <div className="form-group">
                <label>Name (e.g. Apple Inc., Bitcoin, Vanguard S&P 500)</label>
                <input 
                  type="text" 
                  value={assetForm.name} 
                  onChange={(e) => setAssetForm({ ...assetForm, name: e.target.value })} 
                  className="form-control"
                  required 
                />
              </div>
              <div className="form-group">
                <label>Asset Type</label>
                <select 
                  value={assetForm.asset_type} 
                   onChange={(e) => setAssetForm({ ...assetForm, asset_type: e.target.value as AssetType })} 

                  className="form-control"
                >
                  <option value="STOCK">Stock</option>
                  <option value="CRYPTO">Crypto</option>
                  <option value="ETF">ETF</option>
                  <option value="MUTUAL_FUND">Mutual Fund</option>
                </select>
              </div>
              <div className="form-group">
                <label>Currency</label>
                <select 
                  value={assetForm.currency} 
                  onChange={(e) => setAssetForm({ ...assetForm, currency: e.target.value })} 
                  className="form-control"
                >
                  <option value="USD">USD</option>
                  <option value="EUR">EUR</option>
                  <option value="GBP">GBP</option>
                  <option value="JPY">JPY</option>
                  <option value="BTC">BTC</option>
                  <option value="ETH">ETH</option>
                </select>
              </div>
              <div className="form-group">
                <label>Sector (Optional)</label>
                <input 
                  type="text" 
                  value={assetForm.sector} 
                  onChange={(e) => setAssetForm({ ...assetForm, sector: e.target.value })} 
                  className="form-control" 
                />
              </div>
              <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '12px', marginTop: '24px' }}>
                <button type="button" onClick={() => { setShowAssetModal(false); setAssetForm({ symbol: '', name: '', asset_type: 'STOCK' as AssetType, sector: '', currency: 'USD', isin: '' }); setLookupError(null); lastLookedUpIsin.current = ''; }} className="btn btn-secondary">Cancel</button>
                <button type="submit" className="btn btn-primary">Add Symbol</button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* LOG TRANSACTION MODAL */}
      {showImportModal && (
          <CsvImportModal
            portfolioId={portfolio.id}
            assets={portfolio.assets || []}
            onClose={() => setShowImportModal(false)}
            onImportComplete={onFetchPortfolioData}
          />
        )}
        {showTxModal && (
        <div style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0, background: 'rgba(0,0,0,0.6)', backdropFilter: 'blur(4px)', display: 'flex', justifyContent: 'center', alignItems: 'center', zIndex: 100 }}>
          <div className="glass-card modal-card" style={{ width: '450px', background: '#121929' }}>
            <h3 style={{ marginBottom: '20px' }}>Log Buy/Sell/Split Transaction</h3>
            <form onSubmit={handleTxSubmit}>
              <div className="form-group">
                <label>Select Asset</label>
                <select 
                  value={txForm.asset_id} 
                  onChange={(e) => setTxForm({ ...txForm, asset_id: e.target.value })} 
                  className="form-control"
                  required
                >
                  <option value="">-- Choose Asset --</option>
                  {assets.map(a => (
                    <option key={a.id} value={a.id}>{a.symbol} ({a.name})</option>
                  ))}
                </select>
              </div>
              <div className="form-group">
                <label>Transaction Type</label>
                <select 
                  value={txForm.type} 
                  onChange={(e) => setTxForm({ ...txForm, type: e.target.value as TransactionType })} 
                  className="form-control"
                >
                  <option value="BUY">BUY</option>
                  <option value="SELL">SELL</option>
                  <option value="SPLIT">SPLIT</option>
                </select>
              </div>
              {txForm.type === 'SPLIT' ? (
                <div className="form-group">
                  <label>Split Ratio (Shares after : Shares before)</label>
                  <div className="modal-form-grid">
                    <div className="form-group">
                      <label>Shares After</label>
                      <input 
                        type="number" 
                        step="any" 
                        min="0"
                        value={txForm.quantity} 
                        onChange={(e) => setTxForm({ ...txForm, quantity: e.target.value })} 
                        className="form-control"
                        required 
                      />
                    </div>
                    <div className="form-group">
                      <label>Shares Before</label>
                      <input 
                        type="number" 
                        step="any" 
                        min="0"
                        value={txForm.price} 
                        onChange={(e) => setTxForm({ ...txForm, price: e.target.value })} 
                        className="form-control"
                        required 
                      />
                    </div>
                  </div>
                  <p style={{ fontSize: '0.75rem', color: 'var(--text-secondary)', marginTop: '8px' }}>
                    e.g. 2:1 forward split → 2 : 1; 1:10 reverse split → 1 : 10
                  </p>
                </div>
              ) : (
                <>
                  <div className="modal-form-grid">
                    <div className="form-group">
                      <label>Quantity</label>
                      <input 
                        type="number" 
                        step="any" 
                        value={txForm.quantity} 
                        onChange={(e) => setTxForm({ ...txForm, quantity: e.target.value })} 
                        className="form-control"
                        required 
                      />
                    </div>
                    <div className="form-group">
                      <label>Price ({txCurrency})</label>
                      <input 
                        type="number" 
                        step="any" 
                        value={txForm.price} 
                        onChange={(e) => setTxForm({ ...txForm, price: e.target.value })} 
                        className="form-control"
                        required 
                      />
                    </div>
                  </div>
                  <div className="form-group">
                    <label>Transaction Fee ({txCurrency})</label>
                    <input 
                      type="number" 
                      step="any" 
                      value={txForm.fee} 
                      onChange={(e) => setTxForm({ ...txForm, fee: e.target.value })} 
                      className="form-control" 
                    />
                  </div>
                </>
              )}
              <div className="form-group">
                <label>Date & Time</label>
                <input 
                  type="datetime-local" 
                  value={txForm.date} 
                  onChange={(e) => setTxForm({ ...txForm, date: e.target.value })} 
                  className="form-control"
                  required 
                />
              </div>
              {txError && (
                <div style={{ fontSize: '0.875rem', color: 'var(--color-danger)', marginTop: '8px' }}>
                  {txError}
                </div>
              )}
              <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '12px', marginTop: '24px' }}>
                <button type="button" onClick={() => setShowTxModal(false)} className="btn btn-secondary">Cancel</button>
                <button type="submit" className="btn btn-primary">Log Transaction</button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
