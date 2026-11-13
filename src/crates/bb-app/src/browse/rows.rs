//! One row of a listing, and the immutable snapshot the UI paints from. Spec: FileItemViewModel,
//! the display half. A snapshot is never mutated: every load, merge or re-sort builds a new one and
//! announces it with `ListingChanged`, so a painting thread never sees a half-applied change.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use bb_core::FileTime;
use bb_core::attributes::{
    ARCHIVE, COMPRESSED, ENCRYPTED, HIDDEN, READONLY, REPARSE_POINT, SYSTEM,
};
use bb_core::columns::{ColumnCatalog, ColumnValue};
use bb_core::data::SearchHit;
use bb_core::format::byte_size;
use bb_core::models::FileEntry;
use bb_core::search::ContentMatch;
use bb_paths::PathKey;

/// The cell columns, in the order `ColumnCatalog::built_ins` lists them. A cell is asked for by its
/// index here; `ColumnId::NONE` is a column whose values this build cannot read (a shell property).
pub const CELL_COLUMNS: [&str; 11] = [
    ColumnCatalog::NAME,
    ColumnCatalog::RELATIVE_PATH,
    ColumnCatalog::MATCH,
    ColumnCatalog::COMPARE_STATUS,
    ColumnCatalog::SIZE,
    ColumnCatalog::TYPE,
    ColumnCatalog::MODIFIED,
    ColumnCatalog::CREATED,
    ColumnCatalog::ACCESSED,
    ColumnCatalog::ATTRIBUTES,
    ColumnCatalog::EXTENSION,
];

/// The index of a built-in column id in [`CELL_COLUMNS`], case-insensitively.
pub fn cell_index(id: &str) -> Option<u32> {
    CELL_COLUMNS
        .iter()
        .position(|c| c.eq_ignore_ascii_case(id))
        .map(|i| i as u32)
}

const MEDIA_EXTENSIONS: [&str; 27] = [
    ".jpg", ".jpeg", ".jfif", ".png", ".gif", ".bmp", ".webp", ".tif", ".tiff", ".ico", ".heic",
    ".heif", ".avif", ".svg", ".mp4", ".mov", ".avi", ".mkv", ".wmv", ".webm", ".m4v", ".flv",
    ".mpg", ".mpeg", ".3gp", ".m2ts", ".mts",
];

/// `Path.GetExtension`: from the last dot, or empty when there is none or it ends the name.
pub fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => &name[i..],
        _ => "",
    }
}

/// The UTF-16 views `bb_listing_row` hands out, made the first time a row is asked for: only rows
/// that are painted or acted on ever have them.
struct Wide {
    name: Box<[u16]>,
    full_path: Box<[u16]>,
    relative_dir: Box<[u16]>,
}

/// Where a row lives. Nearly always its folder plus its name, and the folder is one `Arc` shared by
/// every row from it; a path that is not literally `folder + name` is kept whole.
enum RowPath {
    /// The folder with its trailing separator, so the full path is `dir + name`.
    Joined(Arc<str>),
    Whole(Box<str>),
}

/// What most rows never carry: a folder size's computing time, a content match, shell-property
/// cells. Boxed together so a plain row pays one pointer for all three.
#[derive(Clone)]
struct RowExtras {
    size_computed: FileTime,
    content_match: Option<ContentMatch>,
    props: Option<Arc<RowProps>>,
}

pub struct Row {
    /// Stable per path within a tab's browsing of one place, so hover and selection survive a
    /// merge. Zero until the tab has interned it.
    pub id: u64,
    /// `PathKey::canonicalize` of the path; what rows are matched by.
    pub key: Arc<str>,
    pub name: String,
    path: RowPath,
    /// The folder a search or flat result came from, relative to where it was searched; shared by
    /// the rows of one folder, empty otherwise.
    relative_dir: Arc<str>,
    pub is_directory: bool,
    pub attributes: u32,
    /// None is a folder whose size is not known: blank, never zero.
    pub size: Option<i64>,
    pub size_incomplete: bool,
    pub modified: FileTime,
    pub created: FileTime,
    pub accessed: FileTime,
    pub is_media: bool,
    extras: Option<Box<RowExtras>>,
    /// What a comparison says about this row (`compare_view::state_number`), 0 when it says nothing.
    /// Stamped when a listing is made or the result changes; not part of the file, so it is not part
    /// of what a refresh weighs.
    pub compare: std::sync::atomic::AtomicU8,
    wide: OnceLock<Box<Wide>>,
}

