// The window's own furniture: title bar with caption buttons, status bar, tab strip, breadcrumb. Plain
// widgets over the theme tokens; they know nothing about the core.
#pragma once
#include "ui/controls/controls.h"
#include "ui/controls/edit.h"
#include "ui/controls/inputs.h"
#include "ui/core/layout.h"
#include "ui/core/scroll.h"
#include "views/bridge/core.h"

#include <functional>
#include <string>
#include <vector>

namespace bb::views {

class CaptionButton : public ui::Widget {
public:
    enum class Kind { Minimize, Maximize, Close };
    explicit CaptionButton(Kind k);
    Kind kind;
    void paint(ui::PaintContext& pc) override;
    void on_mouse_enter() override { invalidate(); }
    void on_mouse_leave() override { invalidate(); }
};

// Draggable caption (the window's WM_NCHITTEST finds it by nc_hit) with the three caption buttons.
class TabStrip;

class TitleBar : public ui::Widget {
public:
    TitleBar();
    std::wstring title = L"BertBrowser";
    bool show_title = true;       // the main window hides it: the menu bar and toolbar take the room
    ui::Widget* left = nullptr;   // at the very left (a menu bar); sized to its content
    ui::Widget* middle = nullptr; // takes what is left between it and the caption buttons (a toolbar)
    ui::Widget* after = nullptr;  // sized to its content, just after `middle`'s (the title bar's switchers)
    float left_slot = 0;          // the room `left` holds in the row; it may be drawn wider, over what follows
    // The one pane's tabs, starting at the rule left of the panes (`pane_left`), so the active one stands on its page. Null
    // while the window is split: each pane then has its strip above it.
    TabStrip* tabs = nullptr;
    float pane_left = 0;
    std::function<bool()> tabs_live;  // false while Settings or a card lies over the folders: the tabs wait too
    // At the right, before `trailing` (the whole-PC search and the palette). `fit_search` is told the room there
    // is and sets its width; the tabs give way only once it is at its narrowest.
    ui::Widget* search = nullptr;
    std::function<void(float room)> fit_search;
    // Just left of the caption buttons, the full height of the bar, at its own `width`; only while visible (the
    // index helper's button).
    ui::Widget* trailing = nullptr;
    void set_title(std::wstring t);
    void arrange(ui::Rect r) override;
    void paint(ui::PaintContext& pc) override;
    void paint_children(ui::PaintContext& pc) override;  // `left` last: an unrolled menu bar lies over the tabs
    ui::Widget* hit_test(ui::Point p) override;
    static constexpr float kHeight = 35.0f;
};

// A small button on the status bar, in its colours. `primary` is a switch that is on.
class StatusButton : public ui::Button {
public:
    explicit StatusButton(const ui::IconData& i);
    void paint(ui::PaintContext& pc) override;

private:
    ui::ComPtr<ID2D1PathGeometry> geo_;
    uint32_t gen_ = 0;
};

// The tab's status, then what Undo would undo (a link to the history), then the selection; at the right
// the index line, the thumbnail-size slider and the view buttons. Spec: MainWindow.xaml (StatusBar).
class StatusBar : public ui::Widget {
public:
    StatusBar();
    // `right` is the index line; `action` ("Try again") follows it as the link the line becomes.
    void set_text(std::wstring left, std::wstring right, std::wstring action = {});
    // What Undo would undo ("Ctrl+Z: undo move 3 items"), and "3 items selected (1.2 MB)"; empty for none.
    void set_extras(std::wstring undo, std::wstring selection);
    void set_scale(double scale);  // the slider, unless it is being dragged
    const std::wstring& left() const { return left_; }
    const std::wstring& right() const { return right_; }
    const std::wstring& undo_text() const { return undo_; }
    const std::wstring& selection_text() const { return selection_; }
    ui::Slider* slider() const { return slider_; }
    // A button at the right end, after those added before it; `gap` sets it apart from them with a rule.
    StatusButton* add_button(const char* id, const ui::IconData& icon, bool gap, std::function<void()> click);
    // A click on the right-hand text (the index line offers "retry").
    std::function<void()> on_right_click;
    std::function<void()> on_undo_click;
    std::function<void(double scale)> on_scale;  // 0 is the details list
    std::wstring undo_tip = L"Show the undo history";  // with its key, set by the window
    void arrange(ui::Rect r) override;
    void paint(ui::PaintContext& pc) override;
    bool on_mouse_down(const ui::MouseEvent& e) override;
    bool on_mouse_move(const ui::MouseEvent& e) override;
    void on_mouse_leave() override;
    ui::Cursor cursor_at(ui::Point p) const override;
    static constexpr float kHeight = 24.0f;

private:
    static constexpr float kSlider = 130.0f, kSliderIcon = 19.0f;
    static constexpr float kTool = 26.0f, kToolGap = 11.0f;
    struct Tool {
        StatusButton* button;
        bool gap;
    };
    std::vector<Tool> tools_;
    float tools_width() const;
    float right_split() const;
    float right_edge() const;  // where the index line ends: the slider is beyond it
    ui::Rect undo_rect() const;
    float right_width() const;  // the index line: its icon, its text and the action after it
    ui::Rect right_rect() const;
    std::wstring left_, right_, action_, undo_, selection_;
    bool hot_undo_ = false;
    gfx::ComPtr<ID2D1PathGeometry> index_geo_;
    uint32_t index_gen_ = 0;
    ui::Slider* slider_ = nullptr;
    gfx::ComPtr<ID2D1PathGeometry> icon_geo_;
    uint32_t icon_gen_ = 0;
};

struct TabEntry {
    uint64_t id = 0;
    std::wstring title;
    bool active = false;
    std::wstring path;  // the tab's tooltip
};

// A pane's tabs, then "+" just after the last one. Once the tabs overflow
// the button stays put at the right edge and the tabs scroll under the wheel. A tab dragged along the
// strip is reordered. Spec: FilePaneView.xaml (tab strip), FilePaneView.TabHeader_PreviewMouseDown.
class TabStrip : public ui::Widget {
public:
    TabStrip();
    static constexpr float kHeight = 30.0f;

