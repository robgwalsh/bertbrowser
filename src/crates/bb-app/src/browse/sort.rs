//! The listing's order. Spec: FileListViewModel.CurrentComparer. Layout bands sort ahead of the
//! column direction: folders first in a directory listing (never in a flattened one, whose rows come
//! from many folders), and media after everything else while thumbnails show. Ties fall back to the
//! natural order of the name, and that tiebreak flips with the direction like the column does.

use std::borrow::Borrow;
use std::cmp::Ordering;

use bb_core::columns::{ColumnCatalog, ColumnComparison, ColumnKind};
use bb_paths::{fold_upper, fold_upper_cmp, natural_cmp, natural_cmp_wide, natural_sort_key};

use crate::browse::rows::Row;

#[derive(Clone, Debug, PartialEq)]
pub struct SortSpec {
    /// A catalogue id; unusable ids degrade to Name.
    pub column: String,
    pub descending: bool,
    pub flattened: bool,
    pub thumbnails: bool,
    /// The column resolved once, here: a sort compares n log n times, and asking the catalogue on
    /// each comparison was several allocations apiece.
    key: SortKey,
}

#[derive(Clone, Debug, PartialEq)]
enum SortKey {
    Name,
    Size,
    Type,
    Modified,
    Created,
    Accessed,
    Attributes,
    Extension,
    RelativePath,
    /// A shell property, by its upper-cased canonical name.
    Property(String),
}

impl SortSpec {
    pub fn new(column: &str, descending: bool, flattened: bool, thumbnails: bool) -> SortSpec {
        let spec = ColumnCatalog::sort_spec(Some(column));
        let key = if spec.kind == ColumnKind::ShellProperty {
            SortKey::Property(fold_upper(&spec.id))
        } else {
            match spec.id.as_str() {
                ColumnCatalog::SIZE => SortKey::Size,
                ColumnCatalog::TYPE => SortKey::Type,
                ColumnCatalog::MODIFIED => SortKey::Modified,
                ColumnCatalog::CREATED => SortKey::Created,
                ColumnCatalog::ACCESSED => SortKey::Accessed,
                ColumnCatalog::ATTRIBUTES => SortKey::Attributes,
                ColumnCatalog::EXTENSION => SortKey::Extension,
                ColumnCatalog::RELATIVE_PATH => SortKey::RelativePath,
                _ => SortKey::Name,
            }
        };
        SortSpec {
            column: spec.id,
            descending,
            flattened,
            thumbnails,
            key,
        }
    }

    fn band(&self, row: &Row) -> u8 {
        if !self.flattened && row.is_directory {
            0
        } else if self.thumbnails && row.is_media {
            2
        } else {
            1
        }
    }

    /// One comparison, for a single row placed into rows already in order. A whole list goes through `sort`.
    pub fn compare(&self, a: &Row, b: &Row) -> Ordering {
        self.compare_by(a, b, None, || natural_cmp(&a.name, &b.name))
    }

    /// `compare`, with the names' natural order supplied, and the column's own order too when `sort` worked it
    /// out ahead (`column`): both from what it computed once per row rather than once per comparison.
    fn compare_by(
        &self,
        a: &Row,
        b: &Row,
        column: Option<Ordering>,
        names: impl Fn() -> Ordering,
    ) -> Ordering {
        let band = self.band(a).cmp(&self.band(b));
        if band != Ordering::Equal {
            return band;
        }
        let mut ordered = match (column, &self.key) {
            (Some(ordered), _) => ordered,
            (None, SortKey::Property(key)) => {
                let (left, right) = (a.prop(key), b.prop(key));
                // A missing value sorts last in both directions: a blank is not a small value.
                let known =
                    ColumnComparison::known_band(left).cmp(&ColumnComparison::known_band(right));
                if known != Ordering::Equal {
                    return known;
                }
                ColumnComparison::compare(left, right, natural_cmp)
            }
            (None, SortKey::Size) => a.size_sort_key().cmp(&b.size_sort_key()),
            (None, SortKey::Type) => a.type_cmp(b),
            (None, SortKey::Modified) => a.modified.cmp(&b.modified),
            (None, SortKey::Created) => a.created.cmp(&b.created),
            (None, SortKey::Accessed) => a.accessed.cmp(&b.accessed),
            (None, SortKey::Attributes) => {
                let (a, b) = (a.attribute_letters(), b.attribute_letters());
                a.as_slice().cmp(b.as_slice())
            }
            (None, SortKey::Extension) => fold_upper_cmp(a.extension(), b.extension()),
            (None, SortKey::RelativePath) => natural_cmp(a.relative_dir(), b.relative_dir()),
            (None, SortKey::Name) => names(),
        };
        if ordered == Ordering::Equal {
            ordered = names();
        }
        if self.descending {
            ordered.reverse()
        } else {
            ordered
        }
    }

