import { describe, it, expect } from 'vitest';
import { deleteAsset, confirmMessage, emptyAssetMessage, type AssetDeleteOutcome } from '../../utils/assetDelete';

/**
 * The asset-delete flow, and specifically the part of it that destroys tax history.
 *
 * What this file replaced, in two steps. First: one `DELETE`, a dialog promising "All
 * associated transactions will be removed", and a 500 when the schema refused — because
 * `transactions.asset_id` has no `ON DELETE CASCADE` and the promise was never true.
 * Then, in the rewrite that fixed that: the dialog moved *after* a probe request, so the
 * confirmation waited on a network round-trip and a slow one looked like a dead button.
 * Both mistakes are pinned here — the second one by `the dialog opens before a single
 * byte is sent`, which is the only test in the suite that looks at the order rather than
 * the outcome.
 */

interface Recorded {
  url: string;
  method?: string;
  body?: string;
}

function reply(status: number, body?: unknown) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => (body === undefined ? null : body),
  } as unknown as Response;
}

/**
 * @param replies one per request, in order; the last one repeats
 */
function transport(...replies: Response[]) {
  const calls: Recorded[] = [];
  let n = 0;
  const fn = async (input: RequestInfo | URL, init?: RequestInit) => {
    calls.push({ url: String(input), method: init?.method, body: init?.body as string | undefined });
    const next = replies[Math.min(n, replies.length - 1)];
    n += 1;
    return next;
  };
  return { calls, fn: fn as unknown as typeof fetch };
}

const IDS = [11, 12, 13];

describe('deleteAsset', () => {
  it('the dialog opens before a single byte is sent', async () => {
    // The regression this whole file exists for now. A confirm that waits on a request is
    // a confirm the browser may suppress and the user may read as a dead button, so the
    // contract is not just "question before network" — it is "question in the click's own
    // task", because that is what a native dialog needs and what makes a click visibly
    // answered.
    const order: string[] = [];
    const { fn } = transport(reply(204));

    const pending = deleteAsset(7, 'VTI', IDS, () => {
      order.push('confirm');
      return true;
    }, async (input, init) => {
      order.push('fetch');
      return fn(input, init);
    });

    // No `await` between the call and this line, which is the whole point: `deleteAsset`
    // has already run the confirm before it reaches its first `await`. Relative order
    // alone would not prove it — `['confirm', 'fetch']` is also what you get if an
    // `await` sits in front of the confirm, and that is exactly the shipped bug. Putting
    // a `await new Promise(r => setTimeout(r, 250))` above the confirm fails here with
    // `expected undefined to be 'confirm'`.
    expect(order[0]).toBe('confirm');
    await pending;
    expect(order).toEqual(['confirm', 'fetch']);
  });

  it('sends nothing at all when the human says no', async () => {
    for (const ids of [IDS, []]) {
      const { calls, fn } = transport(reply(204));
      const out = await deleteAsset(7, 'VTI', ids, () => false, fn);
      expect(out).toEqual({ kind: 'cancelled' });
      expect(calls).toEqual([]);
    }
  });

  it('asks what an empty asset is giving up, then deletes it', async () => {
    // An empty asset is deleted by the same authorized call as any other, with an empty
    // id list — the server's set equality holds against nothing. It is still confirmed:
    // a click on a trash icon has never been a confirmation.
    const asked: string[] = [];
    const { calls, fn } = transport(reply(204));

    const out = await deleteAsset(7, 'VTI', [], (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'deleted' });
    expect(asked).toHaveLength(1);
    expect(asked[0]).toContain('VTI');
    expect(asked[0]).toContain('no transactions');
    expect(asked[0]).toContain('cannot be undone');
    expect(calls).toHaveLength(1);
    expect(calls[0].method).toBe('DELETE');
    expect(JSON.parse(calls[0].body!)).toEqual({ transaction_ids: [] });
  });

  it('names the ids it was shown, in one request', async () => {
    const asked: string[] = [];
    const { calls, fn } = transport(reply(204));

    const out = await deleteAsset(7, 'VTI', IDS, (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'deleted' });
    expect(asked).toEqual([confirmMessage('VTI', 3)]);
    expect(calls).toHaveLength(1);
    expect(calls[0].url).toBe('/api/assets/7');
    expect(JSON.parse(calls[0].body!)).toEqual({ transaction_ids: IDS });
  });

  it('confirms exactly the count it is about to send', async () => {
    // The safety of the whole flow is that the number in the message and the set in the
    // body are the same number. Drift between them is the bug the two-request flow had.
    for (const ids of [[5], [5, 6], [5, 6, 7, 8]]) {
      const { calls, fn } = transport(reply(204));
      const asked: string[] = [];
      await deleteAsset(7, 'VTI', ids, (m) => {
        asked.push(m);
        return true;
      }, fn);
      // Asserted after the call, not inside the dialog: a flow that never asked would
      // otherwise fail here only by accident.
      expect(asked).toHaveLength(1);
      expect(asked[0]).toContain(`shows ${ids.length} transaction${ids.length === 1 ? '' : 's'} for VTI.`);
      expect(JSON.parse(calls[0].body!).transaction_ids).toEqual(ids);
    }
  });

  it('reports a changed set as changed, not as a failure to retry blindly', async () => {
    // The rows moved between the look and the click. The remedy is a refetch, so the
    // outcome has to be distinguishable from a plain failure the caller would retry.
    const { fn } = transport(reply(409, { error: 'asset_changed', detail: 'the asset now has 5 transaction(s)', transactions: 5 }));
    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);
    expect(out).toEqual({ kind: 'changed' });
  });

  it('reports a server that contradicts an empty list as changed', async () => {
    // The case the two-request flow used to catch with a second dialog: this screen showed
    // nothing under the asset and the server has four rows. Naming nothing fails the set
    // equality, so the answer is `changed` — a refetch, never a deletion of four rows
    // nobody was shown. This is the whole reason the empty confirm is allowed to quote the
    // client's count at all.
    const { calls, fn } = transport(
      reply(409, { error: 'asset_changed', detail: 'the asset now has 4 transaction(s)', transactions: 4 }),
    );
    const out = await deleteAsset(7, 'VTI', [], () => true, fn);

    expect(out).toEqual({ kind: 'changed' });
    expect(calls).toHaveLength(1);
    expect(JSON.parse(calls[0].body!)).toEqual({ transaction_ids: [] });
  });

  it('does not read just any conflict as a changed set', async () => {
    // A 409 that is not `asset_changed` is not permission to refresh and try again.
    // Notably this is `asset_not_empty` — the answer to a bodiless probe this client no
    // longer sends. If a body ever went missing on the way, the safe reading is "failed",
    // not "the server wants the transactions gone".
    for (const error of ['asset_not_empty', 'something_else']) {
      const { fn } = transport(reply(409, { error, detail: 'no' }));
      const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);
      expect(out).toEqual({ kind: 'failed', reason: 'Failed to delete asset' });
    }
  });

  it('says nothing was deleted when the server could not read the request', async () => {
    const { fn } = transport(reply(400, { error: 'malformed_body', detail: 'the body was not `{"transaction_ids":[…]}` JSON' }));
    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);
    expect(out).toEqual({ kind: 'failed', reason: 'the server could not read the request — nothing was deleted' });
  });

  it('names a refused foreign transaction instead of paraphrasing it away', async () => {
    const { fn } = transport(reply(400, { error: 'foreign_transaction', detail: 'transaction 99 is not a transaction of asset 7' }));
    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);
    expect(out).toEqual({ kind: 'failed', reason: 'the server refused because a transaction did not belong to this asset — nothing was deleted' });
  });

  it('asks exactly once, before the response, whatever the answer is', async () => {
    // One dialog, always. A 403, a 404 or a 500 is not something a human can approve past,
    // and the old flow's second dialog used to sit in front of exactly that.
    for (const status of [403, 404, 500]) {
      let asks = 0;
      const { fn } = transport(reply(status, { error: 'no' }));
      const out = await deleteAsset(7, 'VTI', IDS, () => {
        asks += 1;
        return true;
      }, fn);
      expect(asks).toBe(1);
      expect(out).toEqual({ kind: 'failed', reason: 'Failed to delete asset' });
    }
  });

  it('survives a transport failure without claiming success', async () => {
    const out: AssetDeleteOutcome = await deleteAsset(7, 'VTI', IDS, () => true, () => {
      throw new Error('offline');
    });
    expect(out).toEqual({ kind: 'failed', reason: 'Failed to delete asset' });
  });
});

