use super::eval::value_as_f64;
use super::exact_decimal::{
    exact_decimal_avg, parse_exact_decimal, rescale_exact, ExactDec, ExactSignedInt,
};
use super::EvaluatedKpi;
use kernel_core::view::{KpiAgg, KpiItemSpec};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

const MAX_SAFE_F64_INT: u64 = (1u64 << 53) - 1;

fn is_json_integer_number(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.is_i64() || n.is_u64())
}

fn is_unsafe_json_integer(v: &Value) -> bool {
    match v {
        Value::Number(n) => {
            n.as_i64().is_some_and(|i| i.unsigned_abs() > MAX_SAFE_F64_INT)
                || n.as_u64().is_some_and(|u| u > MAX_SAFE_F64_INT)
        }
        _ => false,
    }
}

fn try_exact_decimal_agg(agg: KpiAgg, vals: &[&Value]) -> Option<Value> {
    if vals.is_empty() {
        return None;
    }
    let has_string = vals.iter().any(|v| v.is_string());
    let all_json_ints = !has_string && vals.iter().all(|v| is_json_integer_number(v));
    let has_unsafe_int = vals.iter().any(|v| is_unsafe_json_integer(v));
    if !has_string && !all_json_ints && !has_unsafe_int {
        return None;
    }
    let parsed: Vec<ExactDec> = vals.iter().map(|v| parse_exact_decimal(v)).collect::<Option<_>>()?;
    let max_scale = parsed.iter().map(|d| d.scale).max().unwrap_or(0);
    let scaled: Vec<ExactSignedInt> = parsed.iter().map(|d| rescale_exact(d, max_scale)).collect();
    match agg {
        KpiAgg::Sum => {
            let acc = scaled
                .iter()
                .fold(ExactSignedInt::zero(), |a, x| a.add(x));
            if all_json_ints {
                if let Some(safe) = acc.to_safe_i64() {
                    return Some(json!(safe as f64));
                }
            }
            Some(Value::String(acc.format_scaled(max_scale)))
        }
        KpiAgg::Avg => {
            let acc = scaled
                .iter()
                .fold(ExactSignedInt::zero(), |a, x| a.add(x));
            if all_json_ints {
                if let Some(safe) = acc.to_safe_i64() {
                    return Some(json!(safe as f64 / scaled.len() as f64));
                }
            }
            let formatted = exact_decimal_avg(&acc, scaled.len() as u64, max_scale);
            Some(Value::String(formatted))
        }
        KpiAgg::Min | KpiAgg::Max => {
            let mut best_idx = 0usize;
            for (idx, val) in scaled.iter().enumerate().skip(1) {
                let ord = val.cmp_signed(&scaled[best_idx]);
                if (agg == KpiAgg::Min && ord == Ordering::Less)
                    || (agg == KpiAgg::Max && ord == Ordering::Greater)
                {
                    best_idx = idx;
                }
            }
            if all_json_ints {
                if let Some(safe) = scaled[best_idx].to_safe_i64() {
                    return Some(json!(safe as f64));
                }
            }
            if !has_string {
                return Some(Value::String(
                    parsed[best_idx].int.format_scaled(parsed[best_idx].scale),
                ));
            }
            Some(Value::String(scaled[best_idx].format_scaled(max_scale)))
        }
        _ => None,
    }
}

