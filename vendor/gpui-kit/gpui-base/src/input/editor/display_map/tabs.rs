//! Impulse: where tabs go. The platform's text systems have stops of their
//! own, which follow neither the tab size nor each other: CoreText's are
//! 28pt apart, and only twelve, past which a tab has no width and the text
//! around it runs together. So tabs are never shaped with the text: the
//! text between them is, and what wraps a row and what draws it both move on
//! to the next of these stops.
use gpui::{Pixels, px};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TabStops {
    /// How far apart they are.
    every: Pixels,
}

impl TabStops {
    /// Stops `size` columns apart, for a font whose space is `space` wide.
    pub(crate) fn new(space: Pixels, size: usize) -> Self {
        Self {
            every: (space * size.max(1) as f32).max(px(1.)),
        }
    }

    /// Where a tab at `x` ends: at the next stop, also when `x` is on one.
    pub(crate) fn after(self, x: Pixels) -> Pixels {
        self.every * (((x + px(0.01)) / self.every).floor() + 1.)
    }

    /// Where `text` ends when it starts at `x`, the parts between its tabs as
    /// wide as `measure` says.
    pub(crate) fn advance(
        self,
        mut x: Pixels,
        text: &str,
        mut measure: impl FnMut(&str) -> Pixels,
    ) -> Pixels {
        for (ix, part) in text.split('\t').enumerate() {
            if ix > 0 {
                x = self.after(x);
            }
            if !part.is_empty() {
                x += measure(part);
            }
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_goes_to_the_next_stop() {
        let tabs = TabStops::new(px(8.4), 4);
        let at = |text: &str| tabs.advance(px(0.), text, |part| px(8.4) * part.len() as f32);
        let columns = |x: Pixels| (x / px(8.4)).round() as usize;
        for (text, column) in [
            ("", 0),
            ("\t", 4),
            ("abc\t", 4),
            ("abcd\t", 8),
            ("\tabc\tx", 9),
        ] {
            assert_eq!(columns(at(text)), column, "{text:?}");
        }
        // Past CoreText's twelve stops too.
        for tabs in 1..60 {
            assert_eq!(columns(at(&"\t".repeat(tabs))), tabs * 4);
        }
    }
    #[gpui::test]
    fn an_editor_draws_and_wraps_tabs_at_the_stops(cx: &mut gpui::TestAppContext) {
        use crate::input::{TabSize, inlay_hints::tests::editor};

        // Eleven to fourteen tabs, one after text, and a line to wrap.
        let many: Vec<String> = (11..15).map(|n| "\t".repeat(n) + "x").collect();
        let wrapped = "ab\tcd \t\tefg hij\t".repeat(40);
        let text = format!("0\n{}\nab\tx\n{wrapped}", many.join("\n"));
        let (state, mut cx) = editor(&text, cx);
        for size in [4, 8, 3] {
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.set_tab_size(
                        TabSize {
                            tab_size: size,
                            hard_tabs: true,
                        },
                        cx,
                    );
                })
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| {
                let state = state.read(cx);
                let left = |at: usize| state.range_to_bounds(&(at..at)).unwrap().left();
                let style = window.text_style();
                let id = window.text_system().resolve_font(&style.font());
                let font_size = style.font_size.to_pixels(window.rem_size());
                let space = window.text_system().layout_width(id, font_size, ' ');
                let start = left(0);
                let column = |at: usize| ((left(at) - start) / space * 100.).round() / 100.;
                for (ix, line) in many.iter().enumerate() {
                    let at = text.find(&format!("\n{line}\n")).unwrap() + line.len();
                    assert_eq!(column(at), ((ix + 11) * size) as f32, "tabs of {size}");
                }
                let at = text.find("ab\tx").unwrap() + 3;
                assert_eq!(column(at), size as f32);

                // What wrapped the rows measured them as they're drawn.
                let layout = state.last_layout.as_ref().unwrap();
                let width = layout.wrap_width.unwrap();
                let rows = &layout.lines.last().unwrap().wrapped_lines;
                assert!(rows.len() > 3, "{} rows", rows.len());
                for (ix, row) in rows.iter().enumerate() {
                    assert!(row.width <= width, "row {ix}: {:?} > {width:?}", row.width);
                }
            });
        }
    }
}
