//! Overflow-free base-10^9 arbitrary-precision exact decimal arithmetic for KPI aggregations
//! covering the full Arrow `Decimal128(38, s)` and `Decimal256(76, s)` range without lossy
//! floating-point fallback.

use crate::sql_guard::format_decimal_raw_scaled;
use serde_json::Value;
use std::cmp::Ordering;

const LIMB_BASE: u64 = 1_000_000_000;
const MAX_EXACT_SCALE: usize = 350;
const MAX_EXACT_DIGITS: usize = 700;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BigUint {
    /// Little-endian base-10^9 limbs; empty means zero.
    limbs: Vec<u32>,
}

impl BigUint {
    pub(super) fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    pub(super) fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    pub(super) fn from_digits(digits: &str) -> Option<Self> {
        let trimmed = digits.trim_start_matches('0');
        if trimmed.is_empty() {
            return Some(Self::zero());
        }
        let mut limbs = Vec::with_capacity(trimmed.len().div_ceil(9));
        let bytes = trimmed.as_bytes();
        let mut end = bytes.len();
        while end > 0 {
            let start = end.saturating_sub(9);
            let chunk = std::str::from_utf8(&bytes[start..end]).ok()?;
            limbs.push(chunk.parse::<u32>().ok()?);
            end = start;
        }
        let mut out = Self { limbs };
        out.normalize();
        Some(out)
    }

    pub(super) fn to_digits(&self) -> String {
        let Some((last, rest)) = self.limbs.split_last() else {
            return "0".to_string();
        };
        let mut out = String::with_capacity(self.limbs.len() * 9);
        out.push_str(&last.to_string());
        for limb in rest.iter().rev() {
            out.push_str(&format!("{limb:09}"));
        }
        out
    }

