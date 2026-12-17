import { useEffect, useState } from 'react';
import { apiFetch, API_BASE } from '../utils/apiFetch';
import { CheckCircle2, Inbox, ShieldCheck, XCircle } from 'lucide-react';
import { formatDateTime } from '../utils/dates';

/**
 * What an agent has staged and a human has to decide about.
 *
 * This panel performs exactly one write: `staged -> approved`. It never creates, edits or
 * deletes a portfolio, an asset or a transaction, and that is the whole design rather than
 * a limitation of this component. The agent holds the token and the data; the human holds
 * the only credential that can turn a proposal into a row. If this panel also wrote
 * holdings, the approval would be one more form on the screen instead of the only thing on
 * it.
 *
 * Two rules the rendering follows, both because the alternative is a lie:
 *
 * **The preview is the server's document, and every field of it stays visible.** The backend
 * derives the preview from the proposal at staging time (`render_preview`), so the table below
 * renders stored bytes rather than re-deriving anything. Every stored field is either in a
 * column or named on screen: a table can drop a field silently in a way a `<pre>` never could,
 * so the field sets below are checked against the document and anything outside them is printed
 * by name without clicking anything. Their *values* are one click away under "Show the exact
 * stored payload", which is the honest limit of what "stays visible" means here.
 *
 * The rule here used to be "print the JSON as stored", on the grounds that a prettier rendering
 * is a document the human did not approve. That was honest and unreadable, and it had already
 * conceded the point: the preview is a **summary**, not the payload. It caps at 25 assets and
 * shows price and quantity *ranges* instead of rows, so nobody approving a large batch was ever
 * reading every row — the warning text says so out loud. A wall of JSON did not make the
 * approval better informed; it made the extremes harder to find. So: a table for reading, and
 * the exact bytes one click away under "Show the exact stored payload".
 *
 * **`expired` is a server verdict, not a clock reading.** `Date.now()` in a render is both
 * impure and a second authority: the backend decides liveness against its own clock, and a
 * browser whose clock is minutes off would offer to approve a batch the server will refuse.
 * So the field arrives on the row and this component only displays it.
 */

interface BatchRow {
  handle: string;
  status: string;
  created_at: string;
  expires_at: string;
  approved_at: string | null;
  applied_at: string | null;
  asset_count: number;
  transaction_count: number;
  /** Server-computed. See the panel comment: the browser's clock is not an authority here. */
  expired: boolean;
}

/** The detail response is the stored preview with three fields added by the route. Its
 * shape is the agent's choosing, so nothing here is typed beyond what the panel reads. */
type Preview = Record<string, unknown> & {
  status?: string;
  expires_at?: string;
  expired?: boolean;
};

const STATUS_LABEL: Record<string, string> = {
  staged: 'Waiting for you',
  approved: 'Approved',
  applied: 'Applied',
  discarded: 'Discarded',
};

function fmtTime(iso: string): string {
  return formatDateTime(iso);
}

/**
 * The fields `render_preview` writes, plus the three the route adds. Every one of them has a
 * column or a place in the summary line — a field listed here and rendered nowhere would be
 * dropped *and* exempt from the notice below, which is worse than an unknown field. Anything
 * outside these sets is named on screen rather than dropped; that is the whole guarantee the
 * panel makes about the preview, and a table can break it quietly in a way a `<pre>` could not.
 */
const KNOWN_TOP = new Set(['target', 'assets', 'totals', 'warnings', 'status', 'expires_at', 'expired']);
const KNOWN_ASSET = new Set([
  'symbol', 'name', 'isin', 'asset_type', 'currency', 'currency_assumed',
  'transactions', 'money', 'first_date', 'last_date',
]);

const text = (v: unknown): string | null =>
  typeof v === 'string' && v !== '' ? v : typeof v === 'number' ? String(v) : null;

/** The `money` sub-object of an asset or of `totals`. Absent or non-object is `{}`, never a
 * guess: the callers print `—` when it comes back empty. */
function moneyOf(holder: unknown): Record<string, unknown> {
  const m = (holder as Record<string, unknown> | null | undefined)?.money;
  return m && typeof m === 'object' && !Array.isArray(m) ? (m as Record<string, unknown>) : {};
}

/**
 * The asset entries the columns can render, and how many entries of `assets` they cannot.
 * `unreadable` exists because a table renders nothing at all for a shape it does not
 * understand: an `assets` that is not an array, or an entry that is not an object, would
 * simply be missing, and a missing row in an approval is the worst kind of missing row.
 */
