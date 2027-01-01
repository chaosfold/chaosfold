import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { WorkstreamArtifactsSection } from './WorkstreamArtifactsSection';

describe('WorkstreamArtifactsSection', () => {
  it('supports collapse and full-screen expand modal on WorkstreamArtifactsSection', () => {
    render(
      <WorkstreamArtifactsSection
        workstreamId="ws_01SWIMUI"
        structuredArtifacts={[
          {
            asset_id: 'ast_1',
            uri: 'data://ws/alpha/metrics',
            shorthand: '@ws/metrics',
            name: 'metrics',
            title: 'Metrics',
            description: 'Latency metrics',
            kind: 'structured_dataset',
            version: 'v1',
            sql_table: 'ws_metrics',
            row_count: 10,
            byte_size: 1024,
            columns: ['p99_ms'],
            pk_columns: [],
            versions: [{ version: 'v1' }],
            derived_from: [],
            scope_id: 'project:demo-lab',
            updated_at: '2026-03-01T01:00:00.000Z',
          },
        ]}
        artifactState={{ uri: null, version: '', preview: null }}
        onTogglePreview={vi.fn()}
      />
    );

    expect(screen.getByText('@ws/metrics')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Structured Artifacts \(1\)/i }));
    expect(screen.queryByText('@ws/metrics')).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Structured Artifacts \(1\)/i }));
    expect(screen.getByText('@ws/metrics')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Expand Structured Artifacts' }));
    expect(screen.getByRole('dialog', { name: 'Structured Artifacts (1)' })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Close Structured Artifacts (1)' }));
    expect(
      screen.queryByRole('dialog', { name: 'Structured Artifacts (1)' })
    ).not.toBeInTheDocument();
  });
});
