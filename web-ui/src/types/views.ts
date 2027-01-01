export type ViewTone = 'slate' | 'indigo' | 'emerald' | 'amber' | 'rose';

export interface ViewSummary {
  id: string;
  uri: string;
  shorthand: string;
  name: string;
  title: string;
  description: string;
  category?: string | null;
  effective_category?: string;
  mount: 'nav' | 'ws';
  version: number;
  verification_status: string;
  health_status: string;
  fingerprint: string;
  last_run_at: string | null;
  last_run_status: string;
  input_assets: string[];
  workstream_id?: string | null;
  workstream_slug?: string | null;
  scope_id: string;
  revision: string;
  updated_at: string;
}

export interface EvaluatedAssertion {
  id: string;
  label?: string;
  description?: string;
  severity: 'error' | 'warn';
  target: string;
  rule_type: string;
  passed: boolean;
  detail: string;
  observed: unknown;
}

export interface EvaluatedKpi {
  label: string;
  value: unknown;
  format?: string;
  tone?: ViewTone;
}

export interface QuerySnapshot {
  columns: string[];
  rows: Record<string, unknown>[];
  total_rows: number;
  row_count: number;
  truncated: boolean;
  assertions: EvaluatedAssertion[];
  passed: boolean;
  error_failures: number;
  warn_failures: number;
}

export interface TableFilterSpec {
  column: string;
  kind: 'pills' | 'select' | 'search';
  label?: string;
  also_columns?: string[];
}

export interface ToneRuleSpec {
  lt?: number;
  tone?: ViewTone;
  gt?: number;
  tone_hi?: ViewTone;
}

export interface BadgeEntrySpec {
  label: string;
  tone: ViewTone;
}

export interface TableColumnSpec {
  key: string;
  label: string;
  format?: string;
  align?: 'left' | 'right' | 'center';
  tone_rule?: ToneRuleSpec;
  badge_map?: Record<string, BadgeEntrySpec>;
}

export type ChartLineStyle = 'solid' | 'dashed' | 'dotted';
export type ChartKind = 'bar' | 'hbar' | 'line' | 'area' | 'kpi' | 'composed';
export type ChartLayerKind = 'bar' | 'line' | 'area' | 'ohlc';

export interface ChartLayerSpec {
  kind: ChartLayerKind;
  label?: string;
  y_field?: string;
  open_field?: string;
  high_field?: string;
  low_field?: string;
  close_field?: string;
  tone?: ViewTone;
  up_tone?: ViewTone;
  down_tone?: ViewTone;
  tone_column?: string;
  tone_rule?: ToneRuleSpec;
  color_by_sign?: boolean;
  style?: ChartLineStyle;
  callout_column?: string;
}

export interface ChartRefLineSpec {
  value: number;
  label?: string;
  tone?: ViewTone;
  style?: ChartLineStyle;
}

export interface ChartRefLinesQuerySpec {
  query: string;
  value_field: string;
  label_field?: string;
  tone_field?: string;
  style_field?: string;
}

export interface ChartRegionSpec {
  x_start?: string;
  x_end?: string;
  y_min: number;
  y_max: number;
  label?: string;
  tone?: ViewTone;
}

export interface ChartRegionsQuerySpec {
  query: string;
  x_start_field?: string;
  x_end_field?: string;
  y_min_field: string;
  y_max_field: string;
  label_field?: string;
  tone_field?: string;
}

export interface ChartSubPaneSpec {
  title?: string;
  layers: ChartLayerSpec[];
  ref_lines?: ChartRefLineSpec[];
}

export interface ChartMarginalYSpec {
  query: string;
  title?: string;
  y_low_field: string;
  y_high_field: string;
  value_field: string;
  tone_field?: string;
  caption_field?: string;
}

export type ViewBlockSpec =
  | {
      type: 'assertion_banner';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
    }
  | {
      type: 'kpi_strip';
      id: string;
      query: string;
      span?: 1 | 2;
      items: {
        label: string;
        agg: string;
        column?: string;
        eq?: unknown;
        format?: string;
        tone?: ViewTone;
      }[];
    }
  | {
      type: 'data_table';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
      row_key: string[];
      default_sort?: { column: string; dir: 'asc' | 'desc' };
      default_collapsed?: boolean;
      filters?: TableFilterSpec[];
      columns: TableColumnSpec[];
    }
  | {
      type: 'chart';
      id: string;
      query: string;
      title?: string;
      span?: 1 | 2;
      chart_type: ChartKind;
      x_field: string;
      y_field?: string;
      tone?: ViewTone;
      tone_column?: string;
      tone_rule?: ToneRuleSpec;
      color_by_sign?: boolean;
      group_by?: string;
      group_label_column?: string;
      subtitle_column?: string;
      layers?: ChartLayerSpec[];
      ref_lines?: ChartRefLineSpec[];
      ref_lines_query?: ChartRefLinesQuerySpec;
      regions?: ChartRegionSpec[];
      regions_query?: ChartRegionsQuerySpec;
      sub_pane?: ChartSubPaneSpec;
      marginal_y?: ChartMarginalYSpec;
    };

export interface DetailDrawerSpec {
  query: string;
  title_column: string;
  subtitle_column?: string;
  ref_link?: {
    workstream_column: string;
    ref_id_column: string;
  };
  memory_key_column?: string;
  actions?: {
    when?: { column: string; eq: unknown };
    kind: string;
    label: string;
    template: string;
  }[];
}

export interface ViewSpec {
  schema_v: number;
  title?: string;
  description?: string;
  category?: string;
  mount: 'nav' | 'ws';
  inputs: Record<string, string>;
  blocks: ViewBlockSpec[];
  detail_drawer?: DetailDrawerSpec;
}

export interface ViewDiagnostic {
  severity: string;
  code: string;
  path: string;
  message: string;
  allowed?: string[];
  available_columns?: string[];
  did_you_mean?: string | null;
  fix_hint?: string | null;
  example?: string | null;
}

export interface ViewSnapshot {
  uri: string;
  title: string;
  description: string;
  version: number;
  revision: string;
  fingerprint: string;
  passed: boolean;
  error_failures: number;
  warn_failures: number;
  input_versions: Record<string, string>;
  spec: ViewSpec;
  queries: Record<string, QuerySnapshot>;
  block_kpis: Record<string, EvaluatedKpi[]>;
  updated_at?: string;
  generated_at: string;
}