    pub(super) fn cmp_mag(&self, other: &Self) -> Ordering {
        self.limbs.len().cmp(&other.limbs.len()).then_with(|| {
            for (a, b) in self.limbs.iter().rev().zip(other.limbs.iter().rev()) {
                match a.cmp(b) {
                    Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            Ordering::Equal
        })
    }

    pub(super) fn add(&self, other: &Self) -> Self {
        let len = self.limbs.len().max(other.limbs.len());
        let mut limbs = Vec::with_capacity(len + 1);
        let mut carry = 0u64;
        for i in 0..len {
            let a = u64::from(*self.limbs.get(i).unwrap_or(&0));
            let b = u64::from(*other.limbs.get(i).unwrap_or(&0));
            let sum = a + b + carry;
            limbs.push((sum % LIMB_BASE) as u32);
            carry = sum / LIMB_BASE;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
        Self { limbs }
    }

    /// Computes `self - other` assuming `self >= other`.
    pub(super) fn sub_ge(&self, other: &Self) -> Self {
        let mut limbs = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        for i in 0..self.limbs.len() {
            let a = i64::from(self.limbs[i]);
            let b = i64::from(*other.limbs.get(i).unwrap_or(&0));
            let mut diff = a - b - borrow;
            if diff < 0 {
                diff += LIMB_BASE as i64;
                borrow = 1;
            } else {
                borrow = 0;
            }
            limbs.push(diff as u32);
        }
        let mut out = Self { limbs };
        out.normalize();
        out
    }

    pub(super) fn add_u32(&self, v: u32) -> Self {
        if v == 0 {
            return self.clone();
        }
        self.add(&Self { limbs: vec![v] })
    }

    pub(super) fn mul_pow10(&self, k: usize) -> Self {
        if self.is_zero() || k == 0 {
            return self.clone();
        }
        let zero_limbs = k / 9;
        let rem_pow = 10u64.pow((k % 9) as u32);
        let mut limbs = Vec::with_capacity(self.limbs.len() + zero_limbs + 1);
        limbs.resize(zero_limbs, 0);
        let mut carry = 0u64;
        for &limb in &self.limbs {
            let prod = u64::from(limb) * rem_pow + carry;
            limbs.push((prod % LIMB_BASE) as u32);
            carry = prod / LIMB_BASE;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
        Self { limbs }
    }

    pub(super) fn div_rem_u64(&self, divisor: u64) -> (Self, u64) {
        let mut q = vec![0u32; self.limbs.len()];
        let mut rem = 0u128;
        let d = u128::from(divisor);
        for i in (0..self.limbs.len()).rev() {
            let cur = rem * u128::from(LIMB_BASE) + u128::from(self.limbs[i]);
            q[i] = (cur / d) as u32;
            rem = cur % d;
        }
        let mut out = Self { limbs: q };
        out.normalize();
        (out, rem as u64)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ExactSignedInt {
    pub(super) neg: bool,
    pub(super) mag: BigUint,
}

impl ExactSignedInt {
    pub(super) fn zero() -> Self {
        Self {
            neg: false,
            mag: BigUint::zero(),
        }
    }

    pub(super) fn add(&self, other: &Self) -> Self {
        if self.neg == other.neg {
            let mag = self.mag.add(&other.mag);
            Self {
                neg: self.neg && !mag.is_zero(),
                mag,
            }
        } else {
            match self.mag.cmp_mag(&other.mag) {
                Ordering::Equal => Self::zero(),
                Ordering::Greater => Self {
                    neg: self.neg,
                    mag: self.mag.sub_ge(&other.mag),
                },
                Ordering::Less => Self {
                    neg: other.neg,
                    mag: other.mag.sub_ge(&self.mag),
                },
            }
        }
    }

    pub(super) fn cmp_signed(&self, other: &Self) -> Ordering {
        match (self.neg, other.neg) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => self.mag.cmp_mag(&other.mag),
            (true, true) => other.mag.cmp_mag(&self.mag),
        }
    }

    pub(super) fn format_scaled(&self, scale: u16) -> String {
        let digits = self.mag.to_digits();
        let raw = if self.neg && !self.mag.is_zero() {
            format!("-{digits}")
        } else {
            digits
        };
        format_decimal_raw_scaled(&raw, i32::from(scale))
    }

    pub(super) fn to_safe_i64(&self) -> Option<i64> {
        const MAX_SAFE_F64_INT: u64 = (1u64 << 53) - 1;
        if self.mag.limbs.len() > 2 {
            return None;
        }
        let lo = u64::from(*self.mag.limbs.first().unwrap_or(&0));
        let hi = u64::from(*self.mag.limbs.get(1).unwrap_or(&0));
        let mag = hi.checked_mul(LIMB_BASE)?.checked_add(lo)?;
        if mag > MAX_SAFE_F64_INT {
            return None;
        }
        let signed = i64::try_from(mag).ok()?;
        Some(if self.neg { -signed } else { signed })
    }
}

#[derive(Clone, Debug)]
pub(super) struct ExactDec {
    pub(super) int: ExactSignedInt,
    pub(super) scale: u16,
}

fn split_exact_decimal_parts(raw: &str) -> Option<(bool, &str, &str, i32)> {
    if raw.is_empty() {
        return None;
    }
    let (neg, unsigned) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let (mantissa, exp) = match unsigned.split_once(['e', 'E']) {
        Some((m, e)) => {
            let parsed_exp = e.parse::<i32>().ok()?;
            // Bound exponent before significand normalization so equivalent forms like
            // `1` + 352 zeros + `e-351` (`== 10`) match `sql_guard` / `assertions` while
            // rejecting i32::MIN / DoS exponents cleanly. Final scale/digits remain capped below.
            if !(-100_000..=100_000).contains(&parsed_exp) {
                return None;
            }
            (m, parsed_exp)
        }
        None => (unsigned, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') {
                return None;
            }
            (i, f)
        }
        None => (mantissa, ""),
    };
    if (int_part.is_empty() && frac_part.is_empty())
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((neg, int_part, frac_part, exp))
}

pub(super) fn parse_exact_decimal(v: &Value) -> Option<ExactDec> {
    let raw = match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => {
            if n.as_f64().is_some_and(|f| !f.is_finite()) {
                return None;
            }
            n.to_string()
        }
        _ => return None,
    };
    let (neg, int_part, frac_part, exp) = split_exact_decimal_parts(&raw)?;
    let raw_digits = format!("{int_part}{frac_part}");
    let trimmed = raw_digits.trim_start_matches('0');
    let frac_len = i32::try_from(frac_part.len()).ok()?;
    let raw_scale = frac_len.checked_sub(exp)?;
    if trimmed.is_empty() {
        let scale = if exp != 0 {
            0u16
        } else {
            frac_part.len().min(MAX_EXACT_SCALE) as u16
        };
        return Some(ExactDec {
            int: ExactSignedInt::zero(),
            scale,
        });
    }
    let (mag_digits, scale) = if raw_scale < 0 {
        let trailing_zeros = raw_scale.unsigned_abs() as usize;
        if trimmed.len().saturating_add(trailing_zeros) > MAX_EXACT_DIGITS {
            return None;
        }
        (format!("{trimmed}{}", "0".repeat(trailing_zeros)), 0u16)
    } else {
        let mut sig = trimmed;
        let mut eff_scale = raw_scale as usize;
        while eff_scale > 0 && sig.ends_with('0') && (exp != 0 || eff_scale > MAX_EXACT_SCALE) {
            sig = &sig[..sig.len() - 1];
            eff_scale -= 1;
        }
        if eff_scale > MAX_EXACT_SCALE || sig.len() > MAX_EXACT_DIGITS {
            return None;
        }
        (sig.to_string(), eff_scale as u16)
    };
    let mag = BigUint::from_digits(&mag_digits)?;
    Some(ExactDec {
        int: ExactSignedInt {
            neg: neg && !mag.is_zero(),
            mag,
        },
        scale,
    })
}

pub(super) fn rescale_exact(d: &ExactDec, target_scale: u16) -> ExactSignedInt {
    let diff = usize::from(target_scale.saturating_sub(d.scale));
    let mag = d.int.mag.mul_pow10(diff);
    ExactSignedInt {
        neg: d.int.neg && !mag.is_zero(),
        mag,
    }
}

pub(super) fn trim_decimal_trailing_zeros(formatted: String, min_scale: u16) -> String {
    let Some((int_part, frac_part)) = formatted.split_once('.') else {
        return formatted;
    };
    let min_len = usize::from(min_scale);
    let trimmed = frac_part.trim_end_matches('0');
    if trimmed.len() >= min_len {
        if trimmed.is_empty() {
            int_part.to_string()
        } else {
            format!("{int_part}.{trimmed}")
        }
    } else {
        format!("{int_part}.{}", &frac_part[..min_len.min(frac_part.len())])
    }
}

pub(super) fn exact_decimal_avg(acc: &ExactSignedInt, count: u64, max_scale: u16) -> String {
    let out_scale = max_scale.saturating_add(4).clamp(6, MAX_EXACT_SCALE as u16);
    let extra = usize::from(out_scale.saturating_sub(max_scale));
    let scaled_mag = acc.mag.mul_pow10(extra);
    let (mut q, rem) = scaled_mag.div_rem_u64(count);
    if u128::from(rem) * 2 >= u128::from(count) {
        q = q.add_u32(1);
    }
    let avg_int = ExactSignedInt {
        neg: acc.neg && !q.is_zero(),
        mag: q,
    };
    let raw = avg_int.format_scaled(out_scale);
    trim_decimal_trailing_zeros(raw, max_scale.max(2))
}
