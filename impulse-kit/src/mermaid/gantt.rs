//! Mermaid `gantt` chart parser and SVG renderer.
//!
//! Supports `title`, `dateFormat`, `section`, and tasks with status tags
//! (`done`, `active`, `crit`, `milestone`), IDs, start dates, `after <id>`
//! dependencies, end dates, and durations (`Nd`, `Nw`, `Nh`).

use std::collections::HashMap;

use chrono::{Datelike, Duration, NaiveDate};

use super::svg::{approx_text_width, clean_label, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_TASKS,
};

const TITLE_FONT: f32 = 15.0;
const SECTION_FONT: f32 = 12.0;
const TASK_FONT: f32 = 11.5;
const AXIS_FONT: f32 = 10.5;
/// Maximum Gantt time span (~100 years) so date arithmetic and SVG coordinates
/// stay finite and readable.
const MAX_GANTT_SPAN_DAYS: f64 = 36_500.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskStatus {
    Normal,
    Done,
    Active,
    Crit,
    Milestone,
}

#[derive(Clone, Debug)]
struct GanttTask {
    name: String,
    section: usize,
    status: TaskStatus,
    start_day: f64,
    end_day: f64,
}

pub(super) fn render(
    _header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut title: Option<String> = None;
    let mut date_format = String::from("YYYY-MM-DD");
    let mut sections: Vec<String> = Vec::new();
    let mut current_section: Option<usize> = None;
    let mut tasks: Vec<GanttTask> = Vec::new();
    let mut id_end_days: HashMap<String, f64> = HashMap::new();

    // Base epoch date (set from first explicit date, or 2024-01-01 fallback).
    let mut base_date: Option<NaiveDate> = None;
    let mut last_end_day = 0.0f64;

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }
        if let Some(rest) = super::strip_keyword_ci(line, "title") {
            let t = clean_label(rest);
            if !t.is_empty() {
                title = Some(t);
            }
            continue;
        }
        if let Some(rest) = super::strip_keyword_ci(line, "dateFormat") {
            let fmt = rest.trim();
            if !fmt.is_empty() {
                date_format = fmt.to_string();
            }
            continue;
        }
        if super::strip_keyword_ci(line, "axisFormat").is_some()
            || super::strip_keyword_ci(line, "excludes").is_some()
            || super::strip_keyword_ci(line, "todayMarker").is_some()
            || super::strip_keyword_ci(line, "tickInterval").is_some()
            || super::strip_keyword_ci(line, "weekday").is_some()
        {
            continue;
        }
        if let Some(rest) = super::strip_keyword_ci(line, "section") {
            let name = clean_label(rest);
            let idx = sections.len();
            sections.push(name);
            current_section = Some(idx);
            continue;
        }

        // Task line: `Task Name : metadata, ...`
        let Some((name_raw, meta_raw)) = line.split_once(':') else {
            continue;
        };
        let name = clean_label(name_raw);
        if name.is_empty() {
            continue;
        }
        if tasks.len() >= MAX_TASKS {
            return Err(MermaidError::TooComplex("too many Gantt tasks"));
        }
        let sec_idx = match current_section {
            Some(i) => i,
            None => {
                sections.push(String::new());
                current_section = Some(0);
                0
            }
        };

        let parts: Vec<&str> = meta_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();

        let mut status = TaskStatus::Normal;
        let mut id: Option<String> = None;
        let mut start_day: Option<f64> = None;
        let mut end_day: Option<f64> = None;
        let mut duration_days: Option<f64> = None;

        for part in parts {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "done" => {
                    if status == TaskStatus::Normal {
                        status = TaskStatus::Done;
                    }
                    continue;
                }
                "active" => {
                    if status == TaskStatus::Normal {
                        status = TaskStatus::Active;
                    }
                    continue;
                }
                "crit" => {
                    if status != TaskStatus::Milestone {
                        status = TaskStatus::Crit;
                    }
                    continue;
                }
                "milestone" => {
                    status = TaskStatus::Milestone;
                    continue;
                }
                "vert" => continue,
                _ => {}
            }

            if let Some(after_rest) = super::strip_keyword_ci(part, "after") {
                let latest = after_rest
                    .split_whitespace()
                    .filter_map(|dep| id_end_days.get(dep).copied())
                    .fold(f64::NEG_INFINITY, f64::max);
                if latest.is_finite() {
                    start_day = Some(latest);
                }
                continue;
            }

            if let Some(date) = parse_date(part, &date_format) {
                let origin = *base_date.get_or_insert(date);
                let offset = (date - origin).num_days() as f64;
                if start_day.is_none() {
                    start_day = Some(offset);
                } else {
                    end_day = Some(offset);
                }
                continue;
            }

            if let Some(days) = parse_duration_days(part)? {
                duration_days = Some(days);
                continue;
            }

            if id.is_none() && !part.contains(' ') {
                id = Some(part.to_string());
            }
        }

        let start = start_day.unwrap_or(last_end_day);
        let end = if status == TaskStatus::Milestone {
            start
        } else if let Some(e) = end_day {
            e.max(start + 1.0)
        } else {
            start + duration_days.unwrap_or(1.0).max(0.25)
        };
        if !start.is_finite() || !end.is_finite() || (end - start) > MAX_GANTT_SPAN_DAYS {
            return Err(MermaidError::TooComplex("Gantt duration exceeds limit"));
        }
        if let Some(task_id) = id {
            id_end_days.insert(task_id, end);
        }
        last_end_day = end;
        tasks.push(GanttTask {
            name,
            section: sec_idx,
            status,
            start_day: start,
            end_day: end,
        });
    }

    if tasks.is_empty() {
        return Err(MermaidError::ParseError("Gantt chart has no tasks".into()));
    }

    let min_day = tasks
        .iter()
        .map(|t| t.start_day)
        .fold(f64::INFINITY, f64::min);
    let max_day = tasks
        .iter()
        .map(|t| t.end_day)
        .fold(f64::NEG_INFINITY, f64::max)
        .max(min_day + 1.0);
    let span_days = max_day - min_day;
    if !min_day.is_finite()
        || !max_day.is_finite()
        || !span_days.is_finite()
        || span_days > MAX_GANTT_SPAN_DAYS
    {
        return Err(MermaidError::TooComplex("Gantt time span exceeds limit"));
    }
    let span_days = span_days.max(1.0);

    let pad = 22.0f32;
    let title_h = if title.is_some() { 32.0 } else { 0.0 };
    let axis_h = 26.0f32;
    let row_h = 30.0f32;

    let label_col_w = sections
        .iter()
        .map(|s| approx_text_width(s, SECTION_FONT))
        .chain(tasks.iter().map(|t| approx_text_width(&t.name, TASK_FONT)))
        .fold(110.0f32, f32::max)
        .clamp(110.0, 210.0)
        + 24.0;

    let chart_w = (span_days as f32 * 22.0).clamp(360.0, 720.0);
    let chart_x = pad + label_col_w;
    let chart_y = pad + title_h + axis_h;
    let chart_h = tasks.len() as f32 * row_h;

    let width = chart_x + chart_w + pad + 24.0;
    let height = chart_y + chart_h + pad + 10.0;

    let day_to_x = |day: f64| -> f32 { chart_x + ((day - min_day) / span_days) as f32 * chart_w };

    let mut svg = SvgBuilder::new();

    if let Some(t) = &title {
        svg.text_line(
            width * 0.5,
            pad + 10.0,
            t,
            TITLE_FONT,
            &theme.heading,
            true,
            false,
            false,
            TextAnchor::Middle,
        );
    }

    // Section background stripes.
    for (ti, task) in tasks.iter().enumerate() {
        let y = chart_y + ti as f32 * row_h;
        if task.section % 2 == 1 {
            svg.rect(
                pad,
                y,
                width - pad * 2.0,
                row_h,
                0.0,
                &theme.surface_alt,
                None,
                0.0,
                None,
            );
        }
        // Subtle horizontal row divider.
        svg.line(
            pad,
            y + row_h,
            width - pad,
            y + row_h,
            &theme.border,
            0.5,
            None,
        );
    }

    // Vertical gridlines + axis date ticks.
    let tick_count = 6usize;
    let origin = base_date.unwrap_or_else(|| NaiveDate::from_ymd_opt(2024, 1, 1).unwrap());
    let add_days = |day: f64| -> Option<NaiveDate> {
        let days = day.round() as i64;
        Duration::try_days(days).and_then(|d| origin.checked_add_signed(d))
    };
    let multi_year = match (add_days(min_day), add_days(max_day)) {
        (Some(a), Some(b)) => a.year() != b.year(),
        _ => false,
    };
    for i in 0..=tick_count {
        let frac = i as f64 / tick_count as f64;
        let day = min_day + span_days * frac;
        let x = day_to_x(day);
        svg.line(
            x,
            chart_y - 4.0,
            x,
            chart_y + chart_h,
            &theme.border,
            0.8,
            Some("3,3"),
        );
        let label = if base_date.is_some() {
            match add_days(day) {
                Some(d) if multi_year => d.format("%Y-%m-%d").to_string(),
                Some(d) => d.format("%b %d").to_string(),
                None => format!("Day {}", day.round() as i64),
            }
        } else {
            format!("Day {}", day.round() as i64)
        };
        svg.text_line(
            x,
            chart_y - 13.0,
            &label,
            AXIS_FONT,
            &theme.fg_muted,
            false,
            false,
            false,
            TextAnchor::Middle,
        );
    }

    // Chart border lines.
    svg.line(
        chart_x,
        chart_y,
        chart_x,
        chart_y + chart_h,
        &theme.border,
        1.2,
        None,
    );
    svg.line(pad, chart_y, width - pad, chart_y, &theme.border, 1.2, None);

    // Section labels (first row of each section) and task bars.
    let mut shown_section: Option<usize> = None;
    for (ti, task) in tasks.iter().enumerate() {
        let y = chart_y + ti as f32 * row_h;
        let cy = y + row_h * 0.5;

        if shown_section != Some(task.section) {
            shown_section = Some(task.section);
            let sec_name = &sections[task.section];
            if !sec_name.is_empty() {
                svg.text_line(
                    pad + 6.0,
                    cy,
                    sec_name,
                    SECTION_FONT,
                    &theme.heading,
                    true,
                    false,
                    false,
                    TextAnchor::Start,
                );
            }
        }

        let x1 = day_to_x(task.start_day);
        let x2 = day_to_x(task.end_day);
        let bar_color = match task.status {
            TaskStatus::Done => &theme.border,
            TaskStatus::Active => &theme.palette[0],
            TaskStatus::Crit => &theme.palette[3],
            TaskStatus::Milestone => &theme.palette[2],
            TaskStatus::Normal => &theme.palette[task.section % theme.palette.len()],
        };

        if task.status == TaskStatus::Milestone {
            let r = 7.5;
            svg.polygon(
                &[(x1, cy - r), (x1 + r, cy), (x1, cy + r), (x1 - r, cy)],
                bar_color,
                Some(&theme.fg),
                1.0,
            );
            let text_w = approx_text_width(&task.name, TASK_FONT);
            if x1 + r + 8.0 + text_w <= width - pad {
                svg.text_line(
                    x1 + r + 8.0,
                    cy,
                    &task.name,
                    TASK_FONT,
                    &theme.fg,
                    false,
                    false,
                    false,
                    TextAnchor::Start,
                );
            } else {
                svg.text_line(
                    (x1 - r - 8.0).max(chart_x + 4.0),
                    cy,
                    &task.name,
                    TASK_FONT,
                    &theme.fg,
                    false,
                    false,
                    false,
                    TextAnchor::End,
                );
            }
        } else {
            let bar_w = (x2 - x1).max(8.0);
            let bar_h = 20.0;
            let bar_y = cy - bar_h * 0.5;
            svg.rect(x1, bar_y, bar_w, bar_h, 4.0, bar_color, None, 0.0, None);

            let text_w = approx_text_width(&task.name, TASK_FONT);
            if text_w + 12.0 <= bar_w {
                svg.text_line(
                    x1 + bar_w * 0.5,
                    cy,
                    &task.name,
                    TASK_FONT,
                    theme.readable_on(bar_color),
                    false,
                    false,
                    false,
                    TextAnchor::Middle,
                );
            } else if x1 + bar_w + 8.0 + text_w < width - pad {
                svg.text_line(
                    x1 + bar_w + 6.0,
                    cy,
                    &task.name,
                    TASK_FONT,
                    &theme.fg,
                    false,
                    false,
                    false,
                    TextAnchor::Start,
                );
            } else {
                svg.text_line(
                    (x1 - 6.0).max(chart_x + 4.0),
                    cy,
                    &task.name,
                    TASK_FONT,
                    &theme.fg,
                    false,
                    false,
                    false,
                    TextAnchor::End,
                );
            }
        }
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Gantt,
        svg: svg.finish(width, height, &theme.bg),
        width,
        height,
    })
}

