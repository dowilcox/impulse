//! Mermaid `flowchart` and `graph` parser and SVG renderer.
//!
//! Supports directions (`TD`, `TB`, `BT`, `LR`, `RL`), nested subgraphs,
//! all standard node shapes (`[]`, `()`, `([])`, `[[]]`, `[()]`, `(())`,
//! `((()))`, `{}`, `{{}}`, `[/ /]`, `[\ \]`, `[/ \]`, `[\ /]`, `>]`),
//! edge styles (`-->`, `---`, `-.->`, `-.-`, `==>`, `===`, `<-->`, `--o`,
//! `--x`), inline and pipe edge labels, chained links, `&` parallel links,
//! and `classDef` / `class` / `style` / `:::className`.

use std::collections::HashMap;

use crate::css_color::sanitize_css_color;

use super::layout::{
    self, BorderShape, Direction, LayoutConfig, LayoutEdge, LayoutGroup, LayoutNode,
};
use super::svg::{approx_text_width, clean_label, measure_multiline, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_EDGES, MAX_NODES, MAX_SUBGRAPHS,
};

const NODE_FONT: f32 = 13.0;
const NODE_LINE_H: f32 = 17.5;
const EDGE_FONT: f32 = 11.5;
const SUBGRAPH_FONT: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum NodeShape {
    #[default]
    Rect,
    Rounded,
    Stadium,
    Subroutine,
    Cylinder,
    Circle,
    DoubleCircle,
    Diamond,
    Hexagon,
    Parallelogram,
    ParallelogramAlt,
    Trapezoid,
    TrapezoidAlt,
    Asymmetric,
}

