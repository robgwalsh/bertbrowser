// The side pane: one column at the right of the window, beside every pane, showing the preview, the metadata or
// both (the preview above) of whichever tab is active. The two switches are the window's (the core gives it to
// every tab); the column follows the active tab, re-pointing its preview and metadata at that tab's selection.
#pragma once
#include "ui/core/layout.h"
#include "views/bridge/core.h"
#include "views/panes/metadata_pane.h"
#include "views/panes/preview_pane.h"

namespace bb::views {

class MainView;

// `side_pane`: two switches.
constexpr uint32_t kSidePreview = 1, kSideMetadata = 2;

class SidePane : public ui::DockPanel {
public:
    SidePane(MainView& main, core::Core& core);
    ~SidePane() override;

    // The active tab, and its state: shows the chosen pane over that tab's selection. Called whenever the active
    // tab changes or its state moves (a selection, the preview's mode).
    void sync(uint64_t tab, const BbTabState& st);
    uint64_t tab() const { return tab_; }

    // Null until the pane has been shown once: both are built on first show.
    PreviewPane* preview() const { return preview_; }
    MetadataPane* metadata() const { return metadata_; }
    PreviewPane* ensure_preview();
    MetadataPane* ensure_metadata();
    bool pending() const { return preview_ && preview_->pending(); }

    // Widens the column to fit what the preview holds, or as far as the panes allow.
    void fit_width();
    // The panes beside it keep `reserved` of the `total` width; the remembered width is untouched, so a wider
    // window gives it back.
    void clamp_to(float total, float reserved);

    ui::Size measure(ui::Size avail) override;
    void arrange(ui::Rect r) override;

private:
    void resize_to(float wanted);

    MainView& main_;
    core::Core& core_;
    uint64_t tab_ = 0;
    uint32_t mode_ = 0;
    float width_ = 360.0f;  // what the person chose (previewPaneWidth)
    float limit_ = 1e9f;    // the most the panes beside it leave, as last laid out
    float split_ = 0.5f;    // the preview's share of the height with the metadata under it (sidePaneSplit)
    ui::Widget* grip_ = nullptr;
    ui::Widget* divider_ = nullptr;
    PreviewPane* preview_ = nullptr;
    MetadataPane* metadata_ = nullptr;
};

}  // namespace bb::views
