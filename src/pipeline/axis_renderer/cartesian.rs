//! 笛卡尔坐标轴渲染器
//!
//! 处理 X/Y 轴线和网格线的生成。内部根据轴类型（Value / Category）分支
//! 处理不同的刻度计算和标签生成策略。

use lievisual::{
    Color,
    kurbo::{Point, Rect},
    scene::{Element, SceneNode, Stroke},
    text::{RichSpan, TextAlign, measure_text},
};

use super::axis_ticks_with_count;
use crate::pipeline::{
    axis_label::{
        format_label, label_style, resolve_axis_label_font_size, resolve_x_label_layout,
        resolve_y_label_layout, rotated_bounds,
    },
    builder::{Z_AXIS, Z_GRID, Z_LABEL, text_el},
    collision::{LabelBox, hide_overlapping},
    types::{
        AxisPosition, AxisSpec, AxisType, ColorContext, ResolvedAxisRanges, SubplotSpec,
        TextMeasurer,
    },
};

/// 解析 `axisLabel.interval`（ECharts 语义：**跳过的标签数**）为抽稀步长。
///
/// ECharts 文档：`interval = 0` 表示全部显示；`interval = n` 表示"隔 n 个标签显示
/// 一个"，即步长 = `n + 1`（`i % (interval + 1) === 0`）。负值 / `"auto"` 视为未指定。
fn explicit_label_step(interval: Option<f64>) -> Option<usize> {
    interval.filter(|v| *v >= 0.0).map(|v| v as usize + 1)
}

/// 选出要渲染的轴标签下标：均匀抽稀 + 首尾标签策略。
///
/// - `step`：均匀抽稀步长（1 = 全部）；
/// - `show_min` / `show_max`：`None` = 自动（首标签总显示；`auto_tail` 时尾标签与
///   上一个候选间距 ≥ `end_projected` 才补上），`Some(false)` = 不显示，
///   `Some(true)` = 强制显示；
/// - `slot_span`：相邻下标在主轴上的像素间距（用于自动补尾标签的间距判断）；
/// - `auto_tail`：`step` 是否为自动推导。显式 `interval` 时按 ECharts 语义**严格**
///   抽稀，不再额外补尾标签（首尾对齐交给 `showMinLabel` / `showMaxLabel`）。
#[allow(clippy::too_many_arguments)]
fn select_axis_label_indices(
    n: usize,
    step: usize,
    show_min: Option<bool>,
    show_max: Option<bool>,
    slot_span: f64,
    end_projected: f64,
    auto_tail: bool,
) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let mut cands: Vec<usize> = (0..n).step_by(step.max(1)).collect();
    match show_min {
        Some(false) => cands.retain(|&i| i != 0),
        Some(true) if cands.first() != Some(&0) => cands.insert(0, 0),
        _ => {}
    }
    let last = n - 1;
    match show_max {
        Some(false) => cands.retain(|&i| i != last),
        Some(true) if cands.last() != Some(&last) => cands.push(last),
        // 自动：仅在自动步长下、且间距足够时补尾标签（"首尾可见"的历史行为）
        _ if auto_tail => {
            if cands.last() != Some(&last)
                && let Some(&prev) = cands.last()
                && (last - prev) as f64 * slot_span >= end_projected
            {
                cands.push(last);
            }
        }
        _ => {}
    }
    cands
}

/// X 轴标签几何：返回 `(文本块原点, 绘制旋转角, 包围盒)`。
///
/// - 未旋转（0°）：文本块顶部居中对齐锚点（水平居中于数据点）；
/// - 旋转时：文本块开头（左上角）对准锚点，围绕该点旋转；顶部轴用负角使文本向右上延伸。
fn x_label_geom(
    text: &str,
    anchor: Point,
    rotation: f64,
    downward: bool,
    colors: &ColorContext,
    measurer: &mut TextMeasurer,
    font_size: f64,
) -> (Point, f64, LabelBox) {
    let (w, h) = measurer.measure(text, &label_style(colors, font_size));
    if rotation == 0.0 {
        let x = anchor.x - w / 2.0;
        (
            Point::new(x, anchor.y),
            0.0,
            LabelBox::new(x, anchor.y, w, h),
        )
    } else {
        let draw_rotation = if downward { rotation } else { -rotation };
        (
            Point::new(anchor.x, anchor.y),
            draw_rotation,
            LabelBox {
                x: anchor.x,
                y: anchor.y,
                w,
                h,
                rotation: draw_rotation,
            },
        )
    }
}

/// 渲染一条 X 轴的刻度标签（Category / Value / Time / Log 共用）。
///
/// 顺序：`interval` 抽稀 → `showMinLabel` / `showMaxLabel` → 可选的重叠隐藏
/// (`hideOverlap`) → 输出。`anchor_of(i)` 返回第 `i` 个标签的基准锚点；
/// `row_count > 1` 时按 `i % row_count` 沿 y 方向错行，偏移 `row_step`。
#[allow(clippy::too_many_arguments)]
fn render_x_tick_labels(
    elements: &mut Vec<SceneNode>,
    labels: &[String],
    explicit_step: Option<usize>,
    auto_step: usize,
    rotation: f64,
    downward: bool,
    anchor_of: &dyn Fn(usize) -> Point,
    slot_w: f64,
    row_count: usize,
    row_step: f64,
    axis_cfg: &AxisSpec,
    colors: &ColorContext,
    measurer: &mut TextMeasurer,
) {
    let n = labels.len();
    if n == 0 {
        return;
    }
    let step = explicit_step.unwrap_or(auto_step);
    let font_size = resolve_axis_label_font_size(axis_cfg, colors);
    let (w_end, h_end) = measurer.measure(&labels[n - 1], &label_style(colors, font_size));
    let (end_projected, _) = rotated_bounds(w_end, h_end, rotation);
    let cands = select_axis_label_indices(
        n,
        step,
        axis_cfg.decor.label_show_min,
        axis_cfg.decor.label_show_max,
        slot_w,
        end_projected,
        explicit_step.is_none(),
    );
    if cands.is_empty() {
        return;
    }

    let geoms: Vec<(Point, f64, LabelBox)> = cands
        .iter()
        .map(|&i| {
            let base = anchor_of(i);
            let row_offset = if row_count > 1 {
                // 错行方向必须与标签伸展方向一致：底部轴向下（+y）错行，
                // 顶部轴向上（−y）错行，否则第 2 行会压进绘图区。
                let dir = if downward { 1.0 } else { -1.0 };
                (i % row_count) as f64 * row_step * dir
            } else {
                0.0
            };
            x_label_geom(
                &labels[i],
                Point::new(base.x, base.y + row_offset),
                rotation,
                downward,
                colors,
                measurer,
                font_size,
            )
        })
        .collect();

    let keep = if axis_cfg.decor.label_hide_overlap {
        let boxes: Vec<LabelBox> = geoms.iter().map(|g| g.2).collect();
        let forced: Vec<bool> = cands
            .iter()
            .map(|&i| {
                (i == 0 && axis_cfg.decor.label_show_min == Some(true))
                    || (i == n - 1 && axis_cfg.decor.label_show_max == Some(true))
            })
            .collect();
        hide_overlapping(&boxes, &forced)
    } else {
        vec![true; geoms.len()]
    };

    for (k, &i) in cands.iter().enumerate() {
        if !keep[k] {
            continue;
        }
        let (pos, rot, _) = geoms[k];
        let mut s = label_style(colors, font_size);
        s.rotation = rot;
        elements.push(text_el(labels[i].clone(), pos, s, Z_LABEL));
    }
}

