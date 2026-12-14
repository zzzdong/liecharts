//! 坐标轴标签布局辅助
//!
//! 用于解决密集时间轴/分类轴的长文本标签互相遮挡问题。
//!
//! 旋转/抽稀策略统一由 [`super::collision`] 提供（`CollisionResolver` /
//! `auto_rotate` / `label_step` 等），本模块在此基础之上 re-export，
//! 供坐标轴渲染层复用，并保留无字体引擎时的文本尺寸估计。

pub use super::collision::{ROT_45, ROT_90, auto_rotate, label_step, rotated_bounds};

use lievisual::text::{TextAlign, TextBaseline, TextStyle};

use crate::pipeline::{
    axis_renderer::axis_ticks_with_count,
    types::{AxisSpec, AxisType, ColorContext, ResolvedAxisRanges, TextMeasurer},
};

/// 应用 formatter 格式化标签文本
///
/// 支持 ECharts 风格的 formatter:
/// - "{value}" - 替换为数值
/// - "{value} 万人" - 带后缀的模板
///
/// 布局阶段（GridPlanner）与渲染阶段（CartesianAxisRenderer）必须使用同一实现，
/// 否则两侧算出的标签宽度不同，边距预留会与实绘结果错位。
pub fn format_label(value: &str, formatter: &Option<String>) -> String {
    let Some(fmt) = formatter else {
        return value.to_string();
    };
    fmt.replace("{value}", value)
}

/// 轴标签字号解析（Q2「用户显式根 + rem」模式）。
///
/// 完整优先级：**轴级 `axisLabel.fontSize` 显式 > 全局根 × 1.0 > 主题令牌**。
///
/// - 轴级显式（`axis_cfg.decor.label_font_size`）：绝对优先，不参与 rem 缩放；
/// - 否则取 `colors.body_font_size` —— 它来自主题 `tokens.text.body_size`
///   （= 1rem），而 `build_chart_with_theme` 已把 `option.textStyle.fontSize`
///   （用户显式根）折算进去，故「全局根 × 1.0」与「主题令牌」两条分支在此合一。
///
/// 布局阶段（`GridPlanner`）与渲染阶段（`CartesianAxisRenderer`）必须共用本函数，
/// 否则两侧测量口径不一致，边距预留会与实绘结果错位。
pub fn resolve_axis_label_font_size(axis_cfg: &AxisSpec, colors: &ColorContext) -> f64 {
    axis_cfg
        .decor
        .label_font_size
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(colors.body_font_size)
}

/// 轴标签基准样式（渲染时位置已预计算为文本块左上角，故统一使用 Left/Top 对齐）
///
/// 同样为布局与渲染两侧共用，保证测量口径一致。字号由调用方按
/// [`resolve_axis_label_font_size`] 解析后传入（不在此处读取主题）。
pub fn label_style(colors: &ColorContext, font_size: f64) -> TextStyle {
    let mut s = TextStyle::new(colors.axis_label_color, font_size, "sans-serif");
    s.align = TextAlign::Left;
    s.baseline = TextBaseline::Top;
    s
}

/// 实测一组标签的最大宽/高
pub fn measure_labels(
    labels: &[String],
    measurer: &mut TextMeasurer,
    colors: &ColorContext,
    font_size: f64,
) -> (f64, f64) {
    let style = label_style(colors, font_size);
    let mut max_w: f64 = 0.0;
    let mut max_h: f64 = 0.0;
    for label in labels {
        let (w, h): (f64, f64) = measurer.measure(label, &style);
        max_w = max_w.max(w);
        max_h = max_h.max(h);
    }
    (max_w, max_h)
}

/// 错行时相邻行的垂直间距补偿（像素）。
const STAGGER_ROW_GAP: f64 = 4.0;
/// 45° 错行最多使用的行数；超过则退回 90°，避免底部边距无限膨胀。
const MAX_STAGGER_ROWS: usize = 2;

/// 轴标签布局决策：旋转角、自动抽稀步长、错行参数及实测最大尺寸。
///
/// `auto_step` 只在没有显式 `axisLabel.interval` 时有意义；渲染器会优先采用
/// 显式步长。`row_count > 1` 时标签按 `i % row_count` 错行，行间垂直偏移为
/// `row_step`。`occupied_height` 是最终占用的总高度，供 GridPlanner 预留边距。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxisLabelLayout {
    pub rotation: f64,
    pub auto_step: usize,
    pub max_w: f64,
    pub max_h: f64,
    pub row_count: usize,
    pub row_step: f64,
    pub occupied_height: f64,
}

