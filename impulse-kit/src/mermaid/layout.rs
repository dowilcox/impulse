//! Layered directed-graph layout (Sugiyama-style) shared by Flowchart, State,
//! Class and ER diagrams.
//!
//! Pipeline:
//! 1. Cycle breaking via DFS (back-edges are reversed only for layering).
//! 2. Longest-path rank assignment (with compact multi-row wrapping for
//!    edgeless diagrams).
//! 3. Barycenter crossing minimization while keeping nodes of the same
//!    subgraph/group contiguous.
//! 4. Centered coordinate assignment supporting `TD`/`TB`, `BT`, `LR`, `RL`.
//! 5. Group bounding-box computation (bottom-up for nested subgraphs).
//! 6. Smooth edge routing with border intersection, back-edge detours,
//!    parallel/bidirectional separation and self-loops.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Direction {
    #[default]
    TopDown,
    BottomUp,
    LeftRight,
    RightLeft,
}

impl Direction {
    pub(crate) fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_uppercase().as_str() {
            "TD" | "TB" => Some(Direction::TopDown),
            "BT" => Some(Direction::BottomUp),
            "LR" => Some(Direction::LeftRight),
            "RL" => Some(Direction::RightLeft),
            _ => None,
        }
    }

    pub(crate) fn is_horizontal(self) -> bool {
        matches!(self, Direction::LeftRight | Direction::RightLeft)
    }
}

/// Border geometry used for accurate edge endpoint attachment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BorderShape {
    #[default]
    Rect,
    Diamond,
    Ellipse,
}

#[derive(Clone, Debug)]
pub(crate) struct LayoutNode {
    pub width: f32,
    pub height: f32,
    pub shape: BorderShape,
    /// Optional innermost group (subgraph / composite state / namespace).
    pub group: Option<usize>,
}

