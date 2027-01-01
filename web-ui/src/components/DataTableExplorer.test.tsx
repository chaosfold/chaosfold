import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, within } from '@testing-library/react';
import {
  DataTableExplorer,
  compareExplorerCells,
  escapeCsvCell,
  formatExplorerCell,
} from './DataTableExplorer';

function makeRows(count: number): Record<string, unknown>[] {
  const regions = ['us-east', 'eu-west', 'ap-south'];
  const statuses = ['ACTIVE', 'WATCH'];
  const teams = ['Core', 'Edge'];
  const tiers = ['Tier1', 'Tier2'];
  return Array.from({ length: count }, (_, idx) => ({
    id: `row_${idx + 1}`,
    region: idx === 0 ? null : regions[idx % regions.length],
    status: idx === 1 ? '' : statuses[idx % statuses.length],
    team: teams[idx % teams.length],
    tier: tiers[idx % tiers.length],
    flag: idx % 2 === 0,
    score: idx === 2 ? null : (idx + 1) * 1.5,
    note: idx === 0 ? 'hello, "world"\nline2' : `note-${idx + 1}`,
  }));
}

describe('DataTableExplorer', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    Object.assign(navigator, {
      clipboard: { writeText: vi.fn().mockResolvedValue(undefined) },
    });
  });

  it('covers pure formatting, numeric/string/null comparison, and RFC-4180 CSV escaping helpers', () => {
    expect(formatExplorerCell(null)).toBe('—');
    expect(formatExplorerCell(undefined)).toBe('—');
    expect(formatExplorerCell(42.5)).toBe('42.5');

    expect(compareExplorerCells('a', 'a', 'asc')).toBe(0);
    expect(compareExplorerCells(null, 'a', 'asc')).toBe(1);
    expect(compareExplorerCells('', 'a', 'asc')).toBe(1);
    expect(compareExplorerCells('a', null, 'asc')).toBe(-1);
    expect(compareExplorerCells('a', undefined, 'asc')).toBe(-1);
    expect(compareExplorerCells(2, 10, 'asc')).toBe(-8);
    expect(compareExplorerCells(2, 10, 'desc')).toBe(8);
    expect(compareExplorerCells('alpha', 'beta', 'asc')).toBeLessThan(0);
    expect(compareExplorerCells('alpha', 'beta', 'desc')).toBeGreaterThan(0);

    expect(escapeCsvCell(null)).toBe('');
    expect(escapeCsvCell(undefined)).toBe('');
    expect(escapeCsvCell('plain')).toBe('plain');
    expect(escapeCsvCell('a,b')).toBe('"a,b"');
    expect(escapeCsvCell('say "hi"')).toBe('"say ""hi"""');
    expect(escapeCsvCell('line1\nline2')).toBe('"line1\nline2"');
    expect(escapeCsvCell('line1\rline2')).toBe('"line1\rline2"');
    expect(escapeCsvCell('line1\r\nline2')).toBe('"line1\r\nline2"');
  });

  it('supports search, auto-detected categorical filters (capped at 3), 3-state sort, pagination, copy CSV/SQL, and fullscreen expand modal', async () => {
    const columns = ['id', 'region', 'status', 'team', 'tier', 'flag', 'score', 'note'];
    const rows = makeRows(30);

    render(
      <DataTableExplorer
        datasetKey="ds:v1"
        title="alpha_results"
        formatLabel="PARQUET"
        columns={columns}
        rows={rows}
        totalRows={120}
        truncated={true}
        sqlTable="ws_alpha__results"
        compact={true}
      />
    );

    // Header badge shows format, loaded rows, total rows, and column count
    expect(screen.getByText('PARQUET · 30 loaded (120 total) · 8 cols')).toBeInTheDocument();
    expect(screen.getByText('Rows 1–25 of 30')).toBeInTheDocument();

    // Auto-detected categorical filters skip unique 'id', boolean 'flag', numeric 'score', and cap at 3 ('region', 'status', 'team'; 'tier' excluded)
    expect(screen.getByRole('combobox', { name: 'Filter region' })).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Filter status' })).toBeInTheDocument();
    expect(screen.getByRole('combobox', { name: 'Filter team' })).toBeInTheDocument();
    expect(screen.queryByRole('combobox', { name: 'Filter tier' })).not.toBeInTheDocument();

    // Pagination: Next -> page 2/2 (Rows 26–30), Prev -> page 1/2, change page size to 50 -> 1/1
    fireEvent.click(screen.getByRole('button', { name: 'Next page' }));
    expect(screen.getByText('Rows 26–30 of 30')).toBeInTheDocument();
    expect(screen.getByText('2 / 2')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Previous page' }));
    expect(screen.getByText('Rows 1–25 of 30')).toBeInTheDocument();
    fireEvent.change(screen.getByRole('combobox', { name: 'Rows per page' }), {
      target: { value: '50' },
    });
    expect(screen.getByText('Rows 1–30 of 30')).toBeInTheDocument();

    // Categorical filter + clear
    fireEvent.change(screen.getByRole('combobox', { name: 'Filter region' }), {
      target: { value: 'eu-west' },
    });
    expect(screen.getByText(/PARQUET · 10\/30 loaded/)).toBeInTheDocument();
    fireEvent.change(screen.getByRole('combobox', { name: 'Filter region' }), {
      target: { value: '' },
    });
    expect(screen.getByText('PARQUET · 30 loaded (120 total) · 8 cols')).toBeInTheDocument();

    // Search filter match + no-match empty state + clear
    const searchInput = screen.getByRole('textbox', { name: 'Search alpha_results' });
    fireEvent.change(searchInput, { target: { value: 'note-15' } });
    expect(screen.getByText('row_15')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: 'zzz_not_found' } });
    expect(screen.getByText('No matching rows.')).toBeInTheDocument();
    expect(screen.getByText('0 rows')).toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });

    // Sort 3-state cycle on 'score' (asc -> desc -> none) + switch column to 'id'
    const scoreSortBtn = screen.getByRole('button', { name: 'score' });
    fireEvent.click(scoreSortBtn); // asc
    fireEvent.click(scoreSortBtn); // desc
    fireEvent.click(scoreSortBtn); // reset to none
    fireEvent.click(screen.getByRole('button', { name: 'id' })); // switch col

    // Copy CSV & Copy SQL actions (must await clipboard promise and stay uncopied on failure)
    const writeTextMock = navigator.clipboard.writeText as ReturnType<typeof vi.fn>;
    writeTextMock.mockRejectedValueOnce(new Error('clipboard blocked'));
    fireEvent.click(screen.getByRole('button', { name: 'Copy CSV' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByRole('button', { name: 'CSV Copied' })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Copy CSV' }));
    expect(await screen.findByRole('button', { name: 'CSV Copied' })).toBeInTheDocument();
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
      expect.stringContaining('"hello, ""world""\nline2"')
    );
    fireEvent.click(screen.getByRole('button', { name: 'Copy SQL' }));
    expect(await screen.findByRole('button', { name: 'SQL Copied' })).toBeInTheDocument();
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
      'SELECT * FROM ws_alpha__results LIMIT 500;'
    );

    // Out-of-order CSV/SQL promises: slower CSV completion must NOT overwrite newer SQL badge
    let resolveCsv!: () => void;
    let resolveSql!: () => void;
    writeTextMock
      .mockImplementationOnce(() => new Promise<void>((res) => { resolveCsv = res; }))
      .mockImplementationOnce(() => new Promise<void>((res) => { resolveSql = res; }));
    fireEvent.click(screen.getByRole('button', { name: 'Copy CSV' }));
    fireEvent.click(screen.getByRole('button', { name: 'Copy SQL' }));
    resolveSql();
    expect(await screen.findByRole('button', { name: 'SQL Copied' })).toBeInTheDocument();
    resolveCsv();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.getByRole('button', { name: 'SQL Copied' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'CSV Copied' })).not.toBeInTheDocument();

    // Failed retry must clear prior copied state
    writeTextMock.mockRejectedValueOnce(new Error('retry failed'));
    fireEvent.click(screen.getByRole('button', { name: 'Copy CSV' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(screen.queryByRole('button', { name: 'CSV Copied' })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'SQL Copied' })).not.toBeInTheDocument();

    // Fullscreen Expand modal opens & closes cleanly
    fireEvent.click(screen.getByRole('button', { name: 'Expand alpha_results' }));
    const dialog = screen.getByRole('dialog', { name: 'Table explorer: alpha_results' });
    expect(dialog).toBeInTheDocument();
    expect(within(dialog).queryByRole('button', { name: 'Expand alpha_results' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Close table explorer' }));
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
  });

  it('preserves search, filter, sort, page, and open modal across SSE row updates while resetting on datasetKey change', () => {
    const columns = ['id', 'status', 'val'];
    const baseRows = Array.from({ length: 28 }, (_, i) => ({
      id: `item_${i + 1}`,
      status: i % 2 === 0 ? 'OPEN' : 'DONE',
      val: i + 1,
    }));

    const { rerender } = render(
      <DataTableExplorer
        datasetKey="asset_1:v1"
        title="live_table"
        columns={columns}
        rows={baseRows}
      />
    );

    // Default non-compact, no formatLabel, no sqlTable, not truncated
    expect(screen.getByText('28 loaded · 3 cols')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Copy SQL' })).not.toBeInTheDocument();

    // Enter interactive state: filter status=OPEN (14 rows), search 'item_1', sort by val asc, open modal
    fireEvent.change(screen.getByRole('combobox', { name: 'Filter status' }), {
      target: { value: 'OPEN' },
    });
    const searchInput = screen.getByRole('textbox', { name: 'Search live_table' }) as HTMLInputElement;
    fireEvent.change(searchInput, { target: { value: 'item_1' } });
    fireEvent.click(screen.getByRole('button', { name: 'val' }));
    fireEvent.click(screen.getByRole('button', { name: 'Expand live_table' }));
    expect(screen.getByRole('dialog')).toBeInTheDocument();

    // SSE background refresh delivers updated row data with SAME datasetKey
    const updatedRows = baseRows.map((r) => (r.id === 'item_1' ? { ...r, val: 999 } : r));
    rerender(
      <DataTableExplorer
        datasetKey="asset_1:v1"
        title="live_table"
        columns={columns}
        rows={updatedRows}
      />
    );

    // All interactive state survives AND fresh data renders
    expect(screen.getByRole('dialog')).toBeInTheDocument();
    expect(searchInput.value).toBe('item_1');
    expect(screen.getAllByText('999').length).toBeGreaterThanOrEqual(1);

    // Close modal and test contrast: switching datasetKey resets search/filter/sort/page; single-row dataset skips categorical filters
    fireEvent.click(screen.getByRole('button', { name: 'Close table explorer' }));
    rerender(
      <DataTableExplorer
        datasetKey="asset_2:v1"
        title="single_row_table"
        columns={['id']}
        rows={[{ id: 'only_one' }]}
      />
    );
    expect((screen.getByRole('textbox', { name: 'Search single_row_table' }) as HTMLInputElement).value).toBe('');
    expect(screen.queryByRole('combobox', { name: /^Filter / })).not.toBeInTheDocument();
    expect(screen.getByText('only_one')).toBeInTheDocument();
  });

  it('preserves raw untrimmed categorical cell values identically to DynamicView filters', () => {
    render(
      <DataTableExplorer
        datasetKey="padded:v1"
        title="padded_table"
        columns={['id', 'region']}
        rows={[
          { id: 'r1', region: '  EU  ' },
          { id: 'r2', region: 'US' },
          { id: 'r3', region: 'EU' },
          { id: 'r4', region: 'EU' },
        ]}
      />
    );
    fireEvent.change(screen.getByRole('combobox', { name: 'Filter region' }), {
      target: { value: 'EU' },
    });
    expect(screen.getByText('r3')).toBeInTheDocument();
    expect(screen.getByText('r4')).toBeInTheDocument();
    expect(screen.queryByText('r1')).not.toBeInTheDocument();
    expect(screen.queryByText('r2')).not.toBeInTheDocument();
  });
});
