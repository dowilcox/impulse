//! Mermaid `classDiagram` parser and SVG renderer.
//!
//! Supports `class Name { ... }` blocks, `Name : member` shorthand, generics
//! (`~T~` rendered as `<T>`), stereotypes (`<<interface>>`, `<<abstract>>`,
//! etc.), visibility markers (`+`, `-`, `#`, `~`), separate attribute and
//! method compartments, `namespace Name { ... }`, `direction`, and all UML
//! relationships (`<|--`, `--|>`, `*--`, `--*`, `o--`, `--o`, `-->`, `<--`,
//! `--`, `<|..`, `..|>`, `..>`, `<..`, `..`) with cardinality & labels.

use std::collections::HashMap;

use super::layout::{
    self, BorderShape, Direction, LayoutConfig, LayoutEdge, LayoutGroup, LayoutNode,
};
use super::svg::{approx_text_width, clean_label, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_EDGES, MAX_NODES, MAX_SUBGRAPHS,
};

const TITLE_FONT: f32 = 13.0;
const STEREO_FONT: f32 = 10.5;
const MEMBER_FONT: f32 = 11.5;
const MEMBER_LINE_H: f32 = 17.0;
const EDGE_FONT: f32 = 11.0;

#[derive(Clone, Debug)]
struct ClassNode {
    display: String,
    stereotype: Option<String>,
    fields: Vec<String>,
    methods: Vec<String>,
    group: Option<usize>,
}

#[derive(Clone, Debug)]
struct Namespace {
    name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelEnd {
    None,
    Triangle,
    Arrow,
    FilledDiamond,
    HollowDiamond,
}

#[derive(Clone, Debug)]
struct ClassRelation {
    from: usize,
    to: usize,
    start_end: RelEnd,
    finish_end: RelEnd,
    dashed: bool,
    label: Option<String>,
    from_card: Option<String>,
    to_card: Option<String>,
}

#[derive(Default)]
struct ClassGraph {
    direction: Direction,
    classes: Vec<ClassNode>,
    index: HashMap<String, usize>,
    relations: Vec<ClassRelation>,
    namespaces: Vec<Namespace>,
    current_ns: Option<usize>,
}

impl ClassGraph {
    fn ensure_class(&mut self, raw_name: &str) -> Result<usize, MermaidError> {
        let name = raw_name.trim().trim_matches('`');
        let base_key = name.split('~').next().unwrap_or(name).trim();
        let display = format_generics(name);
        if let Some(&idx) = self.index.get(base_key) {
            if name.contains('~') && !self.classes[idx].display.contains('<') {
                self.classes[idx].display = display;
            }
            if self.classes[idx].group.is_none() && self.current_ns.is_some() {
                self.classes[idx].group = self.current_ns;
            }
            return Ok(idx);
        }
        if self.classes.len() >= MAX_NODES {
            return Err(MermaidError::TooComplex("too many classes"));
        }
        let idx = self.classes.len();
        self.classes.push(ClassNode {
            display,
            stereotype: None,
            fields: Vec::new(),
            methods: Vec::new(),
            group: self.current_ns,
        });
        self.index.insert(base_key.to_string(), idx);
        Ok(idx)
    }

    fn add_member(&mut self, idx: usize, raw: &str) {
        let member = format_generics(raw.trim());
        if member.is_empty() {
            return;
        }
        if member.starts_with("<<") && member.ends_with(">>") {
            self.classes[idx].stereotype = Some(member);
        } else if member.contains('(') && member.contains(')') {
            self.classes[idx].methods.push(member);
        } else {
            self.classes[idx].fields.push(member);
        }
    }
}

pub(super) fn render(
    _header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut graph = ClassGraph::default();
    let mut open_class: Option<usize> = None;

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }

        if let Some(cls_idx) = open_class {
            if line == "}" {
                open_class = None;
                continue;
            }
            if let Some(before) = line.strip_suffix('}') {
                let inner = before.trim();
                if !inner.is_empty() {
                    graph.add_member(cls_idx, inner);
                }
                open_class = None;
                continue;
            }
            graph.add_member(cls_idx, line);
            continue;
        }

