//! Bar Builder: 将 BarSeries 组装为 lievisual `SceneNode`

use lievisual::{
    Color,
    kurbo::Point,
    scene::{Element, SceneNode},
    text::{RichSpan, TextAlign, TextBaseline, TextStyle},
};

use crate::{
    error::Result,
    pipeline::{
        builder::{SeriesBuilder, Z_SERIES_FILL, Z_SERIES_LABEL, fill_style, render_mark_lines},
        typed_series::{BarSeries, RenderContext, SeriesLabelPosition},
    },
};

/// 柱外标签与柱体值端的间距（px）
const LABEL_OUTSIDE_GAP: f64 = 5.0;
/// 柱内标签与柱体值端的内边距（px）
const LABEL_INSIDE_PADDING: f64 = 5.0;

pub struct BarBuilder;

impl SeriesBuilder<BarSeries> for BarBuilder {
    fn build(series: &BarSeries, ctx: &RenderContext) -> Result<Vec<SceneNode>> {
        let mut elements = Vec::with_capacity(series.bars.len());

        for bar in &series.bars {
            // `showBackground`：先铺值轴全幅背景柱（在柱体之下）
            if let (Some(bg), Some(color)) = (bar.background, series.background_color) {
                elements.push(crate::pipeline::builder::rect(
                    bg,
                    fill_style(color),
                    Z_SERIES_FILL - 1,
                ));
            }
            elements.push(crate::pipeline::builder::rounded_rect(
                bar.rect,
                series.border_radius,
                fill_style(series.color),
                Z_SERIES_FILL,
            ));

            // 值标签
            if let Some(ref label_cfg) = series.label
                && label_cfg.show
            {
                let text = crate::pipeline::template::render_template(
                    label_cfg.formatter.as_deref(),
                    &crate::pipeline::template::TemplateContext {
                        series_name: Some(&series.name),
                        name: Some(&bar.category),
                        value: Some(bar.value),
                        percent: None,
                    },
                    &format_value(bar.value),
                );
                let is_horizontal = series.is_horizontal;
                // 负值柱的“值端”在左/下（rect.x0/y1），正值柱在右/上（rect.x1/y0）
                let negative = bar.value < 0.0;

                // Top = 值端外侧（柱外），Inside = 值端内侧（柱内），
                // Bottom/Left/Right = 柱体绝对方位（下方/左侧/右侧，与数值正负无关）
                // 柱内放不下时（值方向尺寸不足）自动回退到外侧，避免文字溢出柱体
                let value_extent = if is_horizontal {
                    bar.rect.width()
                } else {
                    bar.rect.height()
                };
                let inside = label_cfg.position == SeriesLabelPosition::Inside
                    && value_extent >= label_cfg.font_size + LABEL_INSIDE_PADDING * 2.0;

                let (x, y, ha, va) = if label_cfg.position == SeriesLabelPosition::Right {
                    // 绝对右侧：与数值正负无关，恒贴柱体右边缘外侧
                    let cy = bar.rect.y0 + bar.rect.height() / 2.0;
                    (
                        bar.rect.x1 + LABEL_OUTSIDE_GAP,
                        cy,
                        TextAlign::Left,
                        TextBaseline::Middle,
                    )
                } else if label_cfg.position == SeriesLabelPosition::Left {
                    // 绝对左侧：与数值正负无关，恒贴柱体左边缘外侧
                    let cy = bar.rect.y0 + bar.rect.height() / 2.0;
                    (
                        bar.rect.x0 - LABEL_OUTSIDE_GAP,
                        cy,
                        TextAlign::Right,
                        TextBaseline::Middle,
                    )
                } else if label_cfg.position == SeriesLabelPosition::Bottom {
                    // 绝对下方：与数值正负无关，恒贴柱体下边缘外侧
                    let cx = bar.rect.x0 + bar.rect.width() / 2.0;
                    (
                        cx,
                        bar.rect.y1 + LABEL_OUTSIDE_GAP,
                        TextAlign::Center,
                        TextBaseline::Top,
                    )
                } else if is_horizontal {
                    // 横向条形图：值端在右（正值）/ 左（负值）。
                    // 注意 `position:"right"/"left"` 已在上面按绝对侧处理，
                    // 此分支只服务值端相对语义（Top/Bottom/Inside）。
                    let cy = bar.rect.y0 + bar.rect.height() / 2.0;
                    match (inside, negative) {
                        // 柱内：贴值端内侧
                        (true, false) => (
                            bar.rect.x1 - LABEL_INSIDE_PADDING,
                            cy,
                            TextAlign::Right,
                            TextBaseline::Middle,
                        ),
                        (true, true) => (
                            bar.rect.x0 + LABEL_INSIDE_PADDING,
                            cy,
                            TextAlign::Left,
                            TextBaseline::Middle,
                        ),
                        // 柱外：贴值端外侧
                        (false, false) => (
                            bar.rect.x1 + LABEL_OUTSIDE_GAP,
                            cy,
                            TextAlign::Left,
                            TextBaseline::Middle,
                        ),
                        (false, true) => (
                            bar.rect.x0 - LABEL_OUTSIDE_GAP,
                            cy,
                            TextAlign::Right,
                            TextBaseline::Middle,
                        ),
                    }
                } else {
                    // 纵向柱状图：值端在上（正值）/ 下（负值）
                    let cx = bar.rect.x0 + bar.rect.width() / 2.0;
                    match (inside, negative) {
                        // 柱内：贴值端内侧
                        (true, false) => (
                            cx,
                            bar.rect.y0 + LABEL_INSIDE_PADDING,
                            TextAlign::Center,
                            TextBaseline::Top,
                        ),
                        (true, true) => (
                            cx,
                            bar.rect.y1 - LABEL_INSIDE_PADDING,
                            TextAlign::Center,
                            TextBaseline::Bottom,
                        ),
                        // 柱外：贴值端外侧
                        (false, false) => (
                            cx,
                            bar.rect.y0 - LABEL_OUTSIDE_GAP,
                            TextAlign::Center,
                            TextBaseline::Bottom,
                        ),
                        (false, true) => (
                            cx,
                            bar.rect.y1 + LABEL_OUTSIDE_GAP,
                            TextAlign::Center,
                            TextBaseline::Top,
                        ),
                    }
                };

                // 颜色优先取用户配置；否则柱内用白字、柱外跟随系列色（对齐 ECharts 默认观感）
                let label_color = label_cfg.color.unwrap_or(if inside {
                    Color::rgb(255, 255, 255)
                } else {
                    series.color
                });

                let mut style = TextStyle::new(label_color, label_cfg.font_size, "sans-serif");
                style.align = ha;
                style.baseline = va;
                elements.push(
                    SceneNode::new(Element::Text {
                        spans: vec![RichSpan::new(text, style.clone())],
                        position: Point::new(x, y),
                        style,
                        layout: None,
                    })
                    .with_z(Z_SERIES_LABEL),
                );
            }
        }

        // 标注线（markLine）与标注点（markPoint）
        render_mark_lines(&mut elements, &series.mark_lines, ctx.bounds);
        crate::pipeline::builder::render_mark_points(&mut elements, &series.mark_points);

        Ok(elements)
    }
}

fn format_value(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    }
}
