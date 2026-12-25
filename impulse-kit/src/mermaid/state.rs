//! Mermaid `stateDiagram` and `stateDiagram-v2` parser and SVG renderer.
//!
//! Supports start/end pseudostates `[*]`, transitions `A --> B [: label]`,
//! state descriptions (`state "Label" as id`, `id : description`), nested
//! composite states (`state Name { ... }`), `<<choice>>` / `<<fork>>` /
//! `<<join>>` stereotypes, `direction`, and notes.

use std::collections::HashMap;

use super::layout::{
    self, BorderShape, Direction, LayoutConfig, LayoutEdge, LayoutGroup, LayoutNode,
};
use super::svg::{approx_text_width, clean_label, measure_multiline, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_EDGES, MAX_NODES, MAX_SUBGRAPHS,
};

const STATE_FONT: f32 = 13.0;
const DESC_FONT: f32 = 11.5;
const EDGE_FONT: f32 = 11.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StateKind {
    Normal,
    Start,
    End,
    Choice,
    ForkJoin,
}

#[derive(Clone, Debug)]
struct StateNode {
    label: String,
    descriptions: Vec<String>,
    kind: StateKind,
    group: Option<usize>,
}

#[derive(Clone, Debug)]
struct Composite {
    title: String,
    parent: Option<usize>,
}

#[derive(Clone, Debug)]
struct Transition {
    from: usize,
    to: usize,
    label: Option<String>,
}

#[derive(Default)]
struct StateGraph {
    direction: Direction,
    nodes: Vec<StateNode>,
    index: HashMap<String, usize>,
    edges: Vec<Transition>,
    composites: Vec<Composite>,
    composite_stack: Vec<usize>,
    pseudo_counter: usize,
}

impl StateGraph {
    fn ensure_state(&mut self, id: &str, is_source: bool) -> Result<usize, MermaidError> {
        let id = id.trim();
        let group = self.composite_stack.last().copied();
        if id == "[*]" {
            // Each start/end pseudostate gets its own node scoped to the current composite.
            let kind = if is_source {
                StateKind::Start
            } else {
                StateKind::End
            };
            let key = format!(
                "__pseudo_{}_{:?}_{}",
                if is_source { "start" } else { "end" },
                group,
                if is_source { 0 } else { 1 }
            );
            if let Some(&idx) = self.index.get(&key) {
                return Ok(idx);
            }
            if self.nodes.len() >= MAX_NODES {
                return Err(MermaidError::TooComplex("too many states"));
            }
            let idx = self.nodes.len();
            self.pseudo_counter += 1;
            self.nodes.push(StateNode {
                label: String::new(),
                descriptions: Vec::new(),
                kind,
                group,
            });
            self.index.insert(key, idx);
            return Ok(idx);
        }

        if let Some(&idx) = self.index.get(id) {
            if self.nodes[idx].group.is_none() && group.is_some() {
                self.nodes[idx].group = group;
            }
            return Ok(idx);
        }
        if self.nodes.len() >= MAX_NODES {
            return Err(MermaidError::TooComplex("too many states"));
        }
        let idx = self.nodes.len();
        self.nodes.push(StateNode {
            label: id.to_string(),
            descriptions: Vec::new(),
            kind: StateKind::Normal,
            group,
        });
        self.index.insert(id.to_string(), idx);
        Ok(idx)
    }

    fn push_edge(
        &mut self,
        from: usize,
        to: usize,
        label: Option<String>,
    ) -> Result<(), MermaidError> {
        if self.edges.len() >= MAX_EDGES {
            return Err(MermaidError::TooComplex("too many transitions"));
        }
        self.edges.push(Transition { from, to, label });
        Ok(())
    }
}

