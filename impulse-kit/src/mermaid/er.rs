//! Mermaid `erDiagram` parser and SVG renderer.
//!
//! Supports entities with typed attribute blocks (`type name [PK|FK|UK] ["comment"]`)
//! and crow's-foot relationships (`||--o{`, `}o..||`, `}|--|{`, etc.) with labels.

use std::collections::HashMap;

use super::layout::{self, BorderShape, Direction, LayoutConfig, LayoutEdge, LayoutNode};
use super::svg::{approx_text_width, clean_label, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_EDGES, MAX_NODES,
};

const HEADER_FONT: f32 = 13.0;
const ATTR_FONT: f32 = 11.5;
const ATTR_ROW_H: f32 = 19.0;
const EDGE_FONT: f32 = 11.0;

#[derive(Clone, Debug)]
struct Attribute {
    ty: String,
    name: String,
    key: Option<String>,
}

#[derive(Clone, Debug)]
struct Entity {
    name: String,
    attrs: Vec<Attribute>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cardinality {
    ZeroOrOne,
    ExactlyOne,
    ZeroOrMore,
    OneOrMore,
}

#[derive(Clone, Debug)]
struct ErRelation {
    from: usize,
    to: usize,
    from_card: Cardinality,
    to_card: Cardinality,
    dashed: bool,
    label: String,
}

#[derive(Default)]
struct ErGraph {
    direction: Direction,
    entities: Vec<Entity>,
    index: HashMap<String, usize>,
    relations: Vec<ErRelation>,
}

impl ErGraph {
    fn ensure_entity(&mut self, name: &str) -> Result<usize, MermaidError> {
        let name = clean_label(name);
        if let Some(&idx) = self.index.get(&name) {
            return Ok(idx);
        }
        if self.entities.len() >= MAX_NODES {
            return Err(MermaidError::TooComplex("too many entities"));
        }
        let idx = self.entities.len();
        self.entities.push(Entity {
            name: name.clone(),
            attrs: Vec::new(),
        });
        self.index.insert(name, idx);
        Ok(idx)
    }
}

pub(super) fn render(
    _header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut graph = ErGraph::default();
    let mut open_entity: Option<usize> = None;

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }

        if let Some(ent_idx) = open_entity {
            if line == "}" {
                open_entity = None;
                continue;
            }
            if let Some(attr) = parse_attribute(line) {
                graph.entities[ent_idx].attrs.push(attr);
            }
            continue;
        }

        if let Some(rest) = strip_kw_ci(line, "direction") {
            if let Some(dir) = Direction::parse(rest) {
                graph.direction = dir;
            }
            continue;
        }

        // Entity attribute block: `ENTITY {`
        if let Some(before) = line.strip_suffix('{') {
            let name = before.trim();
            if !name.is_empty() {
                let idx = graph.ensure_entity(name)?;
                open_entity = Some(idx);
            }
            continue;
        }

        // Relationship: `A ||--o{ B : places`
        if let Some(rel) = parse_relation(line, &mut graph)? {
            if graph.relations.len() >= MAX_EDGES {
                return Err(MermaidError::TooComplex("too many ER relationships"));
            }
            graph.relations.push(rel);
            continue;
        }

