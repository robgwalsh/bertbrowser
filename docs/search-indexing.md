# Search indexing

BertBrowser provides instant search, filesize treeviews, and other features by maintaining a SQLite table that was
built by reading NTFS's own master index in one sequential pass, and that is patched in place by the
volume's change journal from then on.

## The three layers

| Layer | What it does | Code |
|---|---|---|
| **Build** | One raw read of each NTFS volume's `$MFT` → every name, parent, size, timestamp and attribute on the disk | `bb-index/src/mft/reader.rs`, `volume_indexer.rs` |
| **Maintain** | Tail the USN change journal and patch the index as files are created, renamed and deleted | `MftVolumeIndexer::tail` |
| **Query** | An indexed range scan over one SQLite table | `data/fs_index.rs`, `fs/search_service.rs` |

Each layer is fast for a different reason, and all three have to hold for the search box to feel
instant. A fallback path (`IndexCrawler` + `ReadDirectoryChangesW`) covers roots no NTFS volume
provides — network shares, exFAT sticks — and is described at the end.

## What the index is

One table, created in `bb-index/src/data/migrations/001_schema.sql`:

```sql
CREATE TABLE fs_entry (
    path_key     TEXT    PRIMARY KEY, -- "C:\USERS\ROB\NOTES.TXT" — canonical, uppercased
    name         TEXT    NOT NULL,    -- "Notes.txt" — display casing
    name_key     TEXT    NOT NULL,    -- "NOTES.TXT" — what queries match against
    is_dir       INTEGER NOT NULL,
    size_bytes   INTEGER NOT NULL DEFAULT 0,
    modified_utc INTEGER NOT NULL DEFAULT 0,  -- FILETIME ticks; 0 = unknown
    created_utc  INTEGER NOT NULL DEFAULT 0,
    attributes   INTEGER NOT NULL DEFAULT 0,  -- the entry's own FILE_ATTRIBUTE mask
    hidden       INTEGER NOT NULL DEFAULT 0,
    crawl_gen    INTEGER NOT NULL
) WITHOUT ROWID;
```

Connections open with WAL, `synchronous=NORMAL` and a 1 GB `mmap_size` (`db.rs`): a global search is
a full scan, and mapped pages are read without a copy into each pooled connection's page cache.

Five decisions in that schema do most of the work:

- **`WITHOUT ROWID` with `path_key` as the primary key** makes the table *itself* the clustered
  B-tree, ordered by path. There is no separate index to hop through and no rowid indirection: a
  subtree search is a contiguous walk of leaf pages.
- **There is deliberately no index on `name_key`.** A B-tree can accelerate a prefix match; it can
  do nothing for a *substring* match, which is what users actually type. An extra index would double
  the write cost of every build for zero query benefit.
- **`name_key` is uppercased in Rust, not by SQLite.** SQLite's `upper()` and `NOCASE` fold ASCII
  only, so all case folding happens in `bb-paths` (`fold_upper`, used by `PathKey` and `SearchQuery`), and the
  columns compare with plain BINARY collation. This is the same invariant the rest of the database
  follows (see the path-key section of `CLAUDE.md`).
- **`hidden` is the *effective* flag** — the entry's own Hidden attribute OR'd down from every
  ancestor. Filtering hidden results is then `AND hidden = 0`, with no ancestor lookups at query
  time.
- **`attributes` is the entry's *own* mask, and that asymmetry with `hidden` is deliberate.** None
  of the other bits are inherited — a read-only folder does not make its contents read-only — so
  there is nothing to OR down, and `is:readonly` compiles to `(attributes & 1) != 0`. Both new
  columns' defaults are chosen so a row written before them reads as *unknown* rather than as an
  answer: `0` sets no bit, and `''` sorts below the 1601 floor every date term applies, so neither
  satisfies a filter. Both come free — `$STANDARD_INFORMATION` already holds the mask and all four
  timestamps, a USN record carries the mask, and `FileSystemEntry` hands the crawler both out of
  the same `WIN32_FIND_DATA`.

Note what is *not* stored: the display-cased full path. Only the uppercased key and the entry's own
display name are kept; a hit's real path is reassembled at query time from its ancestors' `name`
rows. Storing both casings of every path would roughly double the index.

## Build: reading the MFT directly

Every file on an NTFS volume already has an entry in a single system file, `$MFT`. Walking the
filesystem to find those names means millions of directory-open/enumerate syscalls, each with a
security check. Reading `$MFT` means opening `\\.\C:` and streaming one file.

`MftReader::try_read_all` does exactly that:

1. **Read the boot sector** (offset 0) for the volume geometry: bytes per sector, bytes per cluster,
   the `$MFT`'s starting cluster, and bytes per FILE record (typically 1 KB). A missing `NTFS`
   signature or nonsense geometry returns `false` rather than throwing — the caller falls back.
2. **Read record 0**, which is `$MFT`'s own record, and decode its unnamed `$DATA` runlist. `$MFT`
   is itself fragmented, so this runlist is the extent map telling us where the rest of it lives.
