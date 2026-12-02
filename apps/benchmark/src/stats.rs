//! Statistics and result records. Outliers are counted, never removed.
use serde::{Deserialize, Serialize};

/// One metric of one case. `samples` empty + `na` set means "not measurable", never zero.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metric {
    pub suite: String,
    /// `A-native`, `B-custom-noeffects`, `C-performance`, ...
    pub config: String,
    pub case: String,
    pub metric: String,
    pub unit: String,
    pub samples: Vec<f64>,
    pub na: Option<String>,
    pub note: String,
    /// False when the machine was busy around the run; such rows are never compared.
    #[serde(default = "yes")]
    pub valid: bool,
    /// Commit the run was built from ("+dirty" with local changes), filled from the raw file when loading.
    #[serde(default, skip_serializing)]
    pub commit: String,
    /// Timestamp of that run.
    #[serde(default, skip_serializing)]
    pub run: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub median: f64,
    pub min: f64,
    pub max: f64,
    pub sd: f64,
    pub p95: Option<f64>,
    pub p99: Option<f64>,
    pub median_ci95: (f64, f64),
    pub outliers: usize,
}

pub struct Rng(pub u64);
impl Rng {
    /// splitmix64
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Linear-interpolated quantile of sorted data.
pub fn quantile(sorted: &[f64], q: f64) -> f64 {
    let pos = q * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

fn sorted(v: &[f64]) -> Vec<f64> {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s
}

fn resampled_median(v: &[f64], r: &mut Rng) -> f64 {
    let s: Vec<f64> = (0..v.len()).map(|_| v[r.below(v.len())]).collect();
    quantile(&sorted(&s), 0.5)
}

pub fn summarize(v: &[f64]) -> Option<Summary> {
    if v.is_empty() {
        return None;
    }
    let s = sorted(v);
    let n = s.len();
    let mean = s.iter().sum::<f64>() / n as f64;
    let sd = if n > 1 { (s.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt() } else { 0.0 };
    let (q1, q3) = (quantile(&s, 0.25), quantile(&s, 0.75));
    let (lo, hi) = (q1 - 1.5 * (q3 - q1), q3 + 1.5 * (q3 - q1));
    let mut r = Rng(42);
    let boot = sorted(&(0..1000).map(|_| resampled_median(v, &mut r)).collect::<Vec<_>>());
    Some(Summary {
        n,
        mean,
        median: quantile(&s, 0.5),
        min: s[0],
        max: s[n - 1],
        sd,
        p95: (n >= 20).then(|| quantile(&s, 0.95)),
        p99: (n >= 100).then(|| quantile(&s, 0.99)),
        median_ci95: (quantile(&boot, 0.025), quantile(&boot, 0.975)),
        outliers: s.iter().filter(|x| **x < lo || **x > hi).count(),
    })
}

/// Bootstrap 95 % CI of median(b)/median(a). A CI that includes 1 is inconclusive.
pub fn ratio_ci(a: &[f64], b: &[f64]) -> Option<(f64, f64, f64)> {
    if a.len() < 5 || b.len() < 5 {
        return None;
    }
    let mut r = Rng(7);
    let v = sorted(&(0..2000).map(|_| resampled_median(b, &mut r) / resampled_median(a, &mut r)).collect::<Vec<_>>());
    if v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    Some((quantile(&sorted(b), 0.5) / quantile(&sorted(a), 0.5), quantile(&v, 0.025), quantile(&v, 0.975)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantiles() {
        let s = summarize(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        assert_eq!((s.median, s.min, s.max), (2.5, 1.0, 4.0));
        assert!(s.p95.is_none() && s.p99.is_none());
    }
    #[test]
    fn empty_is_none_not_zero() {
        assert!(summarize(&[]).is_none());
    }
    #[test]
    fn outliers_kept() {
        let mut v = vec![1.0; 30];
        v[3] = 1000.0;
        let s = summarize(&v).unwrap();
        assert_eq!((s.outliers, s.max, s.n), (1, 1000.0, 30));
    }
    #[test]
    fn identical_distributions_are_inconclusive() {
        let a: Vec<f64> = (0..40).map(|i| 10.0 + (i % 7) as f64).collect();
        let (_, lo, hi) = ratio_ci(&a, &a).unwrap();
        assert!(lo <= 1.0 && hi >= 1.0);
    }
}