/// Category 轴的“全部保留”布局策略：0° → 45° → 45° 错行 → 90°。
///
/// 与 [`auto_rotate`] 不同，这里不会因为 45° 投影宽度略超槽宽就接受
/// “45° + 隔一个显示”：Category 标签是身份信息，抽稀会导致信息丢失。
/// 45° 放不下时先错行；错行行数超过 [`MAX_STAGGER_ROWS`] 才退回 90°
/// （90° 时横向占位已无法再压缩，见 [`resolve_x_label_layout`] 的抽稀条件）。
///
/// 返回 `(旋转角, 错行行数)`。
pub fn category_x_label_layout(max_w: f64, max_h: f64, slot_w: f64) -> (f64, usize) {
    if max_w <= slot_w {
        return (0.0, 1);
    }
    let proj_45 = rotated_bounds(max_w, max_h, ROT_45).0;
    if proj_45 <= slot_w {
        return (ROT_45, 1);
    }
    let rows = label_step(proj_45, slot_w).max(1);
    if rows <= MAX_STAGGER_ROWS {
        (ROT_45, rows)
    } else {
        (ROT_90, 1)
    }
}

fn layout_row_metrics(rotation: f64, row_count: usize, max_w: f64, max_h: f64) -> (f64, f64) {
    let (_, rotated_h) = rotated_bounds(max_w, max_h, rotation);
    let row_step = if row_count > 1 {
        rotated_h + STAGGER_ROW_GAP
    } else {
        rotated_h
    };
    let occupied_height = (row_count - 1) as f64 * row_step + rotated_h;
    (row_step, occupied_height)
}

/// 解析 X 轴标签布局；GridPlanner 与 CartesianAxisRenderer 必须共用本函数。
///
/// - 用户显式 `label_rotate` 始终优先，且不做自动错行；
/// - Category 无显式旋转时走 [`category_x_label_layout`]（0° → 45° → 45° 错行 → 90°）；
/// - Value / Time / Log 轴沿用原 [`auto_rotate`] + [`label_step`] 策略。
///
/// 自动步长（`auto_step`）对 Category 默认恒为 1——错行已经解决了横向重叠，
/// 抽稀只会丢信息。**唯一例外是 90°**：此时标签横向占位 = 文本高度，槽宽更窄
/// 时文字必然互相压字（比抽稀更差），故沿用 [`label_step`] 抽稀，与 45° 之前
/// 的历史行为一致。显式 `axisLabel.interval` 仍由渲染器优先采用。
pub fn resolve_x_label_layout(
    labels: &[String],
    slot_w: f64,
    axis: &AxisSpec,
    measurer: &mut TextMeasurer,
    colors: &ColorContext,
    font_size: f64,
) -> AxisLabelLayout {
    let (max_w, max_h) = measure_labels(labels, measurer, colors, font_size);
    let (rotation, row_count) = match axis.label_rotate {
        Some(deg) => (deg.to_radians(), 1),
        None if axis.axis_type == AxisType::Category => {
            category_x_label_layout(max_w, max_h, slot_w)
        }
        None => (auto_rotate(max_w, max_h, slot_w), 1),
    };
    let (projected_w, _) = rotated_bounds(max_w, max_h, rotation);
    let auto_step = if axis.axis_type == AxisType::Category && rotation.abs() < ROT_90 {
        // 0°/45°（含错行与显式 rotate）：标签代表身份信息，不抽稀——
        // 45° 下的横向重叠已由错行（`row_count > 1`）吸收。
        1
    } else {
        // 90°（自动兜底或显式）：横向占位只剩文本高度，槽宽更窄时抽稀，
        // 否则相邻标签会大面积压字。
        label_step(projected_w, slot_w)
    };
    let (row_step, occupied_height) = layout_row_metrics(rotation, row_count, max_w, max_h);
    AxisLabelLayout {
        rotation,
        auto_step,
        max_w,
        max_h,
        row_count,
        row_step,
        occupied_height,
    }
}