        // Standalone entity name.
        if !line.contains(' ') && !line.contains(':') {
            graph.ensure_entity(line)?;
        }
    }

    if graph.entities.is_empty() {
        return Err(MermaidError::ParseError(
            "ER diagram contains no entities".into(),
        ));
    }

    // Measure entities (type column + name column + optional key badge).
    struct EntityMetrics {
        type_w: f32,
        name_w: f32,
        key_w: f32,
        header_h: f32,
    }
    let mut metrics = Vec::with_capacity(graph.entities.len());
    let mut layout_nodes = Vec::with_capacity(graph.entities.len());

    for ent in &graph.entities {
        let header_w = approx_text_width(&ent.name, HEADER_FONT) + 28.0;
        let type_w = ent
            .attrs
            .iter()
            .map(|a| approx_text_width(&a.ty, ATTR_FONT) * 1.05)
            .fold(0.0f32, f32::max);
        let name_w = ent
            .attrs
            .iter()
            .map(|a| approx_text_width(&a.name, ATTR_FONT) * 1.05)
            .fold(0.0f32, f32::max);
        let key_w = ent
            .attrs
            .iter()
            .filter_map(|a| a.key.as_deref())
            .map(|k| approx_text_width(k, 9.5) + 12.0)
            .fold(0.0f32, f32::max);

        let cols_w = if ent.attrs.is_empty() {
            0.0
        } else {
            24.0 + type_w + 14.0 + name_w + if key_w > 0.0 { 12.0 + key_w } else { 0.0 }
        };
        let w = header_w.max(cols_w).max(112.0);
        let header_h = 32.0;
        let h = header_h
            + ent.attrs.len() as f32 * ATTR_ROW_H
            + if ent.attrs.is_empty() { 0.0 } else { 6.0 };

        metrics.push(EntityMetrics {
            type_w,
            name_w,
            key_w,
            header_h,
        });
        layout_nodes.push(LayoutNode {
            width: w,
            height: h,
            shape: BorderShape::Rect,
            group: None,
        });
    }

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
        &[],
        LayoutConfig {
            direction: graph.direction,
            node_sep: 48.0,
            rank_sep: 72.0,
            group_sep: 32.0,
            group_pad: 16.0,
            padding: 24.0,
        },
    );

    let mut svg = SvgBuilder::new();

    // Relationships & crow's-foot markers.
    for (rel, route) in graph.relations.iter().zip(&laid.edges) {
        let dash = rel.dashed.then_some("5,4");
        svg.path(&route.path, "none", Some(&theme.edge), 1.5, dash);
        draw_crows_foot(&mut svg, rel.from_card, route.start, route.start_to, theme);
        draw_crows_foot(&mut svg, rel.to_card, route.end, route.end_from, theme);
    }
    for (rel, route) in graph.relations.iter().zip(&laid.edges) {
        if !rel.label.is_empty() {
            svg.label_pill(
                route.label_pos.0,
                route.label_pos.1,
                &rel.label,
                EDGE_FONT,
                &theme.bg,
                Some(&theme.border),
                &theme.fg_muted,
            );
        }
    }

    // Entities.
    for ((ent, rect), m) in graph.entities.iter().zip(&laid.nodes).zip(&metrics) {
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
        svg.rect(
            rect.x + 0.75,
            rect.y + 0.75,
            rect.w - 1.5,
            m.header_h - 0.75,
            5.0,
            &theme.surface_alt,
            None,
            0.0,
            None,
        );
        svg.text_line(
            rect.cx(),
            rect.y + m.header_h * 0.5,
            &ent.name,
            HEADER_FONT,
            &theme.heading,
            true,
            false,
            false,
            TextAnchor::Middle,
        );

        if !ent.attrs.is_empty() {
            let mut y = rect.y + m.header_h;
            svg.line(rect.x, y, rect.right(), y, &theme.border, 1.0, None);
            y += 3.0;
            let type_x = rect.x + 12.0;
            let name_x = type_x + m.type_w + 14.0;
            let key_x = rect.right() - 10.0;
            for (ai, attr) in ent.attrs.iter().enumerate() {
                let row_cy = y + ai as f32 * ATTR_ROW_H + ATTR_ROW_H * 0.5;
                if ai % 2 == 1 {
                    svg.rect(
                        rect.x + 1.0,
                        y + ai as f32 * ATTR_ROW_H,
                        rect.w - 2.0,
                        ATTR_ROW_H,
                        0.0,
                        &theme.surface_alt,
                        None,
                        0.0,
                        None,
                    );
                }
                svg.text_line(
                    type_x,
                    row_cy,
                    &attr.ty,
                    ATTR_FONT,
                    &theme.fg_muted,
                    false,
                    false,
                    true,
                    TextAnchor::Start,
                );
                svg.text_line(
                    name_x,
                    row_cy,
                    &attr.name,
                    ATTR_FONT,
                    &theme.fg,
                    false,
                    false,
                    true,
                    TextAnchor::Start,
                );
                if let Some(key) = &attr.key {
                    let badge_w = approx_text_width(key, 9.5) + 8.0;
                    svg.rect(
                        key_x - badge_w,
                        row_cy - 7.0,
                        badge_w,
                        14.0,
                        3.0,
                        &theme.accent,
                        None,
                        0.0,
                        None,
                    );
                    svg.text_line(
                        key_x - badge_w * 0.5,
                        row_cy,
                        key,
                        9.5,
                        theme.readable_on(&theme.accent),
                        true,
                        false,
                        true,
                        TextAnchor::Middle,
                    );
                }
            }
            let _ = (m.name_w, m.key_w);
        }
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Er,
        svg: svg.finish(laid.width, laid.height, &theme.bg),
        width: laid.width,
        height: laid.height,
    })
}