3. **Stream those extents in 4 MB chunks**, slicing whole FILE records out of each chunk and
   carrying a partial record across the boundary when a record straddles clusters. Volume reads are
   issued cluster-aligned through `RandomAccess` — a hard requirement for raw `\\.\C:` access.
4. **Apply the update-sequence fixup** to each record. NTFS stamps a signature word into the last
   two bytes of every sector to detect torn writes; without undoing that, any field straddling a
   sector boundary is garbage.
5. **Parse the attributes** we care about: `$STANDARD_INFORMATION` for the modified and created
   timestamps and the whole `FILE_ATTRIBUTE` mask, `$FILE_NAME` for the name and parent reference,
   `$DATA` for the real size. The accessed timestamp sits in that same attribute and is
   deliberately not read — see `da:` below.

Records that are skipped: numbers below 16 (the reserved metafiles — `$MFT`, `$LogFile`, the root's
`.`), records without the in-use flag (deleted), and extension records, whose attributes belong to a
base record parsed separately. Where a file has both a Win32 and an 8.3 DOS name, the non-DOS one
wins.

One case needs disk after all: a heavily fragmented file can have its unnamed `$DATA` attribute
pushed out into extension records, so the base record cannot report a size. The parser signals that
with `Size = -1` and `MftVolumeIndexer.StatFileSize` stats those few files individually.

The parsers — boot sector, fixup, FILE record — are pure static methods precisely so they can be
unit-tested against canned bytes without a volume (`NtfsParsingTests`).

### Rebuilding paths

An MFT record knows its own name and its parent's record number, and nothing else. There is no path
in the table. So after the read, every entry's path has to be reconstructed by walking parent links
up to the root (record 5).

Done naively that is O(entries × depth). `MftPathBuilder::try_resolve` memoizes every directory it
resolves into a shared cache, so the walk up stops at the first ancestor already known — resolving
one deep entry caches every directory along the way, and the next sibling short-circuits
immediately. In practice the whole volume resolves in roughly O(entries). A `MaxDepth` of 512 guards
against a cycle from a corrupt or racing table, and a broken parent chain (an ancestor deleted
mid-read) just skips that entry rather than failing the build.

That same directory map — record number → (path, effective-hidden) — is kept resident afterwards. It
is what lets the journal tail resolve a change record's path without touching disk.

### Directory sizes come free

The same record stream feeds `MftDirectorySizeBuilder`, which buckets each file's bytes onto its
direct parent and then does one iterative post-order pass to roll subtree totals up the tree. That
produces a `dir_size_cache` row for **every directory on the volume** as a side effect of building
the search index — which is why folder sizes appear instantly in the tree instead of being scanned
for. Because the raw read sees every record regardless of ACLs, those results are never marked
`incomplete`.

Junctions and other reparse points have no MFT children under their own record, so they contribute
nothing, which is what stops a junction being counted twice.

This is the *only* source of directory sizes — there is no on-demand scanner to fall back on, so a
directory with no row here reads as unknown rather than zero.

### Writing it down

Rows are upserted in chunks of 20,000, one transaction each, so a multi-million-entry volume never
buffers the whole tree in memory and never blocks other writers behind one giant transaction.

Every write is stamped with `crawl_gen`, a unix-millisecond value fixed at the start of the build.
When the build completes, `SweepVanished` deletes rows in the volume's range whose stamp is *older*
than the build — those are entries that no longer exist. Live journal writes stamp the current time,
so they always survive a concurrent sweep. Only then is the root registered `complete`.

A cancelled build sweeps nothing and marks nothing complete; the rows it already wrote are harmless
real data.

### Orchestration

`MftIndexService::start` enumerates fixed NTFS volumes (`GetLogicalDrives` → `GetDriveTypeW` →
`GetVolumeInformationW`) and gives each one its own background thread: build, then tail, for the
life of the app. A volume that fails to open, has no usable journal, or throws mid-build is
non-fatal — searches on it fall back to the crawler. `StatusText` drives the "Indexing C: 42%…" note
in the status bar, and `IndexRefreshed` lets an already-open search re-query once a volume lands.

That percentage is of the volume's `$MFT` records, not of its bytes or folders: the read knows its
total from the run list and the two writes from the records it read, and `BuildPhase` gives each its
span of one bar. It never says 100, because the drive leaves the line when it is done, and search
still treats the volume as all or nothing until then. The names-only fallback has no total, so it
shows no number. The helper sends one `Progress` per whole percent, and a new session hears the
latest as part of the replay below.

**This is why there is a separate elevated process.** Opening `\\.\C:` for raw reads needs an
administrator token, and nothing else in BertBrowser does — so the app itself is `asInvoker` and
everything described above runs inside `BertBrowser.Indexer.exe`, which talks to the app over a
named pipe. The app holds an `MftIndexClient` that mirrors what the helper reports, so `IsIndexed`,
`AnyIndexed` and `StatusText` answer locally and none of the consumers above know the difference. If
the helper cannot run — a declined prompt, a standard-user account — nothing is indexed and every
search falls back to the crawler, which is the same path a non-NTFS volume takes. See the "elevated
index helper" material in `CLAUDE.md`.

