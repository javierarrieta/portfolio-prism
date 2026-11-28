import { apiFetch, API_BASE } from './apiFetch';

/**
 * Deleting an asset, and the two requests it takes.
 *
 * The schema will not cascade quietly: `transactions.asset_id` references `assets(id)`
 * with no `ON DELETE CASCADE`, so an asset with transactions cannot be removed from
 * underneath them. The dialog used to promise "All associated transactions will be
 * removed" and then failed with a 500 — the promise was the bug, not the failure.
 *
 * So the flow asks, shows a human what is about to be destroyed, and then authorizes
 * the specific rows:
 *
 * 1. `DELETE /assets/<id>` with no body. If the asset is empty the server deletes it and
 *    answers 204. If it is not, the server answers 409 with the count **it** has.
 * 2. The human confirms against that count — not against one rendered from a list the
 *    browser may have had open for ten minutes.
 * 3. `DELETE /assets/<id>` again, naming the transaction ids. The server deletes exactly
 *    those, and refuses if the set no longer matches, so a transaction that arrived
 *    between the look and the delete is a refusal rather than a casualty.
 *
 * `confirmDialog` and `fetchImpl` are parameters rather than globals for the same reason
 * `csv.ts` takes a fetch: the destructive decision is the thing worth testing, and it
 * should not need a rendered component or a stubbed `window` to be tested.
 */
export type AssetDeleteOutcome =
  | { kind: 'deleted' }
  | { kind: 'cancelled' }
  | { kind: 'failed'; reason: string };

interface ErrorBody {
  error?: string;
  detail?: string;
  transactions?: number;
}

/** The message is the whole safety of the flow, so it is built here rather than at the call site. */
export function confirmMessage(symbol: string, transactions: number): string {
  const plural = transactions === 1 ? '' : 's';
  return (
    `${symbol} has ${transactions} transaction${plural}. Deleting the asset deletes all of ` +
    `them — the tax lots they form and any realized P&L with them. This cannot be undone.`
  );
}

/**
 * The reason a refusal gets shown to a human. `asset_changed` is the one worth words of
 * its own: it means the world moved while the dialog was open, and "try again" is the
 * whole remedy. Anything else is reported as a plain failure rather than paraphrased.
 */
function failureReason(status: number, body: ErrorBody | null): string {
  if (status === 409 && body?.error === 'asset_changed') {
    return 'the transactions changed while you were deciding — nothing was deleted, please try again';
  }
  if (status === 400 && body?.error === 'foreign_transaction') {
    return 'the server refused because a transaction did not belong to this asset — nothing was deleted';
  }
  return 'Failed to delete asset';
}

export async function deleteAsset(
  assetId: number,
  symbol: string,
  transactionIds: number[],
  confirmDialog: (message: string) => boolean = confirm,
  fetchImpl: typeof apiFetch = apiFetch,
): Promise<AssetDeleteOutcome> {
  const url = `${API_BASE}/assets/${assetId}`;

  let probe: Response;
  try {
    probe = await fetchImpl(url, { method: 'DELETE' });
  } catch {
    return { kind: 'failed', reason: 'Failed to delete asset' };
  }
  if (probe.ok) return { kind: 'deleted' };

  const probeBody = (await probe.json().catch(() => null)) as ErrorBody | null;

  // Only the "this asset still has transactions" refusal is recoverable by asking a
  // human. A 404, a 403, or a 500 is not a question, and pretending otherwise would put
  // a confirm dialog in front of an error the user cannot act on.
  if (probe.status !== 409 || probeBody?.error !== 'asset_not_empty') {
    return { kind: 'failed', reason: failureReason(probe.status, probeBody) };
  }

  // The server's count when it has one. Falling back to the client's list is a last
  // resort for a body that arrived without the field, not the normal path.
  const count = probeBody.transactions ?? transactionIds.length;
  if (!confirmDialog(confirmMessage(symbol, count))) return { kind: 'cancelled' };

  let res: Response;
  try {
    res = await fetchImpl(url, {
      method: 'DELETE',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ transaction_ids: transactionIds }),
    });
  } catch {
    return { kind: 'failed', reason: 'Failed to delete asset' };
  }
  if (res.ok) return { kind: 'deleted' };

  return { kind: 'failed', reason: failureReason(res.status, await res.json().catch(() => null)) };
}