/// Y 轴刻度标签几何（垂直墨迹盒中心对齐 + 贴轴侧后端锚定）。
///
/// 返回 `(文本块原点, 样式, 布局, 包围盒)`，供渲染与重叠隐藏共用（只测量一次）。
///
/// - **垂直**：字体级视觉盒（`TextLayout::cap_bounds`，`baseline − cap_height → baseline`，
///   相对块左上角）的中心精确落在刻度 y。此前未旋转分支用 `TextBaseline::Middle`
///   （后端实现为行盒启发式 `alphabetic_baseline − em_height_ascent×0.5`），
///   旋转分支用行盒旋转 AABB 近似——对齐的都是**行盒**而非墨迹：行盒含
///   ascent/descent 设计边距，且墨迹随内容（数字、逗号/括号下探、负号、CJK）
///   变化，产生 1~2px 的内容相关偏差（表现为"标签看着稍偏下"）。与图例文本
///   对 symbol 的对齐方式（`decorator/legend.rs`）同源。
/// - **水平（贴轴侧）**：交给后端自身的 advance 盒锚定——左轴
///   `align=Right`（SVG `text-anchor=end`）、右轴 `align=Left`（start），
///   文字贴轴侧的边缘由渲染器钉在锚点 x 上，间隙 = 锚点预留（8px）− 刻度
///   长度（5px）− side bearing ≈ 3px，与历史行为一致。
///
///   历史坑：曾改为"墨迹盒贴轴侧边缘对齐锚点"（`align=Left` + parley 墨迹
///   宽反推 position.x），PNG 后端（用 parley 直接画 glyph）是精确的，但
///   SVG 后端的 `<text>` 由**浏览器排版**——浏览器解析 `sans-serif` 得到的
///   字体 advance 与 parley 嵌入字体不一致，文字实际画得比 parley 墨迹宽，
///   右缘向右越过预留间隙、与刻度重叠（"标签和 tick 连在一起"）。
///   advance 盒锚定对字体差异免疫（两端文字同时向画布外侧伸缩）。
///
/// 旋转（含 0°）统一处理：`baseline = Top`（锚点 = 块左上角）时，两个后端
/// 均以 `position` 为旋转中心、把 advance 盒按 align 平移后旋转，墨迹中心
/// 最终位置 = `position + R(θ)·(icx + dx_align, icy)`，反解 y：
/// `position.y = tick_y − [R(θ)·(icx + dx_align, icy)]_y`；x 直接用锚点
/// （贴轴侧由 align/advance 锚定，无需墨迹反推）。
fn y_label_geom(
    text: &str,
    anchor: Point,
    rotation: f64,
    colors: &ColorContext,
    is_right: bool,
    font_size: f64,
) -> (
    Point,
    lievisual::text::TextStyle,
    std::sync::Arc<lievisual::text::TextLayout>,
    LabelBox,
) {
    let mut style = label_style(colors, font_size); // Left/Top 语义：位置即预计算的块左上角
    // 贴轴侧锚定：左轴文字向左伸展（advance 右缘 = 锚点），右轴相反
    style.align = if is_right {
        TextAlign::Left
    } else {
        TextAlign::Right
    };
    style.rotation = rotation; // 旋转仅作用于渲染变换，不影响 layout 测量
    let layout = measure_text(
        &[RichSpan::new(text.to_string(), style.clone())],
        style.max_width,
    )
    .layout;
    let cb = layout.cap_bounds();
    let icx = (cb.min_x() + cb.max_x()) / 2.0;
    let icy = (cb.min_y() + cb.max_y()) / 2.0;

    // 后端语义：块原点 = position，advance 盒按 align 平移 dx（Right →
    // −width，Left → 0），再绕 position 旋转 θ。
    let dx = if is_right { 0.0 } else { -layout.width };
    let (sn, cs) = rotation.sin_cos();
    // 墨迹中心相对锚点的最终 y 偏移：[R(θ)·(icx + dx, icy)]_y
    let py = anchor.y - ((icx + dx) * sn + icy * cs);

    // 包围盒按 advance 盒（align 平移后）取值，用于重叠隐藏
    let box_x = if is_right {
        anchor.x
    } else {
        anchor.x - layout.width
    };
    let bbox = LabelBox {
        x: box_x,
        y: py,
        w: layout.width,
        h: layout.height,
        rotation,
    };
    (Point::new(anchor.x, py), style, layout, bbox)
}

/// 渲染一条 Y 轴的刻度标签（Category / Value / Time / Log 共用）。
///
/// 同 [`render_x_tick_labels`]：`interval` 抽稀 → 首尾标签策略 → 可选重叠隐藏。
/// `anchor_y_of(i)` 返回第 `i` 个标签的刻度 y（像素）。
#[allow(clippy::too_many_arguments)]
fn render_y_tick_labels(
    elements: &mut Vec<SceneNode>,
    labels: &[String],
    explicit_step: Option<usize>,
    auto_step: usize,
    rotation: f64,
    anchor_y_of: &dyn Fn(usize) -> f64,
    x: f64,
    slot_h: f64,
    axis_cfg: &AxisSpec,
    colors: &ColorContext,
    is_right: bool,
    measurer: &mut TextMeasurer,
) {
    let n = labels.len();
    if n == 0 {
        return;
    }
    let step = explicit_step.unwrap_or(auto_step);
    let font_size = resolve_axis_label_font_size(axis_cfg, colors);
    let style = label_style(colors, font_size);
    let (w_end, h_end) = measurer.measure(&labels[n - 1], &style);
    let (_, end_projected) = rotated_bounds(w_end, h_end, rotation);
    let cands = select_axis_label_indices(
        n,
        step,
        axis_cfg.decor.label_show_min,
        axis_cfg.decor.label_show_max,
        slot_h,
        end_projected,
        explicit_step.is_none(),
    );
    if cands.is_empty() {
        return;
    }

    // 先算几何（含包围盒），再决定哪些因重叠被隐藏
    let geoms: Vec<(
        Point,
        lievisual::text::TextStyle,
        std::sync::Arc<lievisual::text::TextLayout>,
        LabelBox,
    )> = cands
        .iter()
        .map(|&i| {
            y_label_geom(
                &labels[i],
                Point::new(x, anchor_y_of(i)),
                rotation,
                colors,
                is_right,
                font_size,
            )
        })
        .collect();

    let keep = if axis_cfg.decor.label_hide_overlap {
        let boxes: Vec<LabelBox> = geoms.iter().map(|g| g.3).collect();
        let forced: Vec<bool> = cands
            .iter()
            .map(|&i| {
                (i == 0 && axis_cfg.decor.label_show_min == Some(true))
                    || (i == n - 1 && axis_cfg.decor.label_show_max == Some(true))
            })
            .collect();
        hide_overlapping(&boxes, &forced)
    } else {
        vec![true; geoms.len()]
    };

    for (k, &i) in cands.iter().enumerate() {
        if !keep[k] {
            continue;
        }
        let (pos, style, layout, _) = &geoms[k];
        elements.push(
            SceneNode::new(Element::Text {
                spans: vec![RichSpan::new(labels[i].clone(), style.clone())],
                position: *pos,
                style: style.clone(),
                layout: Some(layout.clone()),
            })
            .with_z(Z_LABEL),
        );
    }
}