    std::function<void(uint64_t)> on_activate;
    std::function<void(uint64_t)> on_close;
    std::function<void(uint64_t, ui::Point)> on_context;  // a tab right-clicked
    std::function<void(uint64_t, uint32_t)> on_move;      // a tab dragged to a new index
    std::function<void()> on_new_tab;
    bool in_title = false;  // drawn on the title bar rather than on a strip of its own
    float natural_width() const { return tabs_width() + kButtons + 4; }
    ui::Button* new_tab_button() const { return new_tab_; }
    void set_tabs(std::vector<TabEntry> tabs, bool pane_active);
    const std::vector<TabEntry>& tabs() const { return tabs_; }
    ui::Rect tab_rect(size_t i) const;
    // Poses the insertion line a tab drag shows at a gap (0 is before the first tab); -1 takes it away.
    void set_drag_gap(int gap) {
        drag_gap_ = gap;
        invalidate();
    }
    int drag_gap() const { return drag_gap_; }

    void arrange(ui::Rect r) override;
    void paint(ui::PaintContext& pc) override;
    bool on_mouse_down(const ui::MouseEvent& e) override;
    bool on_mouse_up(const ui::MouseEvent& e) override;
    bool on_mouse_move(const ui::MouseEvent& e) override;
    bool on_wheel(ui::Point p, int delta, ui::Mods mods) override;
    void on_mouse_leave() override;
    void on_modal_cancel() override;
    bool cancel_capture() override;
    ui::Cursor cursor_at(ui::Point p) const override;
    std::wstring close_tip = L"Close tab";  // the close button's tooltip, with its key

private:
    static constexpr float kButtons = 27.0f;  // the + button
    static constexpr float kRule = 1.0f;      // after every tab
    // And before the first, on the title bar, where it carries on the sidebar's rule. A pane's own strip starts
    // against a splitter's rule already.
    float lead() const { return in_title ? kRule : 0.0f; }
    ui::Rect close_rect(size_t i) const;  // a tab's close button
    void sync_bar();
    ui::ScrollBar h_{false};  // under the tabs when they do not all fit. Spec: FilePaneView.xaml (HorizontalScrollBarVisibility)
    bool bar_drag_ = false;
    bool hot_close_ = false;  // the pointer is on the hot tab's close button
    void paint_tabs(ui::PaintContext& pc);
    size_t index_at(ui::Point p) const;
    float tab_width(size_t i) const;
    float tabs_width() const;  // every tab, unscrolled
    float tabs_right() const;  // where the tabs' visible run ends and the buttons begin
    void clamp_scroll();
    void reveal_active();
    int gap_at(float x) const;
    void end_drag();
    std::vector<TabEntry> tabs_;
    int drag_gap_ = -1;
    bool pane_active_ = false;
    size_t hot_ = static_cast<size_t>(-1);
    float scroll_ = 0;
    size_t pressed_ = static_cast<size_t>(-1);
    ui::Point press_at_;
    bool dragging_ = false;
    ui::Button* new_tab_ = nullptr;
};

class BreadcrumbBar : public ui::Widget {
public:
    // A Tab stop, as the original's crumbs were buttons: Left/Right/Home/End pick a crumb, Enter or Space goes
    // there. A click goes without taking the keyboard from the list. Spec: DirectoryTabView.xaml (crumb Buttons).
    BreadcrumbBar() {
        flags.focusable = true;
        flags.tab_stop = true;
        flags.click_focus = false;
    }
    std::function<void(const std::wstring&)> on_navigate;
    std::function<void(const std::wstring&)> on_middle;  // a crumb middle-clicked
    std::function<void()> on_edit;  // a click on the empty part: the path box takes over
    void set_crumbs(std::vector<core::Crumb> crumbs);
    const std::vector<core::Crumb>& crumbs() const { return crumbs_; }