impl NodeShape {
    fn border_shape(self) -> BorderShape {
        match self {
            NodeShape::Diamond => BorderShape::Diamond,
            NodeShape::Circle | NodeShape::DoubleCircle => BorderShape::Ellipse,
            _ => BorderShape::Rect,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct NodeStyle {
    fill: Option<String>,
    stroke: Option<String>,
    color: Option<String>,
}

#[derive(Clone, Debug)]
struct FlowNode {
    label: String,
    shape: NodeShape,
    explicit_shape: bool,
    group: Option<usize>,
    class_name: Option<String>,
    style: NodeStyle,
}

#[derive(Clone, Debug)]
struct Subgraph {
    title: String,
    parent: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineStyle {
    Solid,
    Dotted,
    Thick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EndMarker {
    None,
    Arrow,
    Circle,
    Cross,
}

#[derive(Clone, Debug)]
struct FlowEdge {
    from: usize,
    to: usize,
    label: Option<String>,
    line: LineStyle,
    start_marker: EndMarker,
    end_marker: EndMarker,
}

#[derive(Default)]
struct Graph {
    direction: Direction,
    nodes: Vec<FlowNode>,
    node_index: HashMap<String, usize>,
    edges: Vec<FlowEdge>,
    subgraphs: Vec<Subgraph>,
    subgraph_stack: Vec<usize>,
    class_defs: HashMap<String, NodeStyle>,
}

impl Graph {
    fn ensure_node(
        &mut self,
        id: &str,
        label: Option<String>,
        shape: Option<NodeShape>,
        class_name: Option<String>,
    ) -> Result<usize, MermaidError> {
        let current_group = self.subgraph_stack.last().copied();
        if let Some(&idx) = self.node_index.get(id) {
            let node = &mut self.nodes[idx];
            if let Some(lbl) = label {
                if !lbl.is_empty() {
                    node.label = lbl;
                }
            }
            if let Some(sh) = shape {
                if !node.explicit_shape || sh != NodeShape::Rect {
                    node.shape = sh;
                    node.explicit_shape = true;
                }
            }
            if node.group.is_none() && current_group.is_some() {
                node.group = current_group;
            }
            if let Some(cls) = class_name {
                node.class_name = Some(cls);
            }
            return Ok(idx);
        }
        if self.nodes.len() >= MAX_NODES {
            return Err(MermaidError::TooComplex("too many nodes"));
        }
        let idx = self.nodes.len();
        let clean = label
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| id.to_string());
        self.nodes.push(FlowNode {
            label: clean,
            shape: shape.unwrap_or(NodeShape::Rect),
            explicit_shape: shape.is_some(),
            group: current_group,
            class_name,
            style: NodeStyle::default(),
        });
        self.node_index.insert(id.to_string(), idx);
        Ok(idx)
    }

    fn push_edge(&mut self, edge: FlowEdge) -> Result<(), MermaidError> {
        if self.edges.len() >= MAX_EDGES {
            return Err(MermaidError::TooComplex("too many edges"));
        }
        self.edges.push(edge);
        Ok(())
    }
}

pub(super) fn render(
    header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut graph = Graph::default();
    let header_tokens: Vec<&str> = header.split_whitespace().collect();
    if let Some(dir_tok) = header_tokens.get(1) {
        let cleaned = dir_tok.trim_end_matches(';');
        if let Some(dir) = Direction::parse(cleaned) {
            graph.direction = dir;
        }
    }

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }
        for stmt in split_statements(line) {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            parse_statement(stmt, &mut graph)?;
        }
    }

    if graph.nodes.is_empty() {
        return Err(MermaidError::ParseError(
            "flowchart contains no nodes".into(),
        ));
    }

    // Measure every node's label and box size.
    let mut wrapped_labels: Vec<Vec<String>> = Vec::with_capacity(graph.nodes.len());
    let mut layout_nodes: Vec<LayoutNode> = Vec::with_capacity(graph.nodes.len());

    for node in &graph.nodes {
        let max_chars = match node.shape {
            NodeShape::Diamond | NodeShape::Circle | NodeShape::DoubleCircle => 20,
            _ => 28,
        };
        let (lines, text_w, text_h) =
            measure_multiline(&node.label, NODE_FONT, NODE_LINE_H, max_chars);
        let (w, h) = match node.shape {
            NodeShape::Diamond => {
                // Diamond inscribed width/height needs ~1.65x so text stays inside edges.
                let side_w = (text_w + 34.0) * 1.45;
                let side_h = (text_h + 24.0) * 1.45;
                let w = side_w.max(side_h * 1.15).max(76.0);
                let h = side_h.max(w * 0.62).max(56.0);
                (w, h)
            }
            NodeShape::Circle | NodeShape::DoubleCircle => {
                let d = text_w.max(text_h)
                    + if node.shape == NodeShape::DoubleCircle {
                        36.0
                    } else {
                        28.0
                    };
                let d = d.max(48.0);
                (d, d)
            }
            NodeShape::Hexagon
            | NodeShape::Parallelogram
            | NodeShape::ParallelogramAlt
            | NodeShape::Trapezoid
            | NodeShape::TrapezoidAlt => ((text_w + 48.0).max(84.0), (text_h + 22.0).max(40.0)),
            NodeShape::Subroutine => ((text_w + 44.0).max(84.0), (text_h + 22.0).max(40.0)),
            NodeShape::Cylinder => ((text_w + 34.0).max(76.0), (text_h + 34.0).max(52.0)),
            NodeShape::Stadium => ((text_w + 40.0).max(78.0), (text_h + 22.0).max(40.0)),
            NodeShape::Asymmetric => ((text_w + 42.0).max(80.0), (text_h + 22.0).max(40.0)),
            NodeShape::Rect | NodeShape::Rounded => {
                ((text_w + 32.0).max(68.0), (text_h + 22.0).max(40.0))
            }
        };
        wrapped_labels.push(lines);
        layout_nodes.push(LayoutNode {
            width: w,
            height: h,
            shape: node.shape.border_shape(),
            group: node.group,
        });
    }

    let layout_groups: Vec<LayoutGroup> = graph
        .subgraphs
        .iter()
        .map(|sg| LayoutGroup {
            parent: sg.parent,
            title_height: if sg.title.is_empty() { 8.0 } else { 24.0 },
            min_width: approx_text_width(&sg.title, SUBGRAPH_FONT) + 32.0,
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

    let has_edge_labels = graph.edges.iter().any(|e| e.label.is_some());
    let config = LayoutConfig {
        direction: graph.direction,
        node_sep: 38.0,
        rank_sep: if has_edge_labels { 68.0 } else { 54.0 },
        group_sep: 34.0,
        group_pad: 18.0,
        padding: 24.0,
    };

    let laid = layout::compute(&layout_nodes, &layout_edges, &layout_groups, config);
    let mut svg = SvgBuilder::new();

    // 1. Render subgraphs outermost-first.
    let mut sg_depths: Vec<(usize, usize)> = (0..graph.subgraphs.len())
        .map(|i| {
            let mut d = 0;
            let mut cur = graph.subgraphs[i].parent;
            while let Some(p) = cur {
                d += 1;
                if d > graph.subgraphs.len() {
                    break;
                }
                cur = graph.subgraphs.get(p).and_then(|s| s.parent);
            }
            (i, d)
        })
        .collect();
    sg_depths.sort_by_key(|&(_, d)| d);

    for (i, _) in sg_depths {
        let Some(rect) = laid.groups[i] else {
            continue;
        };
        svg.rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            8.0,
            &theme.surface_alt,
            Some(&theme.border),
            1.2,
            Some("5,3"),
        );
        let title = &graph.subgraphs[i].title;
        if !title.is_empty() {
            svg.text_line(
                rect.x + 12.0,
                rect.y + 15.0,
                title,
                SUBGRAPH_FONT,
                &theme.fg_muted,
                true,
                false,
                false,
                TextAnchor::Start,
            );
        }
    }

    // 2. Render edges behind nodes (labels on top after edges).
    for (edge, route) in graph.edges.iter().zip(&laid.edges) {
        let (width, dash) = match edge.line {
            LineStyle::Solid => (1.5, None),
            LineStyle::Dotted => (1.5, Some("5,4")),
            LineStyle::Thick => (2.8, None),
        };
        svg.path(&route.path, "none", Some(&theme.edge), width, dash);
        draw_marker(
            &mut svg,
            edge.end_marker,
            route.end,
            route.end_from,
            &theme.edge,
            &theme.bg,
        );
        draw_marker(
            &mut svg,
            edge.start_marker,
            route.start,
            route.start_to,
            &theme.edge,
            &theme.bg,
        );
    }

    // 3. Render edge labels above connector paths.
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

    // 4. Render nodes on top.
    for ((node, rect), lines) in graph.nodes.iter().zip(&laid.nodes).zip(&wrapped_labels) {
        let class_style = node
            .class_name
            .as_deref()
            .and_then(|c| graph.class_defs.get(c));
        let fill = node
            .style
            .fill
            .as_deref()
            .or_else(|| class_style.and_then(|s| s.fill.as_deref()))
            .unwrap_or(&theme.surface);
        let stroke = node
            .style
            .stroke
            .as_deref()
            .or_else(|| class_style.and_then(|s| s.stroke.as_deref()))
            .unwrap_or(&theme.border);
        let fg = node
            .style
            .color
            .as_deref()
            .or_else(|| class_style.and_then(|s| s.color.as_deref()))
            .unwrap_or_else(|| {
                if node.style.fill.is_some() || class_style.is_some_and(|s| s.fill.is_some()) {
                    theme.readable_on(fill)
                } else {
                    &theme.fg
                }
            });

        draw_node_shape(&mut svg, *rect, node.shape, fill, stroke);
        let text_cy = if node.shape == NodeShape::Cylinder {
            rect.cy() + 4.0
        } else {
            rect.cy()
        };
        svg.text_multiline(
            rect.cx(),
            text_cy,
            lines,
            NODE_FONT,
            NODE_LINE_H,
            fg,
            false,
            TextAnchor::Middle,
        );
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Flowchart,
        svg: svg.finish(laid.width, laid.height, &theme.bg),
        width: laid.width,
        height: laid.height,
    })
}

fn draw_marker(
    svg: &mut SvgBuilder,
    marker: EndMarker,
    tip: (f32, f32),
    from: (f32, f32),
    stroke: &str,
    bg: &str,
) {
    match marker {
        EndMarker::None => {}
        EndMarker::Arrow => svg.arrowhead(tip.0, tip.1, from.0, from.1, 8.5, stroke, Some(stroke)),
        EndMarker::Circle => {
            let dx = tip.0 - from.0;
            let dy = tip.1 - from.1;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let cx = tip.0 - (dx / len) * 4.5;
            let cy = tip.1 - (dy / len) * 4.5;
            svg.circle(cx, cy, 4.0, bg, Some(stroke), 1.5);
        }
        EndMarker::Cross => svg.cross_marker(tip.0, tip.1, from.0, from.1, 8.0, stroke),
    }
}

fn draw_node_shape(
    svg: &mut SvgBuilder,
    r: layout::Rect,
    shape: NodeShape,
    fill: &str,
    stroke: &str,
) {
    let sw = 1.5;
    match shape {
        NodeShape::Rect => svg.rect(r.x, r.y, r.w, r.h, 4.0, fill, Some(stroke), sw, None),
        NodeShape::Rounded => svg.rect(r.x, r.y, r.w, r.h, 10.0, fill, Some(stroke), sw, None),
        NodeShape::Stadium => {
            svg.rect(r.x, r.y, r.w, r.h, r.h * 0.5, fill, Some(stroke), sw, None);
        }
        NodeShape::Subroutine => {
            svg.rect(r.x, r.y, r.w, r.h, 3.0, fill, Some(stroke), sw, None);
            svg.line(r.x + 8.0, r.y, r.x + 8.0, r.bottom(), stroke, sw, None);
            svg.line(
                r.right() - 8.0,
                r.y,
                r.right() - 8.0,
                r.bottom(),
                stroke,
                sw,
                None,
            );
        }
        NodeShape::Cylinder => {
            let ry = 8.0f32.min(r.h * 0.22);
            let rx = r.w * 0.5;
            let top_y = r.y + ry;
            let bot_y = r.bottom() - ry;
            let d = format!(
                "M {:.1} {:.1} L {:.1} {:.1} A {:.1} {:.1} 0 0 0 {:.1} {:.1} L {:.1} {:.1} Z",
                r.x,
                top_y,
                r.x,
                bot_y,
                rx,
                ry,
                r.right(),
                bot_y,
                r.right(),
                top_y
            );
            svg.path(&d, fill, Some(stroke), sw, None);
            svg.ellipse(r.cx(), top_y, rx, ry, fill, Some(stroke), sw);
        }
        NodeShape::Circle => {
            svg.circle(r.cx(), r.cy(), r.w.min(r.h) * 0.5, fill, Some(stroke), sw);
        }
        NodeShape::DoubleCircle => {
            let rad = r.w.min(r.h) * 0.5;
            svg.circle(r.cx(), r.cy(), rad, fill, Some(stroke), sw);
            svg.circle(
                r.cx(),
                r.cy(),
                (rad - 4.5).max(2.0),
                "none",
                Some(stroke),
                1.2,
            );
        }
        NodeShape::Diamond => {
            svg.polygon(
                &[
                    (r.cx(), r.y),
                    (r.right(), r.cy()),
                    (r.cx(), r.bottom()),
                    (r.x, r.cy()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::Hexagon => {
            let inset = 14.0f32.min(r.w * 0.22);
            svg.polygon(
                &[
                    (r.x + inset, r.y),
                    (r.right() - inset, r.y),
                    (r.right(), r.cy()),
                    (r.right() - inset, r.bottom()),
                    (r.x + inset, r.bottom()),
                    (r.x, r.cy()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::Parallelogram => {
            let skew = 12.0f32.min(r.w * 0.2);
            svg.polygon(
                &[
                    (r.x + skew, r.y),
                    (r.right(), r.y),
                    (r.right() - skew, r.bottom()),
                    (r.x, r.bottom()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::ParallelogramAlt => {
            let skew = 12.0f32.min(r.w * 0.2);
            svg.polygon(
                &[
                    (r.x, r.y),
                    (r.right() - skew, r.y),
                    (r.right(), r.bottom()),
                    (r.x + skew, r.bottom()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::Trapezoid => {
            let inset = 12.0f32.min(r.w * 0.2);
            svg.polygon(
                &[
                    (r.x + inset, r.y),
                    (r.right() - inset, r.y),
                    (r.right(), r.bottom()),
                    (r.x, r.bottom()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::TrapezoidAlt => {
            let inset = 12.0f32.min(r.w * 0.2);
            svg.polygon(
                &[
                    (r.x, r.y),
                    (r.right(), r.y),
                    (r.right() - inset, r.bottom()),
                    (r.x + inset, r.bottom()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
        NodeShape::Asymmetric => {
            let notch = 12.0f32.min(r.w * 0.2);
            svg.polygon(
                &[
                    (r.x, r.y),
                    (r.right() - notch, r.y),
                    (r.right(), r.cy()),
                    (r.right() - notch, r.bottom()),
                    (r.x, r.bottom()),
                    (r.x + notch * 0.7, r.cy()),
                ],
                fill,
                Some(stroke),
                sw,
            );
        }
    }
}

/// Splits a line on `;` outside quotes and brackets.
fn split_statements(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut depth = 0i32;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            '[' | '(' | '{' if !in_quotes => depth += 1,
            ']' | ')' | '}' if !in_quotes => depth = (depth - 1).max(0),
            ';' if !in_quotes && depth == 0 => {
                parts.push(&line[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= line.len() {
        parts.push(&line[start..]);
    }
    parts
}

fn parse_statement(stmt: &str, graph: &mut Graph) -> Result<(), MermaidError> {
    // End of subgraph.
    if stmt.eq_ignore_ascii_case("end") {
        graph.subgraph_stack.pop();
        return Ok(());
    }

    // Subgraph start: `subgraph id [Title]` or `subgraph "Title"` or `subgraph Title`
    if let Some(rest) = strip_keyword(stmt, "subgraph") {
        if graph.subgraphs.len() >= MAX_SUBGRAPHS {
            return Err(MermaidError::TooComplex("too many subgraphs"));
        }
        let rest = rest.trim();
        let title = parse_subgraph_title(rest);
        let parent = graph.subgraph_stack.last().copied();
        let idx = graph.subgraphs.len();
        graph.subgraphs.push(Subgraph { title, parent });
        graph.subgraph_stack.push(idx);
        return Ok(());
    }

    // Direction inside subgraph (or top-level override).
    if let Some(rest) = strip_keyword(stmt, "direction") {
        if graph.subgraph_stack.is_empty() {
            if let Some(dir) = Direction::parse(rest) {
                graph.direction = dir;
            }
        }
        return Ok(());
    }

    // Styling directives.
    if let Some(rest) = strip_keyword(stmt, "classDef") {
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        if let (Some(name), Some(props)) = (parts.next(), parts.next()) {
            graph
                .class_defs
                .insert(name.to_string(), parse_style_props(props));
        }
        return Ok(());
    }
    if let Some(rest) = strip_keyword(stmt, "class") {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() >= 2 {
            let class_name = tokens[tokens.len() - 1];
            let ids_part = tokens[..tokens.len() - 1].join(" ");
            for id in ids_part.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(&idx) = graph.node_index.get(id) {
                    graph.nodes[idx].class_name = Some(class_name.to_string());
                }
            }
        }
        return Ok(());
    }
    if let Some(rest) = strip_keyword(stmt, "style") {
        let mut parts = rest.trim().splitn(2, char::is_whitespace);
        if let (Some(id), Some(props)) = (parts.next(), parts.next()) {
            let style = parse_style_props(props);
            if let Some(&idx) = graph.node_index.get(id) {
                graph.nodes[idx].style = style;
            }
        }
        return Ok(());
    }
    if strip_keyword(stmt, "linkStyle").is_some() || strip_keyword(stmt, "click").is_some() {
        return Ok(());
    }

    // Node(s) and optional chain of edges: `A & B --> |yes| C --> D`
    let mut cursor = stmt;
    let (mut prev_nodes, mut rest) = parse_node_group(cursor, graph)?;
    if prev_nodes.is_empty() {
        return Ok(());
    }
    loop {
        cursor = rest.trim_start();
        if cursor.is_empty() {
            break;
        }
        let Some((edge_spec, after_edge)) = parse_edge_operator(cursor) else {
            break;
        };
        let (next_nodes, after_next) = parse_node_group(after_edge, graph)?;
        if next_nodes.is_empty() {
            break;
        }
        for &from in &prev_nodes {
            for &to in &next_nodes {
                graph.push_edge(FlowEdge {
                    from,
                    to,
                    label: edge_spec.label.clone(),
                    line: edge_spec.line,
                    start_marker: edge_spec.start_marker,
                    end_marker: edge_spec.end_marker,
                })?;
            }
        }
        prev_nodes = next_nodes;
        rest = after_next;
    }

    Ok(())
}

fn parse_subgraph_title(rest: &str) -> String {
    if rest.is_empty() {
        return String::new();
    }
    if rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2 {
        return clean_label(rest);
    }
    if let Some(bracket) = rest.find('[') {
        if rest.ends_with(']') && bracket > 0 {
            return clean_label(&rest[bracket + 1..rest.len() - 1]);
        }
    }
    clean_label(rest)
}

fn strip_keyword<'a>(stmt: &'a str, kw: &str) -> Option<&'a str> {
    let tail = stmt.strip_prefix(kw)?;
    (tail.is_empty() || tail.starts_with(char::is_whitespace)).then_some(tail)
}

fn parse_style_props(props: &str) -> NodeStyle {
    let mut style = NodeStyle::default();
    for pair in props.split(',') {
        let Some((k, v)) = pair.split_once(':') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        let safe = sanitize_css_color(v, "");
        if safe.is_empty() {
            continue;
        }
        match k.as_str() {
            "fill" => style.fill = Some(safe),
            "stroke" => style.stroke = Some(safe),
            "color" => style.color = Some(safe),
            _ => {}
        }
    }
    style
}

/// Parses one or more `&`-separated node specifications at the start of `input`.
fn parse_node_group<'a>(
    mut input: &'a str,
    graph: &mut Graph,
) -> Result<(Vec<usize>, &'a str), MermaidError> {
    let mut nodes = Vec::new();
    loop {
        input = input.trim_start();
        let Some((idx, after)) = parse_single_node(input, graph)? else {
            break;
        };
        nodes.push(idx);
        let trimmed = after.trim_start();
        if let Some(more) = trimmed.strip_prefix('&') {
            input = more;
        } else {
            return Ok((nodes, after));
        }
    }
    Ok((nodes, input))
}

/// Parses a single node: `id`, optional shape/label delimiter, optional `:::class`.
fn parse_single_node<'a>(
    input: &'a str,
    graph: &mut Graph,
) -> Result<Option<(usize, &'a str)>, MermaidError> {
    let input = input.trim_start();
    if input.is_empty() {
        return Ok(None);
    }

    // Read node identifier up to whitespace, shape opener, `&`, `:::`, or edge start.
    let bytes = input.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        let ch = input[end..].chars().next().unwrap();
        if ch.is_whitespace()
            || matches!(ch, '[' | '(' | '{' | '>' | '&' | ';' | '<')
            || input[end..].starts_with(":::")
            || input[end..].starts_with("--")
            || input[end..].starts_with("==")
            || input[end..].starts_with("-.")
            || input[end..].starts_with("o--")
            || input[end..].starts_with("x--")
        {
            break;
        }
        end += ch.len_utf8();
    }
    if end == 0 {
        return Ok(None);
    }
    let id = &input[..end];
    let mut rest = &input[end..];

    let mut label = None;
    let mut shape = None;
    if let Some((sh, raw_label, after_shape)) = parse_shape_label(rest) {
        shape = Some(sh);
        label = Some(clean_label(raw_label));
        rest = after_shape;
    }

    let mut class_name = None;
    if let Some(after_colons) = rest.strip_prefix(":::") {
        let cls_end = after_colons
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-'))
            .unwrap_or(after_colons.len());
        if cls_end > 0 {
            class_name = Some(after_colons[..cls_end].to_string());
            rest = &after_colons[cls_end..];
        }
    }

    let idx = graph.ensure_node(id, label, shape, class_name)?;
    Ok(Some((idx, rest)))
}

/// Matches any Mermaid flowchart node shape delimiter at the start of `s`.
fn parse_shape_label(s: &str) -> Option<(NodeShape, &str, &str)> {
    // Disambiguate `[/...]` (Parallelogram `/]` vs Trapezoid `\]`) and
    // `[\...]` (ParallelogramAlt `\]` vs TrapezoidAlt `/]`) by picking the
    // earliest closing delimiter outside quotes so two nodes on one line
    // (`A[/Trap\] --> B[/Para/]`) don't match across each other.
    if let Some(after_open) = s.strip_prefix("[/") {
        return pick_earliest_close(
            after_open,
            ("/]", NodeShape::Parallelogram),
            ("\\]", NodeShape::Trapezoid),
        );
    }
    if let Some(after_open) = s.strip_prefix("[\\") {
        return pick_earliest_close(
            after_open,
            ("\\]", NodeShape::ParallelogramAlt),
            ("/]", NodeShape::TrapezoidAlt),
        );
    }

    // Ordered longest-delimiter first so `(((` matches before `((` before `(`.
    const SHAPES: &[(&str, &str, NodeShape)] = &[
        ("(((", ")))", NodeShape::DoubleCircle),
        ("((", "))", NodeShape::Circle),
        ("([", "])", NodeShape::Stadium),
        ("[[", "]]", NodeShape::Subroutine),
        ("[(", ")]", NodeShape::Cylinder),
        ("{{", "}}", NodeShape::Hexagon),
        (">", "]", NodeShape::Asymmetric),
        ("[", "]", NodeShape::Rect),
        ("(", ")", NodeShape::Rounded),
        ("{", "}", NodeShape::Diamond),
    ];

    for &(open, close, shape) in SHAPES {
        if let Some(after_open) = s.strip_prefix(open) {
            if let Some(close_pos) = find_closing(after_open, close) {
                let inner = &after_open[..close_pos];
                let after = &after_open[close_pos + close.len()..];
                return Some((shape, inner, after));
            }
        }
    }
    None
}

fn pick_earliest_close<'a>(
    after_open: &'a str,
    first: (&str, NodeShape),
    second: (&str, NodeShape),
) -> Option<(NodeShape, &'a str, &'a str)> {
    let a = find_closing(after_open, first.0).map(|pos| (pos, first.0.len(), first.1));
    let b = find_closing(after_open, second.0).map(|pos| (pos, second.0.len(), second.1));
    let (pos, len, shape) = match (a, b) {
        (Some(x), Some(y)) => {
            if x.0 <= y.0 {
                x
            } else {
                y
            }
        }
        (Some(x), None) => x,
        (None, Some(y)) => y,
        (None, None) => return None,
    };
    Some((shape, &after_open[..pos], &after_open[pos + len..]))
}

/// Finds `close` outside matching double quotes (and for single-char closers,
/// handles balanced inner brackets of the same pair).
fn find_closing(s: &str, close: &str) -> Option<usize> {
    let mut in_quotes = false;
    let bytes = s.as_bytes();
    let close_bytes = close.as_bytes();
    let mut i = 0;
    while i + close_bytes.len() <= bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && &bytes[i..i + close_bytes.len()] == close_bytes {
            return Some(i);
        }
        i += 1;
    }
    None
}

struct EdgeSpec {
    line: LineStyle,
    start_marker: EndMarker,
    end_marker: EndMarker,
    label: Option<String>,
}

/// Parses a Mermaid flowchart edge operator (with optional inline or `|...|` label).
fn parse_edge_operator(input: &str) -> Option<(EdgeSpec, &str)> {
    let s = input.trim_start();
    if s.is_empty() {
        return None;
    }

    // 1. Inline-label forms:
    //    `-- label -->`, `-- label ---`, `-. label .->`, `-. label .-`,
    //    `== label ==>`, `== label ===`
    if let Some((spec, rest)) = parse_inline_label_edge(s) {
        return Some((spec, rest));
    }

    // 2. Standard operator forms, optionally followed by `|label|`.
    let (start_marker, after_start) = if let Some(r) = s.strip_prefix('<') {
        (EndMarker::Arrow, r)
    } else if s.starts_with("o--") || s.starts_with("o-.") || s.starts_with("o==") {
        (EndMarker::Circle, &s[1..])
    } else if s.starts_with("x--") || s.starts_with("x-.") || s.starts_with("x==") {
        (EndMarker::Cross, &s[1..])
    } else {
        (EndMarker::None, s)
    };

    let (line, after_body, end_marker) = if after_start.starts_with("-.") {
        // Dotted: `-.->`, `-..->`, `-.-`, `-.-o`, `-.-x`
        let mut i = 1; // past initial '-'
        let b = after_start.as_bytes();
        while i < b.len() && (b[i] == b'.' || b[i] == b'-') {
            i += 1;
        }
        if i < 3 {
            return None;
        }
        let tail = &after_start[i..];
        let (em, rest) = take_end_marker(tail);
        (LineStyle::Dotted, rest, em)
    } else if after_start.starts_with("==") {
        let i = after_start.bytes().take_while(|&b| b == b'=').count();
        let tail = &after_start[i..];
        let (em, rest) = take_end_marker(tail);
        if i < 2 || (i == 2 && em == EndMarker::None) {
            return None;
        }
        (LineStyle::Thick, rest, em)
    } else if after_start.starts_with("--") {
        let i = after_start.bytes().take_while(|&b| b == b'-').count();
        let tail = &after_start[i..];
        let (em, rest) = take_end_marker(tail);
        if i == 2 && em == EndMarker::None && start_marker == EndMarker::None {
            return None;
        }
        (LineStyle::Solid, rest, em)
    } else {
        return None;
    };

    let after_op = after_body.trim_start();
    let (label, rest) = if let Some(after_pipe) = after_op.strip_prefix('|') {
        if let Some(end_pipe) = after_pipe.find('|') {
            let lbl = clean_label(&after_pipe[..end_pipe]);
            (
                (!lbl.is_empty()).then_some(lbl),
                &after_pipe[end_pipe + 1..],
            )
        } else {
            (None, after_body)
        }
    } else {
        (None, after_body)
    };

    Some((
        EdgeSpec {
            line,
            start_marker,
            end_marker,
            label,
        },
        rest,
    ))
}

fn take_end_marker(s: &str) -> (EndMarker, &str) {
    if let Some(r) = s.strip_prefix('>') {
        (EndMarker::Arrow, r)
    } else if let Some(r) = s.strip_prefix('o') {
        if r.is_empty() || r.starts_with(|c: char| c.is_whitespace() || c == '|') {
            (EndMarker::Circle, r)
        } else {
            (EndMarker::None, s)
        }
    } else if let Some(r) = s.strip_prefix('x') {
        if r.is_empty() || r.starts_with(|c: char| c.is_whitespace() || c == '|') {
            (EndMarker::Cross, r)
        } else {
            (EndMarker::None, s)
        }
    } else {
        (EndMarker::None, s)
    }
}

fn parse_inline_label_edge(s: &str) -> Option<(EdgeSpec, &str)> {
    // Dotted inline: `-. text .->` or `-. text .-`
    if let Some(after) = s.strip_prefix("-. ") {
        if let Some(pos) = after.find(".->") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Dotted,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::Arrow,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 3..],
            ));
        }
        if let Some(pos) = after.find(".-") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Dotted,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::None,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 2..],
            ));
        }
    }
    // Thick inline: `== text ==>` or `== text ===`
    if let Some(after) = s.strip_prefix("== ") {
        if let Some(pos) = after.find("==>") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Thick,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::Arrow,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 3..],
            ));
        }
        if let Some(pos) = after.find("===") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Thick,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::None,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 3..],
            ));
        }
    }
    // Solid inline: `-- text -->` or `-- text ---`
    if let Some(after) = s.strip_prefix("-- ") {
        if let Some(pos) = after.find("-->") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Solid,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::Arrow,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 3..],
            ));
        }
        if let Some(pos) = after.find("---") {
            let lbl = clean_label(&after[..pos]);
            return Some((
                EdgeSpec {
                    line: LineStyle::Solid,
                    start_marker: EndMarker::None,
                    end_marker: EndMarker::None,
                    label: (!lbl.is_empty()).then_some(lbl),
                },
                &after[pos + 3..],
            ));
        }
    }
    None
}