/// 笛卡尔坐标轴渲染器
///
/// 用于折线、柱状、散点等标准 X/Y 坐标轴图表的轴线和网格线渲染。
pub struct CartesianAxisRenderer;

impl CartesianAxisRenderer {
    /// 为指定 subplot 生成 X/Y 轴线和网格线
    pub fn render(
        subplot: &SubplotSpec,
        x_axes: &[AxisSpec],
        y_axes: &[AxisSpec],
        axis_ranges: &ResolvedAxisRanges,
        colors: &ColorContext,
        text_measurer: &mut TextMeasurer,
    ) -> Vec<SceneNode> {
        let mut elements = Vec::new();
        let bounds = subplot.bounds;

        // ── X 轴线 ──
        for &x_axis_idx in &subplot.x_axis_indices {
            if let Some(axis_cfg) = x_axes.get(x_axis_idx) {
                let x_range = axis_ranges.get_x_range(x_axis_idx);
                let (x_min, x_max) = x_range.map(|r| (r.min, r.max)).unwrap_or((0.0, 1.0));

                // 轴线：顶部 X 轴画在绘图区上边缘，其余画在下边缘
                let axis_y = if axis_cfg.position == AxisPosition::Top {
                    bounds.y0
                } else {
                    bounds.y1
                };
                if axis_cfg.decor.line_show {
                    Self::draw_axis_line(
                        &mut elements,
                        Point::new(bounds.x0, axis_y),
                        Point::new(bounds.x1, axis_y),
                        axis_cfg.decor.line_color.unwrap_or(colors.axis_line_color),
                        axis_cfg.decor.line_width,
                    );
                }

                // X 轴刻度短线（ECharts 默认 axisTick.show = true）
                Self::draw_x_ticks(&mut elements, bounds, axis_cfg, x_min, x_max, colors);

                // X 轴网格线 (垂直方向) + splitArea 色带
                Self::draw_x_grid_lines(&mut elements, bounds, axis_cfg, x_min, x_max, colors);

                // X 轴刻度标签
                Self::draw_x_tick_labels(
                    &mut elements,
                    bounds,
                    axis_cfg,
                    x_min,
                    x_max,
                    colors,
                    text_measurer,
                );
            }
        }

        // ── Y 轴线 ──
        for &y_axis_idx in &subplot.y_axis_indices {
            if let Some(axis_cfg) = y_axes.get(y_axis_idx) {
                let y_range = axis_ranges.get_y_range(y_axis_idx);
                let (y_min, y_max) = y_range.map(|r| (r.min, r.max)).unwrap_or((0.0, 100.0));

                let is_right = y_range
                    .map(|r| r.position == AxisPosition::Right)
                    .unwrap_or(false);
                let axis_x = if is_right { bounds.x1 } else { bounds.x0 };

                if axis_cfg.decor.line_show {
                    Self::draw_axis_line(
                        &mut elements,
                        Point::new(axis_x, bounds.y0),
                        Point::new(axis_x, bounds.y1),
                        axis_cfg.decor.line_color.unwrap_or(colors.axis_line_color),
                        axis_cfg.decor.line_width,
                    );
                }

                // Y 轴刻度短线（ECharts 默认 axisTick.show = true）
                Self::draw_y_ticks(
                    &mut elements,
                    bounds,
                    axis_cfg,
                    y_min,
                    y_max,
                    colors,
                    is_right,
                );

                if !is_right {
                    Self::draw_y_grid_lines(&mut elements, bounds, axis_cfg, y_min, y_max, colors);
                }

                Self::draw_y_tick_labels_side(
                    &mut elements,
                    bounds,
                    axis_cfg,
                    y_min,
                    y_max,
                    colors,
                    text_measurer,
                    is_right,
                );
            }
        }

        elements
    }

    fn draw_axis_line(
        elements: &mut Vec<SceneNode>,
        start: Point,
        end: Point,
        color: Color,
        width: f64,
    ) {
        elements.push(crate::pipeline::builder::line(
            start,
            end,
            Stroke::new(color, width),
            Z_AXIS,
        ));
    }

    /// `splitArea` 交替色带的默认两色（对齐 ECharts 默认观感）。
    const SPLIT_AREA_DEFAULT: [Color; 2] = [
        Color {
            r: 250,
            g: 250,
            b: 250,
            a: 77,
        },
        Color {
            r: 200,
            g: 200,
            b: 200,
            a: 77,
        },
    ];

    /// 沿轴绘制 `splitArea` 交替色带（填在相邻刻度之间，与 ECharts 一致）。
    ///
    /// `positions` 为像素坐标（升序或降序均可），`is_x` 决定色带方向。
    fn draw_split_area(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        positions: &[f64],
        is_x: bool,
    ) {
        if !axis_cfg.decor.split_area_show || positions.len() < 2 {
            return;
        }
        let palette = if axis_cfg.decor.split_area_colors.is_empty() {
            Self::SPLIT_AREA_DEFAULT.to_vec()
        } else {
            axis_cfg.decor.split_area_colors.clone()
        };
        for (i, w) in positions.windows(2).enumerate() {
            let (a, b) = (w[0].min(w[1]), w[0].max(w[1]));
            if b - a <= f64::EPSILON {
                continue;
            }
            let color = palette[i % palette.len()];
            let r = if is_x {
                Rect::new(a, bounds.y0, b, bounds.y1)
            } else {
                Rect::new(bounds.x0, a, bounds.x1, b)
            };
            elements.push(crate::pipeline::builder::rect(
                r,
                lievisual::scene::FillStrokeStyle {
                    blend: None,
                    fill: Some(lievisual::scene::Fill::Solid(color)),
                    stroke: None,
                },
                Z_GRID - 1,
            ));
        }
    }

