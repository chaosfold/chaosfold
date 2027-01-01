export interface ParsedFrontmatter {
  fields: { key: string; value: string }[];
  body: string;
}

function findSingleDollar(line: string, fromIdx: number): number {
  for (let k = fromIdx; k < line.length; k += 1) {
    if (line[k] === '\\') {
      k += 1;
      continue;
    }
    if (line[k] === '$') {
      if (line[k + 1] === '$') {
        k += 1;
        continue;
      }
      return k;
    }
  }
  return -1;
}

function sanitizeLineSingleDollars(line: string): string {
  let out = '';
  let i = 0;
  while (i < line.length) {
    if (line[i] === '\\' && i + 1 < line.length) {
      out += line.slice(i, i + 2);
      i += 2;
      continue;
    }
    if (line[i] === '$' && line[i + 1] === '$') {
      out += '$$';
      i += 2;
      continue;
    }
    if (line[i] === '$') {
      const afterOpen = line[i + 1];
      const closeIdx = afterOpen && !/\s/.test(afterOpen) ? findSingleDollar(line, i + 2) : -1;
      const beforeClose = closeIdx > i + 1 ? line[closeIdx - 1] : ' ';
      const afterClose = closeIdx >= 0 ? line[closeIdx + 1] || '' : '';
      const isValidMath =
        closeIdx > i + 1 && !/\s/.test(beforeClose) && !/^\d$/.test(afterClose);
      if (isValidMath) {
        out += line.slice(i, closeIdx + 1);
        i = closeIdx + 1;
      } else {
        out += '\\$';
        i += 1;
      }
      continue;
    }
    out += line[i];
    i += 1;
  }
  return out;
}

export function preprocessMarkdownMath(md: string): string {
  return md
    .split(/(```[\s\S]*?```|~~~[\s\S]*?~~~|`[^`\n]+`)/g)
    .map((segment, idx) => {
      if (idx % 2 === 1) {
        return segment;
      }
      const normalizedBlocks = segment
        .replace(/\\\[([\s\S]+?)\\\]/g, (_, expr: string) => `\n$$\n${expr.trim()}\n$$\n`)
        .replace(/\\\(([^\n]+?)\\\)/g, (_, expr: string) => `$${expr.trim()}$`)
        .replace(
          /(^|[^\n$])\$\$([^\n$]+?)\$\$(?!\$)/g,
          (_, lead: string, expr: string) => `${lead}\n$$\n${expr.trim()}\n$$\n`
        );
      return normalizedBlocks.split('\n').map(sanitizeLineSingleDollars).join('\n');
    })
    .join('');
}

export function splitYamlFrontmatter(raw: string): ParsedFrontmatter {
  const norm = raw.replace(/\r\n/g, '\n');
  if (!norm.startsWith('---\n')) {
    return { fields: [], body: norm };
  }
  const rest = norm.slice(4);
  const endIdx = rest.indexOf('\n---');
  if (endIdx === -1) {
    return { fields: [], body: norm };
  }
  const fmBlock = rest.slice(0, endIdx);
  let after = rest.slice(endIdx + 4);
  if (after.startsWith('\n')) after = after.slice(1);

  const fields: { key: string; value: string }[] = [];
  for (const line of fmBlock.split('\n')) {
    const t = line.trim();
    if (!t || t.startsWith('#') || t.startsWith('- ')) continue;
    const colon = t.indexOf(':');
    if (colon > 0) {
      const k = t.slice(0, colon).trim();
      const v = t
        .slice(colon + 1)
        .trim()
        .replace(/^['"]|['"]$/g, '');
      if (k && v && v !== '[]') {
        fields.push({ key: k, value: v });
      }
    }
  }
  return { fields, body: after.trim() };
}

export function resolveRelativeDocPath(baseFilePath: string, href: string): string | null {
  const cleaned = href.trim().split('#')[0].split('?')[0];
  if (!cleaned || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(cleaned) || cleaned.startsWith('/')) {
    return null;
  }
  let decoded = cleaned;
  try {
    decoded = decodeURIComponent(cleaned);
  } catch {
    // Keep raw path if percent-encoding is malformed
  }
  const baseParts = baseFilePath.replace(/\\/g, '/').split('/').filter(Boolean);
  if (baseParts.length > 0) baseParts.pop();
  const stack = [...baseParts];
  for (const seg of decoded.replace(/\\/g, '/').split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') {
      if (stack.length === 0) return null;
      stack.pop();
    } else {
      stack.push(seg);
    }
  }
  return stack.length > 0 ? stack.join('/') : null;
}