        if line == "}" {
            graph.current_ns = None;
            continue;
        }

        if let Some(rest) = super::strip_keyword_ci(line, "direction") {
            if let Some(dir) = Direction::parse(rest) {
                graph.direction = dir;
            }
            continue;
        }

        if let Some(rest) = super::strip_keyword_ci(line, "namespace") {
            let name = rest.trim().trim_end_matches('{').trim();
            if !name.is_empty() {
                if graph.namespaces.len() >= MAX_SUBGRAPHS {
                    return Err(MermaidError::TooComplex("too many namespaces"));
                }
                let ns_idx = graph.namespaces.len();
                graph.namespaces.push(Namespace {
                    name: clean_label(name),
                });
                graph.current_ns = Some(ns_idx);
            }
            continue;
        }

        if super::strip_keyword_ci(line, "note").is_some()
            || super::strip_keyword_ci(line, "style").is_some()
            || super::strip_keyword_ci(line, "classDef").is_some()
            || super::strip_keyword_ci(line, "cssClass").is_some()
            || super::strip_keyword_ci(line, "link").is_some()
            || super::strip_keyword_ci(line, "click").is_some()
        {
            continue;
        }

        // `<<interface>> Foo`
        if line.starts_with("<<") {
            if let Some(end) = line.find(">>") {
                let stereo = line[..end + 2].to_string();
                let name = line[end + 2..].trim();
                if !name.is_empty() {
                    let idx = graph.ensure_class(name)?;
                    graph.classes[idx].stereotype = Some(stereo);
                }
            }
            continue;
        }

        // `class Name { ...` or `class Name`
        if let Some(rest) = super::strip_keyword_ci(line, "class") {
            let rest = rest.trim();
            if let Some(open_pos) = rest.find('{') {
                let name_part = rest[..open_pos].trim();
                // Handle optional `["Display Name"]` alias
                let (name, alias) = parse_class_name_alias(name_part);
                if !name.is_empty() {
                    let idx = graph.ensure_class(name)?;
                    if let Some(a) = alias {
                        graph.classes[idx].display = a;
                    }
                    let after_open = rest[open_pos + 1..].trim();
                    if let Some(before_close) = after_open.strip_suffix('}') {
                        let inner = before_close.trim();
                        if !inner.is_empty() {
                            graph.add_member(idx, inner);
                        }
                    } else {
                        if !after_open.is_empty() {
                            graph.add_member(idx, after_open);
                        }
                        open_class = Some(idx);
                    }
                }
            } else {
                let (name, alias) = parse_class_name_alias(rest);
                if !name.is_empty() {
                    let idx = graph.ensure_class(name)?;
                    if let Some(a) = alias {
                        graph.classes[idx].display = a;
                    }
                }
            }
            continue;
        }

        // Relationship line.
        if let Some(rel) = parse_relation(line, &mut graph)? {
            if graph.relations.len() >= MAX_EDGES {
                return Err(MermaidError::TooComplex("too many relationships"));
            }
            graph.relations.push(rel);
            continue;
        }