    /// 分隔线描边（`splitLine.lineStyle` 优先，否则主题色 + 0.5px 实线）
    fn split_line_stroke(axis_cfg: &AxisSpec, colors: &ColorContext) -> Stroke {
        let mut stroke = Stroke::new(
            axis_cfg
                .decor
                .split_line_color
                .unwrap_or(colors.grid_line_color),
            0.5,
        );
        stroke.dash_array = axis_cfg.decor.split_line_dash.clone();
        stroke
    }

    /// 绘制 X 轴刻度短线：从轴线向外延伸 5px，与刻度标签位置对齐。
    fn draw_x_ticks(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        x_min: f64,
        x_max: f64,
        colors: &ColorContext,
    ) {
        if !axis_cfg.decor.tick_show {
            return;
        }
        let tick_len = axis_cfg.decor.tick_length.max(0.0);
        let axis_y = if axis_cfg.position == AxisPosition::Top {
            bounds.y0
        } else {
            bounds.y1
        };
        // 朝轴线外侧延伸：底部轴向下、顶部轴向上
        let (y1, y2) = if axis_cfg.position == AxisPosition::Top {
            (axis_y - tick_len, axis_y)
        } else {
            (axis_y, axis_y + tick_len)
        };
        let xs: Vec<f64> = if axis_cfg.axis_type == AxisType::Category {
            let n = axis_cfg.category_count();
            if n == 0 {
                return;
            }
            if axis_cfg.decor.align_with_label || !axis_cfg.boundary_gap {
                (0..n)
                    .map(|i| bounds.x0 + axis_cfg.category_norm(i) * bounds.width())
                    .collect()
            } else {
                // ECharts 默认：类目轴刻度对齐**带边界**（`alignWithLabel` 默认 false）
                (0..=n)
                    .map(|i| bounds.x0 + i as f64 / n as f64 * bounds.width())
                    .collect()
            }
        } else {
            let (positions, _) = axis_ticks_with_count(
                axis_cfg.axis_type,
                x_min,
                x_max,
                axis_cfg.split_number.unwrap_or(5),
            );
            if axis_cfg.inverse {
                positions
                    .iter()
                    .map(|&t| bounds.x1 - t * bounds.width())
                    .collect()
            } else {
                positions
                    .iter()
                    .map(|&t| bounds.x0 + t * bounds.width())
                    .collect()
            }
        };
        for x in xs {
            elements.push(crate::pipeline::builder::line(
                Point::new(x, y1),
                Point::new(x, y2),
                Stroke::new(colors.axis_line_color, 1.0),
                Z_AXIS,
            ));
        }
    }

    /// 绘制 Y 轴刻度短线：从轴线向外延伸 5px，与刻度标签位置对齐。
    fn draw_y_ticks(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        y_min: f64,
        y_max: f64,
        colors: &ColorContext,
        is_right: bool,
    ) {
        if !axis_cfg.decor.tick_show {
            return;
        }
        let tick_len = axis_cfg.decor.tick_length.max(0.0);
        let axis_x = if is_right { bounds.x1 } else { bounds.x0 };
        // 朝轴线外侧延伸：左轴向左、右轴向右
        let (x1, x2) = if is_right {
            (axis_x, axis_x + tick_len)
        } else {
            (axis_x - tick_len, axis_x)
        };
        let ys: Vec<f64> = if axis_cfg.axis_type == AxisType::Category {
            let n = axis_cfg.category_count();
            if n == 0 {
                return;
            }
            if axis_cfg.decor.align_with_label || !axis_cfg.boundary_gap {
                (0..n)
                    .map(|i| bounds.y1 - axis_cfg.category_norm(i) * bounds.height())
                    .collect()
            } else {
                (0..=n)
                    .map(|i| bounds.y1 - i as f64 / n as f64 * bounds.height())
                    .collect()
            }
        } else {
            let (positions, _) = axis_ticks_with_count(
                axis_cfg.axis_type,
                y_min,
                y_max,
                axis_cfg.split_number.unwrap_or(5),
            );
            if axis_cfg.inverse {
                // inverse：min 在顶部、max 在底部
                positions
                    .iter()
                    .map(|&t| bounds.y0 + t * bounds.height())
                    .collect()
            } else {
                positions
                    .iter()
                    .map(|&t| bounds.y0 + (1.0 - t) * bounds.height())
                    .collect()
            }
        };
        for y in ys {
            elements.push(crate::pipeline::builder::line(
                Point::new(x1, y),
                Point::new(x2, y),
                Stroke::new(colors.axis_line_color, 1.0),
                Z_AXIS,
            ));
        }
    }

    fn draw_x_grid_lines(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        x_min: f64,
        x_max: f64,
        colors: &ColorContext,
    ) {
        // 分隔线位置（X 轴）：类目轴用带边界、数值轴用刻度位置
        let xs: Vec<f64> = if axis_cfg.axis_type == AxisType::Category {
            let n = axis_cfg.category_count();
            if n == 0 {
                return;
            }
            // 留白：落在 n+1 条带边界上；无留白：与数据点对齐
            (0..if axis_cfg.boundary_gap { n + 1 } else { n })
                .map(|i| {
                    let t = if axis_cfg.boundary_gap {
                        i as f64 / n as f64
                    } else {
                        axis_cfg.category_norm(i)
                    };
                    bounds.x0 + t * bounds.width()
                })
                .collect()
        } else {
            // Value / Time / Log 轴：网格线位置与刻度位置一致
            let (positions, _labels) = axis_ticks_with_count(
                axis_cfg.axis_type,
                x_min,
                x_max,
                axis_cfg.split_number.unwrap_or(5),
            );
            positions
                .iter()
                .map(|&t| {
                    if axis_cfg.inverse {
                        bounds.x1 - t * bounds.width()
                    } else {
                        bounds.x0 + t * bounds.width()
                    }
                })
                .collect()
        };

        Self::draw_split_area(elements, bounds, axis_cfg, &xs, true);

        if !axis_cfg.decor.split_line_show {
            return;
        }
        let stroke = Self::split_line_stroke(axis_cfg, colors);
        for x in xs {
            elements.push(crate::pipeline::builder::line(
                Point::new(x, bounds.y0),
                Point::new(x, bounds.y1),
                stroke.clone(),
                Z_GRID,
            ));
        }
    }

    fn draw_y_grid_lines(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        y_min: f64,
        y_max: f64,
        colors: &ColorContext,
    ) {
        let (positions, _labels) = axis_ticks_with_count(
            axis_cfg.axis_type,
            y_min,
            y_max,
            axis_cfg.split_number.unwrap_or(5),
        );
        // Y 轴自下而上：t=(v-min)/(max-min)，像素 y = y0 + (1-t)*height
        // inverse：min 在顶部、max 在底部 → y = y0 + t*height
        let ys: Vec<f64> = positions
            .iter()
            .map(|&t| {
                if axis_cfg.inverse {
                    bounds.y0 + t * bounds.height()
                } else {
                    bounds.y0 + (1.0 - t) * bounds.height()
                }
            })
            .collect();

        Self::draw_split_area(elements, bounds, axis_cfg, &ys, false);

        if !axis_cfg.decor.split_line_show {
            return;
        }
        let stroke = Self::split_line_stroke(axis_cfg, colors);
        for y in ys {
            elements.push(crate::pipeline::builder::line(
                Point::new(bounds.x0, y),
                Point::new(bounds.x1, y),
                stroke.clone(),
                Z_GRID,
            ));
        }
    }

