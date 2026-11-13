//! A tab nobody can see does no work: one opened behind another (a restored session) is listed when first
//! shown, and one hidden stops watching its folder and catches up when shown again, keeping its selection.

use bb_app::SelectOp;

use crate::common::{Fixture, eventually};

fn names(f: &Fixture, tab: bb_app::TabId) -> Vec<String> {
    let listing = f.app.listing(tab).unwrap();
    listing.rows().iter().map(|r| r.name.clone()).collect()
}

#[test]
fn a_tab_opened_behind_another_is_listed_when_first_shown() {
    let f = Fixture::new();
    let docs = f.path("Documents");
    let behind = f.app.open_tab(None, &docs, false).unwrap();
    f.settle();
    let info = f.app.tab_info(behind).unwrap();
    assert_eq!(docs, info.path, "it knows where it is, for its tab's title");
    assert_eq!(0, info.count, "but has not read the folder");
    assert_eq!(Some(f.tab), f.app.active_tab());

    f.app.activate_tab(behind).unwrap();
    assert!(eventually(5000, || names(&f, behind)
        .contains(&"report.md".to_string())));
}

#[test]
fn a_hidden_tab_catches_up_on_what_changed_and_keeps_its_selection() {
    let f = Fixture::new();
    let notes = f.index_of("notes.txt");
    f.app.select(f.tab, SelectOp::Replace, &[notes]).unwrap();
    let other = f.app.open_tab(None, &f.path("Documents"), true).unwrap();
    f.settle();

    std::fs::write(f.root.join("arrived.txt"), b"new").unwrap();
    // Well past the watch debounce: a watched tab would have merged it by now.
    std::thread::sleep(std::time::Duration::from_millis(400));
    f.settle();
    assert!(
        !names(&f, f.tab).contains(&"arrived.txt".to_string()),
        "a hidden tab does not watch"
    );

    f.app.activate_tab(f.tab).unwrap();
    assert!(eventually(5000, || names(&f, f.tab)
        .contains(&"arrived.txt".to_string())));
    assert_eq!(
        vec![f.path("notes.txt")],
        f.app.selected_paths(f.tab).unwrap(),
        "merged into, not reloaded"
    );
    let _ = other;
}

#[test]
fn a_refresh_asked_of_a_hidden_tab_waits_until_it_is_shown() {
    let f = Fixture::new();
    let first = f.tab;
    let other = f.app.open_tab(None, &f.path("Documents"), true).unwrap();
    f.settle();
    let before = f.app.tab_info(first).unwrap().version;
    f.app.refresh(first).unwrap();
    f.settle();
    assert_eq!(
        before,
        f.app.tab_info(first).unwrap().version,
        "nothing was read"
    );
    f.app.activate_tab(first).unwrap();
    assert!(eventually(5000, || f.app.tab_info(first).unwrap().version > before));
    let _ = other;
}

#[test]
fn a_restored_session_lists_only_the_tabs_on_screen() {
    let f = Fixture::new();
    f.app.open_tab(None, &f.path("Documents"), false).unwrap();
    f.app.open_tab(None, &f.path("Pictures"), false).unwrap();
    f.settle();
    assert!(f.app.session_roundtrip().unwrap());
    f.settle();
    let pane = f.app.active_pane();
    let tabs = f.app.pane_tabs(pane).unwrap();
    assert_eq!(3, tabs.len());
    let shown = f.app.active_tab().unwrap();
    for tab in &tabs {
        let info = f.app.tab_info(*tab).unwrap();
        if *tab == shown {
            assert!(info.count > 0, "the tab on screen is listed");
        } else {
            assert_eq!(0, info.count, "{} was listed behind the scenes", info.path);
        }
    }
    let hidden = *tabs.iter().find(|t| **t != shown).unwrap();
    f.app.activate_tab(hidden).unwrap();
    assert!(eventually(5000, || f.app.tab_info(hidden).unwrap().count > 0));
}