describe('confirmMessage', () => {
  it('says what is being destroyed, in numbers', () => {
    const msg = confirmMessage('VTI', 412);
    expect(msg).toContain('VTI');
    expect(msg).toContain('412 transactions');
    expect(msg).toContain('tax lots');
    expect(msg).toContain('cannot be undone');
  });

  it('claims only what the screen can know', () => {
    // The same stance as `emptyAssetMessage`, and for the same reason: the count is the
    // caller's array, and a full array is as much a rendering as an empty one. Nothing on
    // the holdings table prints a transaction count, so a human cannot recount this number
    // either — the client gets to say what it is showing, and the server gets to say
    // whether that is still what it holds.
    const msg = confirmMessage('VTI', 412);
    expect(msg).toContain('This screen shows 412 transactions for VTI.');
    expect(msg).not.toContain('has 412 transactions');
  });

  it('is not "1 transactions"', () => {
    expect(confirmMessage('VTI', 1)).toContain('1 transaction for VTI.');
    expect(confirmMessage('VTI', 2)).toContain('2 transactions for VTI.');
  });
});

describe('emptyAssetMessage', () => {
  it('claims only what the screen can know', () => {
    // The count this flow confirms against is rendered state, and `GET /portfolios/`
    // answers every asset with `transactions: []`, so an empty list is not proof of an
    // empty asset. "has no transactions" would be a fact this client cannot check; "this
    // screen shows no transactions" is one it can. The server is the one that gets to say
    // otherwise, and it does so with `asset_changed`.
    const msg = emptyAssetMessage('VTI');
    expect(msg).toContain('This screen shows no transactions');
    expect(msg).not.toContain('has no transactions');
    expect(msg).toContain('cannot be undone');
  });
});
