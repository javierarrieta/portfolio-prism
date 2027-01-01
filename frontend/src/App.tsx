import { useRef, useState, useEffect, ChangeEvent, FormEvent, useCallback } from 'react';
import { 
  LayoutDashboard, 
  Briefcase, 
  BarChart3, 
  History, 
  Plus, 
  Loader2, 
  AlertTriangle,
  FolderOpen,
  Sparkles,
  LogOut,
  Printer,
  Receipt,
  FolderSync,
  Bot,
  PanelLeftClose,
  PanelLeftOpen,
  KeyRound,
  Wallet,
  type LucideIcon,
} from 'lucide-react';
import Dashboard from './components/Dashboard';
import PortfolioDetail, { CreateTxPayload } from './components/PortfolioDetail';
import MoveAssetDialog from './components/MoveAssetDialog';
import AnalyticsView from './components/AnalyticsView';
import TransactionLedger from './components/TransactionLedger';
import PortfolioStatement from './components/PortfolioStatement';
import ReportControls, { TaxReportTable } from './components/ReportControls';
import AccessTokensPanel from './components/AccessTokensPanel';
import BackupPanel from './components/BackupPanel';
import StagedBatchesPanel from './components/StagedBatchesPanel';
import { currentYearToDate, buildReportQuery, REALIZED_KINDS, ALL_KINDS } from './utils/reportWindow';
import type { ReportWindow } from './utils/reportWindow';
import SellPnlModal from './components/SellPnlModal';
import { normalizePerformance, normalizeTaxSummary, normalizeTransactionList, normalizeAssetList } from './utils/decimal';
import { apiFetch, API_BASE } from './utils/apiFetch';
import { deleteAsset } from './utils/assetDelete';
import { deletePortfolioMessage } from './utils/portfolioDelete';
import { mergeLoadedAssets } from './utils/portfolioMerge';
import { TAB_IDS, type TabId, readTab, hrefForTab, normalizeBootUrl } from './utils/urlState';
import {
  NAV_COLLAPSED_KEY, SELECTED_PORTFOLIO_KEY, readStorage, writeStorage,
  parsePortfolioId, writeStoredPortfolioId, removeStoredPortfolioId,
} from './utils/storage';
import { readReturnTo, clearReturnTo } from './utils/returnTo';
import { 
  Portfolio, 
  PortfolioPerformance, 
  TaxSummary, 
  Transaction, 
  Asset,
  TransactionType,
  ReportErrorBody,
  ReportRowKind,
  TaxReport,
} from './types';

/**
 * The rail metadata, keyed by the tab id so `TAB_IDS` is the single source of ids and
 * order; a missing or extra key is a type error.
 */
type NavMeta = { label: string; Icon: LucideIcon };

const NAV_META: Record<TabId, NavMeta> = {
  dashboard: { label: 'Dashboard', Icon: LayoutDashboard },
  portfolios: { label: 'Holdings & Tax lots', Icon: Briefcase },
  analytics: { label: 'Risk & Correlation', Icon: BarChart3 },
  ledger: { label: 'Transaction Ledger', Icon: History },
  statement: { label: 'Printable Statement', Icon: Printer },
  report: { label: 'Tax Report', Icon: Receipt },
  backup: { label: 'Backup', Icon: FolderSync },
  staged: { label: 'Agent staging', Icon: Bot },
  access: { label: 'Access tokens', Icon: KeyRound },
};

const NAV_ITEMS = TAB_IDS.map((id) => ({ id, ...NAV_META[id] }));

/**
 * The stored rail preference, read once at startup. Only the exact string `"true"` means
 * collapsed -- absent, garbage, or a value some other build wrote all mean expanded.
 * `storage.ts` swallows storage failures; a broken preference store costs the memory,
 * not the page.
 */
const readNavCollapsed = (): boolean =>
  readStorage(() => window.localStorage, NAV_COLLAPSED_KEY) === 'true';

const writeNavCollapsed = (collapsed: boolean): void => {
  writeStorage(() => window.localStorage, NAV_COLLAPSED_KEY, String(collapsed));
};

/**
 * The identity of a report request: the portfolio it is about and the window, strategy and
 * threshold it was asked with, and nothing else. A payload or an error is rendered only
 * while the selection still carries its own key, which is what stops the previous window's
 * numbers surviving a portfolio switch, a strategy change or an in-flight fetch. Derived
 * here rather than cleared from an effect, for the reason `taxMeta` gives below.
 */
const reportRequestKey = (
  portfolioId: number, window: ReportWindow, strategy: string, thresholdDays: number,
  kinds: readonly string[],
) => `${portfolioId}|${window.from}|${window.to}|${strategy}|${thresholdDays}|${kinds.join(',')}`;

/**
 * Coerce whatever came back into the typed error shape.
 *
 * `body as ReportErrorBody` is a compile-time cast and nothing checks it at runtime. A body that
 * is not the typed shape -- `{}` from a proxy, Rocket's own error envelope, a truncated body --
 * reaches `ReportControls` and `error.missing_prices.length` throws during render, and there is
 * no error boundary in `main.tsx`, so the user gets a blank page instead of a panel. The lists
 * are the only part that must exist; everything else degrades to a string.
 */
const normaliseErrorBody = (body: unknown): ReportErrorBody => {
  const b = (body ?? {}) as Partial<ReportErrorBody>;
  return {
    error: typeof b.error === 'string' ? b.error : 'The report could not be produced.',
    missing_prices: Array.isArray(b.missing_prices) ? b.missing_prices : [],
    missing_rates: Array.isArray(b.missing_rates) ? b.missing_rates : [],
    missing_prices_total: Number.isFinite(b.missing_prices_total) ? b.missing_prices_total! : 0,
    missing_rates_total: Number.isFinite(b.missing_rates_total) ? b.missing_rates_total! : 0,
    retryable: b.retryable === true,
  };
};

type BootState = {
  tab: TabId;
  effectivePathname: string;
  effectiveSearch: string;
  authFailed: boolean;
};

