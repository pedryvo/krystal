use theme_engine::{RenderContext, RenderRect, ScaledMetrics, SemanticWidget, ThemeManifest};

use crate::widget::{SemanticIconSize, SemanticSpacing, WidgetNode};

/// Visual kind of a translated plugin widget node.
#[derive(Debug, Clone, PartialEq)]
pub enum BridgedWidgetKind {
    /// Theme-engine semantic widget ready for `ThemeRenderer::render_widget`.
    Semantic(SemanticWidget),
    /// Named SVG icon to be rasterized via `theme_engine::IconCache` at `size_px`.
    Icon { name: String, size_px: u32 },
}

/// Positioned, theme-resolved UI node produced by [`WidgetBridge`].
#[derive(Debug, Clone, PartialEq)]
pub struct BridgedWidget {
    pub bounds: RenderRect,
    pub kind: BridgedWidgetKind,
    pub action_id: Option<String>,
    pub tooltip: Option<String>,
    pub enabled: bool,
    pub primary: bool,
    pub monospace: bool,
}

/// Translates theme-agnostic [`WidgetNode`] trees into [`SemanticWidget`] / [`RenderRect`]
/// layout nodes using [`ThemeManifest`] and [`RenderContext`] (zero hardcoded colors or fonts).
#[derive(Debug, Clone)]
pub struct WidgetBridge {
    manifest: ThemeManifest,
    ctx: RenderContext,
    metrics: ScaledMetrics,
}

impl WidgetBridge {
    /// Creates a new [`WidgetBridge`] computing physical pixel metrics from `manifest` and `ctx`.
    pub fn new(manifest: &ThemeManifest, ctx: RenderContext) -> Self {
        let metrics = ScaledMetrics::from_manifest(manifest, &ctx);
        Self {
            manifest: manifest.clone(),
            ctx,
            metrics,
        }
    }

    /// Returns the active [`ThemeManifest`].
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns the [`RenderContext`] used for physical pixel scaling.
    pub fn context(&self) -> RenderContext {
        self.ctx
    }

    /// Returns the precomputed [`ScaledMetrics`] for the active theme and scale factor.
    pub fn metrics(&self) -> &ScaledMetrics {
        &self.metrics
    }

    /// Resolves a [`SemanticSpacing`] tier into physical pixels from `ThemeManifest::metrics.padding`.
    pub fn spacing_px(&self, spacing: SemanticSpacing) -> u32 {
        let factor = match spacing {
            SemanticSpacing::None => 0.0,
            SemanticSpacing::Compact => 0.5,
            SemanticSpacing::Normal => 1.0,
            SemanticSpacing::Relaxed => 1.5,
        };
        (self.metrics.padding * factor).round().max(0.0) as u32
    }

    /// Resolves a [`SemanticIconSize`] tier into physical pixels from `ThemeManifest::metrics.icon_sizes`.
    pub fn icon_size_px(&self, size: SemanticIconSize) -> u32 {
        let px = match size {
            SemanticIconSize::Small => self.metrics.icon_small,
            SemanticIconSize::Medium => self.metrics.icon_medium,
            SemanticIconSize::Large => self.metrics.icon_large,
        };
        px.round().max(1.0) as u32
    }

    /// Translates a [`WidgetNode`] tree into positioned [`BridgedWidget`] nodes within `bounds`.
    pub fn layout(&self, root: &WidgetNode, bounds: RenderRect) -> Vec<BridgedWidget> {
        let mut out = Vec::new();
        self.layout_node(root, bounds, None, &mut out);
        out
    }

    /// Convenience helper returning only `(SemanticWidget, RenderRect)` pairs for `ThemeRenderer::render_widget`.
    pub fn to_semantic_widgets(
        &self,
        root: &WidgetNode,
        bounds: RenderRect,
    ) -> Vec<(SemanticWidget, RenderRect)> {
        self.layout(root, bounds)
            .into_iter()
            .filter_map(|node| match node.kind {
                BridgedWidgetKind::Semantic(widget) => Some((widget, node.bounds)),
                BridgedWidgetKind::Icon { .. } => None,
            })
            .collect()
    }

