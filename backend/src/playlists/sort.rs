use std::cmp::Ordering;

/// File name with extension, without its folder.
pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Orders paths the way a listener reads the file names: numbers by value,
/// letters regardless of case. Equal names fall back to the full path.
pub fn compare_file_names(a: &str, b: &str) -> Ordering {
    compare_natural(file_name(a), file_name(b)).then_with(|| a.cmp(b))
}

fn compare_natural(mut a: &str, mut b: &str) -> Ordering {
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (number_a, number_b);
            (number_a, a) = split_number(a);
            (number_b, b) = split_number(b);
            // Without leading zeros the longer number is the larger one, so
            // numbers of any length compare without parsing them.
            number_a.len().cmp(&number_b.len()).then_with(|| number_a.cmp(number_b))
        } else {
            a = &a[x.len_utf8()..];
            b = &b[y.len_utf8()..];
            x.to_lowercase().cmp(y.to_lowercase())
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// Splits off the leading digits, dropping their leading zeros.
fn split_number(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    (digits.trim_start_matches('0'), rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut paths: Vec<&str>) -> Vec<&str> {
        paths.sort_by(|a, b| compare_file_names(a, b));
        paths
    }

    #[test]
    fn numbers_sort_by_value_and_names_ignore_case() {
        assert_eq!(
            sorted(vec!["10.mp3", "b.mp3", "2.mp3", "A 10.mp3", "a 9.mp3", "003.mp3", "C.mp3"]),
            ["2.mp3", "003.mp3", "10.mp3", "a 9.mp3", "A 10.mp3", "b.mp3", "C.mp3"]
        );
    }

    #[test]
    fn only_the_file_name_counts_until_names_are_equal() {
        assert_eq!(
            sorted(vec!["z/01.mp3", "a/02.mp3", "b/1.mp3", "a/1.mp3"]),
            ["a/1.mp3", "b/1.mp3", "z/01.mp3", "a/02.mp3"]
        );
    }

    #[test]
    fn numbers_longer_than_u64_compare_by_value() {
        assert_eq!(
            sorted(vec![
                "100000000000000000000001.mp3",
                "99999999999999999999999.mp3",
                "0000000000000000000000007.mp3"
            ]),
            [
                "0000000000000000000000007.mp3",
                "99999999999999999999999.mp3",
                "100000000000000000000001.mp3"
            ]
        );
    }

    #[test]
    fn polish_letters_compare_regardless_of_case() {
        assert_eq!(
            sorted(vec!["Żółć 10.mp3", "żółć 2.mp3", "ŁÓDŹ.mp3", "łódź 1.mp3"]),
            ["łódź 1.mp3", "ŁÓDŹ.mp3", "żółć 2.mp3", "Żółć 10.mp3"]
        );
    }
}
