import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { buildSkillFileTree, SkillsView } from './SkillsView';
import { api } from '../lib/api';
import type { SkillInspectResponse, SkillSummary } from '../types';

function makeSkillSummary(overrides: Partial<SkillSummary> = {}): SkillSummary {
  return {
    skill_id: 'ast_sk_1',
    uri: 'skill://workspace/quality-audit',
    slug: 'quality-audit',
    title: 'Quality Audit SOP',
    description: 'Standard latency/error diagnostic package',
    version: 'v2',
    file_count: 4,
    total_bytes: 2048,
    inline_portable: true,
    materialized: false,
    local_dir: null,
    when_to_use: 'Use when evaluating service reliability before production.',
    access_recipe: 'chaosfold skill use quality-audit',
    scope_id: 'personal',
    linked_memories: [
      {
        key: 'ops.router',
        title: 'Ops Research Router',
        description: 'Governing router for quality evaluation',
      },
    ],
    updated_at: '2026-01-22T08:00:00Z',
    ...overrides,
  };
}

function makeInspect(overrides: Partial<SkillInspectResponse> = {}): SkillInspectResponse {
  return {
    status: 'ok',
    skill_id: 'ast_sk_1',
    slug: 'quality-audit',
    uri: 'skill://workspace/quality-audit',
    title: 'Quality Audit SOP',
    description: 'Standard latency/error diagnostic package',
    version: 'v2',
    inline_portable: true,
    materialized: false,
    local_dir: null,
    files: [
      'SKILL.md',
      'scripts/audit.sh',
      'scripts/sub/helper.py',
      'references/guide.md',
      'config.json',
    ],
    file_sizes: {
      'SKILL.md': 140,
      'scripts/audit.sh': 42,
      'scripts/sub/helper.py': 64,
      'references/guide.md': 98,
    },
    selected_file: 'SKILL.md',
    content:
      '---\nname: quality-audit\ndescription: Quality SOP\n---\n\n# Quality Audit Guide\n\nRun `scripts/audit.sh` first.',
    descriptor: {
      granularity: 'artifact',
      catalog_status: 'described',
      when_to_use: 'Use when evaluating service reliability before production.',
      not_for: '',
      aliases: ['quality-audit'],
      entities: [],
      access_recipe: 'chaosfold skill use quality-audit',
      coverage: '',
      virtual_path: 'Skills',
    },
    scope_id: 'personal',
    updated_at: '2026-01-22T08:00:00Z',
    linked_memories: [
      {
        key: 'ops.router',
        title: 'Ops Research Router',
        description: 'Governing router for quality evaluation',
      },
    ],
    ...overrides,
  };
}

