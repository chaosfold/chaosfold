use super::eval::value_as_f64;
use super::EvaluatedKpi;
use kernel_core::view::{KpiAgg, KpiItemSpec};
use serde_json::{json, Map, Value};

fn compute_min_max_kpi(agg: KpiAgg, col: &str, rows: &[Map<String, Value>]) -> Value {
    let vals: Vec<&Value> = rows
        .iter()
        .filter_map(|r| r.get(col))
        .filter(|v| !v.is_null())
        .collect();
    if vals.is_empty() {
        return Value::Null;
    }
    if vals.iter().all(|v| value_as_f64(v).is_some()) {
        let mut best = value_as_f64(vals[0]).unwrap();
        for v in &vals[1..] {
            let n = value_as_f64(v).unwrap();
            if agg == KpiAgg::Min && n < best {
                best = n;
            } else if agg == KpiAgg::Max && n > best {
                best = n;
            }
        }
        return json!(best);
    }
    let mut best = vals[0].as_str().unwrap_or("").to_string();
    for v in &vals[1..] {
        let s = v.as_str().unwrap_or("");
        if (agg == KpiAgg::Min && s < best.as_str()) || (agg == KpiAgg::Max && s > best.as_str()) {
            best = s.to_string();
        }
    }
    Value::String(best)
}

pub(super) fn compute_kpis(
    items: &[KpiItemSpec],
    rows: &[Map<String, Value>],
) -> Vec<EvaluatedKpi> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let val = match item.agg {
            KpiAgg::Count => json!(rows.len()),
            KpiAgg::CountWhere => {
                let col = item.column.as_deref().unwrap_or("");
                let target = item.eq.as_ref().unwrap_or(&Value::Null);
                let cnt = rows
                    .iter()
                    .filter(|r| r.get(col).unwrap_or(&Value::Null) == target)
                    .count();
                json!(cnt)
            }
            KpiAgg::Sum | KpiAgg::Avg => {
                let col = item.column.as_deref().unwrap_or("");
                let nums: Vec<f64> = rows
                    .iter()
                    .filter_map(|r| r.get(col).and_then(value_as_f64))
                    .collect();
                if nums.is_empty() {
                    Value::Null
                } else {
                    let s: f64 = nums.iter().sum();
                    if item.agg == KpiAgg::Sum {
                        json!(s)
                    } else {
                        json!(s / nums.len() as f64)
                    }
                }
            }
            KpiAgg::Min | KpiAgg::Max => {
                let col = item.column.as_deref().unwrap_or("");
                compute_min_max_kpi(item.agg, col, rows)
            }
        };
        out.push(EvaluatedKpi {
            label: item.label.clone(),
            value: val,
            format: item.format.clone(),
            tone: item.tone,
        });
    }
    out
}
