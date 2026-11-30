import { describe, it, expect } from 'vitest';
import { deleteAsset, confirmMessage, type AssetDeleteOutcome } from '../../utils/assetDelete';

/**
 * The asset-delete flow, and specifically the part of it that destroys tax history.
 *
 * What this file replaced: one `DELETE`, a dialog promising "All associated transactions
 * will be removed", and a 500 when the schema refused — because `transactions.asset_id`
 * has no `ON DELETE CASCADE` and the promise was never true. The flow is two requests
 * now, and the interesting failures are all about what happens *between* them.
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
 * @param replies one per request, in order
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
  it('asks before an empty asset is deleted, then deletes on the probe', async () => {
    // The probe is not a read: an empty asset is deleted by it. A click on a trash icon
    // is not a confirmation, and the flow this replaced confirmed on every delete.
    const { calls, fn } = transport(reply(204));
    const asked: string[] = [];

    const out = await deleteAsset(7, 'VTI', [], (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'deleted' });
    expect(asked).toHaveLength(1);
    expect(asked[0]).toContain('VTI has no transactions');
    expect(calls).toHaveLength(1);
    expect(calls[0].method).toBe('DELETE');
    expect(calls[0].body).toBeUndefined();
  });

  it('sends nothing at all when an empty asset is declined', async () => {
    // Declining has to mean no request, not "ask the server whether it is safe".
    const { calls, fn } = transport(reply(204));

    const out = await deleteAsset(7, 'VTI', [], () => false, fn);

    expect(out).toEqual({ kind: 'cancelled' });
    expect(calls).toHaveLength(0);
  });

  it('asks again when the server contradicts the browser about an empty asset', async () => {
    // The one two-dialog case, and the only one worth having: the browser believed there
    // was nothing under the asset and the server says there are 4. The second dialog is
    // the server's number, which is the one the delete acts on.
    const { fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '4 transaction(s)…', transactions: 4 }),
      reply(204),
    );
    const asked: string[] = [];

    const out = await deleteAsset(7, 'VTI', [], (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'deleted' });
    expect(asked).toHaveLength(2);
    expect(asked[1]).toContain('4 transactions');
  });

  it('asks, then names the ids it was shown', async () => {
    const { calls, fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '3 transaction(s)…', transactions: 3 }),
      reply(204),
    );
    const asked: string[] = [];

    const out = await deleteAsset(7, 'VTI', IDS, (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'deleted' });
    expect(calls).toHaveLength(2);
    expect(asked).toHaveLength(1);
    expect(JSON.parse(calls[1].body ?? '{}')).toEqual({ transaction_ids: IDS });
  });

  it('sends the count the server reported, not the length of the client list', async () => {
    // The client's copy is a rendering, and it can be stale. The number a human confirms
    // against has to be the number the delete will act on.
    const { fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '9 transaction(s)…', transactions: 9 }),
      reply(204),
    );
    const asked: string[] = [];

    await deleteAsset(7, 'VTI', IDS, (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(asked[0]).toContain('9 transactions');
    expect(asked[0]).not.toContain('3 transactions');
  });

  it('sends nothing when the human says no', async () => {
    const { calls, fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '3 transaction(s)…', transactions: 3 }),
      reply(204),
    );

    const out = await deleteAsset(7, 'VTI', IDS, () => false, fn);

    expect(out).toEqual({ kind: 'cancelled' });
    expect(calls).toHaveLength(1);
  });

  it('reports a changed set as changed, not as a failure to retry blindly', async () => {
    // The race the id list exists to close: something wrote between the look and the
    // delete. The refusal is the correct outcome; the claim here is that it arrives as
    // its own kind, because the remedy is a refetch and not another attempt with the
    // same stale ids.
    const { fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '3 transaction(s)…', transactions: 3 }),
      reply(409, { error: 'asset_changed', detail: 'the asset now has 4…', transactions: 4 }),
    );

    const out: AssetDeleteOutcome = await deleteAsset(7, 'VTI', IDS, () => true, fn);

    expect(out).toEqual({ kind: 'changed' });
  });

  it('says nothing was deleted when the server could not read the request', async () => {
    // A 400 from a body the server refused to parse is not "Failed to delete asset": the
    // caller deserves to know the refusal came before anything was touched.
    const { fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '3 transaction(s)…', transactions: 3 }),
      reply(400, { error: 'malformed_body', detail: 'not JSON' }),
    );

    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);

    expect(out.kind === 'failed' && out.reason).toContain('could not read the request');
  });

  it('names a refused foreign transaction instead of paraphrasing it away', async () => {
    const { fn } = transport(
      reply(409, { error: 'asset_not_empty', detail: '3 transaction(s)…', transactions: 3 }),
      reply(400, { error: 'foreign_transaction', detail: 'transaction 99 is not asset 7’s' }),
    );

    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);

    expect(out.kind === 'failed' && out.reason).toContain('did not belong to this asset');
  });

  it('does not offer a confirm for a refusal that is not a question', async () => {
    // A 404 is not "tell me more about your decision". Putting a confirm in front of an
    // inactionable error is how a user ends up clicking through into a failure.
    const { calls, fn } = transport(reply(404, { error: 'not_found' }));
    const asked: string[] = [];

    const out = await deleteAsset(7, 'VTI', IDS, (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out).toEqual({ kind: 'failed', reason: 'Failed to delete asset' });
    expect(asked).toEqual([]);
    expect(calls).toHaveLength(1);
  });

  it('does not read just any conflict as permission to cascade', async () => {
    // The half the 404 case cannot reach: a 409 that is *not* "this asset still has
    // transactions". Treating every conflict as that one would put a "delete N
    // transactions?" dialog in front of an unrelated conflict and then send a cascade
    // nobody authorized against the reason the server actually gave.
    const { calls, fn } = transport(reply(409, { error: 'something_else', detail: 'unrelated' }));
    const asked: string[] = [];

    const out = await deleteAsset(7, 'VTI', IDS, (m) => {
      asked.push(m);
      return true;
    }, fn);

    expect(out.kind).toBe('failed');
    expect(asked).toEqual([]);
    expect(calls).toHaveLength(1);
  });

  it('survives a transport failure without claiming success', async () => {
    const fn = (async () => {
      throw new Error('network down');
    }) as unknown as typeof fetch;

    const out = await deleteAsset(7, 'VTI', IDS, () => true, fn);
    expect(out).toEqual({ kind: 'failed', reason: 'Failed to delete asset' });
  });
});

describe('confirmMessage', () => {
  it('says what is being destroyed, in numbers', () => {
    const m = confirmMessage('DEGIRO AAPL', 412);
    expect(m).toContain('DEGIRO AAPL');
    expect(m).toContain('412 transactions');
    expect(m).toContain('tax lots');
    expect(m).toContain('cannot be undone');
  });

  it('is not "1 transactions"', () => {
    expect(confirmMessage('VTI', 1)).toContain('1 transaction.');
  });
});