    fn draw_x_tick_labels(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        x_min: f64,
        x_max: f64,
        colors: &ColorContext,
        text_measurer: &mut TextMeasurer,
    ) {
        if !axis_cfg.label_show {
            return;
        }
        // Q2 字体解析：轴级 `axisLabel.fontSize` 显式 > 全局根 × 1.0 > 主题令牌
        let font_size = resolve_axis_label_font_size(axis_cfg, colors);
        // 顶部 X 轴的标签绘制在绘图区上方，其余绘制在下方
        let label_y = if axis_cfg.position == AxisPosition::Top {
            bounds.y0 - 14.0
        } else {
            bounds.y1 + 14.0
        };
        // 底部 X 轴标签向下延伸（顺时针旋转），顶部 X 轴标签向上延伸（逆时针）
        let downward = axis_cfg.position != AxisPosition::Top;
        if axis_cfg.axis_type == AxisType::Category {
            let n = axis_cfg.categories.len();
            if n == 0 {
                return;
            }
            let labels: Vec<String> = axis_cfg
                .categories
                .iter()
                .map(|l| format_label(l, &axis_cfg.label_formatter))
                .collect();
            // 每个类别占据一个槽位。Category 默认不做自动抽稀，优先 45° 错行保留全部标签；
            // 显式 `axisLabel.interval` 仍按 ECharts 语义覆盖。
            let slot_w = bounds.width() / n as f64;
            let layout =
                resolve_x_label_layout(&labels, slot_w, axis_cfg, text_measurer, colors, font_size);
            let rotation = layout.rotation;
            let auto_step = layout.auto_step;
            render_x_tick_labels(
                elements,
                &labels,
                explicit_label_step(axis_cfg.label_interval),
                auto_step,
                rotation,
                downward,
                &|i| {
                    Point::new(
                        bounds.x0 + axis_cfg.category_norm(i) * bounds.width(),
                        label_y,
                    )
                },
                slot_w,
                layout.row_count,
                layout.row_step,
                axis_cfg,
                colors,
                text_measurer,
            );
        } else {
            // Value / Time / Log 轴：统一通过 axis_ticks 生成刻度位置与标签
            let (norm_positions, tick_labels) = axis_ticks_with_count(
                axis_cfg.axis_type,
                x_min,
                x_max,
                axis_cfg.split_number.unwrap_or(5),
            );
            if tick_labels.is_empty() {
                return;
            }
            let labels: Vec<String> = tick_labels
                .iter()
                .map(|label| format_label(label, &axis_cfg.label_formatter))
                .collect();
            // 刻度像素位置（X 轴自左向右，t=(v-min)/(max-min)；inverse 时自右向左）
            let positions: Vec<f64> = norm_positions
                .iter()
                .map(|&t| {
                    if axis_cfg.inverse {
                        bounds.x1 - t * bounds.width()
                    } else {
                        bounds.x0 + t * bounds.width()
                    }
                })
                .collect();
            let slot_w = if positions.len() > 1 {
                positions
                    .windows(2)
                    .map(|w| w[1] - w[0])
                    .fold(f64::INFINITY, f64::min)
            } else {
                bounds.width()
            };
            let layout =
                resolve_x_label_layout(&labels, slot_w, axis_cfg, text_measurer, colors, font_size);
            let rotation = layout.rotation;
            let auto_step = layout.auto_step;
            // `axisLabel.interval`（ECharts：跳过的标签数）优先于自动抽稀
            render_x_tick_labels(
                elements,
                &labels,
                explicit_label_step(axis_cfg.label_interval),
                auto_step,
                rotation,
                downward,
                &|i| Point::new(positions[i], label_y),
                slot_w,
                layout.row_count,
                layout.row_step,
                axis_cfg,
                colors,
                text_measurer,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_y_tick_labels_side(
        elements: &mut Vec<SceneNode>,
        bounds: Rect,
        axis_cfg: &AxisSpec,
        y_min: f64,
        y_max: f64,
        colors: &ColorContext,
        text_measurer: &mut TextMeasurer,
        is_right: bool,
    ) {
        if !axis_cfg.label_show {
            return;
        }
        // Q2 字体解析：轴级 `axisLabel.fontSize` 显式 > 全局根 × 1.0 > 主题令牌
        let font_size = resolve_axis_label_font_size(axis_cfg, colors);
        let mut x = if is_right {
            bounds.x1 + 8.0
        } else {
            bounds.x0 - 8.0
        };

        // 先排版得到刻度标签的实际尺寸，再据此校准锚点，避免左轴标签超出画布左边界。
        // 对左轴（右对齐）锚点至少为 `max_label_w + 8`，确保标签左边缘距画布边界 ≥ 8px；
        // 若轴带名称，再预留名称带（旋转后厚度约 15px + 8px 间隙 + 名称锚点余量），
        // 使标签不与轴名称重叠（名称带由 GridPlanner 同步预留左侧空间）。
        let has_axis_name = axis_cfg.name.is_some();
        let mut adjust_left_anchor = |labels: &[String],
                                      rotation: f64,
                                      text_measurer: &mut TextMeasurer,
                                      colors: &ColorContext| {
            if is_right {
                return;
            }
            let style = label_style(colors, font_size);
            let mut max_proj_w: f64 = 0.0;
            for l in labels {
                let (w, h) = text_measurer.measure(l, &style);
                let (proj_w, _) = rotated_bounds(w, h, rotation);
                max_proj_w = max_proj_w.max(proj_w);
            }
            let name_band: f64 = if has_axis_name { 30.0 } else { 0.0 };
            let min_anchor = max_proj_w + 8.0 + name_band;
            if x < min_anchor {
                x = min_anchor;
            }
        };

        // Y 轴刻度标签：由模块级 `y_label_geom` 统一生成（墨迹盒对齐）

        if axis_cfg.axis_type == AxisType::Category {
            let n = axis_cfg.categories.len();
            if n == 0 {
                return;
            }
            let labels: Vec<String> = axis_cfg
                .categories
                .iter()
                .map(|l| format_label(l, &axis_cfg.label_formatter))
                .collect();
            let slot_h = bounds.height() / n as f64;
            let layout =
                resolve_y_label_layout(&labels, slot_h, axis_cfg, text_measurer, colors, font_size);
            let rotation = layout.rotation;
            let auto_step = layout.auto_step;
            adjust_left_anchor(&labels, rotation, text_measurer, colors);

            // 与柱状图渲染保持一致：category 0 在底部，category n-1 在顶部
            render_y_tick_labels(
                elements,
                &labels,
                explicit_label_step(axis_cfg.label_interval),
                auto_step,
                rotation,
                &|i| bounds.y1 - axis_cfg.category_norm(i) * bounds.height(),
                x,
                slot_h,
                axis_cfg,
                colors,
                is_right,
                text_measurer,
            );
            return;
        }

        // Value / Time / Log 轴：统一通过 axis_ticks 生成刻度位置与标签
        let (norm_positions, tick_labels) = axis_ticks_with_count(
            axis_cfg.axis_type,
            y_min,
            y_max,
            axis_cfg.split_number.unwrap_or(5),
        );
        let labels: Vec<String> = tick_labels
            .iter()
            .map(|label| format_label(label, &axis_cfg.label_formatter))
            .collect();
        // Y 轴自下而上：t=(v-min)/(max-min)，像素 y = y0 + (1-t)*height
        // inverse：min 在顶部、max 在底部 → y = y0 + t*height
        let positions: Vec<f64> = norm_positions
            .iter()
            .map(|&t| {
                if axis_cfg.inverse {
                    bounds.y0 + t * bounds.height()
                } else {
                    bounds.y0 + (1.0 - t) * bounds.height()
                }
            })
            .collect();
        let slot_h = if positions.len() > 1 {
            positions
                .windows(2)
                .map(|w| w[0] - w[1])
                .fold(f64::INFINITY, f64::min)
        } else {
            bounds.height()
        };
        let layout =
            resolve_y_label_layout(&labels, slot_h, axis_cfg, text_measurer, colors, font_size);
        let rotation = layout.rotation;
        let auto_step = layout.auto_step;
        adjust_left_anchor(&labels, rotation, text_measurer, colors);

        render_y_tick_labels(
            elements,
            &labels,
            explicit_label_step(axis_cfg.label_interval),
            auto_step,
            rotation,
            &|i| positions[i],
            x,
            slot_h,
            axis_cfg,
            colors,
            is_right,
            text_measurer,
        );
    }
}

#[cfg(test)]
mod tests {
    use lievisual::kurbo::Rect;
    use lievisual::scene::Element;

    use super::*;
    use crate::pipeline::types::{ResolvedAxisRange, ResolvedAxisRanges};

    fn category_axis(position: AxisPosition, categories: Vec<String>) -> AxisSpec {
        AxisSpec {
            axis_type: AxisType::Category,
            position,
            grid_index: 0,
            min: None,
            max: None,
            name: None,
            name_location: None,
            categories,
            boundary_gap: true,
            inverse: false,
            split_number: None,
            label_show: true,
            label_formatter: None,
            label_rotate: None,
            name_gap: None,
            label_interval: None,
            decor: crate::pipeline::types::AxisDecor::echant_defaults(),
            z: None,
        }
    }

    #[test]
    fn test_dense_long_labels_rotate_90_and_resume_thinning() {
        let subplot = SubplotSpec {
            id: 0,
            bounds: Rect::new(0.0, 0.0, 400.0, 300.0),
            series_indices: vec![],
            x_axis_indices: vec![0],
            y_axis_indices: vec![0],
        };
        // 100 个长日期标签，槽宽仅 4px → 45° 错行放不下（需 13 行）→ 退回 90°；
        // 90° 后横向占位只剩文本高度（仍 > 槽宽），必须恢复抽稀，否则整轴压字。
        let categories: Vec<String> = (0..100)
            .map(|i| format!("2024-01-{:02}", i % 30 + 1))
            .collect();
        let x_axes = vec![category_axis(AxisPosition::Bottom, categories)];
        let y_axes = vec![category_axis(AxisPosition::Left, vec!["A".into()])];
        let ranges = ResolvedAxisRanges {
            ranges: vec![
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Bottom,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 100.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Left,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 1.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
            ],
        };
        let colors = ColorContext::default();
        let mut measurer = TextMeasurer::new();

        let elements = CartesianAxisRenderer::render(
            &subplot,
            &x_axes,
            &y_axes,
            &ranges,
            &colors,
            &mut measurer,
        );

        let text_runs: Vec<&SceneNode> = elements
            .iter()
            .filter(|e| matches!(e.element(), Some(Element::Text { .. })))
            .collect();
        let rotated = text_runs
            .iter()
            .filter(|e| {
                matches!(
                    e.element(),
                    Some(Element::Text { style, .. }) if style.rotation != 0.0
                )
            })
            .count();
        assert!(rotated > 0, "密集长标签应自动旋转");
        let category_labels = text_runs
            .iter()
            .filter(|e| {
                matches!(
                    e.element(),
                    Some(Element::Text { spans, .. }) if spans[0].text.starts_with("2024-01-")
                )
            })
            .count();
        assert!(category_labels > 0, "至少应渲染首标签");
        assert!(
            category_labels < 100,
            "退到 90° 后横向占位 = 文本高度 > 槽宽，必须抽稀（实际渲染 {category_labels} 个）"
        );
    }

    #[test]
    fn test_x_label_stagger_follows_text_extent_direction() {
        // 底部轴：第 2 行向下错行（远离绘图区）；顶部轴：向上错行（同样远离绘图区）。
        let mut rows = Vec::new();
        for position in [AxisPosition::Bottom, AxisPosition::Top] {
            let subplot = SubplotSpec {
                id: 0,
                bounds: Rect::new(0.0, 0.0, 400.0, 300.0),
                series_indices: vec![],
                x_axis_indices: vec![0],
                y_axis_indices: vec![0],
            };
            // 8 个长类目在 400px 宽下：45° 投影 > 槽宽但 ≤ 2 槽 → 45° 两行错行
            let categories: Vec<String> = (0..8).map(|i| format!("示例类目名称{i:02}")).collect();
            let x_axes = vec![category_axis(position, categories)];
            let y_axes = vec![category_axis(AxisPosition::Left, vec!["A".into()])];
            let ranges = ResolvedAxisRanges {
                ranges: vec![
                    ResolvedAxisRange {
                        axis_index: 0,
                        position,
                        axis_type: AxisType::Category,
                        min: 0.0,
                        max: 8.0,
                        is_user_defined: false,
                        tick_count_hint: None,
                        categories: vec![],
                        inverse: false,
                        boundary_gap: true,
                    },
                    ResolvedAxisRange {
                        axis_index: 0,
                        position: AxisPosition::Left,
                        axis_type: AxisType::Category,
                        min: 0.0,
                        max: 1.0,
                        is_user_defined: false,
                        tick_count_hint: None,
                        categories: vec![],
                        inverse: false,
                        boundary_gap: true,
                    },
                ],
            };
            let colors = ColorContext::default();
            let mut measurer = TextMeasurer::new();
            let elements = CartesianAxisRenderer::render(
                &subplot,
                &x_axes,
                &y_axes,
                &ranges,
                &colors,
                &mut measurer,
            );
            let mut ys: Vec<f64> = elements
                .iter()
                .filter_map(|e| match e.element() {
                    Some(Element::Text {
                        spans, position, ..
                    }) if spans[0].text.starts_with("示例类目名称") => Some(position.y),
                    _ => None,
                })
                .collect();
            ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert!(
                ys.len() >= 4,
                "{position:?} 轴应渲染错行标签，实际 {} 个",
                ys.len()
            );
            let row_gap = ys[ys.len() / 2] - ys[0];
            assert!(
                row_gap > 1.0,
                "{position:?} 轴应有错行（两行 y 不相同），实际最小行距 {row_gap:.1}"
            );
            rows.push((position, ys[0], *ys.last().unwrap()));
        }
        // 关键断言：两行都必须在绘图区之外（bounds = 0..300），
        // 否则第 2 行会压进图形（历史 bug：顶部轴错行方向恒定 +y）。
        let (bottom_pos, _bottom_first, bottom_last) = rows[0];
        let (top_pos, top_first, _top_last) = rows[1];
        assert_eq!(bottom_pos, AxisPosition::Bottom);
        assert_eq!(top_pos, AxisPosition::Top);
        assert!(
            bottom_last > 300.0,
            "底部轴最下方一行应在绘图区下方（y > 300），实际 y={bottom_last:.1}"
        );
        assert!(
            top_first < 0.0,
            "顶部轴最上方一行应在绘图区上方（y < 0），实际 y={top_first:.1}"
        );
    }

    #[test]
    fn test_top_x_axis_line_and_labels_above() {
        let subplot = SubplotSpec {
            id: 0,
            bounds: Rect::new(0.0, 40.0, 400.0, 300.0),
            series_indices: vec![],
            x_axis_indices: vec![0],
            y_axis_indices: vec![0],
        };
        let x_axes = vec![category_axis(
            AxisPosition::Top,
            vec!["周一".into(), "周二".into(), "周三".into()],
        )];
        let y_axes = vec![category_axis(AxisPosition::Left, vec!["A".into()])];
        let ranges = ResolvedAxisRanges {
            ranges: vec![
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Top,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 3.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Left,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 1.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
            ],
        };
        let colors = ColorContext::default();
        let mut measurer = TextMeasurer::new();

        let elements = CartesianAxisRenderer::render(
            &subplot,
            &x_axes,
            &y_axes,
            &ranges,
            &colors,
            &mut measurer,
        );

        // 轴线画在绘图区上边缘
        let has_top_line = elements.iter().any(|e| {
            matches!(
                e.element(),
                Some(Element::Line { start, end, .. })
                    if start.y == 40.0 && end.y == 40.0 && start.x == 0.0 && end.x == 400.0
            )
        });
        assert!(has_top_line, "顶部 X 轴轴线应位于绘图区上边缘");

        // 标签绘制在绘图区上方
        let labels_above: Vec<&SceneNode> = elements
            .iter()
            .filter(|e| {
                matches!(
                    e.element(),
                    Some(Element::Text { position, .. }) if position.y < 40.0 && position.y >= 0.0
                )
            })
            .collect();
        assert!(
            labels_above.len() >= 3,
            "顶部 X 轴标签应绘制在绘图区上方，实际 {} 个",
            labels_above.len()
        );
    }

    #[test]
    fn test_rotated_bottom_x_label_stays_below_axis() {
        // 底部 X 轴 + 长日期标签 → 自动旋转 90°。
        // 回归：旋转标签的文本开头（左上角，= 旋转中心）应对准数据点正下方
        // （轴线 y1 + 14px），文本整体向下延伸、不跨过坐标轴侵入绘图区。
        let subplot = SubplotSpec {
            id: 0,
            bounds: Rect::new(50.0, 30.0, 750.0, 500.0), // x1=750, y1=500
            series_indices: vec![],
            x_axis_indices: vec![0],
            y_axis_indices: vec![0],
        };
        let x_axes = vec![category_axis(
            AxisPosition::Bottom,
            vec![
                "2026-07-27 00:00:00 +0800 CST".into(),
                "2026-07-28 00:00:00 +0800 CST".into(),
                "2026-07-29 00:00:00 +0800 CST".into(),
                "2026-07-30 00:00:00 +0800 CST".into(),
                "2026-07-31 00:00:00 +0800 CST".into(),
                "2026-08-01 00:00:00 +0800 CST".into(),
                "2026-08-02 00:00:00 +0800 CST".into(),
            ],
        )];
        let y_axes = vec![category_axis(AxisPosition::Left, vec!["A".into()])];
        let ranges = ResolvedAxisRanges {
            ranges: vec![
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Bottom,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 7.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
                ResolvedAxisRange {
                    axis_index: 0,
                    position: AxisPosition::Left,
                    axis_type: AxisType::Category,
                    min: 0.0,
                    max: 1.0,
                    is_user_defined: false,
                    tick_count_hint: None,
                    categories: vec![],
                    inverse: false,
                    boundary_gap: true,
                },
            ],
        };
        let colors = ColorContext::default();
        let mut measurer = TextMeasurer::new();

        let elements = CartesianAxisRenderer::render(
            &subplot,
            &x_axes,
            &y_axes,
            &ranges,
            &colors,
            &mut measurer,
        );

        let rotated_x_labels: Vec<&SceneNode> = elements
            .iter()
            .filter(|e| {
                matches!(
                    e.element(),
                    Some(Element::Text { position, style, .. })
                        if style.rotation != 0.0 && position.x >= subplot.bounds.x0 && position.x <= subplot.bounds.x1
                )
            })
            .collect();
        assert!(!rotated_x_labels.is_empty(), "长标签应自动旋转");
        for label in &rotated_x_labels {
            if let Some(Element::Text { position, .. }) = label.element() {
                // 文本开头（旋转中心）应贴齐锚点（y1 + 14），不能上移到 y1 之上（侵入绘图区）
                let expected_top = subplot.bounds.y1 + 14.0;
                assert!(
                    position.y >= expected_top - 1.0,
                    "旋转标签文本开头应位于轴线下方（>={}), 实际 y={}",
                    expected_top,
                    position.y
                );
            }
        }
    }

    fn value_axis(position: AxisPosition, label_rotate: Option<f64>) -> AxisSpec {
        AxisSpec {
            axis_type: AxisType::Value,
            position,
            grid_index: 0,
            min: None,
            max: None,
            name: None,
            name_location: None,
            categories: vec![],
            boundary_gap: false,
            inverse: false,
            split_number: None,
            label_show: true,
            label_formatter: None,
            label_rotate,
            name_gap: None,
            label_interval: None,
            decor: crate::pipeline::types::AxisDecor::echant_defaults(),
            z: None,
        }
    }

    /// 收集所有 Text 元素「墨迹盒中心」的最终像素 y。
    ///
    /// 与 `push_y_tick_label` 的定位通式一致：墨迹中心 = `position +
    /// R(θ)·(icx + dx_align, icy)`，其中 `dx_align = −width`（align=Right）/
    /// `0`（align=Left）——与两个后端「advance 盒按 align 平移后绕 position
    /// 旋转」的语义一致。
    fn rendered_ink_center_y(elements: &[SceneNode]) -> Vec<f64> {
        elements
            .iter()
            .filter_map(|e| {
                let Some(Element::Text {
                    position,
                    style,
                    layout,
                    ..
                }) = e.element()
                else {
                    return None;
                };
                let layout = layout.as_ref()?;
                let cb = layout.cap_bounds();
                let icx = (cb.min_x() + cb.max_x()) / 2.0;
                let icy = (cb.min_y() + cb.max_y()) / 2.0;
                let dx = match style.align {
                    TextAlign::Right => -layout.width,
                    _ => 0.0,
                };
                let (sn, cs) = style.rotation.sin_cos();
                Some(position.y + (icx + dx) * sn + icy * cs)
            })
            .collect()
    }

    /// 计算 Text 元素旋转后墨迹盒的最大像素 x（左轴墨迹右缘 = 贴轴一侧）。
    fn rendered_ink_max_x(e: &SceneNode) -> Option<f64> {
        let Some(Element::Text {
            position,
            style,
            layout,
            ..
        }) = e.element()
        else {
            return None;
        };
        let layout = layout.as_ref()?;
        let cb = layout.cap_bounds();
        let dx = match style.align {
            TextAlign::Right => -layout.width,
            _ => 0.0,
        };
        let (sn, cs) = style.rotation.sin_cos();
        let corners = [
            (cb.min_x(), cb.min_y()),
            (cb.max_x(), cb.min_y()),
            (cb.min_x(), cb.max_y()),
            (cb.max_x(), cb.max_y()),
        ];
        let max_px = corners
            .iter()
            .map(|&(x, y)| (x + dx) * cs - y * sn)
            .fold(f64::NEG_INFINITY, f64::max);
        Some(position.x + max_px)
    }

    /// Y 轴刻度标签的墨迹盒中心必须精确落在刻度像素 y 上（未旋转）。
    ///
    /// 回归：此前 `TextBaseline::Middle` 对齐的是行盒启发式
    /// （`alphabetic_baseline − em_height_ascent×0.5`），行盒含设计边距且墨迹
    /// 随内容变化（逗号/括号下探等），标签墨迹中心会比刻度低 1~2px
    /// （"标签看着稍偏下"）。
    #[test]
    fn y_tick_label_ink_center_aligns_with_tick() {
        let bounds = Rect::new(60.0, 40.0, 700.0, 500.0);
        let subplot = SubplotSpec {
            id: 0,
            bounds,
            series_indices: vec![],
            x_axis_indices: vec![],
            y_axis_indices: vec![0],
        };
        let y_axes = vec![value_axis(AxisPosition::Left, None)];
        let ranges = ResolvedAxisRanges {
            ranges: vec![ResolvedAxisRange {
                axis_index: 0,
                position: AxisPosition::Left,
                axis_type: AxisType::Value,
                min: 0.0,
                max: 100.0,
                is_user_defined: false,
                tick_count_hint: None,
                categories: vec![],
                inverse: false,
                boundary_gap: true,
            }],
        };
        let colors = ColorContext::default();
        let mut measurer = TextMeasurer::new();
        let elements =
            CartesianAxisRenderer::render(&subplot, &[], &y_axes, &ranges, &colors, &mut measurer);

        // 期望刻度 y 集合（与渲染同一公式：y0 + (1-t)*height）
        let (norm_positions, _) =
            crate::pipeline::axis_renderer::axis_ticks(AxisType::Value, 0.0, 100.0);
        let tick_ys: Vec<f64> = norm_positions
            .iter()
            .map(|&t| bounds.y0 + (1.0 - t) * bounds.height())
            .collect();
        assert!(tick_ys.len() >= 3, "value 轴应产生多个刻度");

        let centers = rendered_ink_center_y(&elements);
        assert!(
            centers.len() >= 3,
            "应渲染出多个 Y 轴刻度标签，实际 {}",
            centers.len()
        );
        for cy in &centers {
            let nearest = tick_ys
                .iter()
                .map(|&ty| (cy - ty).abs())
                .fold(f64::INFINITY, f64::min);
            assert!(
                nearest < 1e-6,
                "标签墨迹中心 y={cy} 应精确对齐某个刻度，最近偏差 {nearest}"
            );
        }
    }

    /// 旋转（90°）的 Y 轴刻度标签：墨迹中心仍须落在刻度 y 上，且墨迹盒整体
    /// 位于轴外侧（左轴墨迹右缘 ≤ 锚点 x），不侵入绘图区。
    #[test]
    fn y_rotated_tick_label_ink_center_aligns_with_tick() {
        let bounds = Rect::new(60.0, 40.0, 700.0, 500.0);
        let subplot = SubplotSpec {
            id: 0,
            bounds,
            series_indices: vec![],
            x_axis_indices: vec![],
            y_axis_indices: vec![0],
        };
        let y_axes = vec![value_axis(AxisPosition::Left, Some(90.0))];
        let ranges = ResolvedAxisRanges {
            ranges: vec![ResolvedAxisRange {
                axis_index: 0,
                position: AxisPosition::Left,
                axis_type: AxisType::Value,
                min: 0.0,
                max: 100.0,
                is_user_defined: false,
                tick_count_hint: None,
                categories: vec![],
                inverse: false,
                boundary_gap: true,
            }],
        };
        let colors = ColorContext::default();
        let mut measurer = TextMeasurer::new();
        let elements =
            CartesianAxisRenderer::render(&subplot, &[], &y_axes, &ranges, &colors, &mut measurer);

        let (norm_positions, _) =
            crate::pipeline::axis_renderer::axis_ticks(AxisType::Value, 0.0, 100.0);
        let tick_ys: Vec<f64> = norm_positions
            .iter()
            .map(|&t| bounds.y0 + (1.0 - t) * bounds.height())
            .collect();

        // 垂直：墨迹中心对齐刻度
        let centers = rendered_ink_center_y(&elements);
        assert!(!centers.is_empty(), "应渲染出旋转的 Y 轴刻度标签");
        for cy in &centers {
            let nearest = tick_ys
                .iter()
                .map(|&ty| (cy - ty).abs())
                .fold(f64::INFINITY, f64::min);
            assert!(
                nearest < 1e-6,
                "旋转标签墨迹中心 y={cy} 应精确对齐某个刻度，最近偏差 {nearest}"
            );
        }

        // 水平：墨迹右缘 ≤ 锚点 x（bounds.x0 − 8），不越过锚点侵入绘图区
        let anchor_x = bounds.x0 - 8.0;
        for e in &elements {
            if let Some(ink_max_x) = rendered_ink_max_x(e) {
                assert!(
                    ink_max_x <= anchor_x + 1e-6,
                    "旋转标签墨迹右缘 {ink_max_x} 应 ≤ 锚点 {anchor_x}（不侵入绘图区）"
                );
            }
        }
    }
}