/// The shell-property cells of one row.
pub type RowProps = HashMap<String, Option<ColumnValue>>;

thread_local! {
    /// The last folder and relative folder a row was built with. Rows arrive a folder at a time (a
    /// listing is one folder, a walk hands over a folder's entries together), so remembering one is
    /// enough to share each between all its rows.
    static LAST_SHARED: std::cell::RefCell<LastShared> =
        const { std::cell::RefCell::new((None, None)) };
}

/// The last (folder, relative folder) handed out.
type LastShared = (Option<Arc<str>>, Option<Arc<str>>);

/// `text` as an `Arc`, the same one as the last call's when the text is the same.
fn shared(text: &str, folder: bool) -> Arc<str> {
    LAST_SHARED.with(|cell| {
        let Ok(mut last) = cell.try_borrow_mut() else {
            return Arc::from(text);
        };
        let slot = if folder { &mut last.0 } else { &mut last.1 };
        match slot {
            Some(arc) if **arc == *text => arc.clone(),
            _ => {
                let arc: Arc<str> = Arc::from(text);
                *slot = Some(arc.clone());
                arc
            }
        }
    })
}

impl RowPath {
    fn of(full_path: &str, name: &str) -> RowPath {
        if !name.is_empty() && full_path.len() > name.len() && full_path.ends_with(name) {
            let dir = &full_path[..full_path.len() - name.len()];
            if dir.ends_with(['\\', '/']) {
                return RowPath::Joined(shared(dir, true));
            }
        }
        RowPath::Whole(full_path.into())
    }
}

/// Up to seven attribute letters (R H S A C E L), in the column's order.
pub struct AttributeLetters([u8; 7], usize);

impl AttributeLetters {
    pub fn as_slice(&self) -> &[u8] {
        &self.0[..self.1]
    }
}

impl Row {
    pub fn from_entry(entry: &FileEntry) -> Row {
        Row::build(entry, "", None)
    }

    /// A copy with the same id and display state, for building the next snapshot of a listing.
    pub fn duplicate(&self) -> Row {
        Row {
            id: self.id,
            key: self.key.clone(),
            name: self.name.clone(),
            path: match &self.path {
                RowPath::Joined(dir) => RowPath::Joined(dir.clone()),
                RowPath::Whole(path) => RowPath::Whole(path.clone()),
            },
            relative_dir: self.relative_dir.clone(),
            is_directory: self.is_directory,
            attributes: self.attributes,
            size: self.size,
            size_incomplete: self.size_incomplete,
            modified: self.modified,
            created: self.created,
            accessed: self.accessed,
            is_media: self.is_media,
            extras: self.extras.clone(),
            compare: std::sync::atomic::AtomicU8::new(
                self.compare.load(std::sync::atomic::Ordering::Relaxed),
            ),
            wide: OnceLock::new(),
        }
    }

    /// The row's value for a property (upper-cased canonical name), when the host supplied one.
    pub fn prop(&self, folded: &str) -> Option<&ColumnValue> {
        self.props()?.get(folded)?.as_ref()
    }

    /// Shell-property values the host has supplied, by upper-cased canonical name. `None` for a
    /// property the handler had no value for: asked, answered, blank.
    pub fn props(&self) -> Option<&Arc<RowProps>> {
        self.extras.as_ref()?.props.as_ref()
    }

    pub fn set_props(&mut self, props: Option<Arc<RowProps>>) {
        if props.is_none() && self.extras.is_none() {
            return;
        }
        self.extras_mut().props = props;
    }

    pub fn content_match(&self) -> Option<&ContentMatch> {
        self.extras.as_ref()?.content_match.as_ref()
    }