fn parse_date(s: &str, format: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let chrono_fmt = match format {
        "YYYY-MM-DD" => "%Y-%m-%d",
        "YYYY/MM/DD" => "%Y/%m/%d",
        "DD-MM-YYYY" => "%d-%m-%Y",
        "MM-DD-YYYY" => "%m-%d-%Y",
        "DD/MM/YYYY" => "%d/%m/%Y",
        "MM/DD/YYYY" => "%m/%d/%Y",
        _ => "%Y-%m-%d",
    };
    NaiveDate::parse_from_str(s, chrono_fmt)
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y-%m-%d"))
        .or_else(|_| NaiveDate::parse_from_str(s, "%Y/%m/%d"))
        .ok()
}

fn parse_duration_days(s: &str) -> Result<Option<f64>, MermaidError> {
    let s = s.trim();
    let Some((last_idx, unit)) = s.char_indices().next_back() else {
        return Ok(None);
    };
    if last_idx == 0 {
        return Ok(None);
    }
    let num = &s[..last_idx];
    // Only treat tokens starting with a numeric character as durations so task
    // IDs like `nand` or `infd` aren't parsed as `f64::NAN` / `f64::INFINITY`.
    if !num
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() || b == b'.' || b == b'+')
    {
        return Ok(None);
    }
    let Ok(val) = num.parse::<f64>() else {
        return Ok(None);
    };
    if val <= 0.0 {
        return Ok(None);
    }
    let days = match unit {
        'd' | 'D' => val,
        'w' | 'W' => val * 7.0,
        'h' | 'H' => val / 24.0,
        'm' | 'M' => val / (24.0 * 60.0),
        _ => return Ok(None),
    };
    if !days.is_finite() || days > MAX_GANTT_SPAN_DAYS {
        return Err(MermaidError::TooComplex("Gantt duration exceeds limit"));
    }
    Ok(Some(days))
}
