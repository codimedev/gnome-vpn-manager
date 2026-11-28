/// Median of the successful measurements.
///
/// An even number of samples is averaged (rounded down), which is what the
/// specification asks for: 3 measurements per server, median of the successful
/// ones.
pub fn median(values: &[u32]) -> Option<u32> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let len = sorted.len();
    if len % 2 == 1 {
        Some(sorted[len / 2])
    } else {
        let a = u64::from(sorted[len / 2 - 1]);
        let b = u64::from(sorted[len / 2]);
        Some(((a + b) / 2) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::median;

    #[test]
    fn empty_is_none() {
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn odd_count_returns_middle() {
        assert_eq!(median(&[30, 10, 20]), Some(20));
        assert_eq!(median(&[51, 25, 40]), Some(40));
    }

    #[test]
    fn even_count_is_averaged() {
        assert_eq!(median(&[10, 20]), Some(15));
        assert_eq!(median(&[10, 21]), Some(15));
    }

    #[test]
    fn single_value() {
        assert_eq!(median(&[7]), Some(7));
    }
}