/// Draws crow's-foot cardinality notation at `endpoint` looking back along `toward`.
fn draw_crows_foot(
    svg: &mut SvgBuilder,
    card: Cardinality,
    endpoint: (f32, f32),
    toward: (f32, f32),
    theme: &MermaidTheme,
) {
    let dx = toward.0 - endpoint.0;
    let dy = toward.1 - endpoint.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-3 {
        return;
    }
    // Unit vector pointing away from the entity along the connector.
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let tick = |svg: &mut SvgBuilder, dist: f32| {
        let cx = endpoint.0 + ux * dist;
        let cy = endpoint.1 + uy * dist;
        svg.line(
            cx - px * 6.0,
            cy - py * 6.0,
            cx + px * 6.0,
            cy + py * 6.0,
            &theme.edge,
            1.5,
            None,
        );
    };
    let ring = |svg: &mut SvgBuilder, dist: f32| {
        let cx = endpoint.0 + ux * dist;
        let cy = endpoint.1 + uy * dist;
        svg.circle(cx, cy, 4.0, &theme.bg, Some(&theme.edge), 1.5);
    };
    let prongs = |svg: &mut SvgBuilder| {
        let base_x = endpoint.0 + ux * 11.0;
        let base_y = endpoint.1 + uy * 11.0;
        svg.line(
            base_x,
            base_y,
            endpoint.0 + px * 6.5,
            endpoint.1 + py * 6.5,
            &theme.edge,
            1.5,
            None,
        );
        svg.line(
            base_x,
            base_y,
            endpoint.0 - px * 6.5,
            endpoint.1 - py * 6.5,
            &theme.edge,
            1.5,
            None,
        );
    };

    match card {
        Cardinality::ExactlyOne => {
            tick(svg, 6.0);
            tick(svg, 11.0);
        }
        Cardinality::ZeroOrOne => {
            tick(svg, 6.0);
            ring(svg, 13.0);
        }
        Cardinality::OneOrMore => {
            prongs(svg);
            tick(svg, 11.0);
        }
        Cardinality::ZeroOrMore => {
            prongs(svg);
            ring(svg, 15.0);
        }
    }
}

fn parse_attribute(line: &str) -> Option<Attribute> {
    // Strip trailing quoted comment `"..."` if present.
    let without_comment = match line.find('"') {
        Some(pos) => &line[..pos],
        None => line,
    };
    let tokens: Vec<&str> = without_comment.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let ty = tokens[0].to_string();
    let name = tokens[1].to_string();
    let key = tokens.get(2).and_then(|k| {
        let k = k.trim_matches(',');
        if k.eq_ignore_ascii_case("PK")
            || k.eq_ignore_ascii_case("FK")
            || k.eq_ignore_ascii_case("UK")
            || k.eq_ignore_ascii_case("PK,FK")
        {
            Some(k.to_ascii_uppercase())
        } else {
            None
        }
    });
    Some(Attribute { ty, name, key })
}

fn parse_relation(line: &str, graph: &mut ErGraph) -> Result<Option<ErRelation>, MermaidError> {
    let (head, label) = match line.split_once(':') {
        Some((h, l)) => (h.trim(), clean_label(l)),
        None => (line.trim(), String::new()),
    };

    // Find `--` or `..` connector with two-char cardinality markers on each side.
    let (conn_pos, dashed) = if let Some(p) = head.find("--") {
        (p, false)
    } else if let Some(p) = head.find("..") {
        (p, true)
    } else {
        return Ok(None);
    };

    if conn_pos < 2 || conn_pos + 4 > head.len() {
        return Ok(None);
    }
    let left_marker = &head[conn_pos - 2..conn_pos];
    let right_marker = &head[conn_pos + 2..conn_pos + 4];
    let Some(from_card) = parse_left_card(left_marker) else {
        return Ok(None);
    };
    let Some(to_card) = parse_right_card(right_marker) else {
        return Ok(None);
    };

    let from_name = head[..conn_pos - 2].trim();
    let to_name = head[conn_pos + 4..].trim();
    if from_name.is_empty() || to_name.is_empty() {
        return Ok(None);
    }

    let from = graph.ensure_entity(from_name)?;
    let to = graph.ensure_entity(to_name)?;
    Ok(Some(ErRelation {
        from,
        to,
        from_card,
        to_card,
        dashed,
        label,
    }))
}

fn parse_left_card(m: &str) -> Option<Cardinality> {
    match m {
        "||" => Some(Cardinality::ExactlyOne),
        "|o" | "o|" => Some(Cardinality::ZeroOrOne),
        "}|" | "|{" => Some(Cardinality::OneOrMore),
        "}o" | "o{" => Some(Cardinality::ZeroOrMore),
        _ => None,
    }
}

fn parse_right_card(m: &str) -> Option<Cardinality> {
    match m {
        "||" => Some(Cardinality::ExactlyOne),
        "o|" | "|o" => Some(Cardinality::ZeroOrOne),
        "|{" | "}|" => Some(Cardinality::OneOrMore),
        "o{" | "}o" => Some(Cardinality::ZeroOrMore),
        _ => None,
    }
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