### Lifetime: the helper outlives the app

**Closing BertBrowser ends a session, not the helper.** It keeps indexing and keeps tailing the
journal, so the next launch attaches to a warm index and costs no prompt and no rebuild. Four
things follow, and each is load-bearing:

- **The pipe name is well-known per user** (`bb-index/src/ipc/index_endpoint.rs`), derived on both sides from
  the process's own token SID rather than passed as an argument. It used to carry a random nonce,
  which was right while the helper died with its launcher and wrong the moment a helper had to find
  the *next* app. Deriving it also means the elevated process can no longer be pointed at a name
  anybody chose — the app is still the pipe *server*, so nothing ever connects to the helper.
- **Every session replays what is already known** — `Building` for each drive still going,
  `Complete` for each finished root — before `Ready`. `IndexRefreshed` fired for those volumes
  before the new app existed and will never fire again, so nothing else could carry them.
- **One helper per user**, enforced by a named mutex (`ipc/indexer_presence_lock.rs`). Two would
  tail one volume's journal into one SQLite file while fighting over the pipe, and there are two
  independent ways to start one. The same mutex is how the app answers "is one running?" without
  talking to it: `SYNCHRONIZE` is not a write right, so a medium-integrity process may open a
  high-integrity one's mutex.
- **Nothing supervises it**, so it stops itself: on `IndexVerb.Shutdown`, at sign-out, or when a
  30-second self-check sees the database's schema version move, its own executable replaced, or
  `BertBrowser.exe` gone from beside it. That last set is what an update or an uninstall looks like
  from in there.

**The app never starts it at launch.** It attaches if one is running and otherwise shows a banner
offering to — `IndexerBannerRules` decides, and mostly decides to stay quiet. Two settings change
that: one asks at launch as the app used to, and one registers a scheduled task
(`IndexerAutoStartTask`) that starts the helper elevated at sign-in, after which the prompt never
appears again. The task is installed by running the helper with `--register-autostart` behind its
own elevation prompt, never by a verb on the pipe — a verb would let anything reaching that pipe
install an elevated-at-sign-in process with no user gesture at all.

## Maintain: the USN journal

A build is a snapshot. Keeping it true without ever rescanning is the job of the NTFS change
journal, which records every filesystem mutation on the volume with a monotonically increasing USN.

`MftVolumeIndexer.Open` queries the journal, creating one (32 MB, 4 MB allocation delta) if the
volume has none. `Tail` then loops on `FSCTL_READ_USN_JOURNAL` from the last USN it consumed,
sleeping 1 s when there is nothing new.

Applying a batch (`Apply`) is where the subtlety is:

- **Only `CLOSE` records are acted on.** A single file write produces a flurry of reason bits; the
  coalescing close record is the one worth reacting to, so everything else is dropped.
- **`RENAME_OLD_NAME` is the exception** — it carries the pre-rename path, is captured into
  `_pendingRenames`, and is paired with the matching new-name record that follows.
- **Paths are resolved from the resident directory map**, not from disk. Records arrive in USN
  order, so a directory's creation always precedes its children's.
- **A directory rename is a prefix rewrite, not a re-crawl.** `FsIndexRepository::rename` updates the
  moved row and rewrites every descendant key with one `UPDATE … SET path_key = @new || substr(...)`
  over the old subtree's range. The in-memory directory map is rewritten to match.
- **A delete removes the entry and its whole subtree** via the same range bounds.
- If reading the journal fails at all — overflow, journal deleted, ID changed — the root is marked
  **stale** and the tail exits, so the next search serves cached results instantly while a rebuild
  runs.

## Query: what happens when you type

### The query language

A bare word means what it always did — a case-insensitive substring of the name, `*` and `?`
honoured, several of them ANDed — and on top of that `bb-search` adds filters:

| Form | Meaning |
|---|---|
| `report 2026` | both words, in any order |
| `"annual report"` | a literal phrase; wildcards lose their meaning inside quotes |
| `ext:jpg;png` | one of these extensions |
| `size:>100mb` | also `<`, `>=`, `<=`, `=`, `1mb..2mb`, and `empty` |
| `dm:today` | also `yesterday`, `thisweek`, `last7days`, `2026`, `2026-08`, `>2026-01-01`, `A..B` |
| `dc:2026-08` | the created date instead, taking exactly the same forms as `dm:` |
| `path:projects` | a substring of the whole path, not just the name |
| `is:dir` | also `is:file`, `is:hidden` |
| `is:readonly` | also `is:system`, `is:archived`, `is:link`, `is:compressed` |
| `re:^IMG_\d+` | a regular expression over the name |
| `content:todo` | text *inside* the file — also `content:"a phrase"` |
| `!tmp`, `NOT tmp` | exclusion |
| `draft OR final` | alternation; adjacency is still AND, and AND binds tighter |
| `(a OR b) ext:txt` | brackets group |

