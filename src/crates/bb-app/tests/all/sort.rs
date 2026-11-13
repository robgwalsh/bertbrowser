//! A whole-list sort encodes each name once and permutes; one row placed into a sorted list compares as it
//! always did. The two must agree on every column, in both directions, in every band.

use std::sync::Arc;

use bb_app::{Row, SortSpec};
use bb_core::FileTime;
use bb_core::models::FileEntry;

fn corpus() -> Vec<Row> {
    let names = [
        "file10.txt",
        "file2.txt",
        "File1.TXT",
        "file2.txt.bak",
        "Älpha.md",
        "alpha.md",
        "zeta",
        "10 report.pdf",
        "9 report.pdf",
        "report.pdf",
        "Documents",
        "documents2",
        "a b c.jpg",
        "a-b-c.jpg",
        "a_b_c.JPG",
        "ünïcode.png",
        "kelvin\u{212A}.txt",
        "same.txt",
        ".hidden",
        "noext",
    ];
    names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let directory = i % 6 == 0;
            let attributes = [0u32, 0x1, 0x2, 0x4, 0x20, 0x21, 0x800, 0x4000, 0x400][i % 9]
                | if directory { 0x10 } else { 0 };
            let entry = FileEntry::new(
                name,
                &format!("C:\\Corpus\\{name}"),
                directory,
                if directory {
                    -1
                } else {
                    ((i * 7919) % 50) as i64
                },
                FileTime(133_485_408_000_000_000 + ((i * 104_729) % 7) as i64 * 600_000_000),
                attributes,
            );
            Row::from_entry(&entry)
        })
        .collect()
}

fn names(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| r.name.clone()).collect()
}

#[test]
fn sorting_a_list_agrees_with_comparing_its_rows_one_pair_at_a_time() {
    for column in [
        "Name",
        "Size",
        "Type",
        "Modified",
        "Created",
        "Attributes",
        "Extension",
    ] {
        for descending in [false, true] {
            for (flattened, thumbnails) in [(false, false), (true, false), (false, true)] {
                let spec = SortSpec::new(column, descending, flattened, thumbnails);
                let mut expected = corpus();
                expected.sort_by(|a, b| spec.compare(a, b));
                let mut sorted = corpus();
                spec.sort(&mut sorted);
                assert_eq!(
                    names(&expected),
                    names(&sorted),
                    "{column} desc={descending} flat={flattened} thumbs={thumbnails}"
                );

                let mut shared: Vec<Arc<Row>> = corpus().into_iter().map(Arc::new).collect();
                spec.sort(&mut shared);
                let shared: Vec<String> = shared.iter().map(|r| r.name.clone()).collect();
                assert_eq!(names(&expected), shared, "{column}, shared rows");
            }
        }
    }
}

#[test]
fn names_sort_the_way_explorer_sorts_them() {
    let spec = SortSpec::new("Name", false, true, false);
    let mut rows = corpus();
    spec.sort(&mut rows);
    let order = names(&rows);
    let at = |n: &str| order.iter().position(|x| x == n).unwrap();
    assert!(at("file2.txt") < at("file10.txt"), "digits as numbers");
    assert!(at("9 report.pdf") < at("10 report.pdf"));
    assert!(at("File1.TXT") < at("file2.txt"), "case does not decide");
}
