//! Mermaid `sequenceDiagram` parser and SVG renderer.
//!
//! Supports `participant` and `actor` (with `as` aliases), implicit
//! participants, solid/dashed/open/cross/async arrows, activation bars
//! (`+`/`-` suffixes and `activate`/`deactivate`), `Note left/right/over`,
//! combined fragments (`loop`, `alt`/`else`, `opt`, `par`/`and`, `critical`/
//! `option`, `break`, `rect`, `end`), `autonumber`, and `title`.

use std::collections::HashMap;

use super::svg::{approx_text_width, clean_label, measure_multiline, SvgBuilder, TextAnchor};
use super::{
    is_ignored_line, strip_inline_comment, DiagramKind, MermaidError, MermaidTheme,
    RenderedDiagram, MAX_MESSAGES, MAX_PARTICIPANTS,
};

const TITLE_FONT: f32 = 15.0;
const BOX_FONT: f32 = 13.0;
const MSG_FONT: f32 = 12.0;
const NOTE_FONT: f32 = 11.5;
const BLOCK_FONT: f32 = 11.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParticipantKind {
    Box,
    Actor,
}

#[derive(Clone, Debug)]
struct Participant {
    label: String,
    kind: ParticipantKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrowStyle {
    SolidArrow,
    DottedArrow,
    SolidLine,
    DottedLine,
    SolidCross,
    DottedCross,
    SolidAsync,
    DottedAsync,
}

impl ArrowStyle {
    fn is_dashed(self) -> bool {
        matches!(
            self,
            ArrowStyle::DottedArrow
                | ArrowStyle::DottedLine
                | ArrowStyle::DottedCross
                | ArrowStyle::DottedAsync
        )
    }
}

#[derive(Clone, Debug)]
enum NotePlacement {
    LeftOf(usize),
    RightOf(usize),
    Over(usize, usize),
}

#[derive(Clone, Debug)]
enum SeqEvent {
    Message {
        from: usize,
        to: usize,
        style: ArrowStyle,
        text: String,
        activate: bool,
        deactivate: bool,
        number: Option<usize>,
    },
    Activate(usize),
    Deactivate(usize),
    Note {
        placement: NotePlacement,
        text: String,
    },
    BlockStart {
        kind: String,
        label: String,
    },
    BlockSection {
        label: String,
    },
    BlockEnd,
}

struct SequenceDiagram {
    title: Option<String>,
    autonumber: bool,
    participants: Vec<Participant>,
    index: HashMap<String, usize>,
    events: Vec<SeqEvent>,
    msg_counter: usize,
    /// Tracks open `box` (false) vs combined fragment block (true) frames so
    /// a `box`'s closing `end` never pops a fragment block.
    open_frames: Vec<bool>,
}

impl SequenceDiagram {
    fn new() -> Self {
        Self {
            title: None,
            autonumber: false,
            participants: Vec::new(),
            index: HashMap::new(),
            events: Vec::new(),
            msg_counter: 0,
            open_frames: Vec::new(),
        }
    }

    fn ensure_participant(
        &mut self,
        id: &str,
        label: Option<String>,
        kind: Option<ParticipantKind>,
    ) -> Result<usize, MermaidError> {
        let id = id.trim();
        if let Some(&idx) = self.index.get(id) {
            if let Some(lbl) = label {
                self.participants[idx].label = lbl;
            }
            if let Some(k) = kind {
                self.participants[idx].kind = k;
            }
            return Ok(idx);
        }
        if self.participants.len() >= MAX_PARTICIPANTS {
            return Err(MermaidError::TooComplex("too many participants"));
        }
        let idx = self.participants.len();
        self.participants.push(Participant {
            label: label.unwrap_or_else(|| id.to_string()),
            kind: kind.unwrap_or(ParticipantKind::Box),
        });
        self.index.insert(id.to_string(), idx);
        Ok(idx)
    }