        // `ClassName : +int field` shorthand.
        if let Some((cls_name, member)) = line.split_once(':') {
            let cls_name = cls_name.trim();
            if !cls_name.is_empty() && !cls_name.contains(' ') {
                let idx = graph.ensure_class(cls_name)?;
                graph.add_member(idx, member);
            }
        }
    }

    if graph.classes.is_empty() {
        return Err(MermaidError::ParseError(
            "class diagram contains no classes".into(),
        ));
    }

    // Measure class boxes.
    let mut layout_nodes = Vec::with_capacity(graph.classes.len());
    let mut header_heights = Vec::with_capacity(graph.classes.len());
    for cls in &graph.classes {
        let title_w = approx_text_width(&cls.display, TITLE_FONT) + 28.0;
        let stereo_w = cls
            .stereotype
            .as_deref()
            .map_or(0.0, |s| approx_text_width(s, STEREO_FONT) + 24.0);
        let fields_w = cls
            .fields
            .iter()
            .map(|f| approx_text_width(f, MEMBER_FONT) * 1.06 + 24.0)
            .fold(0.0f32, f32::max);
        let methods_w = cls
            .methods
            .iter()
            .map(|m| approx_text_width(m, MEMBER_FONT) * 1.06 + 24.0)
            .fold(0.0f32, f32::max);
        let w = title_w
            .max(stereo_w)
            .max(fields_w)
            .max(methods_w)
            .max(116.0);

        let header_h = if cls.stereotype.is_some() { 44.0 } else { 32.0 };
        header_heights.push(header_h);
        let mut h = header_h;
        if !cls.fields.is_empty() {
            h += 10.0 + cls.fields.len() as f32 * MEMBER_LINE_H;
        }
        if !cls.methods.is_empty() {
            h += 10.0 + cls.methods.len() as f32 * MEMBER_LINE_H;
        }
        layout_nodes.push(LayoutNode {
            width: w,
            height: h.max(36.0),
            shape: BorderShape::Rect,
            group: cls.group,
        });
    }

    let layout_groups: Vec<LayoutGroup> = graph
        .namespaces
        .iter()
        .map(|ns| LayoutGroup {
            parent: None,
            title_height: 24.0,
            min_width: approx_text_width(&ns.name, TITLE_FONT) + 32.0,
        })
        .collect();

    let layout_edges: Vec<LayoutEdge> = graph
        .relations
        .iter()
        .map(|r| LayoutEdge {
            from: r.from,
            to: r.to,
        })
        .collect();

    let laid = layout::compute(
        &layout_nodes,
        &layout_edges,
        &layout_groups,
        LayoutConfig {
            direction: graph.direction,
            node_sep: 44.0,
            rank_sep: 68.0,
            group_sep: 36.0,
            group_pad: 18.0,
            padding: 24.0,
        },
    );

    let mut svg = SvgBuilder::new();

    // Namespaces.
    for (i, ns) in graph.namespaces.iter().enumerate() {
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
        svg.text_line(
            rect.x + 12.0,
            rect.y + 14.0,
            &ns.name,
            12.0,
            &theme.fg_muted,
            true,
            false,
            false,
            TextAnchor::Start,
        );
    }

    // Relationships.
    for (rel, route) in graph.relations.iter().zip(&laid.edges) {
        let dash = rel.dashed.then_some("5,4");
        svg.path(&route.path, "none", Some(&theme.edge), 1.5, dash);
        draw_rel_end(&mut svg, rel.finish_end, route.end, route.end_from, theme);
        draw_rel_end(&mut svg, rel.start_end, route.start, route.start_to, theme);
    }
    for (rel, route) in graph.relations.iter().zip(&laid.edges) {
        if let Some(label) = &rel.label {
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
        if let Some(card) = &rel.from_card {
            let p = offset_along(route.start, route.start_to, 18.0, -10.0);
            svg.text_line(
                p.0,
                p.1,
                card,
                10.5,
                &theme.fg_muted,
                false,
                false,
                false,
                TextAnchor::Middle,
            );
        }
        if let Some(card) = &rel.to_card {
            let p = offset_along(route.end, route.end_from, 18.0, -10.0);
            svg.text_line(
                p.0,
                p.1,
                card,
                10.5,
                &theme.fg_muted,
                false,
                false,
                false,
                TextAnchor::Middle,
            );
        }
    }

    // Class boxes.
    for ((cls, rect), &header_h) in graph.classes.iter().zip(&laid.nodes).zip(&header_heights) {
        svg.rect(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            6.0,
            &theme.surface,
            Some(&theme.border),
            1.5,
            None,
        );
        // Header tint.
        svg.rect(
            rect.x + 0.75,
            rect.y + 0.75,
            rect.w - 1.5,
            header_h - 0.75,
            5.0,
            &theme.surface_alt,
            None,
            0.0,
            None,
        );
        if let Some(stereo) = &cls.stereotype {
            svg.text_line(
                rect.cx(),
                rect.y + 13.0,
                stereo,
                STEREO_FONT,
                &theme.accent,
                false,
                true,
                false,
                TextAnchor::Middle,
            );
            svg.text_line(
                rect.cx(),
                rect.y + 30.0,
                &cls.display,
                TITLE_FONT,
                &theme.heading,
                true,
                false,
                false,
                TextAnchor::Middle,
            );
        } else {
            svg.text_line(
                rect.cx(),
                rect.y + header_h * 0.5,
                &cls.display,
                TITLE_FONT,
                &theme.heading,
                true,
                false,
                false,
                TextAnchor::Middle,
            );
        }

        let mut y = rect.y + header_h;
        if !cls.fields.is_empty() {
            svg.line(rect.x, y, rect.right(), y, &theme.border, 1.0, None);
            y += 5.0;
            for field in &cls.fields {
                svg.text_line(
                    rect.x + 10.0,
                    y + MEMBER_LINE_H * 0.5,
                    field,
                    MEMBER_FONT,
                    &theme.fg,
                    false,
                    false,
                    true,
                    TextAnchor::Start,
                );
                y += MEMBER_LINE_H;
            }
            y += 5.0;
        }
        if !cls.methods.is_empty() {
            svg.line(rect.x, y, rect.right(), y, &theme.border, 1.0, None);
            y += 5.0;
            for method in &cls.methods {
                svg.text_line(
                    rect.x + 10.0,
                    y + MEMBER_LINE_H * 0.5,
                    method,
                    MEMBER_FONT,
                    &theme.fg,
                    false,
                    false,
                    true,
                    TextAnchor::Start,
                );
                y += MEMBER_LINE_H;
            }
        }
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Class,
        svg: svg.finish(laid.width, laid.height, &theme.bg),
        width: laid.width,
        height: laid.height,
    })
}