pub(super) fn render(
    _header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut graph = StateGraph::default();
    let mut in_note = false;

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if in_note {
            if line.eq_ignore_ascii_case("end note") {
                in_note = false;
            }
            continue;
        }
        if is_ignored_line(line) {
            continue;
        }

        // Skip single-line or multi-line notes cleanly.
        if line.len() >= 4 && line[..4].eq_ignore_ascii_case("note") {
            if !line.contains(':') {
                in_note = true;
            }
            continue;
        }

        if line == "}" {
            graph.composite_stack.pop();
            continue;
        }
        if line == "--" {
            // Concurrent region separator inside composite state; tolerated.
            continue;
        }

        if let Some(rest) = strip_kw_ci(line, "direction") {
            if graph.composite_stack.is_empty() {
                if let Some(dir) = Direction::parse(rest) {
                    graph.direction = dir;
                }
            }
            continue;
        }

        // Composite state opening: `state "Title" as id {` or `state id {`
        if let Some(rest) = strip_kw_ci(line, "state") {
            let rest = rest.trim();
            if let Some(before_brace) = rest.strip_suffix('{') {
                if graph.composites.len() >= MAX_SUBGRAPHS {
                    return Err(MermaidError::TooComplex("too many composite states"));
                }
                let before_brace = before_brace.trim();
                let title = if let Some((lbl, _id)) = split_quoted_as(before_brace) {
                    lbl
                } else {
                    clean_label(before_brace)
                };
                let parent = graph.composite_stack.last().copied();
                let idx = graph.composites.len();
                graph.composites.push(Composite { title, parent });
                graph.composite_stack.push(idx);
                continue;
            }

            // Stereotype: `state id <<choice>>` / `<<fork>>` / `<<join>>`
            if let Some((id_part, stereo)) = rest.split_once("<<") {
                let id = id_part.trim();
                let stereo = stereo.trim_end_matches(">>").trim().to_ascii_lowercase();
                if !id.is_empty() {
                    let idx = graph.ensure_state(id, true)?;
                    graph.nodes[idx].kind = match stereo.as_str() {
                        "choice" => StateKind::Choice,
                        "fork" | "join" => StateKind::ForkJoin,
                        _ => StateKind::Normal,
                    };
                }
                continue;
            }

            // Alias declaration: `state "Long label" as s1`
            if let Some((label, id)) = split_quoted_as(rest) {
                let idx = graph.ensure_state(&id, true)?;
                graph.nodes[idx].label = label;
                continue;
            }
        }

        // Transition: `A --> B` or `A --> B : label`
        if let Some(pos) = line.find("-->") {
            let from_raw = line[..pos].trim();
            let after = line[pos + 3..].trim();
            let (to_raw, label) = match after.split_once(':') {
                Some((t, l)) => {
                    let lbl = clean_label(l);
                    (t.trim(), (!lbl.is_empty()).then_some(lbl))
                }
                None => (after, None),
            };
            if !from_raw.is_empty() && !to_raw.is_empty() {
                let from = graph.ensure_state(from_raw, true)?;
                let to = graph.ensure_state(to_raw, false)?;
                graph.push_edge(from, to, label)?;
            }
            continue;
        }

        // State description: `s1 : Some description`
        if let Some((id_raw, desc_raw)) = line.split_once(':') {
            let id = id_raw.trim();
            let desc = clean_label(desc_raw);
            if !id.is_empty() && !id.contains(' ') && !desc.is_empty() {
                let idx = graph.ensure_state(id, true)?;
                graph.nodes[idx].descriptions.push(desc);
            }
        }
    }

    if graph.nodes.is_empty() {
        return Err(MermaidError::ParseError(
            "state diagram contains no states".into(),
        ));
    }

    // Measure nodes.
    let mut layout_nodes = Vec::with_capacity(graph.nodes.len());
    let mut title_lines = Vec::with_capacity(graph.nodes.len());
    for node in &graph.nodes {
        match node.kind {
            StateKind::Start | StateKind::End => {
                title_lines.push(Vec::new());
                layout_nodes.push(LayoutNode {
                    width: 24.0,
                    height: 24.0,
                    shape: BorderShape::Ellipse,
                    group: node.group,
                });
            }
            StateKind::Choice => {
                title_lines.push(Vec::new());
                layout_nodes.push(LayoutNode {
                    width: 34.0,
                    height: 34.0,
                    shape: BorderShape::Diamond,
                    group: node.group,
                });
            }
            StateKind::ForkJoin => {
                title_lines.push(Vec::new());
                let (w, h) = if graph.direction.is_horizontal() {
                    (10.0, 64.0)
                } else {
                    (64.0, 10.0)
                };
                layout_nodes.push(LayoutNode {
                    width: w,
                    height: h,
                    shape: BorderShape::Rect,
                    group: node.group,
                });
            }
            StateKind::Normal => {
                let (lines, tw, th) = measure_multiline(&node.label, STATE_FONT, 17.5, 26);
                let desc_w = node
                    .descriptions
                    .iter()
                    .map(|d| approx_text_width(d, DESC_FONT))
                    .fold(0.0f32, f32::max);
                let w = (tw.max(desc_w) + 34.0).max(84.0);
                let desc_h = if node.descriptions.is_empty() {
                    0.0
                } else {
                    10.0 + node.descriptions.len() as f32 * 16.0
                };
                let h = (th + 20.0 + desc_h).max(40.0);
                title_lines.push(lines);
                layout_nodes.push(LayoutNode {
                    width: w,
                    height: h,
                    shape: BorderShape::Rect,
                    group: node.group,
                });
            }
        }
    }

    let layout_groups: Vec<LayoutGroup> = graph
        .composites
        .iter()
        .map(|c| LayoutGroup {
            parent: c.parent,
            title_height: 28.0,
            min_width: approx_text_width(&c.title, STATE_FONT) + 36.0,
        })
        .collect();

    let layout_edges: Vec<LayoutEdge> = graph
        .edges
        .iter()
        .map(|e| LayoutEdge {
            from: e.from,
            to: e.to,
        })
        .collect();

    let has_labels = graph.edges.iter().any(|e| e.label.is_some());
    let laid = layout::compute(
        &layout_nodes,
        &layout_edges,
        &layout_groups,
        LayoutConfig {
            direction: graph.direction,
            node_sep: 40.0,
            rank_sep: if has_labels { 64.0 } else { 52.0 },
            group_sep: 36.0,
            group_pad: 18.0,
            padding: 24.0,
        },
    );

    let mut svg = SvgBuilder::new();

    // Composite state frames.
    for (i, comp) in graph.composites.iter().enumerate() {
        let Some(rect) = laid.groups[i] else {
            continue;
        };
        svg.rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            10.0,
            &theme.surface_alt,
            Some(&theme.border),
            1.4,
            None,
        );
        svg.line(
            rect.x,
            rect.y + 26.0,
            rect.right(),
            rect.y + 26.0,
            &theme.border,
            1.0,
            None,
        );
        svg.text_line(
            rect.x + 12.0,
            rect.y + 13.0,
            &comp.title,
            STATE_FONT,
            &theme.heading,
            true,
            false,
            false,
            TextAnchor::Start,
        );
    }

    // Transitions.
    for route in &laid.edges {
        svg.path(&route.path, "none", Some(&theme.edge), 1.5, None);
        svg.arrowhead(
            route.end.0,
            route.end.1,
            route.end_from.0,
            route.end_from.1,
            8.5,
            &theme.edge,
            Some(&theme.edge),
        );
    }
    for (edge, route) in graph.edges.iter().zip(&laid.edges) {
        if let Some(label) = &edge.label {
            svg.label_pill(
                route.label_pos.0,
                route.label_pos.1,
                label,
                EDGE_FONT,
                &theme.bg,
                Some(&theme.border),
                &theme.fg_muted,
            );
        }
    }

    // States.
    for ((node, rect), lines) in graph.nodes.iter().zip(&laid.nodes).zip(&title_lines) {
        match node.kind {
            StateKind::Start => {
                svg.circle(rect.cx(), rect.cy(), 9.0, &theme.accent, None, 0.0);
            }
            StateKind::End => {
                svg.circle(
                    rect.cx(),
                    rect.cy(),
                    10.5,
                    &theme.bg,
                    Some(&theme.accent),
                    2.0,
                );
                svg.circle(rect.cx(), rect.cy(), 5.5, &theme.accent, None, 0.0);
            }
            StateKind::Choice => {
                svg.polygon(
                    &[
                        (rect.cx(), rect.y),
                        (rect.right(), rect.cy()),
                        (rect.cx(), rect.bottom()),
                        (rect.x, rect.cy()),
                    ],
                    &theme.surface,
                    Some(&theme.accent),
                    1.6,
                );
            }
            StateKind::ForkJoin => {
                svg.rect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    3.0,
                    &theme.accent,
                    None,
                    0.0,
                    None,
                );
            }
            StateKind::Normal => {
                svg.rect(
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h,
                    10.0,
                    &theme.surface,
                    Some(&theme.border),
                    1.5,
                    None,
                );
                if node.descriptions.is_empty() {
                    svg.text_multiline(
                        rect.cx(),
                        rect.cy(),
                        lines,
                        STATE_FONT,
                        17.5,
                        &theme.fg,
                        true,
                        TextAnchor::Middle,
                    );
                } else {
                    let header_h = lines.len().max(1) as f32 * 17.5 + 14.0;
                    svg.text_multiline(
                        rect.cx(),
                        rect.y + header_h * 0.5,
                        lines,
                        STATE_FONT,
                        17.5,
                        &theme.fg,
                        true,
                        TextAnchor::Middle,
                    );
                    let div_y = rect.y + header_h;
                    svg.line(rect.x, div_y, rect.right(), div_y, &theme.border, 1.0, None);
                    for (di, desc) in node.descriptions.iter().enumerate() {
                        svg.text_line(
                            rect.x + 12.0,
                            div_y + 12.0 + di as f32 * 16.0,
                            desc,
                            DESC_FONT,
                            &theme.fg_muted,
                            false,
                            false,
                            false,
                            TextAnchor::Start,
                        );
                    }
                }
            }
        }
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::State,
        svg: svg.finish(laid.width, laid.height, &theme.bg),
        width: laid.width,
        height: laid.height,
    })
}

fn split_quoted_as(s: &str) -> Option<(String, String)> {
    let trimmed = s.trim();
    if let Some(after_open) = trimmed.strip_prefix('"') {
        if let Some(close) = after_open.find('"') {
            let label = clean_label(&after_open[..close]);
            let tail = after_open[close + 1..].trim();
            if let Some(id) = strip_kw_ci(tail, "as") {
                let id = id.trim();
                if !id.is_empty() {
                    return Some((label, id.to_string()));
                }
            }
        }
    }
    None
}

fn strip_kw_ci<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    if s.len() < kw.len() {
        return None;
    }
    let (head, tail) = s.split_at(kw.len());
    if head.eq_ignore_ascii_case(kw) && (tail.is_empty() || tail.starts_with(char::is_whitespace)) {
        Some(tail)
    } else {
        None
    }
}