/// 解析 Y 轴标签布局；与 X 轴同源，供 GridPlanner 与渲染器共用。
///
/// Y 轴不自动旋转、不错行，仅尊重用户配置。抽稀对 Category 同样生效——与 X 轴
/// 不同，Y 轴没有 45°/错行这类零损失手段，且 `FitMode::Fixed`（默认）下画布不会
/// 加高，抽稀是纵向重叠的唯一防线；Hug 模式由 `GridPlanner` 加高画布，槽高足够时
/// [`label_step`] 自然回落到 1（标签仍全部可见）。
pub fn resolve_y_label_layout(
    labels: &[String],
    slot_h: f64,
    axis: &AxisSpec,
    measurer: &mut TextMeasurer,
    colors: &ColorContext,
    font_size: f64,
) -> AxisLabelLayout {
    let (max_w, max_h) = measure_labels(labels, measurer, colors, font_size);
    let rotation = axis.label_rotate.map(|deg| deg.to_radians()).unwrap_or(0.0);
    let (_, projected_h) = rotated_bounds(max_w, max_h, rotation);
    let auto_step = label_step(projected_h, slot_h);
    let (row_step, occupied_height) = layout_row_metrics(rotation, 1, max_w, max_h);
    AxisLabelLayout {
        rotation,
        auto_step,
        max_w,
        max_h,
        row_count: 1,
        row_step,
        occupied_height,
    }
}

/// 布局阶段使用的轴标签文本集合（按轴在 `x_axes` / `y_axes` 中的下标索引）
///
/// 由 [`collect_axis_labels`] 在像素布局之前生成，使 `GridPlanner` 能用**真实**
/// 标签文本测量边距，而不是 `"1234.5"` 之类的占位估算。
#[derive(Debug, Clone, Default)]
pub struct AxisLabelSet {
    pub x: Vec<Vec<String>>,
    pub y: Vec<Vec<String>>,
}

