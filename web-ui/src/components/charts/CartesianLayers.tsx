import type { ChartLayerSpec, ViewTone } from '../../types';
import {
  CHART_TONES,
  lineDashArray,
  parseToneValue,
  resolvePointTone,
  toNumeric,
} from '../chartTransforms';
import { readCallout } from './chartLayout';

interface SingleLayerProps {
  layer: ChartLayerSpec;
  rows: Record<string, unknown>[];
  xLabels: string[];
  padL: number;
  slotW: number;
  top: number;
  bottom: number;
  yPos: (v: number) => number;
  barWidth: number;
  clampedZeroY: number;
  layerKey: string;
}

function OhlcLayer({
  layer,
  rows,
  xLabels,
  padL,
  slotW,
  top,
  yPos,
  barWidth,
  layerKey,
}: SingleLayerProps) {
  const upTone: ViewTone = layer.up_tone ?? 'emerald';
  const downTone: ViewTone = layer.down_tone ?? 'rose';
  return (
    <g>
      {rows.map((row, idx) => {
        const o = toNumeric(row[layer.open_field!]);
        const h = toNumeric(row[layer.high_field!]);
        const l = toNumeric(row[layer.low_field!]);
        const c = toNumeric(row[layer.close_field!]);
        if (o === null || h === null || l === null || c === null) return null;
        const cx = padL + (idx + 0.5) * slotW;
        const overrideTone = layer.tone_column ? parseToneValue(row[layer.tone_column]) : null;
        const tone: ViewTone = overrideTone ?? (c >= o ? upTone : downTone);
        const pal = CHART_TONES[tone];
        const yO = yPos(o);
        const yC = yPos(c);
        const yH = yPos(h);
        const yL = yPos(l);
        const callout = readCallout(row, layer.callout_column);
        return (
          <g key={`${layerKey}-${idx}`}>
            <line x1={cx} y1={yH} x2={cx} y2={yL} strokeWidth={1.5} className={pal.stroke} />
            <rect
              x={cx - barWidth / 2}
              y={Math.min(yO, yC)}
              width={barWidth}
              height={Math.max(2.5, Math.abs(yC - yO))}
              rx={1.5}
              className={pal.fill}
            >
              <title>{`${xLabels[idx]}: O=${o} H=${h} L=${l} C=${c}`}</title>
            </rect>
            {callout && (
              <text
                x={cx}
                y={Math.max(top + 10, yH - 5)}
                textAnchor={idx >= rows.length - 2 ? 'end' : 'middle'}
                fontSize="10"
                fontWeight="600"
                className={pal.text}
              >
                {callout}
              </text>
            )}
          </g>
        );
      })}
    </g>
  );
}

function BarLayer({
  layer,
  rows,
  xLabels,
  padL,
  slotW,
  top,
  yPos,
  barWidth,
  clampedZeroY,
  layerKey,
}: SingleLayerProps) {
  return (
    <g>
      {rows.map((row, idx) => {
        const val = toNumeric(row[layer.y_field!]);
        if (val === null) return null;
        const cx = padL + (idx + 0.5) * slotW;
        const valY = yPos(val);
        const y = val >= 0 ? valY : clampedZeroY;
        const barH = Math.max(2, Math.abs(clampedZeroY - valY));
        const tone = resolvePointTone(val, row, {
          tone: layer.tone,
          toneColumn: layer.tone_column,
          toneRule: layer.tone_rule,
          colorBySign: layer.color_by_sign,
        });
        const pal = CHART_TONES[tone];
        const callout = readCallout(row, layer.callout_column);
        return (
          <g key={`${layerKey}-${idx}`}>
            <rect
              x={cx - barWidth / 2}
              y={y}
              width={barWidth}
              height={barH}
              rx={2.5}
              className={pal.fill}
            >
              <title>{`${xLabels[idx]}: ${val}`}</title>
            </rect>
            {callout && (
              <text
                x={cx}
                y={Math.max(top + 10, y - 4)}
                textAnchor="middle"
                fontSize="10"
                fontWeight="600"
                className={pal.text}
              >
                {callout}
              </text>
            )}
          </g>
        );
      })}
    </g>
  );
}