    void arrange(ui::Rect r) override;
    void paint(ui::PaintContext& pc) override;
    bool on_mouse_down(const ui::MouseEvent& e) override;
    bool on_mouse_move(const ui::MouseEvent& e) override;
    void on_mouse_leave() override;
    // The wheel walks back through crumbs that did not fit, and forward again.
    bool on_wheel(ui::Point p, int delta, ui::Mods m) override;
    ui::Cursor cursor_at(ui::Point p) const override;
    bool on_key_down(const ui::KeyEvent& e) override;
    void on_focus(bool f) override;

private:
    void show_key_crumb();  // scrolls the crumbs until the keyboard's one is laid out
    size_t key_crumb_ = 0;  // the crumb the keyboard is on, while focused
    struct Seg {
        size_t crumb;
        ui::Rect rect;
    };
    size_t back_ = 0;            // crumbs scrolled off the right end (0: the folder you are in shows)
    bool more_left_ = false, more_right_ = false;  // crumbs hidden that way, marked with an ellipsis
    void lay_out();
    size_t seg_at(ui::Point p) const;
    std::vector<core::Crumb> crumbs_;
    std::vector<Seg> segs_;
    bool laid_out_ = false;
    size_t hot_ = static_cast<size_t>(-1);
};

// An Edit that says when it loses the focus, so the path box can hand back to the breadcrumb.
class PathEdit : public ui::Edit {
public:
    std::function<void()> on_blur;
    void on_focus(bool f) override {
        ui::Edit::on_focus(f);
        if (!f && on_blur) on_blur();
    }
};

// Text laid over a list (the empty-folder message).
class Overlay : public ui::TextBlock {
public:
    Overlay() {
        align = gfx::TextAlign::Center;
        flags.hit_testable = false;
        style.fg = ui::tok::TextMuted;
    }
    void set_message(std::wstring t) {
        set_visible(!t.empty());
        set_text(std::move(t));
    }
};

}  // namespace bb::views
