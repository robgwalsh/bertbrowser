#include "views/main/side_pane.h"

#include "views/main/main_view.h"

#include <algorithm>

namespace bb::views {

using namespace bb::ui;

namespace {

constexpr float kMinWidth = 180.0f;

constexpr float kGrip = 5.0f;
constexpr float kMinHeight = 80.0f;

// The edge of the side pane, or the one between its two halves: a hairline that is also a handle. Dragging it
// resizes; releasing it is when the size is remembered.
class SideGrip : public Widget {
public:
    SideGrip(bool across, std::function<void(Point)> moved, std::function<void()> done)
        : across_(across), moved_(std::move(moved)), done_(std::move(done)) {}
    void paint(PaintContext& pc) override {
        pc.fill(across_ ? Rect{bounds.l, bounds.t, bounds.r, bounds.t + 1.0f} : Rect{bounds.l, bounds.t, bounds.l + 1.0f, bounds.b},
                tok::BorderDefault);
        if (dragging_ || hovered()) pc.fill(Rect{bounds.l, bounds.t, bounds.r, bounds.b}, tok::SplitterHoverBackground);
    }
    bool on_mouse_down(const MouseEvent& e) override {
        if (e.button != MouseButton::Left) return false;
        dragging_ = true;
        root()->capture(this);
        invalidate();
        return true;
    }
    bool on_mouse_move(const MouseEvent& e) override {
        if (!dragging_) return false;
        moved_(e.pt);
        return true;
    }
    bool on_mouse_up(const MouseEvent&) override {
        if (!dragging_) return false;
        dragging_ = false;
        root()->release_capture();
        done_();
        invalidate();
        return true;
    }
    void on_mouse_enter() override { invalidate(); }
    void on_mouse_leave() override { invalidate(); }
    Cursor cursor_at(Point) const override { return across_ ? Cursor::SizeNS : Cursor::SizeWE; }

private:
    bool across_;  // a horizontal edge
    std::function<void(Point)> moved_;
    std::function<void()> done_;
    bool dragging_ = false;
};

}  // namespace

SidePane::SidePane(MainView& main, core::Core& core) : main_(main), core_(core) {
    name = "SidePane";
    style.bg = tok::SurfaceBackground;
    BbApp* app = core_.app();
    {
        double saved = 0;
        BbOwnedStr o{};
        if (bb_settings_get(app, core::s(L"previewPaneWidth"), &o) == BB_OK) saved = _wtof(core::take(o).c_str());
        if (saved > 0) width_ = static_cast<float>(std::clamp(saved, 180.0, 1200.0));
    }
    {
        BbOwnedStr o{};
        if (bb_settings_get(app, core::s(L"sidePaneSplit"), &o) == BB_OK) split_ = std::clamp(static_cast<float>(_wtof(core::take(o).c_str())), 0.1f, 0.9f);
    }
    width = width_;
    set_visible(false);
    auto* grip = emplace<SideGrip>(false, [this](Point p) { resize_to(bounds.r - p.x); },
                                   [this, app] {
                                       char buf[32];
                                       snprintf(buf, sizeof(buf), "%.0f", width_);
                                       bb_settings_set(app, core::s(L"previewPaneWidth"), core::s(core::wide(buf)));
                                   });
    grip->name = "SideGrip";
    grip_ = grip;
    divider_ = emplace<SideGrip>(true,
                                 [this](Point p) {
                                     split_ = std::clamp((p.y - bounds.t) / std::max(1.0f, bounds.height()), 0.1f, 0.9f);
                                     request_layout();
                                 },
                                 [this, app] {
                                     char buf[32];
                                     snprintf(buf, sizeof(buf), "%.3f", split_);
                                     bb_settings_set(app, core::s(L"sidePaneSplit"), core::s(core::wide(buf)));
                                 });
    divider_->name = "SideDivider";
    divider_->set_visible(false);
}

SidePane::~SidePane() {
    // A full-screen video lent to the window comes home before the pane goes.
    if (preview_) preview_->set_active(false);
}

PreviewPane* SidePane::ensure_preview() {
    if (preview_) return preview_;
    preview_ = emplace<PreviewPane>(core_, tab_, main_.window().hwnd());
    preview_->on_fit_width = [this] { fit_width(); };
    preview_->on_next_media = [this] {
        if (TabView* tv = main_.tab_view(tab_)) tv->select_next_media();
    };
    preview_->on_context_menu = [this](MenuItems items, Point at) { main_.show_context_menu(std::move(items), at); };
    preview_->on_full_screen = [this](bool on) { main_.window().set_full_screen(on); };
    return preview_;
}

MetadataPane* SidePane::ensure_metadata() {
    if (metadata_) return metadata_;
    metadata_ = emplace<MetadataPane>(core_, tab_, &main_.shell_icons());
    return metadata_;
}

void SidePane::sync(uint64_t tab, const BbTabState& st) {
    tab_ = tab;
    if (mode_ != st.side_pane) request_layout();
    mode_ = st.side_pane;
    const bool preview = (mode_ & kSidePreview) != 0, metadata = (mode_ & kSideMetadata) != 0;
    if (flags.visible != (mode_ != 0)) {
        set_visible(mode_ != 0);
        if (parent()) parent()->request_layout();
    }
    // Built the first time it is shown, not with the window: many sessions never show one.
    if (preview) ensure_preview();
    if (metadata) ensure_metadata();
    divider_->set_visible(preview && metadata);
    if (preview_) {
        preview_->set_tab(tab);
        preview_->set_visible(preview);
        preview_->set_active(preview);
        if (preview) {
            preview_->apply_view_state(static_cast<int>(st.preview_mode), st.preview_wrap, st.preview_fit);
            preview_->show();
        }
    }
    if (metadata_) {
        metadata_->set_tab(tab);
        metadata_->set_visible(metadata);
        metadata_->set_active(metadata);
        if (metadata) metadata_->follow_selection(false);
    }
    // What the commands that act on a playing video ask before they say yes.
    bb_ui_set_flag(core_.app(), core::s(L"previewHasMedia"), preview_ && preview && preview_->state_name() == "media");
}

Size SidePane::measure(Size avail) { return fixed_or({width_, avail.h}); }

void SidePane::arrange(Rect r) {
    bounds = r;
    grip_->arrange(Rect{r.l, r.t, r.l + kGrip, r.b});
    const Rect in{std::min(r.r, r.l + kGrip), r.t, r.r, r.b};
    auto place = [](Widget* w, Rect at) {
        if (!w || !w->flags.visible) return;
        w->measure_tree({at.width(), at.height()});
        w->arrange(at);
    };
    if (!divider_->flags.visible) {
        place(preview_, in);
        place(metadata_, in);
        return;
    }
    const float least = std::min(kMinHeight, in.height() / 2);
    const float y = std::floor(in.t + std::clamp(split_ * in.height(), least, in.height() - least));
    place(preview_, Rect{in.l, in.t, in.r, y});
    divider_->arrange(Rect{r.l + 1, y, r.r, std::min(r.b, y + kGrip)});
    place(metadata_, Rect{in.l, std::min(in.b, y + kGrip), in.r, in.b});
}

void SidePane::resize_to(float wanted) {
    width_ = std::clamp(wanted, kMinWidth, std::max(kMinWidth, limit_));
    width = width_;
    if (parent()) parent()->request_layout();
}

void SidePane::fit_width() {
    if (preview_) resize_to(preview_->desired_width() + 16.0f);
}

void SidePane::clamp_to(float total, float reserved) {
    limit_ = std::max(kMinWidth, total - reserved);
    width = std::min(width_, limit_);
}

}  // namespace bb::views
