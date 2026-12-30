#include "views/main/sidebar.h"

#include "gfx/icons.gen.h"
#include "views/main/main_view.h"

namespace bb::views {

using namespace bb::ui;
namespace f = forms;

SavedSidebar::SavedSidebar(MainView& main, core::Core& core) : StackPanel(Orientation::Vertical, 0.0f), main_(main), core_(core) {
    name = "SavedSidebar";
    style.bg = tok::ListBackground;  // the tree's, so each section is a heading row over its rows as DRIVES is
    auto rule = [&] {
        auto* r = emplace<Widget>();
        r->height = 1;
        r->style.bg = tok::BorderDefault;
        return r;
    };
    // The rows are links, not a choice: a click runs one and nothing stays selected or takes the keyboard, so
    // an arrow key afterwards still belongs to the folders. Spec: MainWindow.xaml (the rows are Borders).
    auto links = [](f::ItemList* list, const char* list_name) {
        list->name = list_name;
        list->row_height = 24;
        list->style.bg = gfx::kNoToken;
        list->style.border = gfx::kNoToken;
        list->flags.tab_stop = false;
        list->flags.focusable = false;
        list->keep_selection = false;
        list->hover = true;
    };
    constexpr float kLeft = 12.0f;  // where the headings, the rows' icons and the notes all start, as the tree's do
    // A heading row between two rules, the size of DRIVES' own beside one pane.
    auto section = [&](Section& s, const char* list_name) {
        s.above = rule();
        s.head = emplace<StackPanel>(Orientation::Horizontal, 4.0f);
        s.head->height = 27;
        s.head->pad = 3;
        s.head->style.bg = tok::SurfaceBackground;
        s.title = f::text(*s.head, L"", tok::TextMuted, 11.5f, 600);
        s.title->name = std::string(list_name) + "Title";
        s.title->inset_left = kLeft - s.head->pad;
        s.title->flex = 1;
        s.below = rule();
    };
    auto rows = [&](Section& s, const char* list_name, const char* note_name) {
        s.list = emplace<f::ItemList>();
        links(s.list, list_name);
        s.list->inset_left = kLeft;
        s.note_box = emplace<StackPanel>(Orientation::Vertical, 0.0f);
        s.note_box->pad = 5;
        s.note_box->set_visible(false);
        s.note = f::text(*s.note_box, L"", tok::TextMuted, 11.0f);
        s.note->name = note_name;
        s.note->wrap = true;
        s.note->inset_left = kLeft - s.note_box->pad;
    };
    section(search_, "SavedSearchesList");
    rows(search_, "SavedSearchesList", "SavedSearchEmptyText");
    // WORKSPACES, with "+" beside it: saving the panes as they are is what the section is for.
    section(space_, "WorkspacesList");
    space_add_ = f::button(*space_.head, L"", [this] { main_.execute_command(L"app.save-workspace"); }, 21);
    space_add_->name = "SaveWorkspaceButton";
    space_add_->icon = &icons::Add;
    space_add_->style.bg = tok::SurfaceBackground;  // flat, as a toolbar button, until the pointer is on it
    space_add_->style.border = tok::SurfaceBackground;
    space_add_->tooltip = L"Save the current layout as a workspace";
    space_add_->height = 21;
    rows(space_, "WorkspacesList", "WorkspaceEmptyText");
    section(bookmark_, "BookmarksList");
    rows(bookmark_, "BookmarksList", "BookmarkEmptyText");
    bookmark_.title->set_text(L"BOOKMARKS");
    bookmark_.list->on_select = [this](int i) {
        if (i >= 0 && static_cast<size_t>(i) < bookmark_paths_.size()) open_bookmark(L"here", bookmark_paths_[static_cast<size_t>(i)]);
    };
    bookmark_.list->on_context = [this](int i, Point at) { bookmark_menu(i, at); };
    // Middle-click opens a bookmarked folder in a pane of its own, to the right. Spec: MainWindow (bookmark row).
    bookmark_.list->on_middle = [this](int i) {
        if (i >= 0 && static_cast<size_t>(i) < bookmark_paths_.size()) open_bookmark(L"pane-right", bookmark_paths_[static_cast<size_t>(i)]);
    };
    // A click runs it once; the second click of a double-click is a second click, as the original's mouse-up was.
    search_.list->on_select = [this](int i) {
        if (i >= 0 && static_cast<size_t>(i) < searches_.size()) run_search(searches_[static_cast<size_t>(i)], false);
    };
    search_.list->on_middle = [this](int i) {
        if (i >= 0 && static_cast<size_t>(i) < searches_.size()) run_search(searches_[static_cast<size_t>(i)], true);
    };
    search_.list->on_context = [this](int i, Point at) { search_menu(i, at); };
    space_.list->on_select = [this](int i) {
        if (i >= 0 && static_cast<size_t>(i) < workspaces_.size()) main_.pick_list_item("workspaces", L"", workspaces_[static_cast<size_t>(i)]);
    };
    space_.list->on_context = [this](int i, Point at) { workspace_menu(i, at); };
}

void SavedSidebar::run_search(const std::wstring& search, bool new_tab) {
    bb_saved_do(core_.app(), 0, core::s(new_tab ? L"run-search-new-tab" : L"run-search"), core::s(search));
}

// Run, Run in new tab, Edit..., Delete. Spec: MainWindow.SavedSearches.
void SavedSidebar::search_menu(int row, Point at) {
    if (row < 0 || static_cast<size_t>(row) >= searches_.size()) return;
    const std::wstring item = searches_[static_cast<size_t>(row)];
    MenuItems items;
    MenuItem run = MenuItem::make(L"&Run", [this, item] { run_search(item, false); });
    run.icon = &icons::Search;
    items.push_back(std::move(run));
    MenuItem tab = MenuItem::make(L"Run in new &tab", [this, item] { run_search(item, true); });
    tab.icon = &icons::OpenInNewTab;
    items.push_back(std::move(tab));
    items.push_back(MenuItem::separator());
    MainView* main = &main_;
    items.push_back(MenuItem::make(L"&Edit\u2026", [main, item] { main->edit_saved_search(item); }));
    BbApp* app = core_.app();
    MenuItem remove = MenuItem::make(L"&Delete", [app, item] { bb_saved_do(app, 0, core::s(L"remove-search"), core::s(item)); });
    remove.icon = &icons::Delete;
    items.push_back(std::move(remove));
    main_.show_context_menu(std::move(items), at);
}

// Switch to, Rename..., Delete. Spec: MainWindow.SavedWorkspaces.
void SavedSidebar::workspace_menu(int row, Point at) {
    if (row < 0 || static_cast<size_t>(row) >= workspaces_.size()) return;
    const std::wstring item = workspaces_[static_cast<size_t>(row)];
    MenuItems items;
    MainView* main = &main_;
    items.push_back(MenuItem::make(L"&Switch to", [main, item] { main->pick_list_item("workspaces", L"", item); }));
    items.push_back(MenuItem::separator());
    items.push_back(MenuItem::make(L"Re&name\u2026", [main, item] { main->rename_workspace(item); }));
    BbApp* app = core_.app();
    MenuItem remove = MenuItem::make(L"&Delete", [app, item] { bb_saved_do(app, 0, core::s(L"remove-workspace"), core::s(item)); });
    remove.icon = &icons::Delete;
    items.push_back(std::move(remove));
    main_.show_context_menu(std::move(items), at);
}

void SavedSidebar::show_empty(Section& s, const wchar_t* text, bool empty) {
    s.note->set_text(text);
    s.note_box->set_visible(empty);
    if (empty) s.list->height = 0;
}

void SavedSidebar::fill(Section& s, const std::vector<std::wstring>& names, const wchar_t* heading, const wchar_t* empty, bool shown,
                        const std::vector<std::wstring>& details, const std::vector<std::wstring>& tips, const IconData* icon) {
    for (Widget* w : std::initializer_list<Widget*>{s.above, s.head, s.below, s.list}) w->set_visible(shown);
    if (!shown) {
        s.note_box->set_visible(false);
        return;
    }
    s.title->set_text(heading);
    std::vector<f::ListEntry> entries;
    for (size_t i = 0; i < names.size(); ++i) {
        f::ListEntry e;
        e.text = names[i];
        e.icon = icon;
        if (i < details.size()) e.detail = details[i];
        if (i < tips.size()) e.tip = tips[i];
        entries.push_back(std::move(e));
    }
    // Up to about eight rows, then it scrolls: a long list must not squeeze the drives out.
    s.list->height = std::min(200.0f, 24.0f * static_cast<float>(entries.size()) + 2);
    const bool none = entries.empty();
    s.list->set_entries(std::move(entries));
    show_empty(s, empty, none);
}

void SavedSidebar::fill_bookmarks(const json::Value& rows) {
    bookmark_paths_.clear();
    std::vector<f::ListEntry> entries;
    for (size_t i = 0; i < rows.size(); ++i) {
        const json::Value& r = rows[i];
        const std::wstring path = core::wide(r["path"].str());
        const bool dir = r["isDirectory"].boolean();
        const bool hidden = r["hidden"].boolean();
        bookmark_paths_.push_back(path);
        f::ListEntry e;
        e.text = core::wide(r["name"].str());
        e.tip = path;
        e.faded = hidden;
        ShellIcons* icons = &main_.shell_icons();
        const uint32_t attributes = (dir ? FILE_ATTRIBUTE_DIRECTORY : 0) | (hidden ? FILE_ATTRIBUTE_HIDDEN : 0);
        e.picture = [icons, path, dir, attributes](uint32_t px) {
            // A drive's path is its root ("C:\").
            return path.size() == 3 ? icons->drive(path, px) : icons->file(path, dir, attributes, px);
        };
        entries.push_back(std::move(e));
    }
    // Sized to its rows up to ten, then it scrolls, so a long list never pushes the tree off the sidebar.
    const size_t rows_shown = std::min<size_t>(entries.size(), 10);
    bookmark_.list->height = 24.0f * static_cast<float>(rows_shown) + 2;
    const bool none = entries.empty();
    bookmark_.list->set_entries(std::move(entries));
    show_empty(bookmark_, L"Right-click a file or folder to bookmark it.", none);
}

void SavedSidebar::open_bookmark(const std::wstring& how, const std::wstring& path) {
    bb_saved_do(core_.app(), 0, core::s(L"open-bookmark"), core::s(how + L" " + path));
}

void SavedSidebar::bookmark_menu(int row, Point at) {
    if (row < 0 || static_cast<size_t>(row) >= bookmark_paths_.size()) return;
    const std::wstring path = bookmark_paths_[static_cast<size_t>(row)];
    MenuItems items;
    MenuItem tab = MenuItem::make(L"Open in new &tab", [this, path] { open_bookmark(L"new-tab", path); });
    tab.icon = &icons::OpenInNewTab;
    items.push_back(std::move(tab));
    MenuItem pane = MenuItem::make(L"Open in new &pane");
    pane.icon = &icons::OpenInNewPane;
    pane.sub.push_back(MenuItem::make(L"To the &right", [this, path] { open_bookmark(L"pane-right", path); }));
    pane.sub.push_back(MenuItem::make(L"&Below", [this, path] { open_bookmark(L"pane-below", path); }));
    items.push_back(std::move(pane));
    MenuItem open = MenuItem::make(L"&Open", [this, path] { open_bookmark(L"here", path); });
    open.icon = &icons::Open;
    items.push_back(std::move(open));
    items.push_back(MenuItem::separator());
    BbApp* app = core_.app();
    MenuItem remove = MenuItem::make(L"&Remove bookmark", [app, path] {
        bb_saved_do(app, 0, core::s(L"toggle-bookmark"), core::s(path));
    });
    remove.icon = &icons::Delete;
    items.push_back(std::move(remove));
    main_.show_context_menu(std::move(items), at);
}

void SavedSidebar::sync() {
    const json::Value st = try_model([&](BbOwnedStr* o) { return bb_saved_state(core_.app(), o); });
    if (st.is_null()) return;
    searches_.clear();
    workspaces_.clear();
    std::vector<std::wstring> scopes, search_tips, shapes;
    std::string sig = st["savedSearchesPlacement"].str() + "|" + st["workspacesPlacement"].str();
    for (size_t i = 0; i < st["searches"].size(); ++i) {
        searches_.push_back(core::wide(st["searches"][i]["name"].str()));
        scopes.push_back(core::wide(st["searches"][i]["scopeText"].str()));
        // The query as it runs, and where. Spec: SavedSearchesViewModel.ToolTip.
        search_tips.push_back(core::wide(st["searches"][i]["query"].str()) + L" \u2014 " + scopes.back());
        sig += "/" + st["searches"][i]["name"].str() + "=" + st["searches"][i]["scopeText"].str() + ":" + st["searches"][i]["query"].str();
    }
    sig += "|";
    for (size_t i = 0; i < st["workspaces"].size(); ++i) {
        workspaces_.push_back(core::wide(st["workspaces"][i]["name"].str()));
        shapes.push_back(core::wide(st["workspaces"][i]["shape"].str()));  // Spec: SavedWorkspacesViewModel.ToolTip
        sig += "/" + st["workspaces"][i]["name"].str() + "=" + st["workspaces"][i]["shape"].str();
    }
    sig += "|";
    for (size_t i = 0; i < st["bookmarks"].size(); ++i) {
        const json::Value& b = st["bookmarks"][i];
        sig += "/" + b["path"].str() + (b["hidden"].boolean() ? "*" : "");
    }
    if (sig == signature_) return;
    signature_ = sig;
    fill(search_, searches_, L"SAVED SEARCHES", L"Save a search from the search box to keep it here.",
         st["savedSearchesPlacement"].str() == "sidebar", scopes, search_tips, &icons::Search);
    fill(space_, workspaces_, L"WORKSPACES", L"Save the current panes and tabs here, to switch back to them by name.",
         st["workspacesPlacement"].str() == "sidebar", {}, shapes, &icons::SplitRight);
    fill_bookmarks(st["bookmarks"]);
    request_layout();
}

}  // namespace bb::views
