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
 * 1. If the browser's copy says the asset is empty, confirm that first — the probe below
 *    *deletes* an empty asset, and a click on a trash icon has never been a confirmation.
 * 2. `DELETE /assets/<id>` with no body. If the asset is empty the server deletes it and
 *    answers 204. If it is not, the server answers 409 with the count **it** has.
 * 3. The human confirms against that count — not against one rendered from a list the
 *    browser may have had open for ten minutes.
 * 4. `DELETE /assets/<id>` again, naming the transaction ids. The server deletes exactly
 *    those, and refuses if the set no longer matches, so a transaction that arrived
 *    between the look and the delete is a refusal rather than a casualty.
 *
 * Two dialogs happen in exactly one case: the browser believed the asset was empty and
 * the server says it is not. That is the browser being wrong about its own data, and a
 * second look is the correct price for it.
 *
 * `confirmDialog` and `fetchImpl` are parameters rather than globals for the same reason
 * `csv.ts` takes a fetch: the destructive decision is the thing worth testing, and it
 * should not need a rendered component or a stubbed `window` to be tested.
 */
export type AssetDeleteOutcome =
  /** The asset is gone. */
  | { kind: 'deleted' }
  /** A human said no. Nothing was sent, or nothing after the question. */
  | { kind: 'cancelled' }
  /**
   * The rows moved while the human was deciding, so the ids this module has are no
   * longer the ids on the server. Retrying with the same list fails the same way — the
   * caller has to refetch before a second attempt can mean anything.
   */
  | { kind: 'changed' }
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
 * What a human agrees to when the browser believes there is nothing under the asset.
 *
 * Needed because the probe is not a read: an empty asset is deleted by it. Without this
 * the flow deletes on the first click, which is one click fewer than the flow this
 * function replaced ever allowed.
 */
export function emptyAssetMessage(symbol: string): string {
  return `${symbol} has no transactions. Deleting the asset removes it. This cannot be undone.`;
}

/**
 * The reason a refusal gets shown to a human. `asset_changed` is not here: it is its own
 * outcome kind, because its remedy (refetch, then ask again) is not the caller's "show a
 * message" path. Anything else is reported as a plain failure rather than paraphrased.
 */
function failureReason(status: number, body: ErrorBody | null): string {
  if (status === 400 && body?.error === 'foreign_transaction') {
    return 'the server refused because a transaction did not belong to this asset — nothing was deleted';
  }
  if (status === 400 && body?.error === 'malformed_body') {
    return 'the server could not read the request — nothing was deleted';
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
  const failed = (reason: string): AssetDeleteOutcome => ({ kind: 'failed', reason });

  // The probe deletes an empty asset, so it cannot also be the thing that asks.
  if (transactionIds.length === 0 && !confirmDialog(emptyAssetMessage(symbol))) {
    return { kind: 'cancelled' };
  }

  let probe: Response;
  try {
    probe = await fetchImpl(url, { method: 'DELETE' });
  } catch {
    return failed('Failed to delete asset');
  }
  if (probe.ok) return { kind: 'deleted' };

  const probeBody = (await probe.json().catch(() => null)) as ErrorBody | null;

  // Only the "this asset still has transactions" refusal is recoverable by asking a
  // human. A 404, a 403, or a 500 is not a question, and pretending otherwise would put
  // a confirm dialog in front of an error the user cannot act on.
  if (probe.status !== 409 || probeBody?.error !== 'asset_not_empty') {
    return failed(failureReason(probe.status, probeBody));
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
    return failed('Failed to delete asset');
  }
  if (res.ok) return { kind: 'deleted' };

  const body = (await res.json().catch(() => null)) as ErrorBody | null;
  if (res.status === 409 && body?.error === 'asset_changed') {
    return { kind: 'changed' };
  }
  return failed(failureReason(res.status, body));
}