    fn intrinsic_height(&self, node: &WidgetNode) -> u32 {
        let line_h = (self.metrics.base_font_px + self.metrics.padding)
            .round()
            .max(1.0) as u32;
        let pad = self.metrics.padding.round().max(1.0) as u32;
        match node {
            WidgetNode::Label { .. } => line_h,
            WidgetNode::Button { .. } => line_h.saturating_add(pad),
            WidgetNode::ProgressBar { .. } => line_h,
            WidgetNode::Icon { size, .. } => self.icon_size_px(*size),
            WidgetNode::Tooltip { child, .. } => self.intrinsic_height(child),
            WidgetNode::Row { children, .. } => children
                .iter()
                .map(|c| self.intrinsic_height(c))
                .max()
                .unwrap_or(line_h),
            WidgetNode::Column {
                spacing, children, ..
            } => {
                if children.is_empty() {
                    return 0;
                }
                let gap = self.spacing_px(*spacing);
                let gaps = gap.saturating_mul(children.len().saturating_sub(1) as u32);
                let sum: u32 = children.iter().map(|c| self.intrinsic_height(c)).sum();
                sum.saturating_add(gaps)
            }
            WidgetNode::Spacer { .. } => 0,
        }
    }

    fn layout_node(
        &self,
        node: &WidgetNode,
        bounds: RenderRect,
        tooltip: Option<&str>,
        out: &mut Vec<BridgedWidget>,
    ) {
        if bounds.width == 0 || bounds.height == 0 {
            return;
        }

        match node {
            WidgetNode::Label {
                text,
                muted,
                monospace,
            } => {
                out.push(BridgedWidget {
                    bounds,
                    kind: BridgedWidgetKind::Semantic(SemanticWidget::Label {
                        text: text.clone(),
                        muted: *muted,
                    }),
                    action_id: None,
                    tooltip: tooltip.map(ToOwned::to_owned),
                    enabled: true,
                    primary: false,
                    monospace: *monospace,
                });
            }
            WidgetNode::Button {
                id,
                label,
                enabled,
                primary,
            } => {
                out.push(BridgedWidget {
                    bounds,
                    kind: BridgedWidgetKind::Semantic(SemanticWidget::Button {
                        label: label.clone(),
                        pressed: false,
                        hovered: false,
                        focused: false,
                    }),
                    action_id: Some(id.clone()),
                    tooltip: tooltip.map(ToOwned::to_owned),
                    enabled: *enabled,
                    primary: *primary,
                    monospace: false,
                });
            }
            WidgetNode::ProgressBar { value, label: _ } => {
                let clamped = if value.is_finite() {
                    value.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                out.push(BridgedWidget {
                    bounds,
                    kind: BridgedWidgetKind::Semantic(SemanticWidget::ProgressBar {
                        progress: clamped,
                    }),
                    action_id: None,
                    tooltip: tooltip.map(ToOwned::to_owned),
                    enabled: true,
                    primary: false,
                    monospace: false,
                });
            }
            WidgetNode::Icon { name, size } => {
                let size_px = self.icon_size_px(*size);
                let w = size_px.min(bounds.width);
                let h = size_px.min(bounds.height);
                let x = bounds.x + ((bounds.width - w) / 2) as i32;
                let y = bounds.y + ((bounds.height - h) / 2) as i32;
                out.push(BridgedWidget {
                    bounds: RenderRect {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                    kind: BridgedWidgetKind::Icon {
                        name: name.clone(),
                        size_px,
                    },
                    action_id: None,
                    tooltip: tooltip.map(ToOwned::to_owned),
                    enabled: true,
                    primary: false,
                    monospace: false,
                });
            }
            WidgetNode::Tooltip { text, child } => {
                self.layout_node(child, bounds, Some(text.as_str()), out);
            }
            WidgetNode::Spacer { .. } => {}
            WidgetNode::Row { spacing, children } => {
                self.layout_row(bounds, *spacing, children, tooltip, out);
            }
            WidgetNode::Column { spacing, children } => {
                self.layout_column(bounds, *spacing, children, tooltip, out);
            }
        }
    }

    fn layout_row(
        &self,
        bounds: RenderRect,
        spacing: SemanticSpacing,
        children: &[WidgetNode],
        tooltip: Option<&str>,
        out: &mut Vec<BridgedWidget>,
    ) {
        if children.is_empty() {
            return;
        }

        let gap = self.spacing_px(spacing);
        let total_gaps = gap.saturating_mul(children.len().saturating_sub(1) as u32);
        let avail_w = bounds.width.saturating_sub(total_gaps);

        let mut fixed_w = 0u32;
        let mut flex_total = 0u32;
        let mut unsized_count = 0u32;

        for child in children {
            match child {
                WidgetNode::Spacer { flex } => {
                    flex_total = flex_total.saturating_add(u32::from((*flex).max(1)));
                }
                WidgetNode::Icon { size, .. } => {
                    fixed_w = fixed_w.saturating_add(self.icon_size_px(*size));
                }
                _ => {
                    unsized_count += 1;
                }
            }
        }

        let remaining_after_icons = avail_w.saturating_sub(fixed_w);
        let (unsized_each, spacer_pool) = if flex_total > 0 && unsized_count > 0 {
            // Give unsized widgets half of remaining space (or proportional) and spacers the rest.
            let widget_share = remaining_after_icons / (unsized_count + 1);
            let used_by_widgets = widget_share.saturating_mul(unsized_count);
            (
                widget_share,
                remaining_after_icons.saturating_sub(used_by_widgets),
            )
        } else if let Some(each) = remaining_after_icons.checked_div(unsized_count) {
            (each, 0)
        } else {
            (0, remaining_after_icons)
        };

        let mut cursor_x = bounds.x;
        for (idx, child) in children.iter().enumerate() {
            let child_w = match child {
                WidgetNode::Spacer { flex } => spacer_pool
                    .saturating_mul(u32::from((*flex).max(1)))
                    .checked_div(flex_total)
                    .unwrap_or(0),
                WidgetNode::Icon { size, .. } => self.icon_size_px(*size).min(avail_w),
                _ => unsized_each,
            };

            let child_bounds = RenderRect {
                x: cursor_x,
                y: bounds.y,
                width: child_w,
                height: bounds.height,
            };
            self.layout_node(child, child_bounds, tooltip, out);

            cursor_x = cursor_x.saturating_add(child_w as i32);
            if idx + 1 < children.len() {
                cursor_x = cursor_x.saturating_add(gap as i32);
            }
        }
    }

    fn layout_column(
        &self,
        bounds: RenderRect,
        spacing: SemanticSpacing,
        children: &[WidgetNode],
        tooltip: Option<&str>,
        out: &mut Vec<BridgedWidget>,
    ) {
        if children.is_empty() {
            return;
        }

        let gap = self.spacing_px(spacing);
        let total_gaps = gap.saturating_mul(children.len().saturating_sub(1) as u32);
        let avail_h = bounds.height.saturating_sub(total_gaps);

        let mut fixed_h = 0u32;
        let mut flex_total = 0u32;
        for child in children {
            if let WidgetNode::Spacer { flex } = child {
                flex_total = flex_total.saturating_add(u32::from((*flex).max(1)));
            } else {
                fixed_h = fixed_h.saturating_add(self.intrinsic_height(child));
            }
        }

        let remaining_h = avail_h.saturating_sub(fixed_h);
        let mut cursor_y = bounds.y;

        for (idx, child) in children.iter().enumerate() {
            let child_h = if let WidgetNode::Spacer { flex } = child {
                remaining_h
                    .saturating_mul(u32::from((*flex).max(1)))
                    .checked_div(flex_total)
                    .unwrap_or(0)
            } else {
                let ih = self.intrinsic_height(child);
                if fixed_h > avail_h && fixed_h > 0 {
                    (ih.saturating_mul(avail_h)) / fixed_h
                } else {
                    ih
                }
            };

            let child_bounds = RenderRect {
                x: bounds.x,
                y: cursor_y,
                width: bounds.width,
                height: child_h,
            };
            self.layout_node(child, child_bounds, tooltip, out);

            cursor_y = cursor_y.saturating_add(child_h as i32);
            if idx + 1 < children.len() {
                cursor_y = cursor_y.saturating_add(gap as i32);
            }
        }
    }
}
