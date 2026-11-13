// Natural sort had no C# test of its own (the comparer was a one-line P/Invoke); the order is pinned
// here because every name sort in the app goes through it.
use std::cmp::Ordering;

use bb_paths::{fold_upper, fold_upper_cmp, natural_cmp};

#[test]
fn numbers_compare_by_value_not_by_digit() {
    assert_eq!(Ordering::Less, natural_cmp("file2", "file10"));
    assert_eq!(Ordering::Greater, natural_cmp("file10", "file2"));
}

#[test]
fn case_does_not_split_the_order() {
    assert_eq!(Ordering::Equal, natural_cmp("Readme", "readme"));
}

#[test]
fn sorting_a_listing_matches_explorer() {
    let mut names = vec!["img12.png", "img2.png", "img1.png", "Notes", "a.txt"];
    names.sort_by(|a, b| natural_cmp(a, b));
    assert_eq!(
        vec!["a.txt", "img1.png", "img2.png", "img12.png", "Notes"],
        names
    );
}

#[test]
fn a_long_name_after_a_short_one_does_not_keep_the_short_ones_tail() {
    // The comparison reuses its buffers; a stale tail would make these two unequal.
    assert_eq!(Ordering::Less, natural_cmp("a much longer name.txt", "b"));
    assert_eq!(Ordering::Equal, natural_cmp("b", "B"));
}

// The sort's allocation-free fold must order exactly as comparing the two folded strings does.
#[test]
fn fold_upper_cmp_orders_as_the_folded_strings_do() {
    let words = [
        "", "a", "A", "ab", "aB", "b", "TXT file", "txt FILE", "PNG file", "é", "É", "ß", "SS",
        "ﬃ", "straße", "STRASSE", "\u{212A}", "k", "z", "Ω", "ω", "日本",
    ];
    for a in words {
        for b in words {
            assert_eq!(
                fold_upper(a).cmp(&fold_upper(b)),
                fold_upper_cmp(a, b),
                "{a:?} vs {b:?}"
            );
        }
    }
}

/// A sort compares names by their keys (`natural_sort_key`), a single row placed into a sorted list by
/// `natural_cmp`: the two must never disagree, or the same folder would order two ways. Pairs drawn from
/// pieces that exercise what `StrCmpLogicalW` treats specially: digits as numbers (leading zeros, long runs),
/// case and width, punctuation it weighs lightly, accents, the Kelvin sign, and names that are prefixes.
#[test]
fn natural_sort_keys_agree_with_natural_cmp() {
    let pieces = [
        "",
        "a",
        "A",
        "b",
        "z",
        "Z",
        "0",
        "00",
        "1",
        "01",
        "2",
        "9",
        "10",
        "010",
        "99",
        "100",
        "007",
        "1234567890123456789012",
        "-",
        "_",
        ".",
        " ",
        "'",
        "~",
        "(",
        ")",
        "[",
        "+",
        "é",
        "e",
        "E",
        "É",
        "ä",
        "ae",
        "ß",
        "ss",
        "\u{212A}",
        "k",
        "K",
        "ｆ",
        "f",
        "日本",
        "ü",
        "Ω",
        ".txt",
        ".TXT",
        " (2)",
        "-copy",
        "v1.2",
        "v1.10",
    ];
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut name = || {
        let parts = 1 + next(4);
        (0..parts)
            .map(|_| pieces[next(pieces.len())])
            .collect::<String>()
    };
    let key = |s: &str| {
        let wide: Vec<u16> = s.encode_utf16().collect();
        let mut out = Vec::new();
        assert!(
            bb_paths::natural_sort_key(&wide, &mut out),
            "no key for {s:?}"
        );
        out
    };
    let mut disagreements = Vec::new();
    for _ in 0..50_000 {
        let (a, b) = (name(), name());
        let by_cmp = natural_cmp(&a, &b);
        let by_key = key(&a).cmp(&key(&b));
        if by_cmp != by_key {
            disagreements.push(format!("{a:?} vs {b:?}: cmp {by_cmp:?}, key {by_key:?}"));
        }
    }
    assert!(
        disagreements.is_empty(),
        "{} of 50,000 pairs disagree, e.g. {:#?}",
        disagreements.len(),
        &disagreements[..disagreements.len().min(12)]
    );
}