    /// When a folder's size was computed; unknown for a file, or a folder with no size yet.
    pub fn size_computed(&self) -> FileTime {
        self.extras
            .as_ref()
            .map_or(FileTime::UNKNOWN, |e| e.size_computed)
    }

    pub fn set_size_computed(&mut self, when: FileTime) {
        if when.is_unknown() && self.extras.is_none() {
            return;
        }
        self.extras_mut().size_computed = when;
    }

    fn extras_mut(&mut self) -> &mut RowExtras {
        self.extras.get_or_insert_with(|| {
            Box::new(RowExtras {
                size_computed: FileTime::UNKNOWN,
                content_match: None,
                props: None,
            })
        })
    }

    /// The full display path.
    pub fn full_path(&self) -> Cow<'_, str> {
        match &self.path {
            RowPath::Joined(dir) => {
                let mut path = String::with_capacity(dir.len() + self.name.len());
                path.push_str(dir);
                path.push_str(&self.name);
                Cow::Owned(path)
            }
            RowPath::Whole(path) => Cow::Borrowed(path),
        }
    }

    /// The folder a search or flat result came from, relative to where it was searched.
    pub fn relative_dir(&self) -> &str {
        &self.relative_dir
    }

    /// What the Type column says: "Folder", "<EXT> file", or "File".
    pub fn type_name(&self) -> Cow<'static, str> {
        if self.is_directory {
            return Cow::Borrowed("Folder");
        }
        match self.extension() {
            "" => Cow::Borrowed("File"),
            ext => Cow::Owned(format!("{} file", ext.to_uppercase())),
        }
    }

    /// `fold_upper(type_name)` order between two rows, without building either name.
    pub fn type_cmp(&self, other: &Row) -> std::cmp::Ordering {
        self.type_key().cmp(other.type_key())
    }

    /// What a sort by Type compares, character by character: the type's name folded, without making it.
    pub fn type_key(&self) -> impl Iterator<Item = char> + '_ {
        let (head, ext, tail) = if self.is_directory {
            ("FOLDER", "", "")
        } else {
            match self.extension() {
                "" => ("FILE", "", ""),
                ext => ("", ext, " FILE"),
            }
        };
        head.chars()
            .chain(
                ext.chars()
                    .flat_map(char::to_uppercase)
                    .map(bb_paths::fold_upper_char),
            )
            .chain(tail.chars())
    }

    pub fn from_hit(hit: &SearchHit) -> Row {
        let mut attributes = hit.attributes;
        if hit.hidden {
            attributes |= HIDDEN;
        }
        let size = if hit.is_directory {
            None
        } else {
            Some(hit.size_bytes)
        };
        Row::make(
            &hit.name,
            &hit.display_path,
            &hit.relative_dir_display,
            hit.is_directory,
            size,
            attributes,
            (hit.modified_utc, hit.created_utc, FileTime::UNKNOWN),
            hit.content_match.clone(),
        )
    }

    fn build(entry: &FileEntry, relative_dir: &str, content_match: Option<ContentMatch>) -> Row {
        // A directory's size is normally unknown at listing time and arrives from dir_size_cache;
        // a lister that already knows it writes a real value, which is what >= 0 reads.
        let size = if entry.is_directory {
            (entry.size_bytes >= 0).then_some(entry.size_bytes)
        } else {
            Some(entry.size_bytes)
        };
        Row::make(
            &entry.name,
            &entry.full_path,
            relative_dir,
            entry.is_directory,
            size,
            entry.attributes,
            (entry.modified_utc, entry.created_utc, entry.accessed_utc),
            content_match,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make(
        name: &str,
        full_path: &str,
        relative_dir: &str,
        is_directory: bool,
        size: Option<i64>,
        attributes: u32,
        (modified, created, accessed): (FileTime, FileTime, FileTime),
        content_match: Option<ContentMatch>,
    ) -> Row {
        let is_media = !is_directory
            && MEDIA_EXTENSIONS
                .iter()
                .any(|m| m.eq_ignore_ascii_case(extension_of(full_path)));
        let key = PathKey::canonicalize(full_path).unwrap_or_else(|_| full_path.to_uppercase());
        Row {
            id: 0,
            key: Arc::from(key),
            name: name.to_string(),
            path: RowPath::of(full_path, name),
            relative_dir: shared(relative_dir, false),
            is_directory,
            attributes,
            size,
            size_incomplete: false,
            modified,
            created,
            accessed,
            is_media,
            extras: content_match.map(|m| {
                Box::new(RowExtras {
                    size_computed: FileTime::UNKNOWN,
                    content_match: Some(m),
                    props: None,
                })
            }),
            compare: std::sync::atomic::AtomicU8::new(0),
            wide: OnceLock::new(),
        }
    }

    pub fn to_entry(&self) -> FileEntry {
        FileEntry {
            name: self.name.clone(),
            full_path: self.full_path().into_owned(),
            is_directory: self.is_directory,
            size_bytes: if self.is_directory {
                -1
            } else {
                self.size.unwrap_or(0)
            },
            modified_utc: self.modified,
            attributes: self.attributes,
            created_utc: self.created,
            accessed_utc: self.accessed,
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.attributes & HIDDEN != 0
    }

    pub fn extension(&self) -> &str {
        if self.is_directory {
            return "";
        }
        let e = extension_of(&self.name);
        if e.len() > 1 { &e[1..] } else { "" }
    }

    /// Flags as letters, in the order the Attributes column shows them.
    pub fn attributes_text(&self) -> String {
        let letters = self.attribute_letters();
        letters.as_slice().iter().map(|&b| b as char).collect()
    }

    /// The attributes column's letters, on the stack: what a sort by it compares, n log n times.
    pub fn attribute_letters(&self) -> AttributeLetters {
        let mut out = AttributeLetters([0; 7], 0);
        for (bit, letter) in [
            (READONLY, b'R'),
            (HIDDEN, b'H'),
            (SYSTEM, b'S'),
            (ARCHIVE, b'A'),
            (COMPRESSED, b'C'),
            (ENCRYPTED, b'E'),
            (REPARSE_POINT, b'L'),
        ] {
            if self.attributes & bit != 0 {
                out.0[out.1] = letter;
                out.1 += 1;
            }
        }
        out
    }

    pub fn size_sort_key(&self) -> i64 {
        self.size.unwrap_or(-1)
    }

    pub fn size_text(&self) -> String {
        match self.size {
            Some(b) => format!(
                "{}{}",
                byte_size(b),
                if self.size_incomplete { " *" } else { "" }
            ),
            None if self.is_directory => "\u{2014}".to_string(),
            None => String::new(),
        }
    }

    /// What the pointer resting on the Size cell says: when a folder's size was computed, and that
    /// it may be short when part of the tree could not be read; a file's size otherwise.
    /// Spec: FileItemViewModel.SizeTooltip.
    pub fn size_tip(&self) -> String {
        if self.is_directory && self.size.is_some() && !self.size_computed().is_unknown() {
            let mut tip = format!(
                "Computed {}",
                bb_core::time::format_short_local(self.size_computed())
            );
            if self.size_incomplete {
                tip.push_str("\nMay be incomplete \u{2014} some folders were inaccessible.");
            }
            return tip;
        }
        self.size_text()
    }

    pub fn cell_text(&self, column: u32) -> String {
        match CELL_COLUMNS.get(column as usize).copied() {
            Some(ColumnCatalog::NAME) => self.name.clone(),
            Some(ColumnCatalog::RELATIVE_PATH) => self.relative_dir.to_string(),
            Some(ColumnCatalog::MATCH) => self
                .content_match()
                .map(|m| m.line.clone())
                .unwrap_or_default(),
            Some(ColumnCatalog::COMPARE_STATUS) => crate::tools::compare_view::state_words(
                self.compare.load(std::sync::atomic::Ordering::Relaxed),
            )
            .to_string(),
            Some(ColumnCatalog::SIZE) => self.size_text(),
            Some(ColumnCatalog::TYPE) => self.type_name().into_owned(),
            Some(ColumnCatalog::MODIFIED) => stamp(self.modified),
            Some(ColumnCatalog::CREATED) => stamp(self.created),
            Some(ColumnCatalog::ACCESSED) => stamp(self.accessed),
            Some(ColumnCatalog::ATTRIBUTES) => self.attributes_text(),
            Some(ColumnCatalog::EXTENSION) => self.extension().to_string(),
            _ => String::new(),
        }
    }

    pub fn name_wide(&self) -> &[u16] {
        &self.wide().name
    }

    pub fn path_wide(&self) -> &[u16] {
        &self.wide().full_path
    }

    pub fn relative_dir_wide(&self) -> &[u16] {
        &self.wide().relative_dir
    }

    fn wide(&self) -> &Wide {
        self.wide.get_or_init(|| {
            Box::new(Wide {
                name: self.name.encode_utf16().collect(),
                full_path: self.full_path().encode_utf16().collect(),
                relative_dir: self.relative_dir.encode_utf16().collect(),
            })
        })
    }
}

/// A local date and time, blank when unknown.
pub fn stamp(utc: FileTime) -> String {
    if utc.is_unknown() {
        return String::new();
    }
    let c = utc.to_local().civil();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

/// An immutable snapshot of what a tab lists, in display order.
pub struct Listing {
    pub tab: u64,
    pub version: u64,
    pub is_flattened: bool,
    pub is_flat_browse: bool,
    rows: Vec<Arc<Row>>,
    cells: Mutex<HashMap<u64, Box<[u16]>>>,
    /// The shell-property columns showing when this snapshot was made (upper-cased canonical
    /// names, in column order): cell index `CELL_COLUMNS.len() + k` is the k-th of these.
    prop_ids: Vec<String>,
    /// Every row, when a filter (the comparison's "differences only") hides some of `rows`. A
    /// rebuild of the snapshot starts from `source_rows()`, never from what was shown.
    source: Option<Vec<Arc<Row>>>,
}

impl Listing {
    /// The snapshot as a filtered view of `source`.
    pub fn with_source(mut self, source: Vec<Arc<Row>>) -> Listing {
        self.source = Some(source);
        self
    }

    /// Every row the tab holds, shown or not.
    pub fn source_rows(&self) -> &[Arc<Row>] {
        self.source.as_deref().unwrap_or(&self.rows)
    }

    /// The snapshot with its shell-property columns named.
    pub fn with_props(mut self, prop_ids: Vec<String>) -> Listing {
        self.prop_ids = prop_ids;
        self
    }

    pub fn prop_ids(&self) -> &[String] {
        &self.prop_ids
    }

    pub fn new(
        tab: u64,
        version: u64,
        rows: Vec<Arc<Row>>,
        is_flattened: bool,
        is_flat_browse: bool,
    ) -> Listing {
        Listing {
            tab,
            version,
            is_flattened,
            is_flat_browse,
            rows,
            cells: Mutex::new(HashMap::new()),
            prop_ids: Vec::new(),
            source: None,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    pub fn row(&self, index: usize) -> Option<&Arc<Row>> {
        self.rows.get(index)
    }

    pub fn index_of_id(&self, id: u64) -> Option<usize> {
        self.rows.iter().position(|r| r.id == id)
    }

    /// The cell's UTF-16 text. The view lives as long as this listing: entries are only ever added.
    pub fn cell(&self, index: usize, column: u32) -> Option<&[u16]> {
        let row = self.rows.get(index)?;
        let key = ((index as u64) << 8) | u64::from(column & 0xFF);
        let mut cells = self.cells.lock().unwrap_or_else(|p| p.into_inner());
        let wide = cells.entry(key).or_insert_with(|| {
            let text = match (column as usize).checked_sub(CELL_COLUMNS.len()) {
                None => row.cell_text(column),
                Some(k) => self
                    .prop_ids
                    .get(k)
                    .and_then(|id| row.prop(id))
                    .map(|v| v.display.clone())
                    .unwrap_or_default(),
            };
            text.encode_utf16().collect()
        });
        // SAFETY: the boxed slice's heap storage never moves or drops while the map lives, and
        // entries are never removed or replaced; the map lives exactly as long as `self`.
        let slice: &[u16] = unsafe { std::slice::from_raw_parts(wide.as_ptr(), wide.len()) };
        Some(slice)
    }
}
