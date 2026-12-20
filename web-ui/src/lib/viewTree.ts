import type { ViewSummary } from '../types';

export interface ViewCategoryNode {
  name: string;
  path: string;
  totalCount: number;
  views: ViewSummary[];
  children: ViewCategoryNode[];
}

export function sortViewsRecent(views: ViewSummary[]): ViewSummary[] {
  return [...views].sort((a, b) => {
    const ta = Date.parse(a.updated_at) || 0;
    const tb = Date.parse(b.updated_at) || 0;
    return tb - ta;
  });
}

export function effectiveViewCategory(view: ViewSummary): string {
  const direct = (view.effective_category || view.category || '').trim();
  if (direct) return direct;
  if (view.uri.startsWith('view://ws/')) {
    const slug = view.workstream_slug || view.uri.slice('view://ws/'.length).split('/')[0];
    return slug ? `Workstreams/${slug}` : 'Workstreams';
  }
  return 'Uncategorized';
}

export function buildViewCategoryTree(views: ViewSummary[]): ViewCategoryNode[] {
  interface Builder {
    name: string;
    path: string;
    views: ViewSummary[];
    children: Map<string, Builder>;
  }
  const root: Builder = { name: '', path: '', views: [], children: new Map() };
  for (const view of sortViewsRecent(views)) {
    const segs = effectiveViewCategory(view)
      .split('/')
      .map((s) => s.trim())
      .filter(Boolean);
    let cur = root;
    let acc = '';
    for (const seg of segs) {
      acc = acc ? `${acc}/${seg}` : seg;
      let child = cur.children.get(seg);
      if (!child) {
        child = { name: seg, path: acc, views: [], children: new Map() };
        cur.children.set(seg, child);
      }
      cur = child;
    }
    cur.views.push(view);
  }
  const finalize = (node: Builder): ViewCategoryNode => {
    const children = Array.from(node.children.values())
      .sort((a, b) => a.name.localeCompare(b.name))
      .map(finalize);
    const totalCount =
      node.views.length + children.reduce((sum, ch) => sum + ch.totalCount, 0);
    return {
      name: node.name,
      path: node.path,
      totalCount,
      views: node.views,
      children,
    };
  };
  return finalize(root).children;
}