fn draw_rel_end(
    svg: &mut SvgBuilder,
    end: RelEnd,
    tip: (f32, f32),
    from: (f32, f32),
    theme: &MermaidTheme,
) {
    match end {
        RelEnd::None => {}
        RelEnd::Triangle => {
            svg.arrowhead(
                tip.0,
                tip.1,
                from.0,
                from.1,
                10.5,
                &theme.edge,
                Some(&theme.bg),
            );
        }
        RelEnd::Arrow => {
            svg.arrowhead(tip.0, tip.1, from.0, from.1, 9.0, &theme.edge, None);
        }
        RelEnd::FilledDiamond => {
            svg.diamond_marker(tip.0, tip.1, from.0, from.1, 12.0, &theme.edge, &theme.edge);
        }
        RelEnd::HollowDiamond => {
            svg.diamond_marker(tip.0, tip.1, from.0, from.1, 12.0, &theme.edge, &theme.bg);
        }
    }
}

fn offset_along(origin: (f32, f32), toward: (f32, f32), dist: f32, perp: f32) -> (f32, f32) {
    let dx = toward.0 - origin.0;
    let dy = toward.1 - origin.1;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    (
        origin.0 + ux * dist - uy * perp,
        origin.1 + uy * dist + ux * perp,
    )
}

/// Converts Mermaid's tilde generic syntax (`List~T~`, `Map~String, List~Int~~`)
/// into angle brackets (`List<T>`, `Map<String, List<Int>>`) while preserving
/// leading `~` package-private UML visibility markers.
fn format_generics(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for (i, &ch) in chars.iter().enumerate() {
        if ch != '~' {
            out.push(ch);
            continue;
        }
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1).copied();
        let opens = prev.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && next.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '?');
        if opens {
            out.push('<');
            depth += 1;
        } else if depth > 0 {
            out.push('>');
            depth -= 1;
        } else {
            out.push('~');
        }
    }
    out
}

