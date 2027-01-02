interface DeleteBody {
  error?: string;
  detail?: string;
  transactions?: number | null;
}

export function deletePortfolioMessage(status: number, body: unknown): string {
  if (status !== 409) return 'Failed to delete portfolio';
  const b = (body ?? {}) as DeleteBody;
  if (b.error === 'portfolio_provenance_references') {
    const count = b.transactions;
    const countText = count != null ? ` (${count} transaction${count === 1 ? '' : 's'})` : '';
    return (b.detail ?? 'This portfolio is still referenced as transaction provenance.') + countText;
  }
  return 'Cannot delete portfolio: it still contains assets. Remove all assets first.';
}