function LineAreaLayer({
  layer,
  rows,
  xLabels,
  padL,
  slotW,
  top,
  bottom,
  yPos,
  layerKey,
}: SingleLayerProps) {
  const basePal = CHART_TONES[layer.tone ?? 'indigo'];
  const dash = lineDashArray(layer.style);
  const pts: { idx: number; cx: number; cy: number; val: number; row: Record<string, unknown> }[] = [];
  rows.forEach((row, idx) => {
    const val = toNumeric(row[layer.y_field!]);
    if (val === null) return;
    pts.push({ idx, cx: padL + (idx + 0.5) * slotW, cy: yPos(val), val, row });
  });
  if (pts.length === 0) return null;
  const polyPts = pts.map((p) => `${p.cx},${p.cy}`).join(' ');

  return (
    <g>
      {layer.kind === 'area' && (
        <polygon
          points={[
            `${pts[0].cx},${bottom}`,
            ...pts.map((p) => `${p.cx},${p.cy}`),
            `${pts[pts.length - 1].cx},${bottom}`,
          ].join(' ')}
          className={basePal.softFill}
        />
      )}
      <polyline
        fill="none"
        strokeWidth={2}
        strokeDasharray={dash}
        className={basePal.stroke}
        points={polyPts}
      />
      {pts.map((p) => {
        const ptTone = resolvePointTone(p.val, p.row, {
          tone: layer.tone,
          toneColumn: layer.tone_column,
          toneRule: layer.tone_rule,
          colorBySign: layer.color_by_sign,
        });
        const ptPal = CHART_TONES[ptTone];
        const callout = readCallout(p.row, layer.callout_column);
        return (
          <g key={`${layerKey}-pt-${p.idx}`}>
            <circle cx={p.cx} cy={p.cy} r={pts.length <= 24 ? 3 : 2} className={ptPal.dot}>
              <title>{`${xLabels[p.idx]}: ${p.val}`}</title>
            </circle>
            {callout && (
              <text
                x={p.cx}
                y={Math.max(top + 10, p.cy - 6)}
                textAnchor="middle"
                fontSize="10"
                fontWeight="600"
                className={ptPal.text}
              >
                {callout}
              </text>
            )}
          </g>
        );
      })}
    </g>
  );
}

export interface CartesianLayersProps {
  rows: Record<string, unknown>[];
  xLabels: string[];
  layers: ChartLayerSpec[];
  padL: number;
  slotW: number;
  top: number;
  bottom: number;
  yPos: (v: number) => number;
  zeroY: number;
  keyPrefix: string;
}

export function CartesianLayers({
  rows,
  xLabels,
  layers,
  padL,
  slotW,
  top,
  bottom,
  yPos,
  zeroY,
  keyPrefix,
}: CartesianLayersProps) {
  const barWidth = Math.max(4, Math.min(36, slotW * 0.64));
  const clampedZeroY = Math.max(top, Math.min(bottom, zeroY));

  return (
    <>
      {layers.map((layer, lIdx) => {
        const layerKey = `${keyPrefix}-l${lIdx}`;
        const shared: SingleLayerProps = {
          layer,
          rows,
          xLabels,
          padL,
          slotW,
          top,
          bottom,
          yPos,
          barWidth,
          clampedZeroY,
          layerKey,
        };
        if (layer.kind === 'ohlc') return <OhlcLayer key={layerKey} {...shared} />;
        if (layer.kind === 'bar') return <BarLayer key={layerKey} {...shared} />;
        return <LineAreaLayer key={layerKey} {...shared} />;
      })}
    </>
  );
}
