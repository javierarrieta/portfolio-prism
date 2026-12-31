interface DeleteBody {
  error?: string;
  detail?: string;
  transactions?: number;
}

export function deletePortfolioMessage(status: number, body: unknown): string {
  if (status !== 409) return 'Failed to delete portfolio';
  const b = (body ?? {}) as DeleteBody;
  if (b.error === 'portfolio_provenance_references') {
    return b.detail ?? 'This portfolio is still referenced as transaction provenance.';
  }
  return 'Cannot delete portfolio: it still contains assets. Remove all assets first.';
}