function assetRows(v: unknown): { rows: Record<string, unknown>[]; unreadable: number } {
  if (v === undefined || v === null) return { rows: [], unreadable: 0 };
  if (!Array.isArray(v)) return { rows: [], unreadable: 1 };
  const rows = v.filter(
    (x) => x !== null && typeof x === 'object' && !Array.isArray(x),
  ) as Record<string, unknown>[];
  return { rows, unreadable: v.length - rows.length };
}

/** `transactions` is a count in the preview the backend writes today and was an array of rows
 * in an older one. Both are shown; neither is guessed at. */
function rowCount(a: Record<string, unknown>): string {
  const t = a.transactions;
  if (typeof t === 'number') return String(t);
  if (Array.isArray(t)) return String(t.length);
  return '—';
}

/**
 * Pad a payload decimal to two fraction digits -- and never truncate one.
 *
 * This preview shows the strings the broker sent, and that is its whole purpose: what is on
 * screen is what the batch will store. So the ragged `1.5` beside `91.00` cannot be fixed by
 * rounding -- only by padding -- and a value carrying more precision than two digits
 * (`82.3456`) keeps every one of them.
 *
 * Done on the string rather than through a number, because `f64` in a money path is exactly
 * what `TransactionCreate` keeps `strict_decimal_json` out for (`schemas.rs:18-24`). And
 * anything that is not a plain decimal -- an em dash, a ticker, a scientific-notation
 * payload -- comes back untouched: a preview that cannot parse a value still has to show it.
 */
function padTwo(raw: string | null): string | null {
  if (raw === null) return null;
  const m = /^(-?\d+)(?:\.(\d+))?$/.exec(raw.trim());
  if (!m) return raw;
  const frac = m[2] ?? '';
  return `${m[1]}.${(frac + '00').slice(0, Math.max(2, frac.length))}`;
}

function range(money: unknown, lo: string, hi: string): string {
  const m = (money ?? {}) as Record<string, unknown>;
  const a = padTwo(text(m[lo]));
  const b = padTwo(text(m[hi]));
  if (a && b) return a === b ? a : `${a} – ${b}`;
  return a ?? b ?? '—';
}

function targetLine(target: unknown): string {
  if (target && typeof target === 'object') {
    const t = target as Record<string, unknown>;
    if (t.kind === 'new') return `New portfolio “${text(t.name) ?? '?'}” in ${text(t.base_currency) ?? '?'}`;
    if (t.kind === 'existing') return `Existing portfolio #${text(t.portfolio_id) ?? '?'}`;
  }
  // An unrecognised target shape is shown as stored rather than summarised into nothing.
  return `Target as stored: ${JSON.stringify(target ?? null)}`;
}

function totalsLine(totals: unknown): string {
  const t = (totals ?? {}) as Record<string, unknown>;
  const money = moneyOf(t);
  return [
    typeof t.assets === 'number' ? `${t.assets} asset${t.assets === 1 ? '' : 's'}` : null,
    typeof t.transactions === 'number'
      ? `${t.transactions} transaction${t.transactions === 1 ? '' : 's'}`
      : null,
    `price ${range(money, 'price_min', 'price_max')}`,
    `quantity ${range(money, 'quantity_min', 'quantity_max')}`,
    `max fee ${padTwo(text(money.fee_max)) ?? '—'}`,
  ]
    .filter(Boolean)
    .join(' · ');
}