function readBootState(): BootState {
  const pathname = window.location.pathname;
  const search = window.location.search;
  const params = new URLSearchParams(search);
  const arrivalAuthFailed = params.get('auth_error') === 'auth_failed';
  const saved = !arrivalAuthFailed && !params.has('tab') ? readReturnTo() : null;
  const normalized = normalizeBootUrl(saved ? saved.search : search);
  return {
    tab: normalized.tab,
    effectivePathname: saved ? saved.pathname : pathname,
    effectiveSearch: normalized.search,
    authFailed: normalized.authFailed,
  };
}

/**
 * The plain-left-click predicate is intentionally duplicated from
 * `components/BackupPanel.tsx:290-292` (`isPlainLeftClick`), which gates the backup
 * download's own `<a href>` the same way. No shared util: keep the two in step.
 */
function isPlainLeftClick(event: {
  button: number; metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean;
}): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}

export default function App() {
  const [portfolios, setPortfolios] = useState<Portfolio[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [moveAssetId, setMoveAssetId] = useState<number | null>(null);
  const [activeTab, setActiveTab] = useState<TabId>(() => readBootState().tab);
  
  // Tax state
  const [strategy, setStrategy] = useState('FIFO');
  const [thresholdDays, setThresholdDays] = useState(30);

  // Loaded analytics
  const [performance, setPerformance] = useState<PortfolioPerformance | null>(null);
  const [taxSummary, setTaxSummary] = useState<TaxSummary | null>(null);
  // setTaxSummary runs once and is never cleared, so a portfolio switch leaves the
  // previous portfolio's summary in state until the new fetch resolves. A page with B's
  // numbers under A's heading is the one failure this artifact cannot absorb quietly --
  // unlike the zeros case, it looks right. The payload carries no portfolio id, so
  // record the id beside it and guard the statement branch on the match. Same shape as
  // sellPnl below, and for the reason that comment gives: five places change
  // selectedId, and a reset that has to be remembered in each one is a reset that gets
  // forgotten. Derived, not cleared from an effect.
  const [taxMeta, setTaxMeta] = useState<{ portfolioId: number; fetchedAt: Date } | null>(null);
  const [transactions, setTransactions] = useState<Transaction[]>([]);

  // The dated report: its own state, its own request, its own payload. The normalized
  // `taxSummary` above is never the source for anything on that tab -- the two answer
  // different questions and the report's money stays in the exact decimal strings the
  // server sent, so nothing here round-trips it through `number`.
  const [reportWindow, setReportWindow] = useState<ReportWindow>(() => currentYearToDate());
  // The row kinds the report answers with. The realized pair is the default because the tab
  // is a tax report and an open lot is not a closed position; the toggle adds `OPEN_LOT`.
  // Kept as the wire tokens rather than three flags: the server owns the vocabulary, and a
  // boolean per kind would have to grow one more member every time `RowKind` does.
  const [reportKinds, setReportKinds] = useState<readonly ReportRowKind[]>(REALIZED_KINDS);
  const includeOpenLots = reportKinds.includes('OPEN_LOT');
  const setIncludeOpenLots = (include: boolean) =>
    setReportKinds(include ? ALL_KINDS : REALIZED_KINDS);
  // Both the payload and the error are keyed by the request they describe, and rendered only
  // while the current selection still carries that key. Same guard, and the same reason, as
  // `taxMeta` above: a switch, a strategy change or an in-flight fetch must not leave the
  // previous window's numbers on screen under a new page's heading.
  const [report, setReport] = useState<{ key: string; payload: TaxReport } | null>(null);
  const [reportError, setReportError] = useState<{ key: string; body: ReportErrorBody } | null>(null);
  // The key of the report request currently in flight, not a boolean. A boolean stuck at
  // `true` when a run was cancelled and the next effect invocation early-returned (clear `To`,
  // then clear `From` mid-flight) and could only be unstuck by a synchronous reset in the
  // effect body -- which `react-hooks/set-state-in-effect` rightly rejects. Deriving loading
  // from whether the in-flight key still matches the selection needs no reset at all.
  const [reportInFlight, setReportInFlight] = useState<string | null>(null);
  // Bumped by "Try again". The other dependencies do not move when a 503 is retried with the
  // same window, so without this the retry button would be inert.
  const [reportAttempt, setReportAttempt] = useState(0);

  // UI state
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Set when the backend bounced us back with `?auth_error=auth_failed` after a
  // failed sign-in. Deliberately a fixed string rather than anything from the URL:
  // the backend emits exactly this one value and reflects no IdP detail, and
  // echoing a query parameter into the page would be a reflection point for free.
  // Read once during initialisation rather than set from an effect: the URL is
  // already the whole input, and a state update in an effect would repaint the page
  // for a fact that was true before the first render.
  const [authFailed] = useState(() => readBootState().authFailed);
  // The nav rail: expanded (icons and labels) or collapsed to an icon rail. Read once
  // during initialisation for the reason `authFailed` above gives -- the answer is known
  // before the first paint, and setting it from an effect would flash the wide sidebar and
  // then correct it.
  const [navCollapsed, setNavCollapsed] = useState(readNavCollapsed);
  // The real portfolio <select> only exists while the rail is expanded, so the collapsed
  // rail's portfolio button cannot focus it in the click that expands the rail. This says
  // "focus it as soon as it exists". A ref, not state: nothing needs a second render to
  // notice the request, and the consumer is the DOM, not the tree.
  const pendingPortfolioFocus = useRef(false);
  const portfolioSelectRef = useRef<HTMLSelectElement>(null);
  const selectionRef = useRef<number | null>(null);
  const requestGenRef = useRef(0);

  const [showNewPortfolioModal, setShowNewPortfolioModal] = useState(false);
  // Which sell's breakdown is open, and which portfolio it belonged to. The modal
  // renders only while that still matches the selected portfolio, so switching
  // portfolio cannot leave a breakdown on screen for a holding you no longer
  // look at -- with that portfolio's base currency resolved server-side.
  // Derived rather than cleared from an effect: five places change selectedId, and
  // a reset that has to be remembered in each one is a reset that gets forgotten.
  const [sellPnl, setSellPnl] = useState<{ txId: number; portfolioId: number } | null>(null);
  // The tab-change path: sets state, closes the sell P&L modal, and pushes history only
  // when the requested tab differs and this was a push request.
  const applyTab = useCallback((tab: TabId, options: { push: boolean }) => {
    setActiveTab(tab);
    setSellPnl(null);
    if (options.push && tab !== activeTab) {
      window.history.pushState({}, '', hrefForTab(tab, window.location.pathname, window.location.search));
    }
  }, [activeTab]);

  useEffect(() => {
    const onPopState = () => applyTab(readTab(window.location.search), { push: false });
    window.addEventListener('popstate', onPopState);
    return () => window.removeEventListener('popstate', onPopState);
  }, [applyTab]);
  const setRailCollapsed = (collapsed: boolean) => {
    setNavCollapsed(collapsed);
    writeNavCollapsed(collapsed);
  };
  useEffect(() => {
    if (!pendingPortfolioFocus.current || navCollapsed) return;
    pendingPortfolioFocus.current = false;
    portfolioSelectRef.current?.focus();
  }, [navCollapsed]);
  const [newPortfolioName, setNewPortfolioName] = useState('');
  const [newPortfolioDesc, setNewPortfolioDesc] = useState('');
  const [newPortfolioCurrency, setNewPortfolioCurrency] = useState('USD');

  const selectPortfolio = useCallback((id: number) => {
    selectionRef.current = id;
    setSelectedId(id);
    writeStoredPortfolioId(id);
  }, []);

  // Fetch the portfolio list once on mount and explicitly after create/delete/demo.
  // A monotonic generation ref discards a superseded response (mount fetch vs explicit
  // refetch); the merge keeps detail-loaded transaction rows and incoming-only semantics.
  const fetchPortfolios = useCallback(async () => {
    const gen = ++requestGenRef.current;
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/portfolios/`);
      if (!res.ok) throw new Error('Failed to fetch portfolios');
      const data: Portfolio[] = await res.json();
      if (gen !== requestGenRef.current) return;
      setPortfolios(prev => mergeLoadedAssets(prev, data));
      if (selectionRef.current === null) {
        const raw = readStorage(() => window.localStorage, SELECTED_PORTFOLIO_KEY);
        const storedId = parsePortfolioId(raw);
        const storedPresent = storedId !== null && data.some(p => p.id === storedId);
        if (storedPresent) {
          selectionRef.current = storedId;
          setSelectedId(storedId);
        } else if (data.length > 0) {
          selectionRef.current = data[0].id;
          setSelectedId(data[0].id);
        }
        if (raw !== null && !storedPresent) removeStoredPortfolioId();
      }
      setLoading(false);
    } catch (err) {
      if (gen !== requestGenRef.current) return;
      setError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  }, []);

  const fetchPortfolioData = useCallback(async (id: number) => {
    try {
      setLoading(true);
      setError(null);
      
      // 1. Fetch performance (which also syncs/caches historical prices in backend)
      const perfRes = await apiFetch(`${API_BASE}/portfolios/${id}/performance`);
      if (!perfRes.ok) throw new Error('Failed to load portfolio performance');
      const perfData = await perfRes.json();
      const normalizedPerf = normalizePerformance(perfData);
      setPerformance(normalizedPerf);

      // 2. Fetch tax lot details
      const taxRes = await apiFetch(`${API_BASE}/portfolios/${id}/tax-summary?strategy=${strategy}&threshold_days=${thresholdDays}`);
      if (!taxRes.ok) throw new Error('Failed to load tax lot summary');
      const taxData = await taxRes.json();
      const normalizedTax = normalizeTaxSummary(taxData);
      setTaxSummary(normalizedTax);
      // The data-at line needs a source, and the statement renders cached state, so the
      // fetch time is captured here rather than at render time.
      setTaxMeta({ portfolioId: id, fetchedAt: new Date() });

      // 3. Fetch transactions list
      const txRes = await apiFetch(`${API_BASE}/portfolios/${id}/transactions/`);
      if (!txRes.ok) throw new Error('Failed to load transactions');
      const txData = await txRes.json();
      setTransactions(normalizeTransactionList(txData));

      // 4. Refresh portfolio object to keep assets list in sync.
      //
      // This one used to be `if (portfolioRes.ok)` with no else, which was harmless while
      // nothing read the payload it fills in. The asset-delete confirm does now: it quotes
      // `asset.transactions` back to the human as the number about to be destroyed, and
      // `GET /portfolios/` — the list that first populates this state — answers every
      // asset with `transactions: []`. So a step 4 that quietly failed left every asset
      // looking empty until the next good load, and the dialog would have promised an
      // emptiness it had not checked. Fail like the three steps above it instead.
      const portfolioRes = await apiFetch(`${API_BASE}/portfolios/${id}`);
      if (!portfolioRes.ok) throw new Error('Failed to load portfolio assets');
      const portfolioData = await portfolioRes.json();
      setPortfolios(prev => prev.map(p => p.id === id ? { ...p, assets: normalizeAssetList(portfolioData.assets) } : p));

      setLoading(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  }, [strategy, thresholdDays]);

  useEffect(() => {
    const timer = setTimeout(() => {
      fetchPortfolios();
    }, 0);
    return () => clearTimeout(timer);
  }, [fetchPortfolios]);

  // Fetch details whenever selected portfolio, strategy, or threshold changes
  useEffect(() => {
    if (selectedId) {
      const timer = setTimeout(() => {
        fetchPortfolioData(selectedId);
      }, 0);
      return () => clearTimeout(timer);
    }
  }, [selectedId, fetchPortfolioData]);

  // The report tab's own fetch, next to the tax state rather than inside `fetchPortfolioData`:
  // the Holdings and Dashboard tabs never pay for a dated report, and this request is
  // answered by a different branch of the same route.
  useEffect(() => {
    // Only on the report tab, and only with a window: without one the route answers with the
    // legacy summary, which is a different question from the one this tab asks.
    if (activeTab !== 'report' || selectedId === null) return;
    if (!reportWindow.from && !reportWindow.to) return;
    const key = reportRequestKey(selectedId, reportWindow, strategy, thresholdDays, reportKinds);
    const query = buildReportQuery(selectedId, reportWindow, strategy, thresholdDays, reportKinds);
    let cancelled = false;
    const load = async () => {
      setReportInFlight(key);
      setReportError(null);
      try {
        const res = await apiFetch(`${API_BASE}${query}`);
        const body = await res.json();
        // A cancelled run is one whose selection has already moved on; its body must not be
        // stamped with the key the current selection is rendering under.
        if (cancelled) return;
        if (res.ok) {
          setReport({ key, payload: body as TaxReport });
        } else {
          // A failed refetch must retire the payload it replaced. Without this, a same-key
          // refetch that fails (tab round-trip, transient 503, a 401) leaves the table AND the
          // error panel on screen together: numbers under an alert saying they could not be
          // produced. That is the one state this tab must never reach.
          setReport(null);
          setReportError({ key, body: normaliseErrorBody(body) });
        }
      } catch (err) {
        // A response that is not the typed error at all -- a 500 with an HTML body, a dropped
        // connection: the same keyed shape, so the guard below still decides whether it may
        // render, and `retryable` stays false because nothing here knows what happened.
        if (!cancelled) {
          setReport(null);
          setReportError({
            key,
            body: {
              error: String(err), missing_prices: [], missing_rates: [],
              // Retryable: this branch is a dropped connection or an unreadable body, both of
              // which are worth another click. Telling the user their dates are wrong is worse
              // advice than offering a retry they did not need.
              missing_prices_total: 0, missing_rates_total: 0, retryable: true,
            },
          });
        }
      } finally {
        if (!cancelled) setReportInFlight(null);
      }
    };
    load();
    return () => { cancelled = true; };
  }, [activeTab, selectedId, reportWindow, strategy, thresholdDays, reportKinds, reportAttempt]);

  const handleCreatePortfolio = async (e: FormEvent) => {
    e.preventDefault();
    if (!newPortfolioName) return;
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/portfolios/`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ name: newPortfolioName, description: newPortfolioDesc, currency: newPortfolioCurrency })
      });
      if (!res.ok) throw new Error('Failed to create portfolio');
      const newP = await res.json();
      setPortfolios(prev => [...prev.filter(p => p.id !== newP.id), newP]);
      selectPortfolio(newP.id);
      setNewPortfolioName('');
      setNewPortfolioDesc('');
      setNewPortfolioCurrency('USD');
      setShowNewPortfolioModal(false);
      await fetchPortfolios();
      setLoading(false);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  };

  const handleAddAsset = async (assetData: Partial<Asset>) => {
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/portfolios/${selectedId}/assets/`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(assetData)
      });
      if (!res.ok) {
        const errorData = await res.json();
        throw new Error(errorData.detail || 'Failed to add asset');
      }
      if (selectedId) await fetchPortfolioData(selectedId);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setLoading(false);
    }
  };

  const handleDeleteAsset = async (assetId: number, symbol: string, transactionIds: number[]) => {
    // The confirm and the request that follows it live in `utils/assetDelete.ts` so they
    // can be tested without a rendered App. This function only decides what a human sees,
    // and it leaves no spinner running on any path — including the success path with
    // nothing selected, where `fetchPortfolioData` never runs to clear it.
    setLoading(true);
    try {
      const outcome = await deleteAsset(assetId, symbol, transactionIds);
      if (outcome.kind === 'deleted') {
        if (selectedId) await fetchPortfolioData(selectedId);
        return;
      }
      if (outcome.kind === 'changed') {
        // The ids this attempt named are stale, so repeating it with the same list fails
        // the same way. Reload before offering "try again" — the retry has to name what
        // is actually on the server now, not what was here when the page rendered.
        // Unlike the confirm, this sentence may state a server fact: the server just
        // refused on exactly that ground, so it is earned rather than assumed.
        //
        // Reload *first*, then say so. The sentence below claims the list has been
        // refreshed, and an alert raised before the refetch is a claim about work that has
        // not happened yet — the human reads "refreshed; delete it again" over a screen
        // still showing the stale rows.
        if (selectedId) await fetchPortfolioData(selectedId);
        alert(
          'That asset no longer holds the transactions this screen showed — nothing was ' +
            'deleted. The list has been refreshed; delete it again if you still want to.',
        );
      } else if (outcome.kind === 'failed') {
        alert(`Error deleting asset: ${outcome.reason}`);
      }
    } finally {
      setLoading(false);
    }
  };

  const handleAddTransaction = async (assetId: number, txData: CreateTxPayload) => {
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/portfolios/${selectedId}/assets/${assetId}/transactions/`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(txData)
      });
      if (!res.ok) throw new Error('Failed to log transaction');
      if (selectedId) await fetchPortfolioData(selectedId);
    } catch (err) {
      alert(`Error logging transaction: ${err instanceof Error ? err.message : String(err)}`);
      setLoading(false);
    }
  };

  const handleDeleteTransaction = async (txId: number) => {
    if (!confirm('Delete this transaction?')) return;
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/transactions/${txId}`, { method: 'DELETE' });
      if (!res.ok) throw new Error('Failed to delete transaction');
      // Only close the breakdown if this is the sell it is showing; deleting an
      // unrelated row should not dismiss a figure someone is reading.
      setSellPnl((current) => (current?.txId === txId ? null : current));
      if (selectedId) await fetchPortfolioData(selectedId);
    } catch (err) {
      alert(`Error deleting transaction: ${err instanceof Error ? err.message : String(err)}`);
      setLoading(false);
    }
  };

  const handleDeletePortfolio = async () => {
    try {
      setLoading(true);
      const res = await apiFetch(`${API_BASE}/portfolios/${selectedId}`, { method: 'DELETE' });
      if (res.status === 409) {
        const body = await res.json().catch(() => null);
        alert(deletePortfolioMessage(409, body));
        setLoading(false);
        return;
      }
      if (!res.ok) throw new Error('Failed to delete portfolio');
      removeStoredPortfolioId();
      selectionRef.current = null;
      setSelectedId(null);
      await fetchPortfolios();
      setLoading(false);
    } catch (err) {
      alert(`Error deleting portfolio: ${err instanceof Error ? err.message : String(err)}`);
      setLoading(false);
    }
  };

  // Create mock demo portfolio to wow the user
  const handleLoadDemo = async () => {
    try {
      setLoading(true);
      setError(null);

      // Rocket answers a rejected request with an HTML error page, and `.json()` on that
      // throws "Unexpected token '<'". That is what made a missing required field take a
      // manual click to find: the real status was thrown away before anyone could read it.
      const ensureOk = async (res: Response, what: string) => {
        if (res.ok) return;
        const detail = (await res.text()).replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 140);
        throw new Error(`could not ${what}: HTTP ${res.status}${detail ? ` — ${detail}` : ''}`);
      };

      // 1. Create portfolio.
      // `currency` is not optional on PortfolioCreate — the server answers 422 without it,
      // and the test double defaulted it, so nothing ever complained here. The fund holds
      // USD and EUR assets, but this field is the currency the portfolio's own totals are
      // reported in, so USD.
      const pRes = await apiFetch(`${API_BASE}/portfolios/`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ 
          name: 'Global Retirement Fund', 
          description: 'Diverse core tactical allocation comprising stocks, cryptos, and ETFs.',
          currency: 'USD'
        })
      });
      await ensureOk(pRes, 'create the demo portfolio');
       const p: Portfolio = await pRes.json();

      // 2. Add symbols: AAPL (Stock), BTC-USD (Crypto), SPY (ETF)
       const symbols = [
         { symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD' },
         { symbol: 'BTC-USD', name: 'Bitcoin', asset_type: 'CRYPTO', sector: 'Financial', currency: 'USD' },
         { symbol: 'SPY', name: 'SPDR S&P 500 ETF', asset_type: 'ETF', sector: 'Index', currency: 'USD' },
         { symbol: 'SAP.DE', name: 'SAP SE', asset_type: 'STOCK', sector: 'Technology', currency: 'EUR' }
       ];

       const createdAssets: Record<string, number> = {};
      for (const s of symbols) {
        const aRes = await apiFetch(`${API_BASE}/portfolios/${p.id}/assets/`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(s)
        });
        await ensureOk(aRes, `add ${s.symbol}`);
         const a: Asset = await aRes.json();
        createdAssets[s.symbol] = a.id;
      }

      // 3. Log transactions over the past months to build history
      const now = new Date();
       const txs: Array<{ symbol: string; type: TransactionType; qty: string; price: string; fee: string; daysAgo: number }> = [
        // AAPL Buys
        { symbol: 'AAPL', type: 'BUY', qty: '20', price: '175', fee: '5', daysAgo: 60 },
        { symbol: 'AAPL', type: 'BUY', qty: '15', price: '185', fee: '5', daysAgo: 30 },
        { symbol: 'AAPL', type: 'BUY', qty: '10', price: '190', fee: '5', daysAgo: 10 },
        { symbol: 'AAPL', type: 'SELL', qty: '8', price: '210', fee: '8', daysAgo: 2 }, // triggers tax matching
        
        // BTC Buys
        { symbol: 'BTC-USD', type: 'BUY', qty: '0.25', price: '60000', fee: '15', daysAgo: 45 },
        { symbol: 'BTC-USD', type: 'BUY', qty: '0.15', price: '65000', fee: '10', daysAgo: 15 },
        { symbol: 'BTC-USD', type: 'SELL', qty: '0.1', price: '69000', fee: '12', daysAgo: 1 },

         // SPY Buys
         { symbol: 'SPY', type: 'BUY', qty: '30', price: '500', fee: '0', daysAgo: 90 },
         { symbol: 'SPY', type: 'BUY', qty: '10', price: '520', fee: '0', daysAgo: 25 },

         // SAP.DE Buys
         { symbol: 'SAP.DE', type: 'BUY', qty: '5', price: '170', fee: '2', daysAgo: 40 },
         { symbol: 'SAP.DE', type: 'BUY', qty: '5', price: '175', fee: '2', daysAgo: 10 }
       ];

      for (const tx of txs) {
        const txDate = new Date(now.getTime() - tx.daysAgo * 24 * 60 * 60 * 1000);
        const txRes = await apiFetch(`${API_BASE}/portfolios/${p.id}/assets/${createdAssets[tx.symbol]}/transactions/`, {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({
            type: tx.type,
            quantity: tx.qty,
            price: tx.price,
            fee: tx.fee,
            date: txDate.toISOString()
          })
        });
        // This one discarded the response entirely: eleven transactions could all have
        // been refused and the button would still have reported success.
        await ensureOk(txRes, `log ${tx.type} ${tx.symbol}`);
      }

      // Reload portfolios list and set active
      setPortfolios(prev => [...prev.filter(existing => existing.id !== p.id), p]);
      selectPortfolio(p.id);
      await fetchPortfolios();
    } catch (err) {
      setError(`Failed to create demo portfolio: ${err instanceof Error ? err.message : String(err)}`);
      setLoading(false);
    }
  };

  const currentPortfolio = portfolios.find(p => p.id === selectedId);

  const handleMoveRefresh = useCallback(async () => {
    await fetchPortfolios();
    if (selectedId) await fetchPortfolioData(selectedId);
  }, [fetchPortfolios, fetchPortfolioData, selectedId]);

  const handleMoveSuccess = useCallback(async (destinationId: number) => {
    await fetchPortfolios();
    if (selectedId) await fetchPortfolioData(selectedId);
    // The selectedId effect fetches the destination; fetching it here as well
    // duplicated the request and raced the effect's fetch.
    selectPortfolio(destinationId);
    setMoveAssetId(null);
  }, [fetchPortfolios, fetchPortfolioData, selectedId, selectPortfolio]);

  // The request the current selection asks for, derived once for both the effect that fetches
  // it and the guard that decides what may render. Built from `reportRequestKey` so the two
  // cannot drift into two different identities.
  const reportKey = selectedId === null
    ? null
    : reportRequestKey(selectedId, reportWindow, strategy, thresholdDays, reportKinds);
  const reportQuery = selectedId === null
    ? ''
    : buildReportQuery(selectedId, reportWindow, strategy, thresholdDays, reportKinds);
  // `?format=csv` is only valid with `from` or `to`: without one the route answers 422 naming
  // `format`. The link is prefixed with `API_BASE` because `buildReportQuery` returns a server
  // path.
  //
  // *** It is offered only while a report is actually on screen. *** The route's error responder
  // sets no `Content-Disposition` (`analytics.rs:582-593`), so a plain anchor click on a failing
  // window navigates the TOP-LEVEL browsing context to a raw JSON body and throws away the SPA.
  // Gating on the keyed payload (not merely "has a window") means the anchor is absent during a
  // 422, a 503, a load, and a stale selection.
  const reportLoading = reportInFlight !== null && reportInFlight === reportKey;
  const currentReport = report && report.key === reportKey ? report.payload : null;
  const currentReportError = reportError && reportError.key === reportKey ? reportError.body : null;
  const reportCsvHref = currentReport !== null && !reportLoading && reportQuery !== ''
    ? `${API_BASE}${reportQuery}&format=csv`
    : '';
  // What the collapsed rail says about the portfolio everything on screen belongs to. The
  // rail cannot show a <select>, and it must not pretend there is no portfolio while still
  // acting on one, so the name travels with the icon and the control that changes it is one
  // activation away.
  const portfolioRailHint = currentPortfolio
    ? `Active portfolio: ${currentPortfolio.name} — expand to change`
    : 'No active portfolio — expand to change';

  useEffect(() => {
    const boot = readBootState();
    clearReturnTo();
    const canonical = `${boot.effectivePathname}${boot.effectiveSearch}`;
    const current = `${window.location.pathname}${window.location.search}`;
    if (canonical !== current) window.history.replaceState({}, '', canonical);
  }, []);

  return (
    <div className={`app-container${navCollapsed ? ' app-container--nav-collapsed' : ''}`}>
      {authFailed && (
        <div
          role="alert"
          style={{
            position: 'fixed',
            top: 0,
            left: 0,
            right: 0,
            zIndex: 1000,
            padding: '12px 16px',
            background: 'var(--color-danger)',
            color: '#fff',
            textAlign: 'center',
            fontWeight: 600,
          }}
        >
          Sign-in failed. Please try again.
        </div>
      )}
      {/* Sidebar Navigation */}
      <aside className="sidebar">
        <div className="sidebar-head">
          <div className="brand">
            <img src="/logo.svg" alt="Logo" className="brand-logo" />
            <span className="nav-label">Portfolio Prism</span>
          </div>
          {/*
            A button, not a clickable div, showing only the glyph. The words are still
            there -- in `aria-label`, which is the accessible name a screen reader reads,
            and in `title`, which is the tooltip a sighted user hovers for. An icon-only
            control still has to be named; the icon is a hint, not a name.
            `aria-expanded` carries the state, so the label stays an instruction rather
            than a status. The glyph is PanelLeftClose/Open rather than a hamburger because
            a hamburger means "open a menu that is hidden"; this menu is always present and
            only narrows, which is what the panel glyph says.
          */}
          <button
            type="button"
            className="nav-toggle"
            aria-expanded={!navCollapsed}
            aria-controls="app-nav"
            aria-label={navCollapsed ? 'Expand navigation' : 'Collapse navigation'}
            title={navCollapsed ? 'Expand navigation' : 'Collapse navigation'}
            onClick={() => setRailCollapsed(!navCollapsed)}
          >
            {navCollapsed ? <PanelLeftOpen size={18} /> : <PanelLeftClose size={18} />}
          </button>
        </div>

        {/*
          The items are real anchor links carrying aria-current="page" on the active one.
          The label is a clipped span, never a conditional render and never `display: none`,
          so collapsing the rail hides the words and keeps the accessible name -- and the
          `title` explains the icon to a pointer. Plain left clicks are intercepted; modified,
          middle and right clicks are left to the browser.
        */}
        <ul className="nav-menu" id="app-nav">
          {NAV_ITEMS.map(({ id, label, Icon }) => (
            <li key={id}>
              <a
                className="nav-item"
                href={hrefForTab(id, window.location.pathname, window.location.search)}
                aria-current={id === activeTab ? 'page' : undefined}
                title={label}
                onClick={(event) => {
                  if (!isPlainLeftClick(event)) return;
                  event.preventDefault();
                  applyTab(id, { push: true });
                }}
              >
                <Icon size={18} />
                <span className="nav-label">{label}</span>
              </a>
            </li>
          ))}
        </ul>

        {/* Portfolio Switcher */}
        <div style={{ marginTop: 'auto', paddingTop: '24px', borderTop: '1px solid var(--border-color)' }}>
          {navCollapsed ? (
            <button
              type="button"
              className="switcher-rail-btn"
              title={portfolioRailHint}
              onClick={() => {
                pendingPortfolioFocus.current = true;
                setRailCollapsed(false);
              }}
            >
              <Wallet size={18} />
              <span className="nav-label">{portfolioRailHint}</span>
            </button>
          ) : (
            <>
              <label style={{ fontSize: '0.75rem', color: 'var(--text-muted)', fontWeight: 600, display: 'block', marginBottom: '8px' }}>ACTIVE PORTFOLIO</label>
              {portfolios.length > 0 ? (
                <select 
                  ref={portfolioSelectRef}
                  value={selectedId || ''} 
                   onChange={(e: ChangeEvent<HTMLSelectElement>) => selectPortfolio(parseInt(e.target.value))}
                  className="form-control"
                  style={{ marginBottom: '12px' }}
                >
                  {portfolios.map(p => (
                    <option key={p.id} value={p.id}>{p.name}</option>
                  ))}
                </select>
              ) : (
                <p style={{ fontSize: '0.875rem', color: 'var(--text-muted)', marginBottom: '12px' }}>No portfolios found</p>
              )}
            </>
          )}

          <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
            {/*
              Creation is a deliberate visit, not a glance: while the rail is collapsed these
              are gone rather than squashed to a 40px sliver, and they are not left in the
              tab order invisible. One click on the toggle brings them back.
            */}
            {!navCollapsed && (
              <button onClick={() => setShowNewPortfolioModal(true)} className="btn btn-secondary" style={{ width: '100%', justifyContent: 'center', fontSize: '0.875rem' }}>
                <Plus size={14} /> New Portfolio
              </button>
            )}
            {!navCollapsed && portfolios.length === 0 && (
              <button onClick={handleLoadDemo} className="btn btn-primary" style={{ width: '100%', justifyContent: 'center', fontSize: '0.875rem' }}>
                <Sparkles size={14} /> Load Demo Fund
              </button>
            )}
            {/*
              A plain anchor, not `apiFetch`. Logout is a redirect chain that leaves
              the origin for the identity provider and comes back; a `fetch` would
              follow those hops invisibly and the browser would never end its session
              there. The backend clears the cookie and forwards to the provider's
              end-session endpoint.
            */}
            {/*
              Sign out stays in the rail. An account action that disappears depending on a
              layout preference is not an account action; here the icon is always visible and
              only its words are clipped, so the link keeps its name and its tab stop.
            */}
            <a href="/auth/logout" className="btn btn-secondary sign-out" style={{ width: '100%', justifyContent: 'center', fontSize: '0.875rem' }}>
              <LogOut size={14} /> <span className="nav-label">Sign out</span>
            </a>
            {/*
              Measured against the live provider, not guessed: this clears the app
              session and the provider then shows a page that offers to log you back
              in without asking for credentials, because the logout carries no
              `id_token_hint` — the ID token is deliberately not retained. The full
              sign-out is one more click on that page. Saying so is cheaper than
              leaving the user to discover that "signed out" still leaves the browser
              able to re-enter. Kept outside the anchor so the link's accessible name
              stays "Sign out".
            */}
            {!navCollapsed && (
              <p style={{ fontSize: '0.7rem', color: 'var(--text-muted)', marginTop: '6px', lineHeight: 1.4 }}>
                Ends this app&apos;s session. Your sign-in provider stays signed in —
                choose its log-out option on the page that follows to end that too.
              </p>
            )}
          </div>
        </div>
      </aside>

      {/* Main Content Pane */}
      <main className="main-content">
        {/* Header Row */}
        <div className="header-row">
          <div className="header-title">
            {/*
              A plain element, not an `<h1>` (issue #115). This row is the shell's chrome --
              the portfolio switcher's label, the same on all five tabs -- and the statement
              tab renders the document's own `<h1>`. Two of them made that tab's outline read
              h1 (portfolio) -> h1 (document), which is a broken outline to assistive
              technology. Not an `h2` either: on the statement tab it would sit above the
              statement's `h1` in DOM order, which is a level inversion rather than a
              demotion. The sheet is unaffected -- print.css hides this whole row on paper,
              so page 1's title was always the statement's own heading.
            */}
            <div className="header-title-name">
              {currentPortfolio ? currentPortfolio.name : 'Portfolio Prism'}
            </div>
            <p>{currentPortfolio ? `Holdings analytics in base currency: ${currentPortfolio.currency}` : 'Select or create a portfolio to begin.'}</p>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '16px' }}>
            {loading && <Loader2 size={20} className="animate-spin" style={{ color: 'var(--color-primary)' }} />}
            {error && (
              <div style={{ display: 'flex', alignItems: 'center', gap: '8px', background: 'var(--color-danger-glow)', border: '1px solid rgba(239, 68, 68, 0.2)', padding: '8px 16px', borderRadius: '8px', color: 'var(--color-danger)', fontSize: '0.875rem' }}>
                <AlertTriangle size={16} /> Error: {error}
              </div>
            )}
          </div>
        </div>

        {/* Tab View Selection */}
        {/*
          Backup is asked first, and is the only tab that sits outside the
          `currentPortfolio` guard below it. Every tab under that guard renders the
          selected portfolio, so with nothing selected they have nothing to say and
          `No Portfolio Active` is the honest answer. Backup is account-level: it
          exports whichever portfolios the signed-in user owns, and the restore half
          that follows it is exactly what a user with no portfolio needs -- a fresh
          account, or someone whose replace went wrong. Guarding it produced a dead
          end: the sidebar item highlighted and the pane answered `No Portfolio
          Active`.
        */}
        {activeTab === 'backup' ? (
          <BackupPanel portfolios={portfolios.map((p) => ({ id: p.id, name: p.name }))} />
        ) : activeTab === 'staged' ? (
          <StagedBatchesPanel />
        ) : activeTab === 'access' ? (
          <AccessTokensPanel />
        ) : currentPortfolio ? (
          <>
            {activeTab === 'dashboard' && (
              <Dashboard 
                performance={performance} 
                taxSummary={taxSummary} 
              />
            )}

{activeTab === 'portfolios' && taxSummary && (
                <PortfolioDetail 
                  portfolio={currentPortfolio}
                  taxSummary={taxSummary}
                  onAddAsset={handleAddAsset}
                  onDeleteAsset={handleDeleteAsset}
                  onMoveAsset={setMoveAssetId}
                  onDeletePortfolio={handleDeletePortfolio}
                  onAddTransaction={handleAddTransaction}
                  onFetchPortfolioData={() => {
                    // currentPortfolio is derived from selectedId, so this branch cannot
                    // render with selectedId null -- but the state type says otherwise and
                    // fetchPortfolioData takes a number. Guard instead of asserting.
                    if (selectedId === null) return Promise.resolve();
                    return fetchPortfolioData(selectedId);
                  }}
                  strategy={strategy}
                  setStrategy={setStrategy}
                  thresholdDays={thresholdDays}
                  setThresholdDays={setThresholdDays}
                />
              )}

            {activeTab === 'analytics' && (
              <AnalyticsView performance={performance} currency={currentPortfolio?.currency || 'USD'} />
            )}

            {activeTab === 'ledger' && (
              <TransactionLedger
                transactions={transactions}
                assets={currentPortfolio.assets || []}
                onDeleteTransaction={handleDeleteTransaction}
                onSelectSell={(txId) => setSellPnl({ txId, portfolioId: currentPortfolio.id })}
              />
            )}

            {/* The fragment creates no DOM node, which is what keeps both children direct
                children of .main-content -- the position print.css needs to hide the Print
                control and leave only the statement. A layout <div> here would be hidden
                with the control, and the tab would print a blank page while looking correct
                on screen. */}
            {activeTab === 'statement' && taxSummary && taxMeta?.portfolioId === selectedId && (
              <>
                <button
                  className="btn btn-primary statement-print"
                  data-testid="print-button"
                  onClick={() => window.print()}
                >
                  Print
                </button>
                <PortfolioStatement
                  taxSummary={taxSummary}
                  portfolio={currentPortfolio}
                  fetchedAt={taxMeta.fetchedAt}
                />
              </>
            )}

            {/* A fragment, no layout wrapper, for the reason the statement branch's comment
                gives: the controls and the table stay direct children of .main-content. The
                table renders only while the loaded payload belongs to the current selection;
                `TaxReportTable` is rendered from the same guarded payload the controls are
                handed, so neither can show another portfolio's window. */}
            {activeTab === 'report' && (
              <>
                <ReportControls
                  window={reportWindow}
                  onWindowChange={setReportWindow}
                  includeOpenLots={includeOpenLots}
                  onIncludeOpenLotsChange={setIncludeOpenLots}
                  csvHref={reportCsvHref}
                  onRetry={() => setReportAttempt((n) => n + 1)}
                  report={currentReport}
                  error={currentReportError}
                  loading={reportLoading}
                />
                {currentReport !== null && <TaxReportTable report={currentReport} />}
              </>
            )}

            {sellPnl !== null && sellPnl.portfolioId === selectedId && (
              <SellPnlModal
                transactionId={sellPnl.txId}
                strategy={strategy}
                thresholdDays={thresholdDays}
                onClose={() => setSellPnl(null)}
              />
            )}
          </>
        ) : (
          <div className="glass-card" style={{ padding: '48px', textAlign: 'center' }}>
            <FolderOpen size={48} style={{ color: 'var(--text-muted)', marginBottom: '16px' }} />
            <h2>No Portfolio Active</h2>
            <p style={{ color: 'var(--text-secondary)', marginTop: '8px', marginBottom: '24px' }}>
              Create a new custom portfolio or load our pre-populated demonstration fund to explore the tax engines.
            </p>
            <button onClick={handleLoadDemo} className="btn btn-primary">
              <Sparkles size={16} /> Load Demonstration Fund
            </button>
          </div>
        )}
      </main>

      {moveAssetId !== null && currentPortfolio && (() => {
        const asset = currentPortfolio.assets.find((candidate) => candidate.id === moveAssetId);
        return asset ? (
          <MoveAssetDialog
            asset={asset}
            sourcePortfolio={currentPortfolio}
            portfolios={portfolios}
            onClose={() => setMoveAssetId(null)}
            onRefresh={handleMoveRefresh}
            onSuccess={handleMoveSuccess}
          />
        ) : null;
      })()}

      {/* NEW PORTFOLIO MODAL */}
      {showNewPortfolioModal && (
        <div style={{ position: 'fixed', top: 0, left: 0, right: 0, bottom: 0, background: 'rgba(0,0,0,0.6)', backdropFilter: 'blur(4px)', display: 'flex', justifyContent: 'center', alignItems: 'center', zIndex: 100 }}>
          <div className="glass-card modal-card" style={{ width: '450px', background: '#121929' }}>
            <h3 style={{ marginBottom: '20px' }}>Create New Portfolio</h3>
            <form onSubmit={handleCreatePortfolio}>
              <div className="form-group">
                <label>Portfolio Name</label>
                <input 
                  type="text" 
                  value={newPortfolioName} 
                  onChange={(e) => setNewPortfolioName(e.target.value)} 
                  className="form-control"
                  placeholder="e.g. Long-term Growth, Crypto Play, Tax Harvesting"
                  required 
                />
              </div>
              <div className="form-group">
                <label>Description</label>
                <textarea 
                  value={newPortfolioDesc} 
                  onChange={(e) => setNewPortfolioDesc(e.target.value)} 
                  className="form-control"
                  rows={3}
                  placeholder="Describe the objective of this portfolio..."
                />
              </div>
              <div className="form-group">
                <label>Currency</label>
                <select
                  value={newPortfolioCurrency}
                  onChange={(e) => setNewPortfolioCurrency(e.target.value)}
                  className="form-control"
                >
                  <option value="USD">USD - US Dollar</option>
                  <option value="EUR">EUR - Euro</option>
                  <option value="GBP">GBP - British Pound</option>
                  <option value="JPY">JPY - Japanese Yen</option>
                  <option value="CHF">CHF - Swiss Franc</option>
                  <option value="CAD">CAD - Canadian Dollar</option>
                  <option value="AUD">AUD - Australian Dollar</option>
                  <option value="NZD">NZD - New Zealand Dollar</option>
                  <option value="CNY">CNY - Chinese Yuan</option>
                  <option value="INR">INR - Indian Rupee</option>
                </select>
              </div>
              <div style={{ display: 'flex', justifyContent: 'flex-end', gap: '12px', marginTop: '24px' }}>
                <button type="button" onClick={() => setShowNewPortfolioModal(false)} className="btn btn-secondary">Cancel</button>
                <button type="submit" className="btn btn-primary">Create Portfolio</button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