fn compute_min_max_kpi(agg: KpiAgg, col: &str, rows: &[Map<String, Value>]) -> Value {
    let vals: Vec<&Value> = rows
        .iter()
        .filter_map(|r| r.get(col))
        .filter(|v| !v.is_null())
        .collect();
    if vals.is_empty() {
        return Value::Null;
    }
    if let Some(exact) = try_exact_decimal_agg(agg, &vals) {
        return exact;
    }
    if !vals.iter().any(|v| v.is_string()) && vals.iter().all(|v| value_as_f64(v).is_some()) {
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
    if vals.iter().all(|v| v.is_string()) {
        let mut best = vals[0].as_str().unwrap_or("").to_string();
        for v in &vals[1..] {
            let s = v.as_str().unwrap_or("");
            if (agg == KpiAgg::Min && s < best.as_str()) || (agg == KpiAgg::Max && s > best.as_str())
            {
                best = s.to_string();
            }
        }
        return Value::String(best);
    }
    Value::Null
}

fn compute_sum_avg_kpi(agg: KpiAgg, col: &str, rows: &[Map<String, Value>]) -> Value {
    let raw_non_null: Vec<&Value> = rows
        .iter()
        .filter_map(|r| r.get(col))
        .filter(|v| !v.is_null())
        .collect();
    let exact_vals: Vec<&Value> = raw_non_null
        .iter()
        .copied()
        .filter(|v| parse_exact_decimal(v).is_some())
        .collect();
    if exact_vals.iter().any(|v| v.is_string()) {
        return try_exact_decimal_agg(agg, &exact_vals).unwrap_or(Value::Null);
    }
    let numeric_vals: Vec<&Value> = raw_non_null
        .iter()
        .copied()
        .filter(|v| parse_exact_decimal(v).is_some() || value_as_f64(v).is_some())
        .collect();
    if let Some(exact) = try_exact_decimal_agg(agg, &numeric_vals) {
        return exact;
    }
    let nums: Vec<f64> = numeric_vals.iter().filter_map(|v| value_as_f64(v)).collect();
    if nums.is_empty() {
        Value::Null
    } else {
        let s: f64 = nums.iter().sum();
        if agg == KpiAgg::Sum {
            json!(s)
        } else {
            json!(s / nums.len() as f64)
        }
    }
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
                compute_sum_avg_kpi(item.agg, col, rows)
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

#[cfg(test)]
mod kpi_decimal_vector_tests {
    use super::*;

    #[test]
    fn shared_exact_decimal_vectors_verify_kpi_aggregations_and_invalid_inputs() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../fixtures/exact_decimal_vectors.json"
        ))
        .expect("valid exact decimal fixture");

        for case in fixture["rust_kpi_agg"].as_array().expect("rust_kpi_agg") {
            let obj = case.as_object().expect("kpi case object");
            let id = obj["id"].as_str().unwrap();
            let rows: Vec<Map<String, Value>> = obj["values"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| {
                    let mut m = Map::new();
                    m.insert("amount".to_string(), v.clone());
                    m
                })
                .collect();
            if let Some(expected) = obj.get("expect_sum") {
                assert_eq!(
                    compute_sum_avg_kpi(KpiAgg::Sum, "amount", &rows),
                    *expected,
                    "sum mismatch for {id}"
                );
            }
            if let Some(expected) = obj.get("expect_avg") {
                assert_eq!(
                    compute_sum_avg_kpi(KpiAgg::Avg, "amount", &rows),
                    *expected,
                    "avg mismatch for {id}"
                );
            }
            if let Some(expected) = obj.get("expect_min") {
                assert_eq!(
                    compute_min_max_kpi(KpiAgg::Min, "amount", &rows),
                    *expected,
                    "min mismatch for {id}"
                );
            }
            if let Some(expected) = obj.get("expect_max") {
                assert_eq!(
                    compute_min_max_kpi(KpiAgg::Max, "amount", &rows),
                    *expected,
                    "max mismatch for {id}"
                );
            }
        }

        for bad in fixture["invalid_or_mixed"]
            .as_array()
            .expect("invalid_or_mixed")
        {
            let id = bad["id"].as_str().unwrap();
            assert!(
                parse_exact_decimal(&bad["input"]).is_none(),
                "invalid decimal {id} must not parse"
            );
            if let Some(s) = bad["input"].as_str() {
                assert!(
                    crate::sql_guard::canonicalize_decimal_str(s).is_none(),
                    "sql_guard must safely reject {id}"
                );
                assert!(
                    !crate::assertions::value_is_valid_numeric(&bad["input"]),
                    "assertions must safely reject {id}"
                );
            }
        }

        // High-exponent trailing-zero scientific form (`1` + 352 zeros + `e-351` == 10)
        // must normalize losslessly in exact_decimal just like sql_guard and assertions.
        let sci_ten = format!("1{}e-351", "0".repeat(352));
        let sci_rows: Vec<Map<String, Value>> = [json!(sci_ten), json!("2")]
            .into_iter()
            .map(|v| {
                let mut m = Map::new();
                m.insert("amount".to_string(), v);
                m
            })
            .collect();
        assert_eq!(compute_sum_avg_kpi(KpiAgg::Sum, "amount", &sci_rows), json!("12"));
        assert_eq!(compute_sum_avg_kpi(KpiAgg::Avg, "amount", &sci_rows), json!("6.00"));
        assert_eq!(compute_min_max_kpi(KpiAgg::Min, "amount", &sci_rows), json!("2"));
        assert_eq!(compute_min_max_kpi(KpiAgg::Max, "amount", &sci_rows), json!("10"));
        assert_eq!(
            crate::sql_guard::canonicalize_decimal_str(&sci_ten).as_deref(),
            Some("10")
        );

        // Mixed unsafe JSON integer (> 2^53 - 1) and JSON float MUST stay on exact decimal path
        // without IEEE-754 precision loss or bogus `.0` padding on the integer extremum.
        let mixed_unsafe_rows: Vec<Map<String, Value>> = [json!(9_007_199_254_740_993_i64), json!(0.5)]
            .into_iter()
            .map(|v| {
                let mut m = Map::new();
                m.insert("amount".to_string(), v);
                m
            })
            .collect();
        assert_eq!(
            compute_sum_avg_kpi(KpiAgg::Sum, "amount", &mixed_unsafe_rows),
            json!("9007199254740993.5")
        );
        assert_eq!(
            compute_sum_avg_kpi(KpiAgg::Avg, "amount", &mixed_unsafe_rows),
            json!("4503599627370496.75")
        );
        assert_eq!(
            compute_min_max_kpi(KpiAgg::Min, "amount", &mixed_unsafe_rows),
            json!("0.5")
        );
        assert_eq!(
            compute_min_max_kpi(KpiAgg::Max, "amount", &mixed_unsafe_rows),
            json!("9007199254740993")
        );
    }
}
