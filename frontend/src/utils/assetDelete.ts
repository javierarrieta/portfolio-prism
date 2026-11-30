import { apiFetch, API_BASE } from './apiFetch';

/**
 * Deleting an asset: one question, asked inside the click, and one request.
 *
 * The schema will not cascade quietly: `transactions.asset_id` references `assets(id)`
 * with no `ON DELETE CASCADE`, so an asset with transactions cannot be removed from
 * underneath them. The dialog used to promise "All associated transactions will be
 * removed" and then failed with a 500 — the promise was the bug, not the failure.
 *
 * So the flow says, in numbers, what is about to be destroyed, and then authorizes the
 * specific rows: `DELETE /assets/<id>` naming the transaction ids this screen is
 * showing. The server deletes exactly those and refuses if the set no longer matches,
 * so a stale list here costs a retry, never a surprise deletion.
 *
 * **The confirm is synchronous and precedes every request.** It used to sit after a
 * bodiless probe `DELETE`, which made the dialog wait on a network round-trip: on a
 * cold connection the click simply looked dead — the report this came from was
 * "clicking delete does nothing, it just sits there" — and a probe that failed outright
 * replaced the question with an error. A confirmation that arrives late is
 * indistinguishable from one that never arrives, so the question now has no `await` in
 * front of it and no network in front of it either.
 *
 * The probe went with the reason it existed. It was there to fetch the server's count so
 * the human could confirm a number the browser had not rendered; asked synchronously,
 * the dialog cannot show a number a probe returned. What was left was a round-trip whose
 * only job was to notice that the rows had moved — which the delete itself already
 * notices, with the same answer (`asset_changed`) and the same remedy (refresh, then ask
 * again). The endpoint still answers a bodiless `DELETE` as the question and
 * `asset_delete_test.rs` still pins that, but nothing in this app sends one any more, so
 * `asset_not_empty` is unreachable from here. That is why a 409 which is not
 * `asset_changed` is read as a plain failure rather than as an invitation to refresh.
 *
 * `confirmDialog` and `fetchImpl` are parameters rather than globals for the same reason
 * `csv.ts` takes a fetch: the destructive decision is the thing worth testing, and it
 * should not need a rendered component or a stubbed `window` to be tested.
 */
export type AssetDeleteOutcome =
  /** The asset is gone. */
  | { kind: 'deleted' }
  /** A human said no. Nothing was sent. */
  | { kind: 'cancelled' }
  /**
   * The rows on the server are not the rows this screen showed, so the ids this module
   * has are no longer the ids on the server. Retrying with the same list fails the same
   * way — the caller has to refetch before a second attempt can mean anything.
   */
  | { kind: 'changed' }
  | { kind: 'failed'; reason: string };

interface ErrorBody {
  error?: string;
  detail?: string;
  transactions?: number;
}

/**
 * What a human agrees to when this screen shows rows under the asset.
 *
 * The message is the whole safety of the flow, so it is built here rather than at the call
 * site — and it says "this screen shows" rather than "it has" for the same reason
 * `emptyAssetMessage` does, below. The count is the caller's array, which is rendered
 * state, and a non-empty array is no more verifiable from the client than an empty one:
 * the rows can have moved since the page loaded, and nothing on this screen prints a
 * transaction count the human could recount. Claiming `VTI has 412 transactions` would be
 * the client asserting a server fact it cannot check on the way to destroying it. The
 * server is the one that can check, and it does — with `asset_changed`.
 */
export function confirmMessage(symbol: string, transactions: number): string {
  const plural = transactions === 1 ? '' : 's';
  return (
    `This screen shows ${transactions} transaction${plural} for ${symbol}. Deleting the ` +
    `asset deletes all of them — the tax lots they form and any realized P&L with them. ` +
    'This cannot be undone.'
  );
}

/**
 * What a human agrees to when this screen shows nothing under the asset.
 *
 * A separate message because the thing being given up is different — no lots, no P&L —
 * and because "0 transactions" is not something anyone should have to parse while deciding
 * whether to destroy a holding.
 *
 * The empty case is where the client's copy is most likely to be wrong, and it is worth
 * naming why: `GET /portfolios/` answers every asset with `transactions: []` and only the
 * detail route fills it in, so an empty list can mean "nothing under this asset" or "this
 * page never got the rows". The client cannot tell those apart and must not claim it can.
 * The server can, and does: naming nothing against a non-empty asset fails the set
 * equality with `asset_changed`, so the worst a wrong emptiness can buy is a refusal and a
 * refresh.
 */
export function emptyAssetMessage(symbol: string): string {
  return (
    `This screen shows no transactions for ${symbol}. Deleting the asset removes it. ` +
    'This cannot be undone.'
  );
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
  const failed = (reason: string): AssetDeleteOutcome => ({ kind: 'failed', reason });

  // The question, with nothing before it: no `await`, no request, no round-trip. This is
  // the user-activation window a native dialog wants, and it is also the only way the
  // click is ever visibly *answered*.
  //
  // The number offered is the one this screen is holding, not one the server re-reported,
  // and the safety does not rest on the human checking it: the server deletes the named set
  // only if it still matches exactly, so a stale count here produces `changed` and a
  // refresh rather than a deletion nobody approved. That is also why both messages say
  // *this screen shows* — the caller's array is rendered state, and neither an empty one
  // nor a full one is proof of what is stored.
  const count = transactionIds.length;
  const question = count === 0 ? emptyAssetMessage(symbol) : confirmMessage(symbol, count);
  if (!confirmDialog(question)) return { kind: 'cancelled' };

  let res: Response;
  try {
    res = await fetchImpl(`${API_BASE}/assets/${assetId}`, {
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
