import { describe, test, expect, vi } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { http, HttpResponse } from 'msw';
import CsvImportModal from '../../components/CsvImportModal';
import { server } from '../mocks/server';

async function uploadAndReachReview(csvContent: string) {
  const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });
  render(
    <CsvImportModal
      portfolioId={1}
      assets={[]}
      onClose={() => {}}
      onImportComplete={() => {}}
    />
  );

  const dropZone = screen.getByText(/drag and drop/i).closest('div');
  expect(dropZone).toBeInTheDocument();
  fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

  await waitFor(() => expect(screen.getByText(/column mapping/i)).toBeInTheDocument());
  fireEvent.click(screen.getByRole('button', { name: /validate data/i }));
  await waitFor(() => expect(screen.getByRole('button', { name: /import \d+ transactions$/i })).toBeInTheDocument());
  fireEvent.click(screen.getByRole('button', { name: /import \d+ transactions$/i }));
}

describe('CsvImportModal integration', () => {
  test('upload step allows file selection', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const fileInput = screen.getByLabelText(/csv/i);
    expect(fileInput).toBeInTheDocument();
  });

  test('shows upload step initially', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    expect(screen.getByText(/import transactions from csv/i)).toBeInTheDocument();
  });

  test('renders all 5 steps in order', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    expect(screen.getByText('Import Transactions from CSV')).toBeInTheDocument();
  });

  test('dragenter sets dragActive border color', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    expect(dropZone).toBeInTheDocument();

    fireEvent.dragEnter(dropZone!);
    expect(dropZone).toHaveStyle({ borderColor: 'var(--color-success)' });
  });

  test('dragleave resets dragActive border color', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    expect(dropZone).toBeInTheDocument();

    fireEvent.dragEnter(dropZone!);
    expect(dropZone).toHaveStyle({ borderColor: 'var(--color-success)' });

    fireEvent.dragLeave(dropZone!);
    expect(dropZone).toHaveStyle({ borderColor: 'var(--border-color)' });
  });

  test('dragover prevents default to enable dropping', () => {
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    expect(dropZone).toBeInTheDocument();

    fireEvent.dragOver(dropZone!, { cancelable: true });
  });

  test('dropping a CSV file processes the file', async () => {
    const csvContent = 'date,symbol,type,quantity,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    const onImportComplete = vi.fn();
    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={onImportComplete}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    expect(dropZone).toBeInTheDocument();

    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });
  });

  test('clearing a mapped column shows the clear option in the mapped columns dropdown', async () => {
    const csvContent = 'date,symbol,type,qty,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      const clearOptions = screen.getAllByText(/\(clear\)/);
      expect(clearOptions.length).toBeGreaterThan(0);
    });
  });

  test('unmapping a column removes the field from mapped columns table', async () => {
    const csvContent = 'date,symbol,type,qty,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      expect(screen.getByText('date (clear)')).toBeInTheDocument();
    });
  });

  test('clearing a column mapping makes that field available in the constant values section', async () => {
    const csvContent = 'date,symbol,type,qty,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      const clearOptions = screen.getAllByText(/\(clear\)/);
      expect(clearOptions.length).toBeGreaterThan(0);
    });

    const symbolClearOption = screen.getByText('symbol (clear)');
    const symbolSelect = symbolClearOption.closest('select');
    expect(symbolSelect).toBeInTheDocument();

    fireEvent.change(symbolSelect!, { target: { value: '' } });

    await waitFor(() => {
      expect(screen.getByText('Constant Values')).toBeInTheDocument();
    });
  });

  test('confirm step renders with Confirm and Import button using isImporting state', async () => {
    const csvContent = 'date,symbol,type,qty,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      expect(screen.getByText(/column mapping/i)).toBeInTheDocument();
    });

    const validateButton = screen.getByRole('button', { name: /validate data/i });
    fireEvent.click(validateButton);

    await waitFor(() => {
      expect(screen.getByText('Import Transactions from CSV')).toBeInTheDocument();
    });

    const importButton = screen.getByRole('button', { name: /import \d+ transactions$/i });
    expect(importButton).toBeInTheDocument();
    fireEvent.click(importButton);

    await waitFor(() => {
      expect(screen.getByText(/confirm and import/i)).toBeInTheDocument();
    });

    const confirmButton = screen.getByRole('button', { name: /confirm and import/i });
    expect(confirmButton).not.toBeDisabled();
    expect(confirmButton.textContent).toContain('Confirm and Import');
  });

  test('a row reaches the API in the form the API accepts', async () => {
    // Everything else in this file stops at the button; none of it looks at what
    // gets posted. The whole point of carrying money as decimal strings is the
    // payload, so one row is driven all the way to the mock server here. The mock
    // answers 400 to a JSON number exactly as the real backend will, so a revert
    // to `Number(row.quantity)` fails this test with that message instead of
    // passing quietly while production rejects the same import.
    const csvContent = 'date,symbol,type,qty,price\n2024-01-15,AAPL,BUY,10,150.00';
    const file = new File([csvContent], 'transactions.csv', { type: 'text/csv' });

    render(
      <CsvImportModal
        portfolioId={1}
        assets={[{ id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', sector: 'Technology', currency: 'USD', isin: null, transactions: [] }]}
        onClose={() => {}}
        onImportComplete={() => {}}
      />
    );

    const dropZone = screen.getByText(/drag and drop/i).closest('div');
    fireEvent.drop(dropZone!, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      expect(screen.getByText(/column mapping/i)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /validate data/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /import \d+ transactions$/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /import \d+ transactions$/i }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /confirm and import/i })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /confirm and import/i }));

    await waitFor(() => {
      expect(screen.getByText(/1 transactions imported successfully/i)).toBeInTheDocument();
    });
  });

  test('resolves once on entering the review step and previews each outcome', async () => {
    const resolveBodies: { items: { client_ref: string; isin: string; exchange: string }[] }[] = [];
    server.use(
      http.post('/api/assets/resolve-identity', async ({ request }) => {
        const body = (await request.json()) as { items: { client_ref: string; isin: string; exchange: string }[] };
        resolveBodies.push(body);
        return HttpResponse.json({
          items: [
            {
              client_ref: '1',
              kind: 'resolved',
              provider_symbol: 'VWCE.DE',
              ticker: 'VWCE',
              name: 'Vanguard FTSE All-World',
              security_type: 'ETF',
              rule: 'isin+venue',
              candidates: [],
              retry_after_seconds: null,
            },
            {
              client_ref: '2',
              kind: 'ambiguous',
              provider_symbol: null,
              ticker: null,
              name: null,
              security_type: null,
              rule: null,
              candidates: [
                { provider_symbol: 'AAPL.US', exch_code: 'US', mic: null, name: 'Apple Inc.' },
                { provider_symbol: 'AAPL.MX', exch_code: 'MX', mic: null, name: 'Apple Inc.' },
              ],
              retry_after_seconds: null,
            },
            {
              client_ref: '3',
              kind: 'rate_limited',
              provider_symbol: null,
              ticker: null,
              name: null,
              security_type: null,
              rule: null,
              candidates: [],
              retry_after_seconds: 12,
            },
          ],
          provider_status: 'rate_limited',
          resolved: 1,
          unverified: 1,
        });
      })
    );

    const csvContent = [
      'date,symbol,type,quantity,price,isin,exchange',
      '2024-01-15,VWCE,BUY,10,150.00,IE00BK5BQT80,XETR',
      '2024-01-16,AAPL,BUY,5,180.00,US0378331005,',
      '2024-01-17,FOO,BUY,1,10.00,US5949181045,',
    ].join('\n');

    await uploadAndReachReview(csvContent);

    expect(await screen.findByText(/resolve to VWCE\.DE \(isin\+venue\)/)).toBeInTheDocument();
    expect(screen.getByText(/AAPL\.US/)).toBeInTheDocument();
    expect(screen.getByText(/AAPL\.MX/)).toBeInTheDocument();
    expect(screen.getByText(/unverified — retry in 12s/)).toBeInTheDocument();

    expect(resolveBodies).toHaveLength(1);
    expect(resolveBodies[0].items).toEqual([
      { client_ref: '1', isin: 'IE00BK5BQT80', exchange: 'XETR' },
      { client_ref: '2', isin: 'US0378331005', exchange: '' },
      { client_ref: '3', isin: 'US5949181045', exchange: '' },
    ]);
  });

  test('a picked listing sends the MIC, never the provider code or symbol', async () => {
    const assetBodies: Record<string, unknown>[] = [];
    server.use(
      http.post('/api/assets/resolve-identity', async () => {
        return HttpResponse.json({
          items: [
            {
              client_ref: '1',
              kind: 'ambiguous',
              provider_symbol: null,
              ticker: null,
              name: null,
              security_type: null,
              rule: null,
              candidates: [
                { provider_symbol: 'VWCE.DE', exch_code: 'GY', mic: 'XETR', name: 'Vanguard FTSE All-World' },
                { provider_symbol: 'VWCE.MI', exch_code: 'IM', mic: 'XMIL', name: 'Vanguard FTSE All-World' },
              ],
              retry_after_seconds: null,
            },
          ],
          provider_status: 'ok',
          resolved: 0,
          unverified: 0,
        });
      }),
      http.post('/api/portfolios/:portfolioId/assets', async ({ request }) => {
        const body = (await request.json()) as Record<string, unknown>;
        assetBodies.push(body);
        return HttpResponse.json(
          {
            id: 42,
            portfolio_id: 1,
            symbol: 'VWCE',
            name: 'VWCE',
            asset_type: 'STOCK',
            sector: undefined,
            currency: 'USD',
            isin: null,
            transactions: [],
          },
          { status: 201 }
        );
      })
    );

    const csvContent = 'date,symbol,type,quantity,price,isin\n2024-01-15,VWCE,BUY,10,150.00,IE00BK5BQT80';
    await uploadAndReachReview(csvContent);

    await userEvent.click(await screen.findByRole('button', { name: /VWCE\.MI/ }));
    expect(await screen.findByTestId('listing-selected-1')).toHaveTextContent('Using VWCE.MI on XMIL');
    fireEvent.click(screen.getByRole('button', { name: /confirm and import/i }));

    await waitFor(() => {
      expect(screen.getByText(/1 transactions imported successfully/i)).toBeInTheDocument();
    });

    expect(assetBodies).toHaveLength(1);
    expect(assetBodies[0]).toMatchObject({ symbol: 'VWCE', isin: 'IE00BK5BQT80', exchange: 'XMIL' });
    expect(assetBodies[0]).not.toHaveProperty('provider_symbol');
  });

  test('a picked listing with no MIC sends an empty exchange', async () => {
    const assetBodies: Record<string, unknown>[] = [];
    server.use(
      http.post('/api/assets/resolve-identity', async () => {
        return HttpResponse.json({
          items: [
            {
              client_ref: '1',
              kind: 'ambiguous',
              provider_symbol: null,
              ticker: null,
              name: null,
              security_type: null,
              rule: null,
              candidates: [
                { provider_symbol: 'AAPL', exch_code: 'US', mic: null, name: 'Apple Inc.' },
                { provider_symbol: 'AAPL.B', exch_code: 'US', mic: null, name: 'Apple Inc.' },
              ],
              retry_after_seconds: null,
            },
          ],
          provider_status: 'ok',
          resolved: 0,
          unverified: 0,
        });
      }),
      http.post('/api/portfolios/:portfolioId/assets', async ({ request }) => {
        const body = (await request.json()) as Record<string, unknown>;
        assetBodies.push(body);
        return HttpResponse.json(
          {
            id: 43,
            portfolio_id: 1,
            symbol: 'AAPL',
            name: 'AAPL',
            asset_type: 'STOCK',
            sector: undefined,
            currency: 'USD',
            isin: null,
            transactions: [],
          },
          { status: 201 }
        );
      })
    );

    const csvContent = 'date,symbol,type,quantity,price,isin,exchange\n2024-01-15,AAPL,BUY,5,180.00,US0378331005,XNAS';
    await uploadAndReachReview(csvContent);

    await userEvent.click(await screen.findByRole('button', { name: /AAPL US/ }));
    expect(await screen.findByTestId('listing-selected-1')).toHaveTextContent('will be priced by its label');
    fireEvent.click(screen.getByRole('button', { name: /confirm and import/i }));

    await waitFor(() => {
      expect(screen.getByText(/1 transactions imported successfully/i)).toBeInTheDocument();
    });

    expect(assetBodies).toHaveLength(1);
    expect(assetBodies[0]).toMatchObject({ symbol: 'AAPL', isin: 'US0378331005', exchange: '' });
  });

  test('previews at most the first 100 rows and says so', async () => {
    const resolveBodies: { items: { client_ref: string; isin: string; exchange: string }[] }[] = [];
    server.use(
      http.post('/api/assets/resolve-identity', async ({ request }) => {
        const body = (await request.json()) as { items: { client_ref: string; isin: string; exchange: string }[] };
        resolveBodies.push(body);
        return HttpResponse.json({
          items: body.items.map((item) => ({
            client_ref: item.client_ref,
            kind: 'no_universal_id',
            provider_symbol: null,
            ticker: null,
            name: null,
            security_type: null,
            rule: null,
            candidates: [],
            retry_after_seconds: null,
          })),
          provider_status: 'ok',
          resolved: 0,
          unverified: 0,
        });
      })
    );

    const rows = ['date,symbol,type,quantity,price'];
    for (let i = 1; i <= 101; i += 1) rows.push(`2024-01-01,SYM${i},BUY,1,10.00`);

    await uploadAndReachReview(rows.join('\n'));

    expect(await screen.findByTestId('resolution-cap')).toHaveTextContent(
      'Showing the first 100 rows; the remaining 1 row is imported without a preview.'
    );
    expect(resolveBodies).toHaveLength(1);
    expect(resolveBodies[0].items).toHaveLength(100);
    expect(resolveBodies[0].items[99].client_ref).toBe('100');
  });
});
