/** One listing per row, keyed by the provider's own symbol.
 *
 * Two listings of one fund have identical names — that is not a bug in the data, it is what
 * a fund quoted in six venues looks like — so the ticker and the venue are what tell them
 * apart. The create path sends the listing's MIC (`mic`), never `exch_code` — a human
 * choosing a listing is choosing where it trades, and the provider symbol is derived
 * server-side from that. `mic` is `null` when the provider's code names zero or more than
 * one venue; a picked listing with no MIC is priced by its label instead.
 */
export type Candidate = {
  provider_symbol: string;
  exch_code: string;
  mic: string | null;
  name: string;
};

export default function ListingPicker({ candidates, onPick }: {
  candidates: Candidate[];
  onPick: (c: Candidate) => void;
}) {
  if (candidates.length === 0) return null;
  return (
    <ul className="listing-picker">
      {candidates.map((c) => (
        <li key={c.provider_symbol}>
          <button type="button" className="btn btn-secondary" onClick={() => onPick(c)}>
            <span className="listing-symbol">{c.provider_symbol}</span>{' '}
            <span className="listing-venue">{c.exch_code}</span>{' '}
            <span className="listing-name">{c.name}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}