Four rules keep this from breaking what people already type:

- **An unrecognised `key:` is ordinary text.** `C:\Users` pasted into the box still searches for
  that text. Only the keys in `SearchSyntax` mean anything, which is the same trade the advanced
  rename made by treating `{` as a token only in advanced mode.
- **`OR`/`NOT`/`AND` are operators only in uppercase**, so a file called `Report or Draft` stays
  findable and no existing query silently changes meaning.
- **A stray `!`, an unbalanced `)` and an unclosed `(` are all literal or forgiving** rather than
  errors. Quoting is the escape where a name really contains a bracket.
- **`da:` is refused with a message**, and it is now the only key that is. It plainly means
  something, and degrading it to a substring search would return nothing while implying the disk
  holds no such files. Two keys have left that list, for different reasons worth telling apart:
  `content:` is answered by reading the files rather than the index, which is why it is the one
  filter that still works on a volume the fallback build could only record names for; and `dc:` is
  simply indexed now. **`da:` will not follow them.** Its refusal is not a statement about this
  index — the accessed timestamp is right there in `$STANDARD_INFORMATION` — but about Windows,
  which has shipped with last-access updates disabled (`NtfsDisableLastAccessUpdate`) since
  Windows 10. The value is readable and frozen, usually at the creation date, so a filter over it
  would answer confidently and wrongly. Indexing it would be worse than refusing it.

`SearchGrammar.Parse` **never throws** — a bad regular expression, an unreadable size, a half-typed
`size:>` all come back as text, because this runs on the UI thread on a keystroke. It returns three
outcomes, not two: a query, a *problem* (the view stays in search mode and shows the banner), or
nothing at all (the view goes back to the directory listing). The floor is unchanged — two literal
characters, **summed across the query** so `a b` still clears it — except that a filter specific
enough to stand alone (`ext:jpg`) now clears it with no text at all, while `is:dir` deliberately
does not.

### The two faces of a query, and why they cannot drift

`SearchNode` has **two** abstract members: `Matches(in SearchCandidate)` and `WriteSql`. A new
filter key cannot be added with only one wired up — it is a compile error, not a silent difference
between an indexed drive and a live scan.

Beyond that, **`Matches` is the definition and the SQL is only an optimisation**: the repository
re-applies `Matches` to every row it reads back. SQL that is too *wide* costs a longer scan and
nothing else; SQL that is too *narrow* drops rows and `SearchAgreementTests` — which runs ~40
queries through both paths over one corpus and compares — goes red. This is what lets `re:` compile
to `1`, or, when it opens with an anchored literal (`^img_`), to `name_key GLOB 'IMG_*'`
(`regex_prefix_glob`; `k`/`s` become classes, because `(?i)` folds them with the Kelvin sign and long s).
The row reader borrows the text columns for the re-check and copies only rows that match.

Two consequences fall out of that and are easy to undo by accident:

- **`LIMIT` is pushed down only when the predicate is exact.** An incomplete one returns a superset,
  so stopping at `cap + 1` rows would cap the wrong population — the rows the scan happened to
  reach, most of which the re-check discards. `ReadMatchingRows` counts rows that actually matched.
- **A superset cannot be negated.** `NOT (something wider than the truth)` is *narrower* than the
  truth and drops real matches, so `NotNode` emits `1` when its child's SQL is inexact. Without it
  `!re:foo` compiles to `NOT 1` and returns nothing.

### The SQL

A scoped search (`FsIndexRepository::search`) is one statement:

```sql
SELECT path_key, name, is_dir, size_bytes, modified_utc, hidden, name_key, attributes, created_utc
FROM fs_entry
WHERE path_key >= @lo AND path_key < @hi AND (<compiled predicate>)
LIMIT @limit;          -- only when the predicate is exact
```

The last two columns are selected by the two *search* projections only. The largest-files and
duplicate-shortlist scans read most rows on the disk and display neither, so they keep the six-column
projection — widening the widest scans in the file to carry columns nothing reads is the same cost
the no-secondary-index rule above exists to avoid.