export default function StagedBatchesPanel() {
  // `null` means "not loaded yet", which is a different state from "loaded and empty" and
  // has to stay distinguishable: an empty list is a fact about the user, a null is a fact
  // about the request.
  const [batches, setBatches] = useState<BatchRow[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  // Reads and renders are separated on purpose. This returns a result and touches no state,
  // so every `setState` lands inside a `.then` at a call site — which is what the purity
  // rule asks for, and the honest shape: a request in flight has not decided anything yet.
  // The previous version called a `load()` that set state itself, and the linter correctly
  // refused it.
  const fetchBatches = async (): Promise<
    { ok: true; rows: BatchRow[] } | { ok: false; why: string }
  > => {
    try {
      const res = await apiFetch(`${API_BASE}/staged-batches`);
      if (!res.ok) {
        return { ok: false, why: `Could not load staged batches (HTTP ${res.status}).` };
      }
      return { ok: true, rows: (await res.json()) as BatchRow[] };
    } catch {
      return { ok: false, why: 'Could not reach the server.' };
    }
  };

  const load = () => {
    fetchBatches().then((r) => {
      if (r.ok) {
        setBatches(r.rows);
        setLoadError(null);
      } else {
        setLoadError(r.why);
      }
    });
  };

  useEffect(() => {
    let cancelled = false;
    // The `cancelled` flag is the part the linter cannot write for us: a slow response must
    // not land on a component that has already moved on.
    fetchBatches().then((r) => {
      if (cancelled) return;
      if (r.ok) {
        setBatches(r.rows);
        setLoadError(null);
      } else {
        setLoadError(r.why);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const open = async (handle: string) => {
    setSelected(handle);
    setPreview(null);
    setPreviewError(null);
    try {
      const res = await apiFetch(`${API_BASE}/staged-batches/${handle}`);
      if (!res.ok) {
        setPreviewError(`Could not load this batch (HTTP ${res.status}).`);
        return;
      }
      setPreview((await res.json()) as Preview);
    } catch {
      setPreviewError('Could not reach the server.');
    }
  };

  const approve = async (handle: string) => {
    if (!window.confirm('Approve this batch? An agent will be able to write these rows.')) {
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const res = await apiFetch(`${API_BASE}/staged-batches/${handle}/approve`, {
        method: 'POST',
      });
      const body = await res.json().catch(() => ({}));
      if (res.ok) {
        setNotice('Approved. An agent can now apply this batch.');
      } else if (res.status === 409) {
        // Prefer the server's own sentence. It knows the reason and the panel does not: an
        // expired batch is still `staged`, and "someone else acted on it first" would be a
        // fabrication about a batch that nobody touched — the clock ran out. The composed
        // fallback is only for a server old enough not to send `detail`.
        const detail = typeof body.detail === 'string' ? body.detail : null;
        setNotice(
          detail
            ? `Not approved — ${detail}`
            : `Not approved — the batch is '${
                typeof body.current_status === 'string' ? body.current_status : 'unknown'
              }'. Someone else acted on it first.`,
        );
      } else {
        setNotice(`Not approved (HTTP ${res.status}).`);
      }
      await load();
    } finally {
      setBusy(false);
    }
  };

  // Computed here rather than in JSX so the "nothing is hidden" rule is one expression that a
  // test can point at. One Set, not a list per asset: a field the backend adds arrives on every
  // asset, and naming it 25 times is noise that buries the one name that matters.
  const { rows: assets, unreadable: unreadableAssets } = assetRows(preview?.assets);
  const unknownFields = new Set<string>();
  if (preview) {
    for (const k of Object.keys(preview)) if (!KNOWN_TOP.has(k)) unknownFields.add(k);
    for (const a of assets) for (const k of Object.keys(a)) if (!KNOWN_ASSET.has(k)) unknownFields.add(k);
  }
  const anyAssumed = assets.some((a) => a.currency_assumed === true);

  return (
    <section className="glass-card" data-testid="staged-batches-panel" style={{ padding: '24px' }}>
      <h2>Agent staging area</h2>
      <p className="text-muted">
        An agent can propose rows, and proposing writes nothing. Nothing here becomes part of a
        portfolio until you approve it. This panel approves; it does not edit.
      </p>

      {loadError && <p className="error">{loadError}</p>}
      {notice && (
        <p className="text-muted" role="status" data-testid="staged-notice">
          {notice}
        </p>
      )}

      {batches === null ? (
        !loadError && <p className="text-muted">Loading…</p>
      ) : batches.length === 0 ? (
        <p className="text-muted" data-testid="staged-empty">
          <Inbox size={14} /> Nothing is waiting.
        </p>
      ) : (
        <div className="data-table-container" style={{ marginBottom: 0 }}>
          <table className="data-table">
          <thead>
            <tr>
              <th>Staged</th>
              <th>Status</th>
              <th className="num">Assets</th>
              <th className="num">Rows</th>
              <th>Expires</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {batches.map((b) => (
              <tr key={b.handle} data-testid={`staged-row-${b.handle}`}>
                <td>{fmtTime(b.created_at)}</td>
                <td>
                  {STATUS_LABEL[b.status] ?? b.status}
                  {b.status === 'staged' && b.expired && (
                    // Expired and still unapproved: the offer has lapsed, and saying so is
                    // the difference between a queue and a mystery.
                    <span className="error" data-testid="staged-expired">
                      {' '}
                      — expired
                    </span>
                  )}
                </td>
                <td className="num">{b.asset_count}</td>
                <td className="num">{b.transaction_count}</td>
                <td>{fmtTime(b.expires_at)}</td>
                <td>
                  <button type="button" className="btn btn-secondary" onClick={() => open(b.handle)}>
                    Review
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
          </table>
        </div>
      )}

      {selected && (
        <div className="glass-card" data-testid="staged-detail" style={{ padding: '24px' }}>
          <h3>Proposal</h3>
          {previewError && <p className="error">{previewError}</p>}
          {preview && (
            <>
              <p className="staging-summary" data-testid="staged-summary">
                {targetLine(preview.target)} · {totalsLine(preview.totals)}
              </p>

              {Array.isArray(preview.warnings) && preview.warnings.length > 0 && (
                <ul className="staging-warnings" data-testid="staged-warnings">
                  {preview.warnings.map((w, i) => (
                    <li key={i}>{text(w) ?? JSON.stringify(w)}</li>
                  ))}
                </ul>
              )}

              <div className="data-table-container" style={{ marginBottom: 0 }}>
                <table className="data-table" data-testid="staged-assets">
                  <thead>
                    <tr>
                      <th>Asset</th>
                      <th>ISIN</th>
                      <th>Type</th>
                      <th>Currency</th>
                      <th className="num">Rows</th>
                      <th className="num">Price</th>
                      <th className="num">Quantity</th>
                      <th className="num">Max fee</th>
                      <th>First / last</th>
                    </tr>
                  </thead>
                  <tbody>
                    {assets.map((a, i) => (
                      <tr key={`${text(a.symbol) ?? 'asset'}-${i}`} data-testid={`staged-asset-${i}`}>
                        <td>
                          <div>{text(a.symbol) ?? '—'}</div>
                          {text(a.name) && <div className="staging-asset-name">{text(a.name)}</div>}
                        </td>
                        <td>{text(a.isin) ?? '—'}</td>
                        <td>{text(a.asset_type) ?? '—'}</td>
                        <td>
                          {/* `assumed` replaces the em dash rather than trailing it: the row is not
                              currency-less, it silently takes the portfolio's base currency, and
                              "—" next to the truth would be a second, smaller lie. */}
                          {a.currency_assumed === true ? (
                            <span
                              className="staging-assumed"
                              title="the payload carried no currency; this takes the portfolio's base currency when the batch is applied"
                            >
                              assumed
                            </span>
                          ) : (
                            text(a.currency) ?? '—'
                          )}
                        </td>
                        <td className="num">{rowCount(a)}</td>
                        <td className="num">{range(moneyOf(a), 'price_min', 'price_max')}</td>
                        <td className="num">{range(moneyOf(a), 'quantity_min', 'quantity_max')}</td>
                        <td className="num">{padTwo(text(moneyOf(a).fee_max)) ?? '—'}</td>
                        <td>
                          {text(a.first_date) ?? '—'} / {text(a.last_date) ?? '—'}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              {anyAssumed && (
                // The cell says `assumed`; this says what that means. A `title` alone is not
                // reachable by touch or by every screen reader, and this is the sentence the
                // approval turns on.
                <p className="staging-legend" data-testid="staging-legend">
                  <span className="staging-assumed">assumed</span> — the payload carried no
                  currency for that asset; it takes the portfolio&apos;s base currency when the
                  batch is applied.
                </p>
              )}

              {(unknownFields.size > 0 || unreadableAssets > 0) && (
                <p className="staging-unknown" data-testid="staged-unknown">
                  {unknownFields.size > 0 && (
                    <>Stored fields this panel does not render: {[...unknownFields].join(', ')}.</>
                  )}
                  {unreadableAssets > 0 && (
                    <>
                      {unknownFields.size > 0 && ' '}
                      {unreadableAssets}{' '}
                      {unreadableAssets === 1
                        ? 'asset entry is stored'
                        : 'asset entries are stored'}{' '}
                      in a shape this table cannot read.
                    </>
                  )}
                  {' '}Open "Show the exact stored payload" below to read every one of them exactly
                  as stored.
                </p>
              )}

              <details className="staging-raw">
                <summary>Show the exact stored payload</summary>
                <pre data-testid="staged-preview">{JSON.stringify(preview, null, 2)}</pre>
              </details>
              {preview.status === 'staged' && !preview.expired && (
                <button
                  type="button"
                  className="btn btn-primary"
                  style={{ marginTop: '16px' }}
                  disabled={busy}
                  onClick={() => approve(selected)}
                  data-testid="staged-approve"
                >
                  <CheckCircle2 size={14} /> Approve this batch
                </button>
              )}
              {preview.status === 'staged' && preview.expired && (
                <p className="error">
                  <XCircle size={14} /> This proposal has expired. Ask the agent to stage it
                  again.
                </p>
              )}
              {preview.status !== 'staged' && (
                <p className="text-muted">
                  <ShieldCheck size={14} /> This batch is already {preview.status}; nothing here
                  can change it.
                </p>
              )}
            </>
          )}
        </div>
      )}
    </section>
  );
}
