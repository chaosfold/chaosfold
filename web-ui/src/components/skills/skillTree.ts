export interface SkillTreeNode {
  name: string;
  path: string;
  isDir: boolean;
  byteSize: number;
  fileCount: number;
  children: SkillTreeNode[];
}

interface SkillTreeBuilder {
  name: string;
  path: string;
  dirs: Map<string, SkillTreeBuilder>;
  files: { name: string; path: string; byteSize: number }[];
}

function finalizeSkillTreeNode(node: SkillTreeBuilder, isRoot: boolean): SkillTreeNode {
  const dirNodes = Array.from(node.dirs.values())
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((d) => finalizeSkillTreeNode(d, false));

  const fileNodes: SkillTreeNode[] = [...node.files]
    .sort((a, b) => {
      if (isRoot && (a.name === 'SKILL.md' || b.name === 'SKILL.md')) {
        return a.name === 'SKILL.md' ? -1 : 1;
      }
      return a.name.localeCompare(b.name);
    })
    .map((f) => ({
      name: f.name,
      path: f.path,
      isDir: false,
      byteSize: f.byteSize,
      fileCount: 1,
      children: [],
    }));

  const children = isRoot
    ? [
        ...fileNodes.filter((f) => f.name === 'SKILL.md'),
        ...dirNodes,
        ...fileNodes.filter((f) => f.name !== 'SKILL.md'),
      ]
    : [...dirNodes, ...fileNodes];

  return {
    name: node.name,
    path: node.path,
    isDir: true,
    byteSize: children.reduce((acc, ch) => acc + ch.byteSize, 0),
    fileCount: children.reduce((acc, ch) => acc + ch.fileCount, 0),
    children,
  };
}

export function buildSkillFileTree(
  files: string[],
  fileSizes: Record<string, number>
): SkillTreeNode {
  const root: SkillTreeBuilder = {
    name: '/',
    path: '',
    dirs: new Map(),
    files: [],
  };

  for (const raw of files) {
    const segs = raw.split('/').filter(Boolean);
    if (segs.length === 0) continue;
    let cur = root;
    for (let i = 0; i < segs.length - 1; i += 1) {
      const seg = segs[i];
      const nextPath = cur.path ? `${cur.path}/${seg}` : seg;
      let dir = cur.dirs.get(seg);
      if (!dir) {
        dir = { name: seg, path: nextPath, dirs: new Map(), files: [] };
        cur.dirs.set(seg, dir);
      }
      cur = dir;
    }
    const leaf = segs[segs.length - 1];
    cur.files.push({
      name: leaf,
      path: segs.join('/'),
      byteSize: fileSizes[raw] ?? 0,
    });
  }

  return finalizeSkillTreeNode(root, true);
}

export function isScriptPath(path: string): boolean {
  return path.startsWith('scripts/') || path.endsWith('.sh') || path.endsWith('.py');
}