    fn push_event(&mut self, event: SeqEvent) -> Result<(), MermaidError> {
        if self.events.len() >= MAX_MESSAGES {
            return Err(MermaidError::TooComplex("too many sequence events"));
        }
        self.events.push(event);
        Ok(())
    }
}

pub(super) fn render(
    _header: &str,
    lines: &[&str],
    theme: &MermaidTheme,
) -> Result<RenderedDiagram, MermaidError> {
    let mut seq = SequenceDiagram::new();

    for &raw_line in lines {
        let line = strip_inline_comment(raw_line).trim();
        if is_ignored_line(line) {
            continue;
        }
        parse_line(line, &mut seq)?;
    }

    if seq.participants.is_empty() {
        return Err(MermaidError::ParseError(
            "sequence diagram has no participants".into(),
        ));
    }

    let n = seq.participants.len();
    let has_actors = seq
        .participants
        .iter()
        .any(|p| p.kind == ParticipantKind::Actor);
    let header_h = if has_actors { 64.0 } else { 42.0 };
    let pad = 28.0;

    // Measure participant box widths.
    let box_widths: Vec<f32> = seq
        .participants
        .iter()
        .map(|p| (approx_text_width(&p.label, BOX_FONT) + 32.0).max(96.0))
        .collect();

    // Compute minimum center-to-center spacing between adjacent columns based
    // on box widths and direct message labels.
    let mut gaps = vec![140.0f32; n.saturating_sub(1)];
    for i in 0..n.saturating_sub(1) {
        let min_box_gap = (box_widths[i] + box_widths[i + 1]) * 0.5 + 36.0;
        gaps[i] = gaps[i].max(min_box_gap);
    }
    for event in &seq.events {
        if let SeqEvent::Message {
            from,
            to,
            text,
            number,
            ..
        } = event
        {
            if from != to {
                let lo = (*from).min(*to);
                let hi = (*from).max(*to);
                let label = format_msg_label(text, *number);
                let needed = approx_text_width(&label, MSG_FONT) + 44.0;
                let span_sum: f32 = gaps[lo..hi].iter().sum();
                if needed > span_sum {
                    let add = (needed - span_sum) / (hi - lo) as f32;
                    for g in &mut gaps[lo..hi] {
                        *g += add;
                    }
                }
            }
        }
    }

    // Reserve extra left/right margin for `Note left of first` or `Note right of last` or self-loop on last.
    let mut left_margin = pad + box_widths[0] * 0.5;
    let mut right_margin = pad + box_widths[n - 1] * 0.5;
    for event in &seq.events {
        match event {
            SeqEvent::Note {
                placement: NotePlacement::LeftOf(0),
                text,
            } => {
                let (_, w, _) = measure_multiline(text, NOTE_FONT, 15.0, 22);
                left_margin = left_margin.max(pad + w + 42.0);
            }
            SeqEvent::Note {
                placement: NotePlacement::RightOf(idx),
                text,
            } if *idx + 1 == n => {
                let (_, w, _) = measure_multiline(text, NOTE_FONT, 15.0, 22);
                right_margin = right_margin.max(pad + w + 42.0);
            }
            SeqEvent::Note {
                placement: NotePlacement::Over(a, b),
                text,
            } => {
                let (_, tw, _) = measure_multiline(text, NOTE_FONT, 15.5, 24);
                let w = (tw + 20.0).max(76.0);
                let lo = (*a).min(*b);
                let hi = (*a).max(*b);
                let span_between: f32 = gaps[lo..hi].iter().sum();
                let half_overhang = ((w - span_between) * 0.5).max(32.0);
                if lo == 0 {
                    left_margin = left_margin.max(pad + half_overhang);
                }
                if hi + 1 == n {
                    right_margin = right_margin.max(pad + half_overhang);
                }
            }
            SeqEvent::Message {
                from,
                to,
                text,
                number,
                ..
            } if *from == *to && *from + 1 == n => {
                let label = format_msg_label(text, *number);
                let w = approx_text_width(&label, MSG_FONT) + 74.0;
                right_margin = right_margin.max(pad + w);
            }
            _ => {}
        }
    }

    let mut xs = vec![0.0f32; n];
    xs[0] = left_margin;
    for i in 1..n {
        xs[i] = xs[i - 1] + gaps[i - 1];
    }

    let title_h = if seq.title.is_some() { 34.0 } else { 0.0 };
    let top_y = pad + title_h;
    let lifeline_start_y = top_y + header_h;

    // First vertical pass: lay out events, compute block frames & activation spans.
    struct LaidBlock {
        kind: String,
        label: String,
        top: f32,
        bottom: f32,
        depth: usize,
        sections: Vec<(f32, String)>,
    }
    struct ActivationSpan {
        participant: usize,
        depth: usize,
        start_y: f32,
        end_y: f32,
    }
    enum LaidItem {
        Message {
            y: f32,
            from: usize,
            to: usize,
            style: ArrowStyle,
            label: String,
        },
        Note {
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            lines: Vec<String>,
        },
    }

    let mut cursor_y = lifeline_start_y + 20.0;
    let mut block_stack: Vec<LaidBlock> = Vec::new();
    let mut finished_blocks: Vec<LaidBlock> = Vec::new();
    let mut active_stacks: Vec<Vec<f32>> = vec![Vec::new(); n];
    let mut activations: Vec<ActivationSpan> = Vec::new();
    let mut items: Vec<LaidItem> = Vec::new();

    for event in &seq.events {
        match event {
            SeqEvent::Message {
                from,
                to,
                style,
                text,
                activate,
                deactivate,
                number,
            } => {
                let label = format_msg_label(text, *number);
                let y = cursor_y + 18.0;
                if *activate {
                    active_stacks[*to].push(y);
                }
                items.push(LaidItem::Message {
                    y,
                    from: *from,
                    to: *to,
                    style: *style,
                    label,
                });
                let step = if from == to { 56.0 } else { 44.0 };
                cursor_y += step;
                if *deactivate {
                    if let Some(start_y) = active_stacks[*from].pop() {
                        activations.push(ActivationSpan {
                            participant: *from,
                            depth: active_stacks[*from].len(),
                            start_y,
                            end_y: y.max(start_y + 14.0),
                        });
                    }
                }
            }
            SeqEvent::Activate(p) => {
                active_stacks[*p].push(cursor_y);
            }
            SeqEvent::Deactivate(p) => {
                if let Some(start_y) = active_stacks[*p].pop() {
                    activations.push(ActivationSpan {
                        participant: *p,
                        depth: active_stacks[*p].len(),
                        start_y,
                        end_y: cursor_y.max(start_y + 14.0),
                    });
                }
            }
            SeqEvent::Note { placement, text } => {
                let (lines, tw, th) = measure_multiline(text, NOTE_FONT, 15.5, 24);
                let w = (tw + 20.0).max(76.0);
                let h = (th + 14.0).max(28.0);
                let x = match *placement {
                    NotePlacement::LeftOf(p) => xs[p] - 14.0 - w,
                    NotePlacement::RightOf(p) => xs[p] + 14.0,
                    NotePlacement::Over(a, b) => {
                        let lo = xs[a].min(xs[b]);
                        let hi = xs[a].max(xs[b]);
                        let span_w = (hi - lo + 64.0).max(w);
                        let cx = (lo + hi) * 0.5;
                        // Store centered note box spanning both lifelines.
                        items.push(LaidItem::Note {
                            x: cx - span_w * 0.5,
                            y: cursor_y + 4.0,
                            w: span_w,
                            h,
                            lines,
                        });
                        cursor_y += h + 18.0;
                        continue;
                    }
                };
                items.push(LaidItem::Note {
                    x,
                    y: cursor_y + 4.0,
                    w,
                    h,
                    lines,
                });
                cursor_y += h + 18.0;
            }
            SeqEvent::BlockStart { kind, label } => {
                let depth = block_stack.len();
                block_stack.push(LaidBlock {
                    kind: kind.clone(),
                    label: label.clone(),
                    top: cursor_y,
                    bottom: cursor_y + 32.0,
                    depth,
                    sections: Vec::new(),
                });
                cursor_y += 28.0;
            }
            SeqEvent::BlockSection { label } => {
                if let Some(top) = block_stack.last_mut() {
                    top.sections.push((cursor_y, label.clone()));
                    cursor_y += 22.0;
                }
            }
            SeqEvent::BlockEnd => {
                if let Some(mut blk) = block_stack.pop() {
                    cursor_y += 10.0;
                    blk.bottom = cursor_y;
                    finished_blocks.push(blk);
                    cursor_y += 12.0;
                }
            }
        }
    }

    // Close any unclosed blocks or activations gracefully.
    while let Some(mut blk) = block_stack.pop() {
        cursor_y += 8.0;
        blk.bottom = cursor_y;
        finished_blocks.push(blk);
    }
    for (p, stack) in active_stacks.into_iter().enumerate() {
        for (depth, start_y) in stack.into_iter().enumerate() {
            activations.push(ActivationSpan {
                participant: p,
                depth,
                start_y,
                end_y: cursor_y.max(start_y + 14.0),
            });
        }
    }

    let lifeline_end_y = cursor_y + 14.0;
    let footer_y = lifeline_end_y;
    let total_w = (xs[n - 1] + right_margin).max(260.0);
    let total_h = footer_y + header_h + pad;

    let mut svg = SvgBuilder::new();

    // Title
    if let Some(title) = &seq.title {
        svg.text_line(
            total_w * 0.5,
            pad + 10.0,
            title,
            TITLE_FONT,
            &theme.heading,
            true,
            false,
            false,
            TextAnchor::Middle,
        );
    }

    // Lifelines
    for &x in &xs {
        svg.line(
            x,
            lifeline_start_y,
            x,
            lifeline_end_y,
            &theme.border,
            1.3,
            Some("5,4"),
        );
    }

    // Combined fragments (outermost first)
    finished_blocks.sort_by_key(|b| b.depth);
    let block_left = (xs[0] - box_widths[0] * 0.5 - 12.0).max(12.0);
    let block_right = (xs[n - 1] + box_widths[n - 1] * 0.5 + 12.0).min(total_w - 12.0);
    for blk in &finished_blocks {
        let inset = blk.depth as f32 * 8.0;
        let x = block_left + inset;
        let w = (block_right - block_left - inset * 2.0).max(120.0);
        let h = (blk.bottom - blk.top).max(28.0);
        svg.rect(
            x,
            blk.top,
            w,
            h,
            6.0,
            "none",
            Some(&theme.border),
            1.2,
            None,
        );
        // Header badge
        let tab_w = (approx_text_width(&blk.kind, BLOCK_FONT) + 18.0).max(46.0);
        svg.rect(
            x,
            blk.top,
            tab_w,
            20.0,
            4.0,
            &theme.surface_alt,
            Some(&theme.border),
            1.0,
            None,
        );
        svg.text_line(
            x + tab_w * 0.5,
            blk.top + 10.0,
            &blk.kind,
            BLOCK_FONT,
            &theme.accent,
            true,
            false,
            false,
            TextAnchor::Middle,
        );
        if !blk.label.is_empty() {
            svg.text_line(
                x + tab_w + 10.0,
                blk.top + 10.0,
                &format!("[{}]", blk.label),
                BLOCK_FONT,
                &theme.fg_muted,
                false,
                true,
                false,
                TextAnchor::Start,
            );
        }
        for (sy, sec_label) in &blk.sections {
            svg.line(x, *sy, x + w, *sy, &theme.border, 1.0, Some("4,3"));
            if !sec_label.is_empty() {
                svg.text_line(
                    x + 12.0,
                    sy + 11.0,
                    &format!("[{sec_label}]"),
                    BLOCK_FONT,
                    &theme.fg_muted,
                    false,
                    true,
                    false,
                    TextAnchor::Start,
                );
            }
        }
    }

    // Activation bars
    for act in &activations {
        let bar_w = 10.0;
        let x = xs[act.participant] - bar_w * 0.5 + act.depth as f32 * 5.0;
        svg.rect(
            x,
            act.start_y,
            bar_w,
            (act.end_y - act.start_y).max(12.0),
            2.0,
            &theme.surface_alt,
            Some(&theme.accent),
            1.2,
            None,
        );
    }

    // Top and bottom participant boxes / actors
    for (i, p) in seq.participants.iter().enumerate() {
        draw_participant(&mut svg, xs[i], top_y, box_widths[i], header_h, p, theme);
        draw_participant(&mut svg, xs[i], footer_y, box_widths[i], header_h, p, theme);
    }

    // Messages and notes
    for item in items {
        match item {
            LaidItem::Message {
                y,
                from,
                to,
                style,
                label,
            } => {
                let dash = style.is_dashed().then_some("5,4");
                if from == to {
                    let x = xs[from];
                    let loop_w = 42.0;
                    let loop_h = 26.0;
                    let d = format!(
                        "M {x:.1} {y:.1} L {:.1} {y:.1} L {:.1} {:.1} L {x:.1} {:.1}",
                        x + loop_w,
                        x + loop_w,
                        y + loop_h,
                        y + loop_h
                    );
                    svg.path(&d, "none", Some(&theme.edge), 1.5, dash);
                    draw_seq_head(
                        &mut svg,
                        style,
                        x,
                        y + loop_h,
                        x + loop_w,
                        y + loop_h,
                        &theme.edge,
                    );
                    if !label.is_empty() {
                        svg.text_line(
                            x + loop_w + 8.0,
                            y + loop_h * 0.5,
                            &label,
                            MSG_FONT,
                            &theme.fg,
                            false,
                            false,
                            false,
                            TextAnchor::Start,
                        );
                    }
                } else {
                    let x1 = xs[from];
                    let x2 = xs[to];
                    svg.line(x1, y, x2, y, &theme.edge, 1.5, dash);
                    draw_seq_head(&mut svg, style, x2, y, x1, y, &theme.edge);
                    if !label.is_empty() {
                        svg.text_line(
                            (x1 + x2) * 0.5,
                            y - 10.0,
                            &label,
                            MSG_FONT,
                            &theme.fg,
                            false,
                            false,
                            false,
                            TextAnchor::Middle,
                        );
                    }
                }
            }
            LaidItem::Note { x, y, w, h, lines } => {
                svg.rect(
                    x,
                    y,
                    w,
                    h,
                    4.0,
                    &theme.surface_alt,
                    Some(&theme.accent),
                    1.2,
                    None,
                );
                svg.text_multiline(
                    x + w * 0.5,
                    y + h * 0.5,
                    &lines,
                    NOTE_FONT,
                    15.5,
                    &theme.fg,
                    false,
                    TextAnchor::Middle,
                );
            }
        }
    }

    Ok(RenderedDiagram {
        kind: DiagramKind::Sequence,
        svg: svg.finish(total_w, total_h, &theme.bg),
        width: total_w,
        height: total_h,
    })
}

fn format_msg_label(text: &str, number: Option<usize>) -> String {
    match number {
        Some(n) if !text.is_empty() => format!("{n}. {text}"),
        Some(n) => format!("{n}."),
        None => text.to_string(),
    }
}

fn draw_participant(
    svg: &mut SvgBuilder,
    cx: f32,
    top_y: f32,
    width: f32,
    height: f32,
    p: &Participant,
    theme: &MermaidTheme,
) {
    match p.kind {
        ParticipantKind::Box => {
            let box_h = 38.0;
            let y = top_y + (height - box_h) * 0.5;
            svg.rect(
                cx - width * 0.5,
                y,
                width,
                box_h,
                6.0,
                &theme.surface,
                Some(&theme.border),
                1.5,
                None,
            );
            svg.text_line(
                cx,
                y + box_h * 0.5,
                &p.label,
                BOX_FONT,
                &theme.fg,
                true,
                false,
                false,
                TextAnchor::Middle,
            );
        }
        ParticipantKind::Actor => {
            // Crisp stick-figure actor above label.
            let head_cy = top_y + 11.0;
            svg.circle(cx, head_cy, 7.0, &theme.surface, Some(&theme.accent), 1.6);
            svg.line(
                cx,
                head_cy + 7.0,
                cx,
                head_cy + 23.0,
                &theme.accent,
                1.6,
                None,
            );
            svg.line(
                cx - 11.0,
                head_cy + 13.0,
                cx + 11.0,
                head_cy + 13.0,
                &theme.accent,
                1.6,
                None,
            );
            svg.line(
                cx,
                head_cy + 23.0,
                cx - 9.0,
                head_cy + 34.0,
                &theme.accent,
                1.6,
                None,
            );
            svg.line(
                cx,
                head_cy + 23.0,
                cx + 9.0,
                head_cy + 34.0,
                &theme.accent,
                1.6,
                None,
            );
            svg.text_line(
                cx,
                top_y + height - 8.0,
                &p.label,
                BOX_FONT,
                &theme.fg,
                true,
                false,
                false,
                TextAnchor::Middle,
            );
        }
    }
}

fn draw_seq_head(
    svg: &mut SvgBuilder,
    style: ArrowStyle,
    tip_x: f32,
    tip_y: f32,
    from_x: f32,
    from_y: f32,
    stroke: &str,
) {
    match style {
        ArrowStyle::SolidArrow | ArrowStyle::DottedArrow => {
            svg.arrowhead(tip_x, tip_y, from_x, from_y, 8.5, stroke, Some(stroke));
        }
        ArrowStyle::SolidAsync | ArrowStyle::DottedAsync => {
            svg.arrowhead(tip_x, tip_y, from_x, from_y, 8.5, stroke, None);
        }
        ArrowStyle::SolidCross | ArrowStyle::DottedCross => {
            svg.cross_marker(tip_x, tip_y, from_x, from_y, 8.0, stroke);
        }
        ArrowStyle::SolidLine | ArrowStyle::DottedLine => {}
    }
}

fn parse_line(line: &str, seq: &mut SequenceDiagram) -> Result<(), MermaidError> {
    if line.eq_ignore_ascii_case("autonumber") {
        seq.autonumber = true;
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci_colon(line, "title") {
        let rest = rest.trim().trim_start_matches(':').trim();
        if !rest.is_empty() {
            seq.title = Some(clean_label(rest));
        }
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci(line, "participant") {
        let (id, label) = split_alias(rest);
        if !id.is_empty() {
            seq.ensure_participant(id, label, Some(ParticipantKind::Box))?;
        }
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci(line, "actor") {
        let (id, label) = split_alias(rest);
        if !id.is_empty() {
            seq.ensure_participant(id, label, Some(ParticipantKind::Actor))?;
        }
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci(line, "activate") {
        let id = rest.trim();
        if !id.is_empty() {
            let idx = seq.ensure_participant(id, None, None)?;
            seq.push_event(SeqEvent::Activate(idx))?;
        }
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci(line, "deactivate") {
        let id = rest.trim();
        if !id.is_empty() {
            let idx = seq.ensure_participant(id, None, None)?;
            seq.push_event(SeqEvent::Deactivate(idx))?;
        }
        return Ok(());
    }
    if let Some(rest) = super::strip_keyword_ci(line, "note") {
        return parse_note(rest.trim(), seq);
    }
    if line.eq_ignore_ascii_case("end") {
        if seq.open_frames.pop() == Some(true) {
            seq.push_event(SeqEvent::BlockEnd)?;
        }
        return Ok(());
    }
    for kw in ["loop", "alt", "opt", "par", "critical", "break", "rect"] {
        if let Some(rest) = super::strip_keyword_ci(line, kw) {
            seq.open_frames.push(true);
            seq.push_event(SeqEvent::BlockStart {
                kind: kw.to_string(),
                label: clean_label(rest),
            })?;
            return Ok(());
        }
    }
    for kw in ["else", "and", "option"] {
        if let Some(rest) = super::strip_keyword_ci(line, kw) {
            seq.push_event(SeqEvent::BlockSection {
                label: clean_label(rest),
            })?;
            return Ok(());
        }
    }
    if super::strip_keyword_ci(line, "box").is_some() {
        seq.open_frames.push(false);
        return Ok(());
    }
    if super::strip_keyword_ci(line, "create").is_some()
        || super::strip_keyword_ci(line, "destroy").is_some()
        || super::strip_keyword_ci(line, "link").is_some()
        || super::strip_keyword_ci(line, "links").is_some()
    {
        return Ok(());
    }

    // Message: `From ->> To: message`
    if let Some((from_raw, style, activate, deactivate, to_raw, text)) = parse_message(line) {
        let from = seq.ensure_participant(from_raw, None, None)?;
        let to = seq.ensure_participant(to_raw, None, None)?;
        let number = if seq.autonumber {
            seq.msg_counter += 1;
            Some(seq.msg_counter)
        } else {
            None
        };
        seq.push_event(SeqEvent::Message {
            from,
            to,
            style,
            text,
            activate,
            deactivate,
            number,
        })?;
    }
    Ok(())
}

fn parse_note(rest: &str, seq: &mut SequenceDiagram) -> Result<(), MermaidError> {
    let Some((target, text)) = rest.split_once(':') else {
        return Ok(());
    };
    let target = target.trim();
    let text = clean_label(text);
    if let Some(who) = super::strip_keyword_ci(target, "left of") {
        let p = seq.ensure_participant(who.trim(), None, None)?;
        seq.push_event(SeqEvent::Note {
            placement: NotePlacement::LeftOf(p),
            text,
        })?;
    } else if let Some(who) = super::strip_keyword_ci(target, "right of") {
        let p = seq.ensure_participant(who.trim(), None, None)?;
        seq.push_event(SeqEvent::Note {
            placement: NotePlacement::RightOf(p),
            text,
        })?;
    } else if let Some(who) = super::strip_keyword_ci(target, "over") {
        let parts: Vec<&str> = who
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(&first) = parts.first() {
            let a = seq.ensure_participant(first, None, None)?;
            let b = if let Some(&second) = parts.get(1) {
                seq.ensure_participant(second, None, None)?
            } else {
                a
            };
            seq.push_event(SeqEvent::Note {
                placement: NotePlacement::Over(a, b),
                text,
            })?;
        }
    }
    Ok(())
}

fn parse_message(line: &str) -> Option<(&str, ArrowStyle, bool, bool, &str, String)> {
    const ARROWS: &[(&str, ArrowStyle)] = &[
        ("-->>", ArrowStyle::DottedArrow),
        ("->>", ArrowStyle::SolidArrow),
        ("--x", ArrowStyle::DottedCross),
        ("-x", ArrowStyle::SolidCross),
        ("--)", ArrowStyle::DottedAsync),
        ("-)", ArrowStyle::SolidAsync),
        ("-->", ArrowStyle::DottedLine),
        ("->", ArrowStyle::SolidLine),
    ];

    let (head, msg_text) = match line.split_once(':') {
        Some((h, t)) => (h, clean_label(t)),
        None => (line, String::new()),
    };

    // Evaluate every arrow occurrence in `head` so hyphenated participant names
    // like `service-x -> db` don't match `-x` inside the participant name.
    // Prefer candidates whose target contains no arrow operator, then prefer
    // whitespace-delimited operators, then longest operator, then earliest pos.
    struct Candidate<'a> {
        rank: (bool, bool, bool, usize, std::cmp::Reverse<usize>),
        from: &'a str,
        style: ArrowStyle,
        activate: bool,
        deactivate: bool,
        to: &'a str,
    }
    let mut best: Option<Candidate<'_>> = None;

    for &(op, style) in ARROWS {
        for (pos, _) in head.match_indices(op) {
            let raw_from = &head[..pos];
            let raw_to = &head[pos + op.len()..];
            let from = raw_from.trim();
            let mut to = raw_to.trim();
            if from.is_empty() || to.is_empty() {
                continue;
            }
            let mut activate = false;
            let mut deactivate = false;
            if let Some(stripped) = to.strip_prefix('+') {
                activate = true;
                to = stripped.trim();
            } else if let Some(stripped) = to.strip_prefix('-') {
                deactivate = true;
                to = stripped.trim();
            }
            if to.is_empty() {
                continue;
            }

            let from_clean =
                !ARROWS.iter().any(|&(other, _)| from.contains(other)) && !from.ends_with('-');
            let to_clean = !ARROWS.iter().any(|&(other, _)| to.contains(other))
                && !to.starts_with('>')
                && !to.starts_with('-');
            let both_clean = from_clean && to_clean;
            let spaced = raw_from.ends_with(char::is_whitespace)
                && (raw_to.starts_with(char::is_whitespace) || activate || deactivate);
            let glued = matches!(op, "-x" | "-)")
                && raw_from
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric)
                && raw_to
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '-');
            let rank = (both_clean, spaced, !glued, op.len(), std::cmp::Reverse(pos));

            if best.as_ref().is_none_or(|b| rank > b.rank) {
                best = Some(Candidate {
                    rank,
                    from,
                    style,
                    activate,
                    deactivate,
                    to,
                });
            }
        }
    }

    best.map(|c| (c.from, c.style, c.activate, c.deactivate, c.to, msg_text))
}

fn split_alias(rest: &str) -> (&str, Option<String>) {
    let trimmed = rest.trim();
    if let Some(pos) = trimmed.find(" as ") {
        let id = trimmed[..pos].trim();
        let label = clean_label(&trimmed[pos + 4..]);
        (id, (!label.is_empty()).then_some(label))
    } else {
        (trimmed, None)
    }
}