#[derive(Clone, Debug)]
pub(crate) struct LayoutGroup {
    pub parent: Option<usize>,
    pub title_height: f32,
    pub min_width: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutEdge {
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutConfig {
    pub direction: Direction,
    pub node_sep: f32,
    pub rank_sep: f32,
    pub group_sep: f32,
    pub group_pad: f32,
    pub padding: f32,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            direction: Direction::TopDown,
            node_sep: 36.0,
            rank_sep: 56.0,
            group_sep: 34.0,
            group_pad: 18.0,
            padding: 24.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub(crate) fn cx(self) -> f32 {
        self.x + self.w * 0.5
    }

    pub(crate) fn cy(self) -> f32 {
        self.y + self.h * 0.5
    }

    pub(crate) fn right(self) -> f32 {
        self.x + self.w
    }

    pub(crate) fn bottom(self) -> f32 {
        self.y + self.h
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RoutedEdge {
    pub path: String,
    /// Target endpoint and incoming tangent origin (for target arrowheads).
    pub end: (f32, f32),
    pub end_from: (f32, f32),
    /// Source endpoint and outgoing tangent point (for bidirectional/start markers).
    pub start: (f32, f32),
    pub start_to: (f32, f32),
    /// Midpoint for placing an edge label pill.
    pub label_pos: (f32, f32),
}

#[derive(Clone, Debug)]
pub(crate) struct LayoutResult {
    pub nodes: Vec<Rect>,
    pub groups: Vec<Option<Rect>>,
    pub edges: Vec<RoutedEdge>,
    pub width: f32,
    pub height: f32,
}

pub(crate) fn compute(
    nodes: &[LayoutNode],
    edges: &[LayoutEdge],
    groups: &[LayoutGroup],
    config: LayoutConfig,
) -> LayoutResult {
    let n = nodes.len();
    if n == 0 {
        return LayoutResult {
            nodes: Vec::new(),
            groups: vec![None; groups.len()],
            edges: Vec::new(),
            width: config.padding * 2.0,
            height: config.padding * 2.0,
        };
    }

    // 1. Build non-self adjacency and break cycles via DFS.
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    let mut in_deg = vec![0usize; n];
    for (ei, e) in edges.iter().enumerate() {
        if e.from < n && e.to < n && e.from != e.to {
            adj[e.from].push((e.to, ei));
            in_deg[e.to] += 1;
        }
    }

    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = done
    let mut reversed = vec![false; edges.len()];
    // Start DFS from roots first for a natural topological flow.
    let mut order: Vec<usize> = (0..n).filter(|&i| in_deg[i] == 0).collect();
    order.extend((0..n).filter(|&i| in_deg[i] > 0));

    fn dfs(u: usize, adj: &[Vec<(usize, usize)>], state: &mut [u8], reversed: &mut [bool]) {
        state[u] = 1;
        for &(v, ei) in &adj[u] {
            match state[v] {
                0 => dfs(v, adj, state, reversed),
                1 => reversed[ei] = true,
                _ => {}
            }
        }
        state[u] = 2;
    }

    for start in order {
        if state[start] == 0 {
            dfs(start, &adj, &mut state, &mut reversed);
        }
    }

    // 2. Build acyclic graph and compute longest-path ranks.
    let mut dag_out: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dag_in: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dag_in_deg = vec![0usize; n];
    let mut has_non_self_edge = false;
    for (ei, e) in edges.iter().enumerate() {
        if e.from >= n || e.to >= n || e.from == e.to {
            continue;
        }
        has_non_self_edge = true;
        let (u, v) = if reversed[ei] {
            (e.to, e.from)
        } else {
            (e.from, e.to)
        };
        dag_out[u].push(v);
        dag_in[v].push(u);
        dag_in_deg[v] += 1;
    }

    let mut ranks = vec![0usize; n];
    if !has_non_self_edge && n > 4 {
        // Wrap edgeless diagrams (e.g. standalone class/ER blocks) into a neat grid.
        let cols = (n as f32).sqrt().ceil() as usize;
        for (i, rank) in ranks.iter_mut().enumerate() {
            *rank = i / cols.max(1);
        }
    } else {
        let mut queue: std::collections::VecDeque<usize> =
            (0..n).filter(|&i| dag_in_deg[i] == 0).collect();
        let mut remaining_in = dag_in_deg.clone();
        while let Some(u) = queue.pop_front() {
            for &v in &dag_out[u] {
                if ranks[u] + 1 > ranks[v] {
                    ranks[v] = ranks[u] + 1;
                }
                remaining_in[v] -= 1;
                if remaining_in[v] == 0 {
                    queue.push_back(v);
                }
            }
        }
    }

    let max_rank = ranks.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_rank + 1];
    for (i, &r) in ranks.iter().enumerate() {
        layers[r].push(i);
    }

    // Group initial layer order by outermost group so subgraph members start adjacent.
    let top_group = |node_idx: usize| -> Option<usize> {
        let mut cur = nodes[node_idx].group;
        let mut depth = 0;
        while let Some(g) = cur {
            depth += 1;
            if depth > groups.len() {
                break;
            }
            match groups.get(g).and_then(|gr| gr.parent) {
                Some(p) => cur = Some(p),
                None => return Some(g),
            }
        }
        cur
    };

    // 3. Barycenter crossing minimization (4 passes).
    for _ in 0..4 {
        // Top-down pass
        for r in 1..layers.len() {
            let pos = positions_map(&layers[r - 1]);
            sort_layer(&mut layers[r], &dag_in, &pos, &top_group);
        }
        // Bottom-up pass
        for r in (0..layers.len().saturating_sub(1)).rev() {
            let pos = positions_map(&layers[r + 1]);
            sort_layer(&mut layers[r], &dag_out, &pos, &top_group);
        }
    }

    // 4. Coordinate assignment in canonical TopDown/LeftRight axes, then mirror for BT/RL.
    let horiz = config.direction.is_horizontal();
    let mut node_rects = vec![Rect::default(); n];

    // Extra rank separation when consecutive layers cross a group header boundary.
    let mut rank_cursor = 0.0f32;
    let mut layer_spans: Vec<(f32, f32)> = Vec::with_capacity(layers.len());
    for (r, layer) in layers.iter().enumerate() {
        if r > 0 {
            let enters_new_group = match config.direction {
                Direction::BottomUp => layers[r - 1].iter().any(|&p| {
                    nodes[p].group.is_some()
                        && !layer.iter().any(|&u| nodes[u].group == nodes[p].group)
                }),
                Direction::TopDown => layer.iter().any(|&u| {
                    nodes[u].group.is_some()
                        && !layers[r - 1]
                            .iter()
                            .any(|&p| nodes[p].group == nodes[u].group)
                }),
                Direction::LeftRight | Direction::RightLeft => {
                    layer.iter().any(|&u| {
                        nodes[u].group.is_some()
                            && !layers[r - 1]
                                .iter()
                                .any(|&p| nodes[p].group == nodes[u].group)
                    }) || layers[r - 1].iter().any(|&p| {
                        nodes[p].group.is_some()
                            && !layer.iter().any(|&u| nodes[u].group == nodes[p].group)
                    })
                }
            };
            let extra = if enters_new_group { 28.0 } else { 0.0 };
            rank_cursor += config.rank_sep + extra;
        }
        let primary_extent = layer
            .iter()
            .map(|&u| {
                if horiz {
                    nodes[u].width
                } else {
                    nodes[u].height
                }
            })
            .fold(0.0f32, f32::max);
        layer_spans.push((rank_cursor, primary_extent));
        rank_cursor += primary_extent;
    }

    // Compute each layer's cross-axis width so we can center all layers around 0.
    for (r, layer) in layers.iter().enumerate() {
        let (rank_start, primary_extent) = layer_spans[r];
        let mut offsets = Vec::with_capacity(layer.len());
        let mut cursor = 0.0f32;
        for (idx, &u) in layer.iter().enumerate() {
            if idx > 0 {
                let prev = layer[idx - 1];
                let sep = if top_group(prev) != top_group(u) {
                    config.node_sep + config.group_sep
                } else {
                    config.node_sep
                };
                cursor += sep;
            }
            let cross_extent = if horiz {
                nodes[u].height
            } else {
                nodes[u].width
            };
            offsets.push((u, cursor, cross_extent));
            cursor += cross_extent;
        }
        let total_cross = cursor;
        for (u, cross_start, cross_extent) in offsets {
            let centered_cross = cross_start - total_cross * 0.5;
            if horiz {
                let x = rank_start + (primary_extent - nodes[u].width) * 0.5;
                let y = centered_cross + (cross_extent - nodes[u].height) * 0.5;
                node_rects[u] = Rect {
                    x,
                    y,
                    w: nodes[u].width,
                    h: nodes[u].height,
                };
            } else {
                let x = centered_cross + (cross_extent - nodes[u].width) * 0.5;
                let y = rank_start + (primary_extent - nodes[u].height) * 0.5;
                node_rects[u] = Rect {
                    x,
                    y,
                    w: nodes[u].width,
                    h: nodes[u].height,
                };
            }
        }
    }

    // Mirror for BottomUp / RightLeft.
    match config.direction {
        Direction::BottomUp => {
            let max_y = node_rects
                .iter()
                .map(|r| r.bottom())
                .fold(f32::NEG_INFINITY, f32::max);
            for rect in &mut node_rects {
                rect.y = max_y - rect.bottom();
            }
        }
        Direction::RightLeft => {
            let max_x = node_rects
                .iter()
                .map(|r| r.right())
                .fold(f32::NEG_INFINITY, f32::max);
            for rect in &mut node_rects {
                rect.x = max_x - rect.right();
            }
        }
        Direction::TopDown | Direction::LeftRight => {}
    }

    // 5. Compute group bounding boxes bottom-up (deepest groups first).
    let mut group_rects: Vec<Option<Rect>> = vec![None; groups.len()];
    if !groups.is_empty() {
        let mut depths = vec![0usize; groups.len()];
        for g in 0..groups.len() {
            let mut cur = groups[g].parent;
            let mut d = 0;
            while let Some(p) = cur {
                d += 1;
                if d > groups.len() {
                    break;
                }
                cur = groups.get(p).and_then(|gr| gr.parent);
            }
            depths[g] = d;
        }
        let mut order: Vec<usize> = (0..groups.len()).collect();
        order.sort_by(|&a, &b| depths[b].cmp(&depths[a]));

        for g in order {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut any = false;

            for (ni, node) in nodes.iter().enumerate() {
                if node.group == Some(g) {
                    let r = node_rects[ni];
                    min_x = min_x.min(r.x);
                    min_y = min_y.min(r.y);
                    max_x = max_x.max(r.right());
                    max_y = max_y.max(r.bottom());
                    any = true;
                }
            }
            for (cg, child_group) in groups.iter().enumerate() {
                if child_group.parent == Some(g) {
                    if let Some(r) = group_rects[cg] {
                        min_x = min_x.min(r.x);
                        min_y = min_y.min(r.y);
                        max_x = max_x.max(r.right());
                        max_y = max_y.max(r.bottom());
                        any = true;
                    }
                }
            }
            if any {
                let pad = config.group_pad;
                let top_extra = groups[g].title_height;
                let mut w = (max_x - min_x) + pad * 2.0;
                let min_w = groups[g].min_width;
                let mut x = min_x - pad;
                if w < min_w {
                    x -= (min_w - w) * 0.5;
                    w = min_w;
                }
                group_rects[g] = Some(Rect {
                    x,
                    y: min_y - pad - top_extra,
                    w,
                    h: (max_y - min_y) + pad * 2.0 + top_extra,
                });
            }
        }
    }

    // Normalize coordinates so everything sits inside `config.padding`.
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    for r in &node_rects {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
    }
    for r in group_rects.iter().flatten() {
        min_x = min_x.min(r.x);
        min_y = min_y.min(r.y);
    }
    let shift_x = config.padding - min_x;
    let shift_y = config.padding - min_y;
    for r in &mut node_rects {
        r.x += shift_x;
        r.y += shift_y;
    }
    for r in group_rects.iter_mut().flatten() {
        r.x += shift_x;
        r.y += shift_y;
    }

    // 6. Route edges and track any curve excursions for final canvas bounds.
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;
    for r in &node_rects {
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
    }
    for r in group_rects.iter().flatten() {
        max_x = max_x.max(r.right());
        max_y = max_y.max(r.bottom());
    }

    // Count parallel/bidirectional edges between each unordered pair so we can
    // fan them cleanly apart.
    let mut pair_totals: HashMap<(usize, usize), usize> = HashMap::new();
    for e in edges {
        if e.from < n && e.to < n && e.from != e.to {
            let key = (e.from.min(e.to), e.from.max(e.to));
            *pair_totals.entry(key).or_insert(0) += 1;
        }
    }
    let mut pair_seen: HashMap<(usize, usize), usize> = HashMap::new();

    let mut routed = Vec::with_capacity(edges.len());
    for (ei, e) in edges.iter().enumerate() {
        if e.from >= n || e.to >= n {
            continue;
        }
        let from_rect = node_rects[e.from];
        let to_rect = node_rects[e.to];

        if e.from == e.to {
            // Self-loop on the right side of the node.
            let loop_w = 34.0;
            let sx = from_rect.right();
            let sy = from_rect.cy() - from_rect.h * 0.22;
            let ex = from_rect.right();
            let ey = from_rect.cy() + from_rect.h * 0.22;
            let c1x = sx + loop_w;
            let c1y = sy - 18.0;
            let c2x = ex + loop_w;
            let c2y = ey + 18.0;
            let path = format!(
                "M {sx:.1} {sy:.1} C {c1x:.1} {c1y:.1}, {c2x:.1} {c2y:.1}, {ex:.1} {ey:.1}"
            );
            max_x = max_x.max(c1x + 12.0);
            routed.push(RoutedEdge {
                path,
                start: (sx, sy),
                start_to: (c1x, c1y),
                end: (ex, ey),
                end_from: (c2x, c2y),
                label_pos: (sx + loop_w * 0.85, from_rect.cy()),
            });
            continue;
        }

        let key = (e.from.min(e.to), e.from.max(e.to));
        let total = pair_totals[&key];
        let idx = *pair_seen.entry(key).and_modify(|c| *c += 1).or_insert(0);
        let fan = if total > 1 {
            let centered = idx as f32 - (total - 1) as f32 * 0.5;
            let sign = if e.from < e.to { 1.0 } else { -1.0 };
            centered * 26.0 * sign
        } else {
            0.0
        };

        let is_back = reversed[ei];
        let route = route_between(
            from_rect,
            nodes[e.from].shape,
            to_rect,
            nodes[e.to].shape,
            config.direction,
            is_back,
            fan,
        );
        max_x = max_x.max(route.label_pos.0 + 40.0);
        max_y = max_y.max(route.label_pos.1 + 20.0);
        routed.push(route);
    }

    LayoutResult {
        nodes: node_rects,
        groups: group_rects,
        edges: routed,
        width: (max_x + config.padding).max(120.0),
        height: (max_y + config.padding).max(80.0),
    }
}

fn positions_map(layer: &[usize]) -> HashMap<usize, f32> {
    layer
        .iter()
        .enumerate()
        .map(|(i, &u)| (u, i as f32))
        .collect()
}

fn sort_layer(
    layer: &mut [usize],
    neighbors: &[Vec<usize>],
    prev_pos: &HashMap<usize, f32>,
    top_group: &impl Fn(usize) -> Option<usize>,
) {
    let bary = |u: usize, fallback: usize| -> f32 {
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for &nb in &neighbors[u] {
            if let Some(&p) = prev_pos.get(&nb) {
                sum += p;
                count += 1;
            }
        }
        if count > 0 {
            sum / count as f32
        } else {
            fallback as f32
        }
    };

    // Average barycenter per top-level group so members of a group move together.
    let mut raw: Vec<(usize, f32, Option<usize>)> = layer
        .iter()
        .enumerate()
        .map(|(i, &u)| (u, bary(u, i), top_group(u)))
        .collect();

    let mut group_avg: HashMap<usize, (f32, usize)> = HashMap::new();
    for &(_, b, g) in &raw {
        if let Some(g) = g {
            let entry = group_avg.entry(g).or_insert((0.0, 0));
            entry.0 += b;
            entry.1 += 1;
        }
    }

    raw.sort_by(|a, b| {
        let ka =
            a.2.and_then(|g| group_avg.get(&g).map(|(s, c)| s / *c as f32))
                .unwrap_or(a.1);
        let kb =
            b.2.and_then(|g| group_avg.get(&g).map(|(s, c)| s / *c as f32))
                .unwrap_or(b.1);
        ka.total_cmp(&kb)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.1.total_cmp(&b.1))
    });

    for (slot, (u, _, _)) in layer.iter_mut().zip(raw) {
        *slot = u;
    }
}

fn route_between(
    from: Rect,
    from_shape: BorderShape,
    to: Rect,
    to_shape: BorderShape,
    direction: Direction,
    is_back: bool,
    fan: f32,
) -> RoutedEdge {
    let (fcx, fcy) = (from.cx(), from.cy());
    let (tcx, tcy) = (to.cx(), to.cy());

    if is_back {
        // Curve back-edges gently around the right (vertical) or bottom (horizontal).
        if direction.is_horizontal() {
            let sy = from.bottom();
            let sx = fcx;
            let ey = to.bottom();
            let ex = tcx;
            let detour = from.bottom().max(to.bottom()) + 34.0 + fan.abs();
            let path = format!(
                "M {sx:.1} {sy:.1} C {sx:.1} {detour:.1}, {ex:.1} {detour:.1}, {ex:.1} {ey:.1}"
            );
            return RoutedEdge {
                path,
                start: (sx, sy),
                start_to: (sx, detour),
                end: (ex, ey),
                end_from: (ex, detour),
                label_pos: ((sx + ex) * 0.5, detour - 6.0),
            };
        } else {
            let sx = from.right();
            let sy = fcy;
            let ex = to.right();
            let ey = tcy;
            let detour = from.right().max(to.right()) + 34.0 + fan.abs();
            let path = format!(
                "M {sx:.1} {sy:.1} C {detour:.1} {sy:.1}, {detour:.1} {ey:.1}, {ex:.1} {ey:.1}"
            );
            return RoutedEdge {
                path,
                start: (sx, sy),
                start_to: (detour, sy),
                end: (ex, ey),
                end_from: (detour, ey),
                label_pos: (detour - 6.0, (sy + ey) * 0.5),
            };
        }
    }

    // Compute perpendicular offset for parallel / bidirectional edges.
    let dx = tcx - fcx;
    let dy = tcy - fcy;
    let dist = (dx * dx + dy * dy).sqrt().max(1.0);
    let nx = -dy / dist;
    let ny = dx / dist;

    // Slight target/source aim offset when fanned so arrows don't land on top of each other.
    let mid_x = (fcx + tcx) * 0.5 + nx * fan;
    let mid_y = (fcy + tcy) * 0.5 + ny * fan;

    let start = intersect_border(from, from_shape, mid_x, mid_y);
    let end = intersect_border(to, to_shape, mid_x, mid_y);

    if fan.abs() > 1.0 {
        // Quadratic Bezier through shifted midpoint.
        let ctrl_x = (start.0 + end.0) * 0.5 + nx * fan * 1.4;
        let ctrl_y = (start.1 + end.1) * 0.5 + ny * fan * 1.4;
        let path = format!(
            "M {:.1} {:.1} Q {:.1} {:.1}, {:.1} {:.1}",
            start.0, start.1, ctrl_x, ctrl_y, end.0, end.1
        );
        // Point on quadratic Bezier at t = 0.5.
        let lx = 0.25 * start.0 + 0.5 * ctrl_x + 0.25 * end.0;
        let ly = 0.25 * start.1 + 0.5 * ctrl_y + 0.25 * end.1;
        RoutedEdge {
            path,
            start,
            start_to: (ctrl_x, ctrl_y),
            end,
            end_from: (ctrl_x, ctrl_y),
            label_pos: (lx, ly),
        }
    } else if direction.is_horizontal() && (start.1 - end.1).abs() > 8.0 {
        let mid = (start.0 + end.0) * 0.5;
        let c1 = (mid, start.1);
        let c2 = (mid, end.1);
        let path = format!(
            "M {:.1} {:.1} C {:.1} {:.1}, {:.1} {:.1}, {:.1} {:.1}",
            start.0, start.1, c1.0, c1.1, c2.0, c2.1, end.0, end.1
        );
        let lx = 0.125 * start.0 + 0.375 * c1.0 + 0.375 * c2.0 + 0.125 * end.0;
        let ly = 0.125 * start.1 + 0.375 * c1.1 + 0.375 * c2.1 + 0.125 * end.1;
        RoutedEdge {
            path,
            start,
            start_to: c1,
            end,
            end_from: c2,
            label_pos: (lx, ly),
        }
    } else if !direction.is_horizontal() && (start.0 - end.0).abs() > 8.0 {
        let mid = (start.1 + end.1) * 0.5;
        let c1 = (start.0, mid);
        let c2 = (end.0, mid);
        let path = format!(
            "M {:.1} {:.1} C {:.1} {:.1}, {:.1} {:.1}, {:.1} {:.1}",
            start.0, start.1, c1.0, c1.1, c2.0, c2.1, end.0, end.1
        );
        let lx = 0.125 * start.0 + 0.375 * c1.0 + 0.375 * c2.0 + 0.125 * end.0;
        let ly = 0.125 * start.1 + 0.375 * c1.1 + 0.375 * c2.1 + 0.125 * end.1;
        RoutedEdge {
            path,
            start,
            start_to: c1,
            end,
            end_from: c2,
            label_pos: (lx, ly),
        }
    } else {
        let path = format!(
            "M {:.1} {:.1} L {:.1} {:.1}",
            start.0, start.1, end.0, end.1
        );
        RoutedEdge {
            path,
            start,
            start_to: end,
            end,
            end_from: start,
            label_pos: ((start.0 + end.0) * 0.5, (start.1 + end.1) * 0.5),
        }
    }
}

/// Computes the point where a ray from `rect`'s center toward `(tx, ty)` exits
/// the node's border.
pub(crate) fn intersect_border(rect: Rect, shape: BorderShape, tx: f32, ty: f32) -> (f32, f32) {
    let cx = rect.cx();
    let cy = rect.cy();
    let dx = tx - cx;
    let dy = ty - cy;
    if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
        return (cx, cy);
    }
    let hw = (rect.w * 0.5).max(1.0);
    let hh = (rect.h * 0.5).max(1.0);
    let t = match shape {
        BorderShape::Rect => {
            let tx_scale = if dx.abs() > 1e-4 {
                hw / dx.abs()
            } else {
                f32::INFINITY
            };
            let ty_scale = if dy.abs() > 1e-4 {
                hh / dy.abs()
            } else {
                f32::INFINITY
            };
            tx_scale.min(ty_scale)
        }
        BorderShape::Diamond => {
            // |x|/hw + |y|/hh = 1
            1.0 / (dx.abs() / hw + dy.abs() / hh)
        }
        BorderShape::Ellipse => {
            // (x/hw)^2 + (y/hh)^2 = 1
            1.0 / ((dx / hw).powi(2) + (dy / hh).powi(2)).sqrt()
        }
    };
    (cx + dx * t, cy + dy * t)
}