describe('SkillsView & buildSkillFileTree', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it('builds nested skill file trees with SKILL.md pinned first, sorted folders, and aggregated sizes', () => {
    const tree = buildSkillFileTree(
      [
        '',
        'README.md',
        'scripts/z_check.sh',
        'scripts/a_init.py',
        'scripts/nested/deep.rb',
        'SKILL.md',
        'NOTES.md',
        'agents/reviewer.md',
      ],
      {
        'SKILL.md': 100,
        'README.md': 50,
        'scripts/a_init.py': 30,
        'agents/reviewer.md': 20,
      }
    );

    expect(tree.fileCount).toBe(7);
    expect(tree.byteSize).toBe(200);
    // Root order: SKILL.md, then sorted folders (agents, scripts), then sorted remaining root files (NOTES.md, README.md)
    expect(tree.children.map((c) => c.name)).toEqual([
      'SKILL.md',
      'agents',
      'scripts',
      'NOTES.md',
      'README.md',
    ]);

    const scriptsNode = tree.children.find((c) => c.name === 'scripts')!;
    expect(scriptsNode.isDir).toBe(true);
    expect(scriptsNode.fileCount).toBe(3);
    // Inside scripts/: nested folder first, then sorted files (a_init.py, z_check.sh)
    expect(scriptsNode.children.map((c) => c.name)).toEqual(['nested', 'a_init.py', 'z_check.sh']);
  });

  it('renders empty state cleanly and handles in-flight unmount safely', async () => {
    let resolveList!: (v: { skills: SkillSummary[]; total: number; active_scope: string }) => void;
    let resolveInspect!: (v: SkillInspectResponse) => void;
    vi.spyOn(api, 'listSkills').mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveList = r;
        })
    );
    vi.spyOn(api, 'inspectSkill').mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveInspect = r;
        })
    );

    const u1 = render(<SkillsView initialSkill="pending-sk" refreshTick={0} onOpenMemory={vi.fn()} />);
    u1.unmount();
    resolveList({ skills: [], total: 0, active_scope: 'all' });
    resolveInspect(makeInspect());

    // Also test rejection after unmount
    let rejectList!: (e: unknown) => void;
    let rejectInspect!: (e: unknown) => void;
    vi.spyOn(api, 'listSkills').mockImplementationOnce(
      () =>
        new Promise((_, rej) => {
          rejectList = rej;
        })
    );
    vi.spyOn(api, 'inspectSkill').mockImplementationOnce(
      () =>
        new Promise((_, rej) => {
          rejectInspect = rej;
        })
    );
    const u2 = render(<SkillsView initialSkill="pending-sk" refreshTick={0} onOpenMemory={vi.fn()} />);
    u2.unmount();
    rejectList(new Error('late list err'));
    rejectInspect(new Error('late inspect err'));

    vi.spyOn(api, 'listSkills').mockResolvedValueOnce({
      skills: [],
      total: 0,
      active_scope: 'all',
    });
    render(<SkillsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText(/0 skills/)).toBeInTheDocument();
    });
    expect(screen.getByText(/No skills matched/i)).toBeInTheDocument();
    expect(screen.getByText(/Select a skill to browse its internal files/i)).toBeInTheDocument();
    expect(
      screen.getByText(/Select a skill package to inspect its file hierarchy/i)
    ).toBeInTheDocument();
  });

  it('explores multi-file skill hierarchy, toggles Rendered/Raw & folders, materializes cache, links memories, and preserves state across SSE refreshTick', async () => {
    const sk1 = makeSkillSummary();
    const sk2 = makeSkillSummary({
      skill_id: 'ast_sk_2',
      uri: 'skill://workspace/local-only',
      slug: 'local-only',
      title: 'Local Helper Skill',
      version: 'v1',
      file_count: 1,
      total_bytes: 90,
      inline_portable: false,
      materialized: true,
      local_dir: '/tmp/cache/skills/local-only',
      when_to_use: '',
      description: 'Fallback description text',
      linked_memories: [],
    });

    const listSpy = vi.spyOn(api, 'listSkills').mockImplementation(async (q) => ({
      skills: q === 'local' ? [sk2] : [sk1, sk2],
      total: q === 'local' ? 1 : 2,
      active_scope: 'all',
    }));

    let localInspectCount = 0;
    const inspectSpy = vi.spyOn(api, 'inspectSkill').mockImplementation(async (target, file) => {
      if (target === 'local-only' || target === 'ast_sk_2') {
        localInspectCount += 1;
        return makeInspect({
          skill_id: 'ast_sk_2',
          slug: 'local-only',
          uri: 'skill://workspace/local-only',
          title: 'Local Helper Skill',
          version: 'v1',
          inline_portable: false,
          materialized: true,
          local_dir: '/tmp/cache/skills/local-only',
          files: ['SKILL.md', 'install.sh', 'setup.py'],
          file_sizes: {},
          selected_file: file || 'SKILL.md',
          content: '# Local Helper\n',
          description: localInspectCount === 1 ? 'Fallback description text' : '',
          descriptor: {
            granularity: 'artifact',
            catalog_status: 'described',
            when_to_use: '',
            not_for: '',
            aliases: [],
            entities: [],
            access_recipe: 'chaosfold skill use local-only',
            coverage: '',
          },
          linked_memories: [],
        });
      }
      if (file === 'scripts/audit.sh') {
        return makeInspect({
          selected_file: 'scripts/audit.sh',
          content: '#!/usr/bin/env bash\necho quality-audit-ok',
        });
      }
      return makeInspect({
        selected_file: file || 'SKILL.md',
      });
    });

    const useSpy = vi
      .spyOn(api, 'useSkill')
      .mockResolvedValueOnce({
        status: 'ok',
        skill_id: 'ast_sk_1',
        slug: 'quality-audit',
        uri: 'skill://workspace/quality-audit',
        version: 'v2',
        local_dir: '/Users/demo/.chaosfold/cache/skills/quality-audit',
        local_path: '/Users/demo/.chaosfold/cache/skills/quality-audit',
        entry_path: '/Users/demo/.chaosfold/cache/skills/quality-audit/SKILL.md',
        cache_hit: false,
        bundle_blake3: 'abc',
        files: ['SKILL.md', 'scripts/audit.sh'],
        linked_memories: [],
        next_hint: 'ok',
      })
      .mockResolvedValueOnce({
        status: 'ok',
        skill_id: 'ast_sk_2',
        slug: 'local-only',
        uri: 'skill://workspace/local-only',
        version: 'v1',
        local_dir: '/tmp/cache/skills/local-only',
        local_path: '/tmp/cache/skills/local-only',
        entry_path: '/tmp/cache/skills/local-only/SKILL.md',
        cache_hit: true,
        bundle_blake3: 'def',
        files: ['SKILL.md'],
        linked_memories: [],
        next_hint: 'ok',
      });

    const onSelectSkill = vi.fn();
    const onOpenMemory = vi.fn();
    const { rerender } = render(
      <SkillsView
        refreshTick={0}
        onSelectSkill={onSelectSkill}
        onOpenMemory={onOpenMemory}
      />
    );

    // Auto-selects first skill and renders frontmatter + Markdown + file hierarchy
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Quality Audit Guide' })).toBeInTheDocument();
    });
    expect(screen.getByText('2 skills')).toBeInTheDocument();
    expect(screen.getByText('Cached')).toBeInTheDocument();
    expect(screen.getByText('Local')).toBeInTheDocument();
    expect(screen.getByText('Package Files (5)')).toBeInTheDocument();
    expect(onSelectSkill).toHaveBeenCalledWith('ast_sk_1', 'SKILL.md');

    // Governing memory deep-link
    fireEvent.click(screen.getByRole('button', { name: /Ops Research Router/i }));
    expect(onOpenMemory).toHaveBeenCalledWith('ops.router');

    // Toggle Markdown Raw <-> Rendered
    fireEvent.click(screen.getByRole('button', { name: 'Raw' }));
    expect(screen.getByText(/name: quality-audit/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Rendered' }));
    expect(screen.getByRole('heading', { name: 'Quality Audit Guide' })).toBeInTheDocument();

    // Collapse & re-expand references/ folder, then click scripts/audit.sh
    const refsDirBtn = screen.getByRole('button', { name: /references\//i });
    expect(refsDirBtn).toHaveAttribute('aria-expanded', 'true');
    fireEvent.click(refsDirBtn);
    expect(refsDirBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByRole('button', { name: /guide\.md/i })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: /audit\.sh/i }));
    await waitFor(() => {
      expect(screen.getByText(/echo quality-audit-ok/)).toBeInTheDocument();
    });
    expect(onSelectSkill).toHaveBeenCalledWith('ast_sk_1', 'scripts/audit.sh');
    // Non-markdown file hides Rendered/Raw toggle
    expect(screen.queryByRole('button', { name: 'Raw' })).not.toBeInTheDocument();

    // Materialize to Cache (unpacked)
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => {
      expect(useSpy).toHaveBeenCalledWith('ast_sk_1');
      expect(screen.getByText(/\(unpacked\)/)).toBeInTheDocument();
    });

    // MANDATORY SSE STATE-PRESERVATION TEST:
    // Bump refreshTick -> collapsed folder (`references/`), selected script (`scripts/audit.sh`), and `matNotice` MUST survive!
    const inspectCallsBeforeSse = inspectSpy.mock.calls.length;
    rerender(
      <SkillsView
        refreshTick={1}
        onSelectSkill={onSelectSkill}
        onOpenMemory={onOpenMemory}
      />
    );
    await waitFor(() => {
      expect(inspectSpy.mock.calls.length).toBeGreaterThan(inspectCallsBeforeSse);
    });
    expect(screen.getByText(/echo quality-audit-ok/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /references\//i })).toHaveAttribute(
      'aria-expanded',
      'false'
    );
    expect(screen.getByText(/\(unpacked\)/)).toBeInTheDocument();

    // Filter skills via search input (`1 skill` singular badge) & switch to second skill -> resets collapsed state & matNotice
    fireEvent.change(screen.getByPlaceholderText('Search skills, slugs, triggers…'), {
      target: { value: 'local' },
    });
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith('local', 100, undefined);
      expect(screen.getByText('1 skill')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /Local Helper Skill/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Local Helper' })).toBeInTheDocument();
    });
    expect(screen.queryByText(/\(unpacked\)/)).not.toBeInTheDocument();
    expect(screen.getByText('Local Directory')).toBeInTheDocument();
    expect(screen.getByText(/cache: \/tmp\/cache\/skills\/local-only/)).toBeInTheDocument();

    // Non-inline local-directory skills disable Materialize/Refresh Local Cache to avoid guaranteed HTTP 400
    const localRefreshBtn = screen.getByRole('button', { name: 'Refresh Local Cache' });
    expect(localRefreshBtn).toBeDisabled();
    expect(localRefreshBtn).toHaveAttribute(
      'title',
      'Only inline Control Plane skills can be materialized to local cache'
    );
    expect(useSpy).toHaveBeenCalledTimes(1);

    // External URL prop change (`initialSkill` + `initialFile` null fallback & explicit file)
    rerender(
      <SkillsView
        initialSkill="quality-audit"
        initialFile={null}
        refreshTick={1}
        onSelectSkill={onSelectSkill}
        onOpenMemory={onOpenMemory}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Quality Audit Guide' })).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: /references\//i })).toHaveAttribute(
      'aria-expanded',
      'true'
    );
  });

  it('displays error banners for list, inspect, and materialize failures (Error and non-Error values)', async () => {
    vi.spyOn(api, 'listSkills')
      .mockRejectedValueOnce(new Error('list boom'))
      .mockRejectedValueOnce('raw list err')
      .mockResolvedValue({ skills: [makeSkillSummary()], total: 1, active_scope: 'all' });

    const { rerender } = render(<SkillsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('list boom')).toBeInTheDocument();
    });

    rerender(<SkillsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByText('Failed to load skills')).toBeInTheDocument();
    });

    vi.spyOn(api, 'inspectSkill')
      .mockRejectedValueOnce(new Error('inspect boom'))
      .mockRejectedValueOnce('raw inspect err')
      .mockResolvedValue(makeInspect());

    rerender(
      <SkillsView
        initialSkill="quality-audit"
        initialFile="SKILL.md"
        refreshTick={2}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('inspect boom')).toBeInTheDocument();
    });

    rerender(
      <SkillsView
        initialSkill="quality-audit"
        initialFile="SKILL.md"
        refreshTick={3}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByText('Failed to inspect skill')).toBeInTheDocument();
    });

    rerender(
      <SkillsView
        initialSkill="quality-audit"
        initialFile="SKILL.md"
        refreshTick={4}
        onOpenMemory={vi.fn()}
      />
    );
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Quality Audit Guide' })).toBeInTheDocument();
    });

    vi.spyOn(api, 'useSkill')
      .mockRejectedValueOnce(new Error('materialize boom'))
      .mockRejectedValueOnce('raw use err');

    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => {
      expect(screen.getByText('materialize boom')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to materialize skill')).toBeInTheDocument();
    });
  });

  it('supports Show inactive filter, Disable / Deprecate / Enable lifecycle transitions, error handling, and preserves deprecate draft across SSE refreshTick', async () => {
    const activeSkill = makeSkillSummary({ status: 'verified' });
    const disabledSkill = makeSkillSummary({
      skill_id: 'ast_sk_dis',
      slug: 'paused-sop',
      title: 'Paused SOP',
      status: 'disabled',
      disabled_reason: 'Temporarily paused',
    });
    const deprecatedSkill = makeSkillSummary({
      skill_id: 'ast_sk_dep',
      slug: 'old-sop',
      title: 'Old SOP',
      status: 'deprecated',
      deprecation_reason: 'Merged into quality-audit',
      replaced_by: 'skill://workspace/quality-audit',
    });

    const listSpy = vi
      .spyOn(api, 'listSkills')
      .mockImplementation(async (_q, _lim, includeInactive) => ({
        skills: includeInactive
          ? [activeSkill, disabledSkill, deprecatedSkill]
          : [activeSkill],
        total: includeInactive ? 3 : 1,
        active_scope: 'all',
      }));

    let currentLifecycle: 'verified' | 'disabled' | 'deprecated' = 'verified';
    vi.spyOn(api, 'inspectSkill').mockImplementation(async (target) => {
      if (target === 'paused-sop' || target === 'ast_sk_dis') {
        return makeInspect({
          skill_id: 'ast_sk_dis',
          slug: 'paused-sop',
          title: 'Paused SOP',
          lifecycle_status: 'disabled',
          disabled_reason: 'Temporarily paused',
        });
      }
      if (target === 'old-sop' || target === 'ast_sk_dep') {
        return makeInspect({
          skill_id: 'ast_sk_dep',
          slug: 'old-sop',
          title: 'Old SOP',
          lifecycle_status: 'deprecated',
          deprecation_reason: null,
          disabled_reason: null,
          replaced_by: null,
        });
      }
      return makeInspect({
        lifecycle_status: currentLifecycle,
        deprecation_reason:
          currentLifecycle === 'deprecated' ? 'Replaced by v3' : null,
        replaced_by:
          currentLifecycle === 'deprecated' ? 'skill://workspace/v3' : null,
      });
    });

    const lifecycleSpy = vi
      .spyOn(api, 'setSkillLifecycle')
      .mockImplementation(async (action, target) => {
        if (action === 'disable') currentLifecycle = 'disabled';
        else if (action === 'deprecate') currentLifecycle = 'deprecated';
        else currentLifecycle = 'verified';
        return {
          status: 'ok',
          skill_id: 'ast_sk_1',
          slug: target,
          uri: `skill://workspace/${target}`,
          lifecycle_status: currentLifecycle,
          cache_purged: action === 'disable',
        };
      });

    const { rerender } = render(<SkillsView refreshTick={0} onOpenMemory={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByText('1 skill')).toBeInTheDocument();
    });

    // Toggle Show inactive -> fetches inactive skills and renders disabled & deprecated badges in rail
    fireEvent.click(screen.getByRole('button', { name: 'Show inactive' }));
    await waitFor(() => {
      expect(listSpy).toHaveBeenCalledWith(undefined, 100, true);
      expect(screen.getByText('3 skills')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: 'Showing inactive' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );

    // Open Deprecate inline form, type draft reason & replacement, bump refreshTick -> draft & includeInactive MUST survive SSE!
    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.change(screen.getByLabelText('Deprecation reason'), {
      target: { value: '  Replaced by v3  ' },
    });
    fireEvent.change(screen.getByLabelText('Replacement skill URI'), {
      target: { value: '  skill://workspace/v3  ' },
    });

    rerender(<SkillsView refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(listSpy.mock.calls.length).toBeGreaterThanOrEqual(3);
    });
    expect(screen.getByLabelText('Deprecation reason')).toHaveValue('  Replaced by v3  ');
    expect(screen.getByRole('button', { name: 'Showing inactive' })).toHaveAttribute(
      'aria-pressed',
      'true'
    );

    // Cancel deprecate form, re-open with blank inputs, then submit with filled inputs
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(screen.queryByLabelText('Deprecation reason')).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.change(screen.getByLabelText('Deprecation reason'), { target: { value: 'Replaced by v3' } });
    fireEvent.change(screen.getByLabelText('Replacement skill URI'), {
      target: { value: 'skill://workspace/v3' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Confirm Deprecate' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('deprecate', 'ast_sk_1', {
        reason: 'Replaced by v3',
        replaced_by: 'skill://workspace/v3',
      });
      expect(screen.getByText(/Replaced by skill:\/\/workspace\/v3/)).toBeInTheDocument();
    });

    // Enable back to verified
    fireEvent.click(screen.getByRole('button', { name: 'Enable Skill' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('enable', 'ast_sk_1', undefined);
      expect(screen.getByText(/Lifecycle updated: verified/)).toBeInTheDocument();
    });

    // Deprecate with empty fields -> undefined opts fields, then Enable -> Disable (cache_purged: true)
    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.change(screen.getByLabelText('Deprecation reason'), { target: { value: '   ' } });
    fireEvent.change(screen.getByLabelText('Replacement skill URI'), { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: 'Confirm Deprecate' }));
    await waitFor(() => {
      expect(lifecycleSpy).toHaveBeenCalledWith('deprecate', 'ast_sk_1', {
        reason: undefined,
        replaced_by: undefined,
      });
    });
    fireEvent.click(screen.getByRole('button', { name: 'Enable Skill' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Disable' })).toBeInTheDocument());

    // Materialize while `includeInactive` is true, then Disable (verifying `(local cache purged)` notice)
    vi.spyOn(api, 'useSkill').mockResolvedValueOnce({
      status: 'ok',
      skill_id: 'ast_sk_1',
      slug: 'quality-audit',
      uri: 'skill://workspace/quality-audit',
      version: 'v2',
      local_dir: '/tmp/sk',
      local_path: '/tmp/sk',
      entry_path: '/tmp/sk/SKILL.md',
      cache_hit: true,
      bundle_blake3: 'h',
      files: ['SKILL.md'],
      linked_memories: [],
      next_hint: 'ok',
    });
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    await waitFor(() => expect(screen.getByText(/\(cache hit\)/)).toBeInTheDocument());

    fireEvent.click(screen.getByRole('button', { name: 'Disable' }));
    await waitFor(() => {
      expect(screen.getByText(/Lifecycle updated: disabled \(local cache purged\)/)).toBeInTheDocument();
    });

    // Inspect disabled skill (amber banner with disabled_reason) & deprecated skill without reason/replaced_by
    fireEvent.click(screen.getByRole('button', { name: /Paused SOP/i }));
    await waitFor(() => {
      expect(screen.getByText(/Temporarily paused/)).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: /Old SOP/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Old SOP' })).toBeInTheDocument();
    });

    // Error & non-Error rejection branches on handleLifecycle + toggle Show inactive back off
    lifecycleSpy
      .mockRejectedValueOnce(new Error('lifecycle denied'))
      .mockRejectedValueOnce('raw lifecycle err');
    fireEvent.click(screen.getByRole('button', { name: 'Enable Skill' }));
    await waitFor(() => {
      expect(screen.getByText('lifecycle denied')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Enable Skill' }));
    await waitFor(() => {
      expect(screen.getByText('Failed to update skill lifecycle')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: 'Showing inactive' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Show inactive' })).toHaveAttribute(
        'aria-pressed',
        'false'
      );
    });
  });

  it('guards SkillsView materialize/lifecycle async responses against stale cross-skill clobbering (P2-06)', async () => {
    const skA = makeSkillSummary({ slug: 'skill-a', title: 'Skill Alpha' });
    const skB = makeSkillSummary({
      skill_id: 'ast_sk_b',
      uri: 'skill://workspace/skill-b',
      slug: 'skill-b',
      title: 'Skill Beta',
    });
    vi.spyOn(api, 'listSkills').mockResolvedValue({
      skills: [skA, skB],
      total: 2,
      active_scope: 'all',
    });
    vi.spyOn(api, 'inspectSkill').mockImplementation(async (target, file) => {
      const isB = target === 'skill-b' || target === 'ast_sk_b';
      return makeInspect({
        skill_id: isB ? 'ast_sk_b' : 'ast_sk_1',
        slug: isB ? 'skill-b' : 'skill-a',
        title: isB ? 'Skill Beta' : 'Skill Alpha',
        selected_file: file || 'SKILL.md',
        content: isB ? '# Beta SOP Body' : '# Alpha SOP Body',
      });
    });

    let resolveLifecycleA!: (v: {
      status: string;
      skill_id: string;
      slug: string;
      uri: string;
      lifecycle_status: 'deprecated';
      cache_purged: boolean;
    }) => void;
    let rejectMatA!: (e: unknown) => void;
    vi.spyOn(api, 'setSkillLifecycle').mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveLifecycleA = r;
        })
    );
    vi.spyOn(api, 'useSkill').mockImplementationOnce(
      () =>
        new Promise((_, rej) => {
          rejectMatA = rej;
        })
    );

    render(<SkillsView initialSkill="skill-a" refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Skill Alpha' })).toBeInTheDocument();
    });

    // 1. Start materialize (will reject late) on Skill A, then switch immediately to Skill B
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    expect(screen.getByRole('button', { name: 'Materialize to Cache' })).toBeDisabled();
    fireEvent.click(screen.getByRole('button', { name: /Skill Beta/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Skill Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.change(screen.getByLabelText('Deprecation reason'), {
      target: { value: 'Beta unsaved draft' },
    });

    // Late Skill A materialize rejection MUST NOT clobber Skill B's detail, draft, or show Alpha error!
    await act(async () => {
      rejectMatA(new Error('late alpha materialize error'));
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(screen.getByRole('heading', { name: 'Skill Beta' })).toBeInTheDocument();
    expect(screen.getByLabelText('Deprecation reason')).toHaveValue('Beta unsaved draft');
    expect(screen.queryByText('late alpha materialize error')).not.toBeInTheDocument();

    // 2. Switch back to Skill A, start deprecate lifecycle (will resolve late), switch back to Skill B
    fireEvent.click(screen.getByRole('button', { name: /Skill Alpha/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Skill Alpha' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.click(screen.getByRole('button', { name: 'Confirm Deprecate' }));
    fireEvent.click(screen.getByRole('button', { name: /Skill Beta/i }));
    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Skill Beta' })).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Deprecate' }));
    fireEvent.change(screen.getByLabelText('Deprecation reason'), {
      target: { value: 'Beta unsaved draft' },
    });

    resolveLifecycleA({
      status: 'ok',
      skill_id: 'ast_sk_a',
      slug: 'skill-a',
      uri: 'skill://workspace/skill-a',
      lifecycle_status: 'deprecated',
      cache_purged: false,
    });

    await waitFor(() => {
      expect(screen.getByRole('heading', { name: 'Skill Beta' })).toBeInTheDocument();
      expect(screen.getByLabelText('Deprecation reason')).toHaveValue('Beta unsaved draft');
    });
    expect(screen.queryByText(/Alpha SOP Body/)).not.toBeInTheDocument();
  });

  it('S7_03 & S7_08: targets duplicate-slug skills by canonical skill_id and reads live filtersRef on post-mutation refresh', async () => {
    const skA = makeSkillSummary({
      skill_id: 'ast_dup_a',
      uri: 'skill://proj-a/deploy-check',
      slug: 'deploy-check',
      title: 'Deploy Check (Proj A)',
      scope_id: 'project:a',
    });
    const skB = makeSkillSummary({
      skill_id: 'ast_dup_b',
      uri: 'skill://proj-b/deploy-check',
      slug: 'deploy-check',
      title: 'Deploy Check (Proj B)',
      scope_id: 'project:b',
    });
    const listSpy = vi.spyOn(api, 'listSkills').mockResolvedValue({
      skills: [skA, skB],
      total: 2,
      active_scope: 'all',
    });
    const inspectSpy = vi.spyOn(api, 'inspectSkill').mockImplementation(async (target) =>
      makeInspect({
        skill_id: target === 'ast_dup_b' ? 'ast_dup_b' : 'ast_dup_a',
        uri: target === 'ast_dup_b' ? skB.uri : skA.uri,
        slug: 'deploy-check',
        title: target === 'ast_dup_b' ? skB.title : skA.title,
        scope_id: target === 'ast_dup_b' ? 'project:b' : 'project:a',
      })
    );
    let resolveUse!: (v: Awaited<ReturnType<typeof api.useSkill>>) => void;
    const useSpy = vi.spyOn(api, 'useSkill').mockImplementationOnce(
      () =>
        new Promise((r) => {
          resolveUse = r;
        })
    );

    render(<SkillsView refreshTick={0} onOpenMemory={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Deploy Check (Proj A)' })).toBeInTheDocument());

    // Select second skill sharing the same slug -> MUST inspect & materialize by canonical `ast_dup_b`
    fireEvent.click(screen.getByRole('button', { name: /Deploy Check \(Proj B\)/i }));
    await waitFor(() => {
      expect(inspectSpy).toHaveBeenCalledWith('ast_dup_b', 'SKILL.md');
      expect(screen.getByRole('heading', { name: 'Deploy Check (Proj B)' })).toBeInTheDocument();
    });

    // Start materialize, then change search query while in-flight -> refreshAfterMutation MUST use live 'proj-b' filter!
    fireEvent.click(screen.getByRole('button', { name: 'Materialize to Cache' }));
    expect(useSpy).toHaveBeenCalledWith('ast_dup_b');
    fireEvent.change(screen.getByPlaceholderText('Search skills, slugs, triggers…'), {
      target: { value: 'proj-b' },
    });
    resolveUse({
      status: 'ok',
      skill_id: 'ast_dup_b',
      slug: 'deploy-check',
      uri: skB.uri,
      version: 'v2',
      local_dir: '/tmp/cache/b',
      local_path: '/tmp/cache/b',
      entry_path: '/tmp/cache/b/SKILL.md',
      cache_hit: false,
      bundle_blake3: 'bbb',
      files: ['SKILL.md'],
      linked_memories: [],
      next_hint: 'ok',
    });

    await waitFor(() => {
      expect(listSpy).toHaveBeenLastCalledWith('proj-b', 100, undefined);
    });
  });

  it('S7_08 R1: canonicalizes short-slug deep link to skill_id on subsequent SSE refreshes without losing UI state', async () => {
    const skA = makeSkillSummary({
      skill_id: 'ast_canon_a',
      uri: 'skill://proj-a/deploy-check',
      slug: 'deploy-check',
      title: 'Canonical Deploy Check',
      scope_id: 'project:a',
    });
    vi.spyOn(api, 'listSkills').mockResolvedValue({
      skills: [skA],
      total: 1,
      active_scope: 'all',
    });
    const inspectSpy = vi.spyOn(api, 'inspectSkill').mockResolvedValue(
      makeInspect({
        skill_id: 'ast_canon_a',
        uri: skA.uri,
        slug: 'deploy-check',
        title: skA.title,
        scope_id: 'project:a',
      })
    );

    const { rerender } = render(
      <SkillsView initialSkill="deploy-check" refreshTick={0} onOpenMemory={vi.fn()} />
    );
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Canonical Deploy Check' })).toBeInTheDocument()
    );
    // Open deprecate form (per-skill UI state) before SSE refreshTick
    fireEvent.click(screen.getByRole('button', { name: /Deprecate/i }));
    const reasonInput = screen.getByPlaceholderText(/Reason/i);
    fireEvent.change(reasonInput, { target: { value: 'Replaced by v3' } });

    rerender(<SkillsView initialSkill="deploy-check" refreshTick={1} onOpenMemory={vi.fn()} />);
    await waitFor(() => {
      expect(inspectSpy).toHaveBeenLastCalledWith('ast_canon_a', 'SKILL.md');
    });
    // Per-skill draft MUST remain intact across slug -> canonical skill_id upgrade + SSE refresh
    expect(screen.getByDisplayValue('Replaced by v3')).toBeInTheDocument();
  });
});
