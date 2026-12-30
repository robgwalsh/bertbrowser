// Runs a .bbs script against a Session (tools/BertBrowser.Harness/ScriptRunner*.cs). The language is the
// C# harness's, verb for verb: a line is `verb rest-of-line`, `#` starts a comment at the front of a line,
// every command echoes `OK <line>` or `FAIL <line> - <why>`.
#pragma once
#include "sandbox.h"
#include "session.h"
#include "ui/popups/popup_layer.h"

#include <functional>
#include <memory>
#include <map>
#include <unordered_map>

namespace bbh {

// Lifts the denials `deny` made (runner_ops.cpp); the run calls it before it ends.
void release_denials();

class Runner {
public:
    Runner(Session& session, const Options& options);
    // Runs every command; returns the process exit code.
    int run();

private:
    using Handler = std::function<void(const std::wstring&)>;

    void execute(const std::wstring& line);
    void install();
    void install_asserts();
    void install_bench();
    void install_ui();
    void install_panes();
    void install_tools();
    void install_ops();
    void install_ui_dump();
    void install_ui_bars();
    void install_ui_menus();
    void install_ui_keys();
    void install_ui_settings();
    void install_ui_palette();
    void install_ui_saved();
    void install_ui_columns();
    void install_ui_fixtures();
    void install_ui_banner();
    void install_ui_session();
    void install_ui_themes();
    void install_ui_dialogs();
    void install_ui_compare();
    void install_core_basics();
    void install_core_fixtures();
    void install_core_navigation();
    void install_core_selection();
    void install_core_tabs();
    void install_core_search();
    void install_core_writing();
    void install_core_readback();
    void install_ops_queue();
    void install_ops_clashes();
    void install_ops_drag();
    void install_ops_archives();
    void install_ops_elevation();
    void install_ops_menus();
    void install_ops_history();
    void install_tools_checksums();
    void install_tools_files();
    void install_tools_duplicates();
    void install_tools_changes();
    void install_tools_folders();
    void install_panes_preview();
    void install_panes_gif();
    void install_panes_sidepane();
    void install_panes_fixtures();
    void install_panes_metadata();
    void install_panes_tags();
    void install_panes_content();
    void install_panes_compare();

    // ---- helpers ----
    static std::pair<std::wstring, std::wstring> split_first(const std::wstring& line);
    static std::pair<std::wstring, std::wstring> split_on(const std::wstring& line, const std::wstring& sep, const char* verb);
    static std::wstring require(const std::wstring& rest, const char* verb);
    static int number(const std::wstring& text, const char* verb);
    static double fraction(const std::wstring& text, const char* verb);
    static bool on_off(const std::wstring& text, const char* verb);
    static std::vector<std::wstring> csv(const std::wstring& text);

    uint64_t tab() { return s_.tab(); }
    std::vector<std::wstring> row_names();
    size_t row_index(const std::wstring& name);
    std::wstring row_path(const std::wstring& name);
    std::vector<std::wstring> sources_for(const std::wstring& names, const char* verb);
    void invoke_settled(const std::function<void()>& fn);
    // The side panes (runner_panes.cpp).
    void settle_preview();
    bb::views::PreviewPane* preview_pane();
    bb::views::MetadataPane* metadata_pane();
    void press_metadata(bb::views::MetadataPane* pane, int action, const std::string& what);
    // A refused or failed operation is reported on the status line, not thrown: a script asserts what it expects.
    void await_op(uint64_t op, bool tolerate_failure = false);
    void transfer(const std::wstring& rest, bool move);
    void erase(const std::wstring& rest, BbDeleteMode mode);
    void undo_step(int steps);
    void select_names(const std::wstring& names);
    void shot(const std::wstring& rest);
    std::string state_json();
    void search(const std::wstring& rest, bool global);
    void split_pane(const std::wstring& rest);
    // Photographs loose menu items (nothing is opened) to <name>.png in the output directory.
    void shot_menu(const bb::ui::MenuItems& items, const std::wstring& name);
    // Writes a bitmap that something rendered detached.
    void write_shot(bb::gfx::BitmapSurface& bitmap, const std::wstring& name);

    // ---- bench ----
    void record_time(const std::wstring& name, double ms);
    void append_line(const std::string& json);
    void time_verb(const std::wstring& rest);
    void mem_verb(const std::wstring& rest);
    void assert_mem(const std::wstring& rest);
    void bench_fixture(const std::wstring& rest);
    void settle_thumbnails();
    void install_bench_settle();
    struct MemorySample {
        uint64_t allocator = 0, process_heap = 0, working_set = 0, private_bytes = 0, peak_working_set = 0;
        int64_t items = 0, realized = 0, retained_thumbnails = 0;
        std::string breakdown_json;  // PrivateBreakdown, as the core writes it; empty if it could not
    };
    MemorySample read_memory();

    // The state the window-feature verbs (runner_ui.cpp) keep between commands.
    struct UiState;
    std::shared_ptr<UiState> ui_;

    Session& s_;
    const Options& o_;
    Sandbox sandbox_;
    int shots_ = 0;
    bool index_seeded_ = false;  // `index-seed` gave the run an index, so whole-PC search has something to read
    std::unordered_map<std::wstring, Handler> verbs_;
    std::map<std::wstring, MemorySample> memory_;
};

}  // namespace bbh