    /// Sorts a whole list, deciding each comparison from what was worked out once per row:
    /// - The names' natural order, which every tie falls back to. Asking `StrCmpLogicalW` that n log n times was
    ///   most of what a sort by name or type cost; each name's sort key (`natural_sort_key`, the same order) is
    ///   made once and compared as bytes. Where names seldom decide (a size, a date) the keys would cost more
    ///   than they save, so the names are only encoded once and compared as before; likewise should Windows
    ///   not make a key.
    /// - A Type or Extension column's folded text, compared as bytes (UTF-8 orders as the characters do).
    pub fn sort<R: Borrow<Row>>(&self, rows: &mut [R]) {
        let n = rows.len();
        if n < 2 {
            return;
        }
        let mut wide: Vec<u16> =
            Vec::with_capacity(rows.iter().map(|r| r.borrow().name.len() + 1).sum());
        let mut starts: Vec<u32> = Vec::with_capacity(n + 1);
        for r in rows.iter() {
            starts.push(wide.len() as u32);
            wide.extend(r.borrow().name.encode_utf16());
            wide.push(0);
        }
        starts.push(wide.len() as u32);

        let names_decide = matches!(
            self.key,
            SortKey::Name | SortKey::Type | SortKey::Extension | SortKey::Attributes
        );
        let mut keys: Vec<u8> = Vec::new();
        let mut key_ends: Vec<u32> = Vec::new();
        let keyed = names_decide && {
            keys.reserve(wide.len() * 3);
            key_ends.reserve(n);
            (0..n).all(|i| {
                let name = &wide[starts[i] as usize..starts[i + 1] as usize - 1];
                let made = natural_sort_key(name, &mut keys);
                key_ends.push(keys.len() as u32);
                made
            })
        };

        let mut texts = String::new();
        let mut text_ends: Vec<u32> = Vec::new();
        let precomputed = matches!(self.key, SortKey::Type | SortKey::Extension);
        if precomputed {
            for r in rows.iter() {
                let r = r.borrow();
                match self.key {
                    SortKey::Type => texts.extend(r.type_key()),
                    _ => texts.push_str(&fold_upper(r.extension())),
                }
                text_ends.push(texts.len() as u32);
            }
        }
        let slice = |ends: &[u32], i: usize| {
            let start = if i == 0 { 0 } else { ends[i - 1] as usize };
            start..ends[i] as usize
        };

        let mut order: Vec<u32> = (0..n as u32).collect();
        order.sort_by(|&i, &j| {
            let (i, j) = (i as usize, j as usize);
            let column =
                precomputed.then(|| texts[slice(&text_ends, i)].cmp(&texts[slice(&text_ends, j)]));
            self.compare_by(rows[i].borrow(), rows[j].borrow(), column, || {
                if keyed {
                    keys[slice(&key_ends, i)].cmp(&keys[slice(&key_ends, j)])
                } else {
                    natural_cmp_wide(&wide[starts[i] as usize..], &wide[starts[j] as usize..])
                }
            })
        });
        permute(rows, &order);
    }
}

/// Moves `rows` so that position k holds what was at `order[k]`, following each cycle of the permutation once.
fn permute<R>(rows: &mut [R], order: &[u32]) {
    let mut placed = vec![false; rows.len()];
    for start in 0..rows.len() {
        if placed[start] {
            continue;
        }
        let mut k = start;
        loop {
            placed[k] = true;
            let from = order[k] as usize;
            if from == start {
                break;
            }
            rows.swap(k, from);
            k = from;
        }
    }
}
