import { it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import ListingPicker from '../../components/ListingPicker';

const twoListings = [
  { provider_symbol: 'VWCE.DE', exch_code: 'GER', name: 'Vanguard FTSE All-World' },
  { provider_symbol: 'VWCE.MI', exch_code: 'MIL', name: 'Vanguard FTSE All-World' },
];

it('shows both listings apart, because their names are identical', () => {
  render(<ListingPicker candidates={twoListings} onPick={() => {}} />);
  expect(screen.getAllByText('Vanguard FTSE All-World')).toHaveLength(2);
  expect(screen.getByText('VWCE.DE')).toBeInTheDocument();
  expect(screen.getByText('VWCE.MI')).toBeInTheDocument();
});

it('hands back a venue, and never a provider symbol as the label', async () => {
  const onPick = vi.fn();
  render(<ListingPicker candidates={twoListings} onPick={onPick} />);
  await userEvent.click(screen.getByRole('button', { name: /VWCE\.MI/ }));
  // The whole point of D3: what travels to the server is the MIC, not 'VWCE.MI'.
  expect(onPick).toHaveBeenCalledWith(expect.objectContaining({ exch_code: 'MIL' }));
  expect(onPick.mock.calls[0][0]).not.toHaveProperty('symbol');
});