- **`@lo`/`@hi` come from `PathKey.PrefixBounds`**, a half-open range `[dir\, dir])` — `]` is the
  character immediately after `\` in ASCII, so "everything under this directory" is a pure index
  range scan on the clustered key rather than a `LIKE 'dir%'` full scan.
- **A name term compiles to `name_key GLOB '*TERM*'`**, with `[` escaped as `[[]` since it opens a
  character class. `ext:` rides the same scan (`name_key GLOB '?*.JPG'`); `size:`, `dm:`, `dc:`,
  `is:` and `path:` are comparisons on columns already in the row — an attribute is a mask test,
  `(attributes & 1) != 0`.
- **There is no `ORDER BY`.** That is deliberate: with `LIMIT`, SQLite can stop the moment it has
  enough rows, whereas any sort forces the whole matching set to be materialised first. The capped
  page (1,000 hits) is sorted in the caller, where it is cheap.
- **The limit is `cap + 1`.** If the extra row comes back, the result set was truncated; it is
  dropped and the status bar says "showing first 1,000".
- **`modified_utc` and `created_utc` are FILETIME integers**, so a date bound is an integer
  comparison. Rows from the fallback build carry 0 (unknown), and every date term's floor is at least
  1, so an unmeasured row satisfies no date filter rather than matching every open-ended one.

A whole-PC search (`SearchGlobal`) is the identical query with the range bound removed, so it scans
every indexed volume.

### What that costs, measured

A filter is a predicate on a scan that was happening anyway, never a seek: **there is no index on
`size_bytes` or `modified_utc`, and adding one is refused** for the reason spelled out below for
duplicates. So a selective filter costs a *longer* scan before the 1,000-row cap fills, and one that
matches nothing costs a full scan.

Against a real 1,646 MB index — 1,912,992 rows, 1,601,024 of them with a length — read-only, warm:

| Query | Scoped | Global | Plan |
|---|---|---|---|
| `report` | 278 ms | 230 ms | range scan / `SCAN fs_entry` |
| `ext:txt` | 27 ms | 28 ms | " |
| `dm:today` | 81 ms | 25 ms | " |
| `size:>100mb` | 262 ms | 482 ms | " |
| `size:>100gb` (matches nothing — worst case) | 257 ms | 508 ms | " |
| `report ext:cs size:>1kb` | 295 ms | 614 ms | " |
| `re:^img_` (no `LIMIT` pushdown) | 1,216 ms | 2,460 ms | " |

`EXPLAIN QUERY PLAN` reports `SEARCH fs_entry USING PRIMARY KEY` scoped and `SCAN fs_entry` global
for every one of them, and **no temp B-tree anywhere**. A regular expression is the slow one and
visibly so: it cannot stop early, so it always reads the whole scope.

Kept as the reference measurement that shaped the design. The same seven queries now run as
`core.fsindex.search(…)` and `core.fsindex.searchglobal(…)` in `bb-bench` (`src/crates/bb-bench`), against a
synthetic index by default and this machine's own under `--real`; `docs/performance.md` carries the
current numbers, and a regression is judged against the baseline there, not against this table.

### Rebuilding display paths

Since full display paths are not stored, each hit's path is reassembled: `LookupAncestorNames`
collects every distinct ancestor key implied by the result page and fetches their `name` values in
batches of 500 `IN (…)` lookups, then `BuildRelativeDir` joins them. Bounded by the page size, this
is a handful of point lookups regardless of how large the index is. A missing ancestor row falls
back to the uppercase key segment rather than losing the row.

### And in the UI

`DirectoryTabViewModel` debounces typing by 200 ms and cancels the in-flight query on every
keystroke, so a fast typist runs one search, not twelve. Search deliberately never surfaces hidden
entries regardless of the "Show hidden items" browse setting — `AppData` and system noise bury the
results a search is actually for. Global hits are hydrated with size/timestamp from disk after the
fact, since the fallback enumeration path can leave those blank.

`SearchService::visible` also drops any hit sitting in a delete's holding folder. Those files are
still on disk — that is the whole point, so Ctrl+Z can restore them — but they have been deleted as
far as the user is concerned, and search saying otherwise reads as a delete that silently failed.

### Not a query: the flat branch view

Ctrl+B lists every file under the current folder in one list — no folder rows, though the walk
still descends into them — and it borrows this machinery without being a search. `SearchService::list_subtree` runs the same `LiveScan` with a **null query**,
where null means *every entry* — deliberately not a query that matches everything, which
`SearchGrammar` refuses to build and which would have put a permanent member into the
`Matches`/`WriteSql` agreement contract on behalf of a caller that is not asking a question.

**It never reads `fs_entry` and never starts a crawl.** The index would answer it in milliseconds,
and that is the wrong trade for a browse surface: "here is what is under this folder" has to be true
rather than fast, and index rows can be a rebuild behind. the folder comparison's `uses_index` drew the
same line first. The one thing the index does answer is the *estimate* behind the prompt that
appears before flattening an enormous folder — `dir_size_cache` already stores `file_count` per
directory, so that is a single primary-key lookup, and a count that is slightly
stale only decides whether a question gets asked.

### Reading the files: `content:`

Everything above answers a query from a table. `content:` cannot: no column holds file text, and
none is going to — extracted text stored beside the MFT rows is a separate, later idea. So a content
query is answered in **two passes over the same query tree**, and the interesting part is that the
tree is evaluated twice rather than taken apart.

**`SearchNode.Matches` is three-valued** — `Yes`, `No`, `NeedsContent`. Every other term is settled
either way and always was; only `ContentTerm` originates the third, and only for a file nobody has
opened. `SearchQuery.Matches` still means "could this be a hit?" (`!= No`), so the three producers of
a `SearchCandidate` — the repository's row re-check, the live scan, and the archive scanner — did not
change at all. The reading pass asks `SearchQuery.Evaluate` instead and gets the full verdict.

Kleene logic through the combinators is what makes the cost bearable:

| Query | Candidate | Verdict | Cost |
|---|---|---|---|
| `content:a OR ext:md` | `notes.md` | `Yes` | never opened — the name settled it |
| `content:a OR ext:md` | `code.cs` | `NeedsContent` | opened |
| `is:dir content:x` | any directory | `No` | never opened |
| `report !content:x` | `report.cs`, unread | `NeedsContent` | opened, then negated |

A boolean superset would get none of those: it would open every `.md` to re-establish what its name
already said, and hand every directory to a file opener. `NotNode` needs no special case either —
negating "undecided" is "undecided", which is the same rule its `WriteSql` has always kept for a
superset it cannot invert.

**The first pass asks for candidates, not results.** `ContentTerm::sql_complete` is false, so `LIMIT`
is not pushed down (rows pass the SQL and then fail the read), and the cap becomes
`ContentSearchRules::MAX_CANDIDATES` — 50,000 — instead of the 1,000-result cap, which would otherwise
mean never grepping more than a thousand files.

**The second pass** (`ContentScanner`) reads only the undecided ones, four at a time, streaming
survivors onto the same progress sink the live scan uses. Each file is sniffed at 8 KB to decide
encoding and whether it is text at all — so a binary costs 8 KB rather than a megabyte — then read to
`AppSettings::search_content_max_bytes` (1 MB by default). The encoding ladder is
`TextPreviewReader::decode`, extracted from the preview pane precisely so there is only one of it.
Nothing is held open (`FILE_SHARE_READ | WRITE | DELETE`, or a search would block this app's own rename
and delete executors), reparse points and cloud placeholders are refused rather than followed or
hydrated, and **a null return means this file failed while a throw means the run stopped** — the
distinction `IFileHasher` documents, and without it a cancel looks like a disk full of broken files.

**What it costs**, measured warm against `C:\Source` — 245,305 files, 8.0 GB:

| Work | Rate |
|---|---|
| 8 KB head sniff, 1 thread | 8,436 files/s |
| 8 KB head sniff, **4 threads** | **15,609 files/s** |
| 8 KB head sniff, 8 threads | 13,158 files/s — *worse* |
| Read + substring over 27,655 text files (103 MB), 4 threads | 2,109 ms → ~13,100 files/s, ~49 MB/s |
| `string.Contains` miss over 50 M chars, ordinal | 7 ms |
| the same, ignoring case | 7 ms — identical |

Two things follow. **Four threads is the peak**, which is the same number `DuplicateScanner` uses and
for the same stated reason. And **matching is free; the cost is entirely opening and reading** — so
every ceiling is denominated in files and bytes rather than terms, a second `content:` term costs
nothing, and there is no case-sensitivity option because there is nothing to buy with one. The whole
tree extrapolates to about 19 s warm, which is why this streams, reports progress, and stops on Esc
while keeping what it found.

As above, this is the reference measurement; the scan runs as `core.content.scaninmemory2k` (the
scanner alone) and `core.content.scandisk2k` (with real reads) in `bb-bench` (`src/crates/bb-bench`), and
`docs/performance.md` has the current numbers.

**Two refusals rather than wrong answers.** `content:` with `in:archives`, and `content:` typed while
standing inside a container, are both refused by name. The reason is worth keeping: an archive entry
has no file on disk, so its candidate carries no content — and an unread candidate counts as a
*possible* match by design. A scanner that ran anyway would not return too few results, it would
return **every entry in the container**. `ArchiveSearchScanner` refuses one itself rather than
trusting its callers.

### The other reader: duplicates

The search box is not the only thing that reads these rows. The duplicate finder
(`bb-tools/src/duplicates`) shortlists on `size_bytes` — two files of different lengths cannot be
duplicates — so the expensive half of finding them is already paid for by the pass above, and only
the files that collide are ever opened.

Two consequences worth knowing here rather than there. It is **two streaming scans with no
`GROUP BY`**, because there is no index on `size_bytes` and grouping would make SQLite materialise a
temp B-tree over most of every qualifying row; an index was refused for the same reason the one on
`name_key` was — `WITHOUT ROWID` means a secondary index carries the whole `path_key`, and the build
that would have to write it runs at every launch. And the **`FSCTL_ENUM_USN_DATA` fallback disables
the feature outright**: that path writes every row with `size_bytes = 0`, so every file would collide
with every other. The shortlist counts sized rows as it walks and reports `NoSizeData` rather than
reading a whole disk to discover nothing.

### The change timeline

The tail can also write down what it applies. `ChangeRecorder` (one per volume, owned by the tail
thread) buffers each resolved create / modify / delete / rename as a `ChangeEvent` and flushes it
into `fs_change` once per drained batch — `data/migrations/001_schema.sql`. The "What changed"
window (Ctrl+Shift+H) reads that table; nothing ever reads the journal on demand, and a record's
path is only resolvable from the resident directory map at the moment it arrives, so this is the
only time it could be written.

- **Off by default.** A log of every file change on every drive is sensitive. `ChangeLogPolicy`
  is pushed from the app to the helper as the one verb that carries a value (`IndexVerb.Record`:
  retention hours from a fixed menu, `0` for off — an integer, never a path), on every session and
  on every change. Turning it off wipes the table: the app does, and the recorder does once more
  for the batch it had buffered.
- **Coalesced at write time.** Same path, same kind, within 60 s → `count + 1` and a new
  `last_utc`, seeking the most recent such row on `(path_key, kind, last_utc)`. A log written five
  hundred times a minute is one row a minute.
- **Pruned by the writer**, every 60 s: rows past the policy's retention, then anything past
  500,000 rows. The view also clamps its range to the retention, so a row not yet pruned is not
  shown past the promise the settings page made.
- **The query is a range scan** on `last_utc` that also supplies the `ORDER BY … DESC`, pinned
  with `INDEXED BY` because given a scope the planner prefers the path index and then sorts.
  `change_log_repository_tests::query_needs_no_sorter` runs `EXPLAIN QUERY PLAN` to hold it there.
- **It never records itself.** Every write to `bertbrowser.db` is a journal record; the data
  directory is excluded at the recorder, and a flush with nothing buffered opens no connection.
- **It never takes the index down.** A SQLite error in the recorder disables it for the
  session; `RunVolume` would otherwise end that volume's tail silently.

## The fallback path

Not everything is a fixed NTFS volume. For roots the MFT indexer does not cover, `SearchService`
runs stale-while-revalidate:

| Index state | What the user gets |
|---|---|
| Fresh (complete, not stale, and something is patching it live) | Straight DB query |
| Stale or unwatched | Straight DB query **plus** a background re-crawl |
| Not indexed at all | Live filesystem walk streaming hits in batches of 50 (or every 250 ms) while a single-flight background crawl indexes the subtree for next time |

`IndexCrawler` writes the same `fs_entry` rows with the same chunking and `crawl_gen` contract, and
`IndexWatcherService` keeps up to 8 roots patched with one `ReadDirectoryChangesW` thread each (events queued and drained
every 250 ms; a buffer overflow marks the root stale and drops the watcher). watcher
state is in-memory only, so the *first* crawl-backed search each session intentionally takes the
stale path: instant cached results, plus one background re-crawl that re-attaches the watcher.
MFT-covered roots never fall to the crawler, since the USN tail keeps them live.

Typing more characters never restarts a crawl — `EnsureIndexed` is single-flight per root, keyed on
the canonical path.

## Costs and limits

- **Admin rights**, for raw volume access. Non-negotiable for the MFT path — but confined to
  `BertBrowser.Indexer.exe`, so it costs one UAC prompt rather than an elevated browser, and the
  helper outlives the app so that is **one prompt per sign-in**, not per launch — none at all with
  the sign-in task registered. Declining is survivable: everything falls back to the crawler.
- **Fixed NTFS volumes only.** Network shares and exFAT/FAT32 removable media go through the
  crawler. A phone or camera over MTP is browsed (`bb-devices`) but never searched: its `::mtp\`
  paths are refused before they could reach the index.
- **Index size** is one row per file and directory on every fixed volume, in
  `%USERPROFILE%\.bertbrowser\bertbrowser.db`. Deleting that folder resets it; the next launch
  rebuilds.
- **Results are capped at 1,000** per query, and a **flat branch view at 50,000 rows** — its own
  number, because a search is a question with an answer while a flat view of a photo library is not,
  and stopping the latter at a thousand would read as broken. Truncation there gets a banner rather
  than only a status-line suffix: "you are not seeing all of them" is the one thing a flat view must
  never leave anyone to assume the other way round.
- **The index holds names only.** `content:` is answered by reading the files themselves, not from
  any stored text — see "Reading the files" below. There is still no content *index*, so a content
  query costs disk rather than a lookup, and is bounded and cancellable accordingly.
- **`size:`, `dm:` and `dc:` need a fully indexed drive.** The `FSCTL_ENUM_USN_DATA` fallback
  records names and attributes only, so those filters can never match on a volume built that way. A
  filtered search that comes back empty asks `FsIndexRepository::has_size_data` before reporting "no
  results", and says the drive is unmeasured instead — the same distinction `DiskUsageRules` draws,
  and for the same reason. **`is:` attributes are the exception**: a USN record carries the whole
  mask, so they answer on a volume where the other three cannot, which is why `AttributeTerm` sets
  `NeedsMetadata` false where `SizeTerm` and `DateTerm` set it true.
- **Modified and created are indexed; accessed is not**, and `da:` is refused with a message —
  see the fourth compatibility rule above for why that one will not change.
- **Adding either column costs a rebuild, and gets one for free.** Existing rows keep the
  migration's defaults and read as *unknown* until their volume is re-read. Bumping the schema
  version is what arranges that: the running helper's self-check sees `user_version` move and
  exits, and the next helper start rebuilds every volume from the MFT. Crawler-backed roots fill on
  their next re-crawl.
- **A full rebuild runs once per helper, not once per launch.** The helper outlives the app, so
  reopening BertBrowser attaches to the index it left running and rebuilds nothing. A rebuild
  happens when a helper starts: at the first launch after signing in, or at sign-in itself with the
  scheduled task registered — which is worth knowing before turning that on, since it then reads
  every drive at every sign-in whether or not BertBrowser is ever opened. It is a sequential read,
  it is off-thread, and searches work against the previous contents while it runs — but it is not
  free on a very large disk.

## Where the tests are

Rust integration tests in `src/crates/bb-core/tests/all/`, one file per row, the name snake_cased
(`NtfsParsingTests` is `ntfs_parsing_tests.rs`).

| Test | Covers |
|---|---|
| `NtfsParsingTests` | Boot-sector geometry, runlist decoding, the sector fixup, FILE-record parsing — including that the whole attribute mask survives and that created is read from `$STANDARD_INFORMATION + 0x00` rather than modified's `+ 0x08` |
| `UsnRecordParserTests` | Journal record parsing |
| `MftPathBuilderTests` | Parent-chain resolution, memoization, broken chains, hidden inheritance |
| `MftDirectorySizeBuilderTests` | Post-order rollup totals |
| `SearchQueryTests` | What a bare query has always meant: the two-literal-character floor, wildcards, GLOB escaping — plus the compatibility cases the filter syntax could have broken silently (an unrecognised key, lowercase `or`, a trailing `!`) |
| `SearchGrammarTests` | The filter language: every key and every `is:` value, the operators, the refusals, a real catastrophic backtrack — plus that `dc:` and `dm:` read different columns, that an unrecorded mask or timestamp matches nothing, and that `is:hidden` still reads the *effective* flag rather than the mask |
| `SearchAgreementTests` | ~60 queries run through **both** SQL and the matcher over one corpus, asserted identical — the test that makes drift impossible — plus the cap, the size-data probe, and that a content query shortlists every candidate its name allows. The corpus deliberately includes a row with no size, timestamps or attributes (the fallback build's shape, and any row predating a column) and a file created long after it was modified |
| `ContentTermTests` | The three-valued verdict through AND, OR and NOT: the two cases that cost nothing (`content:a OR ext:md`, `is:dir content:x`) and the one that must stay undecided (`!content:x`) |
| `ContentReaderTests` | Real files: the encoding ladder, the sharing flags that stop a search blocking a rename, the per-file budget, and null-for-failure versus throw-for-cancel |
| `ContentSnippetTests` | Line numbers, and clipping a very long line *around* the match rather than from the left |
| `ContentScannerTests` | Which candidates are opened, a cancel giving back a floor, the ceilings, and one unreadable file costing the others nothing |
| `ContentSearchAgreementTests` | The whole pipeline against an independent `read_to_string` of a real tree, on **both** branches — the analogue of `SearchAgreementTests`, which structurally cannot cover a content term |
| `SizeTextTests`, `DateShorthandTests` | The literal parsers; the clock is injected, and the units are pinned to the byte-size formatter's |
| `FsIndexRepositoryTests` | Range scans, truncation, ancestor path reconstruction, rename/delete subtree rewrites, the vanish sweep, and both new columns' round trip — including a row left at the migration's `''` created date, which must read back as unknown rather than throw |
| `SearchServiceTests` | Fresh / stale / unindexed routing and live-scan streaming |
| `SubtreeListingTests` | The flat branch view's listing: descendants at every depth, the relative dir the Folder column shows, that it still descends into the folders it does not show, hidden subtrees, the cap, that nothing streamed is missing from the final list — and the two promises, that an archive root is refused and that listing enrols nothing in the index |
| `FlatViewRulesTests` | When a flat view asks before listing, and the words: the threshold either side, folders never counting, an incomplete row reading as a floor, and a missing row meaning go ahead |
| `IndexCrawlerTests`, `IndexWatcherApplyTests` | The fallback crawler and watcher apply path |
| `MftIndexHostTests` | One helper across two sessions: the replay a late-joining app depends on, that a second `Start` does not index twice, and that a lost pipe and a `Shutdown` are told apart |
| `MftIndexClientTests` | Attaching without prompting, launching only when nothing is listening, that an attach finding nothing says *nothing*, and that `Dispose` leaves the helper running while `Stop` does not |
| `IndexerBannerRulesTests` | Every case where the banner must stay quiet — a standard user, a failure the status bar owns, a host with no helper at all |
| `IndexerPresenceLockTests` | The mutex name and DACL, what a SID may be, and a real claim being visible and then not |
| `IndexerAutoStartTaskTests` | The sign-in task's XML, including the three defaults that would silently break it (`PT0S`, battery, idle) |