impl AxisLabelSet {
    pub fn x_labels(&self, axis_idx: usize) -> &[String] {
        self.x.get(axis_idx).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn y_labels(&self, axis_idx: usize) -> &[String] {
        self.y.get(axis_idx).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// 在像素布局之前收集每个轴将要显示的标签文本。
///
/// 生成规则与 `CartesianAxisRenderer` 完全一致：
/// - Category 轴：直接取 `axis.categories`
/// - Value / Time / Log 轴：取 `axis_ticks` 的格式化结果
///
/// 均经过 [`format_label`] 处理，确保与实绘文本逐字相同。
pub fn collect_axis_labels(
    x_axes: &[AxisSpec],
    y_axes: &[AxisSpec],
    ranges: &ResolvedAxisRanges,
) -> AxisLabelSet {
    let x = x_axes
        .iter()
        .enumerate()
        .map(|(idx, axis)| {
            let (min, max) = ranges
                .get_x_range(idx)
                .map(|r| (r.min, r.max))
                .unwrap_or((0.0, 1.0));
            axis_label_texts(axis, min, max)
        })
        .collect();

    let y = y_axes
        .iter()
        .enumerate()
        .map(|(idx, axis)| {
            let (min, max) = ranges
                .get_y_range(idx)
                .map(|r| (r.min, r.max))
                .unwrap_or((0.0, 100.0));
            axis_label_texts(axis, min, max)
        })
        .collect();

    AxisLabelSet { x, y }
}

/// 单个轴的标签文本（未测量的纯文本阶段产物）
fn axis_label_texts(axis: &AxisSpec, min: f64, max: f64) -> Vec<String> {
    if axis.axis_type == AxisType::Category {
        axis.categories
            .iter()
            .map(|l| format_label(l, &axis.label_formatter))
            .collect()
    } else {
        // 与 CartesialAxisRenderer 的刻度口径一致（splitNumber → 分段数）
        let (_, tick_labels) =
            axis_ticks_with_count(axis.axis_type, min, max, axis.split_number.unwrap_or(5));
        tick_labels
            .iter()
            .map(|l| format_label(l, &axis.label_formatter))
            .collect()
    }
}

/// 粗略估计文本渲染尺寸（像素），不依赖字体引擎。
///
/// 全角字符（CJK 等）按 1.0em、半角字符按 0.55em 估算宽度，
/// 高度按 1.2em 估算。
///
/// ⚠️ 仅供**无 `TextMeasurer` 的场景**（如 pie builder 的标签排版）做粗估。
/// 布局阶段（`GridPlanner`）与轴渲染阶段必须走 [`measure_labels`] 的真实测量
/// —— P0 已将 planner 从本函数切走，正是为了消除两侧的测量双轨
/// （见 docs/布局自适应改造计划.md P0）。禁止在边距预留中重新引入本函数。
pub fn estimate_text_size(text: &str, font_size: f64) -> (f64, f64) {
    let mut width = 0.0;
    for ch in text.chars() {
        width += if is_wide_char(ch) {
            font_size
        } else {
            font_size * 0.55
        };
    }
    (width.max(font_size * 0.6), font_size * 1.2)
}

/// 全角/宽字符判断（CJK 统一表意文字、假名、谚文、全角标点等）
fn is_wide_char(c: char) -> bool {
    let code = c as u32;
    (0x1100..=0x115F).contains(&code) // 谚文 Jamo
        || (0x2E80..=0xA4CF).contains(&code) // CJK 部首/汉字/假名等
        || (0xAC00..=0xD7A3).contains(&code) // 谚文音节
        || (0xF900..=0xFAFF).contains(&code) // CJK 兼容表意文字
        || (0xFE30..=0xFE4F).contains(&code) // CJK 兼容符号
        || (0xFF00..=0xFF60).contains(&code) // 全角形式
        || (0xFFE0..=0xFFE6).contains(&code) // 全角符号
        || (0x3000..=0x303F).contains(&code) // CJK 符号和标点
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rotated_bounds() {
        // 0°：保持原尺寸
        assert_eq!(rotated_bounds(60.0, 13.0, 0.0), (60.0, 13.0));
        // 90°：宽高互换
        let (w90, h90) = rotated_bounds(60.0, 13.0, ROT_90);
        assert!((w90 - 13.0).abs() < 1e-6 && (h90 - 60.0).abs() < 1e-6);
    }

    #[test]
    fn test_auto_rotate_sequence() {
        // 槽宽很大 → 不旋转
        assert_eq!(auto_rotate(30.0, 13.0, 50.0), 0.0);
        // 横向放不下、45° 能放下
        assert_eq!(auto_rotate(60.0, 13.0, 52.0), ROT_45);
        // 45° 放不下且抽稀步长过大（> MAX_STEP_45）→ 90°
        assert_eq!(auto_rotate(200.0, 13.0, 30.0), ROT_90);
    }

    #[test]
    fn test_auto_rotate_prefer_45_via_thinning() {
        // 45° 投影宽度略超槽宽，但抽稀步长仍可控（≤ MAX_STEP_45）→ 优先 45°
        // 对应真实场景：长日期标签 w≈160、槽宽≈84 → 45° 投影≈122，步长=2
        let max_w = 160.0;
        let max_h = 13.0;
        let slot_w = 84.0;
        let proj_45 = rotated_bounds(max_w, max_h, ROT_45).0;
        assert!(proj_45 > slot_w, "前置条件：45° 投影宽度应略超槽宽");
        assert_eq!(label_step(proj_45, slot_w), 2, "45° 抽稀步长应可控");
        // 尽管 45° 投影 > 槽宽，仍应优先 45° 而非直接 90°
        assert_eq!(auto_rotate(max_w, max_h, slot_w), ROT_45);
    }

    #[test]
    fn test_category_x_label_layout_staggers_at_45_before_fallback() {
        // 与 test_auto_rotate_prefer_45_via_thinning 相同的尺寸：旧策略接受
        // 45° + step=2；Category 新策略保留 45° 并错两行，不抽稀。
        let max_w = 160.0;
        let max_h = 13.0;
        let slot_w = 84.0;
        let proj_45 = rotated_bounds(max_w, max_h, ROT_45).0;
        assert!(proj_45 > slot_w);
        assert_eq!(auto_rotate(max_w, max_h, slot_w), ROT_45);
        assert_eq!(category_x_label_layout(max_w, max_h, slot_w), (ROT_45, 2));
    }

    #[test]
    fn test_category_x_label_layout_single_row_cases() {
        assert_eq!(category_x_label_layout(60.0, 13.0, 52.0), (ROT_45, 1));
        assert_eq!(category_x_label_layout(30.0, 13.0, 50.0), (0.0, 1));
    }

    #[test]
    fn test_category_x_label_layout_falls_back_to_90_when_rows_exceed_cap() {
        // 45° 投影需要 5 行，超过错行上限 → 退回 90° 保留全部标签。
        assert_eq!(category_x_label_layout(200.0, 13.0, 30.0), (ROT_90, 1));
    }

    #[test]
    fn test_label_step() {
        assert_eq!(label_step(30.0, 100.0), 1);
        assert_eq!(label_step(100.0, 30.0), 4);
        assert_eq!(label_step(0.0, 0.0), 1);
    }

    #[test]
    fn test_estimate_text_size() {
        // CJK 字符按 1em 计
        let (w_cjk, h) = estimate_text_size("周一", 11.0);
        assert!((w_cjk - 22.0).abs() < 1e-6);
        assert!((h - 13.2).abs() < 1e-6);
        // 半角按 0.55em 计
        let (w_latin, _) = estimate_text_size("abc", 11.0);
        assert!((w_latin - 11.0 * 0.55 * 3.0).abs() < 1e-6);
    }
}