fn parse_class_name_alias(s: &str) -> (&str, Option<String>) {
    let s = s.trim();
    if let Some(pos) = s.find('[') {
        if s.ends_with(']') && pos > 0 {
            let name = s[..pos].trim();
            let alias = clean_label(&s[pos + 1..s.len() - 1]);
            return (name, (!alias.is_empty()).then_some(alias));
        }
    }
    (s.split_whitespace().next().unwrap_or(""), None)
}

fn parse_relation(
    line: &str,
    graph: &mut ClassGraph,
) -> Result<Option<ClassRelation>, MermaidError> {
    // Ordered longest operator first.
    const OPS: &[(&str, RelEnd, RelEnd, bool)] = &[
        ("<|--", RelEnd::Triangle, RelEnd::None, false),
        ("--|>", RelEnd::None, RelEnd::Triangle, false),
        ("<|..", RelEnd::Triangle, RelEnd::None, true),
        ("..|>", RelEnd::None, RelEnd::Triangle, true),
        ("*--", RelEnd::FilledDiamond, RelEnd::None, false),
        ("--*", RelEnd::None, RelEnd::FilledDiamond, false),
        ("o--", RelEnd::HollowDiamond, RelEnd::None, false),
        ("--o", RelEnd::None, RelEnd::HollowDiamond, false),
        ("<-->", RelEnd::Arrow, RelEnd::Arrow, false),
        ("<..>", RelEnd::Arrow, RelEnd::Arrow, true),
        ("-->", RelEnd::None, RelEnd::Arrow, false),
        ("<--", RelEnd::Arrow, RelEnd::None, false),
        ("..>", RelEnd::None, RelEnd::Arrow, true),
        ("<..", RelEnd::Arrow, RelEnd::None, true),
        ("--", RelEnd::None, RelEnd::None, false),
        ("..", RelEnd::None, RelEnd::None, true),
    ];

    let (head, label) = match line.split_once(':') {
        Some((h, l)) => {
            let lbl = clean_label(l);
            (h, (!lbl.is_empty()).then_some(lbl))
        }
        None => (line, None),
    };

    for &(op, start_end, finish_end, dashed) in OPS {
        if let Some(pos) = find_op_outside_quotes(head, op) {
            let left = head[..pos].trim();
            let right = head[pos + op.len()..].trim();
            let (from_name, from_card) = split_side(left, true);
            let (to_name, to_card) = split_side(right, false);
            if from_name.is_empty() || to_name.is_empty() {
                continue;
            }
            let from = graph.ensure_class(from_name)?;
            let to = graph.ensure_class(to_name)?;
            return Ok(Some(ClassRelation {
                from,
                to,
                start_end,
                finish_end,
                dashed,
                label,
                from_card,
                to_card,
            }));
        }
    }
    Ok(None)
}

fn find_op_outside_quotes(s: &str, op: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let op_bytes = op.as_bytes();
    let mut in_quotes = false;
    let mut i = 0;
    while i + op_bytes.len() <= bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes && &bytes[i..i + op_bytes.len()] == op_bytes {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Extracts `(class_name, optional_cardinality)` from `Foo "1"` (left side) or
/// `"0..*" Bar` (right side).
fn split_side(side: &str, is_left: bool) -> (&str, Option<String>) {
    let s = side.trim();
    if is_left {
        if let Some(q_start) = s.find('"') {
            if let Some(q_end) = s[q_start + 1..].find('"') {
                let name = s[..q_start].trim();
                let card = s[q_start + 1..q_start + 1 + q_end].trim().to_string();
                return (name, (!card.is_empty()).then_some(card));
            }
        }
        (s, None)
    } else {
        if let Some(after_open) = s.strip_prefix('"') {
            if let Some(q_end) = after_open.find('"') {
                let card = after_open[..q_end].trim().to_string();
                let name = after_open[q_end + 1..].trim();
                return (name, (!card.is_empty()).then_some(card));
            }
        }
        (s, None)
    }
}
