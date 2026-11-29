//! Month arithmetic. Pure.

/// Days since 1970-01-01 of a Gregorian date.
pub fn days(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m as i64 + if m > 2 { -3 } else { 9 }) + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// 0 = Monday.
pub fn weekday(y: i32, m: u32, d: u32) -> u32 {
    (days(y, m, d) + 3).rem_euclid(7) as u32
}

pub fn length(y: i32, m: u32) -> u32 {
    let (ny, nm) = step(y, m, 1);
    (days(ny, nm, 1) - days(y, m, 1)) as u32
}

pub fn step(y: i32, m: u32, by: i32) -> (i32, u32) {
    let k = y * 12 + m as i32 - 1 + by;
    (k.div_euclid(12), k.rem_euclid(12) as u32 + 1)
}

/// Empty cells before the 1st when weeks start on `first` (0 = Monday).
pub fn lead(y: i32, m: u32, first: u32) -> u32 {
    (weekday(y, m, 1) + 7 - first % 7) % 7
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_dates() {
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2000, 3, 1), 11_017);
        assert_eq!(weekday(1970, 1, 1), 3);
        assert_eq!(weekday(2026, 11, 30), 0);
        assert_eq!(weekday(2024, 2, 29), 3);
    }
    #[test]
    fn months() {
        assert_eq!([length(2024, 2), length(2026, 2), length(1900, 2), length(2000, 2)], [29, 28, 28, 29]);
        assert_eq!(length(2026, 12), 31);
        assert_eq!((step(2026, 12, 1), step(2026, 1, -1), step(2026, 6, -18)), ((2027, 1), (2025, 12), (2024, 12)));
    }
    #[test]
    fn leading_cells() {
        // November 2026 starts on a Sunday.
        assert_eq!((lead(2026, 11, 0), lead(2026, 11, 6)), (6, 0));
    }
}
