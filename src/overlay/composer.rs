//! Wrapped Sky prompt. Offsets are UTF-8 byte positions in the complete draft.
//! Painting, keyboard navigation and pointer hits use the same shaped buffer.
use super::{Rect, render};
use cosmic_text::{Buffer, Cursor, FontSystem, Motion, Scroll, SwashCache, Weight};
use std::ops::Range;
use tiny_skia::{Paint, Pixmap, Transform};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Draft {
    head: Option<usize>,
    anchor: Option<usize>,
    goal: Option<i32>,
    view: Option<Shaped>,
    manual: bool,
}

struct Shaped {
    text: String,
    starts: Vec<usize>,
    buffer: Buffer,
    width: u32,
    scale: f32,
    rows: usize,
    first: usize,
    visible: usize,
}

impl Shaped {
    fn index(&self, cursor: Cursor) -> usize {
        self.starts
            .get(cursor.line)
            .map_or(self.text.len(), |start| {
                (start + cursor.index).min(self.text.len())
            })
    }

    fn cursor(&self, at: usize) -> Cursor {
        let line = self
            .starts
            .partition_point(|&start| start <= at)
            .saturating_sub(1);
        Cursor::new(line, at - self.starts[line])
    }

    fn line(&self) -> u32 {
        render::line_height(self.scale)
    }

    fn viewport(&mut self, fonts: &mut FontSystem, rows: usize, focus: Option<Cursor>) {
        let line = self.line() as f32;
        let rows = rows.max(1);
        if let Some(cursor) = focus {
            // Resolve an absolute row even if the user scrolled off the caret.
            self.buffer.set_size(Some(self.width as f32), None);
            self.buffer.set_scroll(Scroll::default());
            self.buffer.shape_until_scroll(fonts, false);
            let row = self
                .buffer
                .cursor_position(&cursor)
                .map_or(self.rows.saturating_sub(1), |(_, y)| {
                    (y / line).round() as usize
                });
            self.first = self.first.min(row).max((row + 1).saturating_sub(rows));
        }
        self.first = self.first.min(self.rows.saturating_sub(rows));
        self.visible = rows;
        self.buffer
            .set_size(Some(self.width as f32), Some(line * rows as f32));
        self.buffer
            .set_scroll(Scroll::new(0, self.first as f32 * line, 0.));
        self.buffer.shape_until_scroll(fonts, false);
    }
}

impl Draft {
    fn head(&self, text: &str) -> usize {
        self.head
            .filter(|&n| text.is_char_boundary(n))
            .unwrap_or(text.len())
    }

    pub fn range(&self, text: &str) -> Range<usize> {
        let head = self.head(text);
        let anchor = self
            .anchor
            .filter(|&n| text.is_char_boundary(n))
            .unwrap_or(head);
        head.min(anchor)..head.max(anchor)
    }

    fn move_to(&mut self, text: &str, at: usize, selecting: bool) {
        self.anchor = selecting.then(|| self.anchor.unwrap_or(self.head(text)));
        self.head = text.is_char_boundary(at).then_some(at);
        self.manual = false;
        self.goal = None;
    }

    pub fn select_all(&mut self, text: &str) {
        self.anchor = Some(0);
        self.head = Some(text.len());
        self.manual = false;
    }

    pub fn insert(&mut self, text: &mut String, input: &str) {
        let mut clean = String::with_capacity(input.len());
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    chars.next_if_eq(&'\n');
                    clean.push('\n');
                }
                '\n' | '\t' => clean.push(ch),
                c if !c.is_control() => clean.push(c),
                _ => {}
            }
        }
        if clean.is_empty() {
            return;
        }
        let range = self.range(text);
        let end = range.start + clean.len();
        text.replace_range(range, &clean);
        self.move_to(text, end, false);
    }

    pub fn delete(&mut self, text: &mut String, backwards: bool) {
        let mut range = self.range(text);
        if range.is_empty() {
            if backwards {
                range.start = text[..range.start]
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(at, _)| at);
            } else {
                range.end += text[range.end..].graphemes(true).next().map_or(0, str::len);
            }
        }
        let at = range.start;
        text.replace_range(range, "");
        self.move_to(text, at, false);
    }

    pub fn navigate(&mut self, fonts: &mut FontSystem, text: &str, motion: Motion, extend: bool) {
        let head = self.head(text);
        let selection = self.range(text);
        if !extend && !selection.is_empty() && matches!(motion, Motion::Left | Motion::Right) {
            self.move_to(
                text,
                if motion == Motion::Left {
                    selection.start
                } else {
                    selection.end
                },
                false,
            );
            return;
        }
        let (width, scale) = self.view.as_ref().map_or((300, 1.), |v| (v.width, v.scale));
        self.measure(fonts, text, width, scale);
        let view = self.view.as_mut().unwrap();
        let cursor = view.cursor(head);
        if let Some((next, goal)) = view.buffer.cursor_motion(fonts, cursor, self.goal, motion) {
            let at = view.index(next);
            self.move_to(text, at, extend);
            self.goal = goal;
        }
    }

    pub fn click(&mut self, text: &str, field: Rect, x: i32, y: i32, extend: bool) {
        if let Some(v) = &self.view
            && v.text == text
            && let Some(c) = v.buffer.hit((x - field.x) as f32, (y - field.y) as f32)
        {
            self.move_to(text, v.index(c), extend);
        }
    }

    pub fn scroll(&mut self, rows: i32) -> bool {
        let Some(v) = &mut self.view else {
            return false;
        };
        let old = v.first;
        v.first = v
            .first
            .saturating_add_signed(rows as isize)
            .min(v.rows.saturating_sub(v.visible));
        self.manual = true;
        old != v.first
    }

    pub fn measure(&mut self, fonts: &mut FontSystem, text: &str, width: u32, scale: f32) -> usize {
        let width = width.max(1);
        if let Some(v) = &self.view
            && v.width == width
            && v.scale == scale
            && v.text == text
        {
            return v.rows;
        }
        let buffer = render::wrap_text(fonts, text, Some(width), scale, Weight::NORMAL);
        let rows = buffer.layout_runs().count().max(1);
        let first = self.view.as_ref().map_or(0, |v| v.first);
        self.view = Some(Shaped {
            text: text.into(),
            starts: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
            buffer,
            width,
            scale,
            rows,
            first,
            visible: 1,
        });
        self.manual = false;
        rows
    }

    pub fn draw(
        &mut self,
        fonts: &mut FontSystem,
        cache: &mut SwashCache,
        pixels: &mut Pixmap,
        field: Rect,
        text: &str,
        scale: f32,
    ) {
        self.measure(fonts, text, field.width, scale);
        let selected = self.range(text);
        let head = self.head(text);
        #[cfg(any(target_os = "macos", test))]
        let ime = render::EDITOR_RANGES.take();
        #[cfg(any(target_os = "macos", test))]
        let (selected, head) = ime
            .as_ref()
            .map_or((selected, head), |e| (e.selected.clone(), e.selected.end));
        let view = self.view.as_mut().unwrap();
        let cursor = view.cursor(head);
        let line = view.line();
        let visible = (field.height / line).max(1);
        view.viewport(fonts, visible as usize, (!self.manual).then_some(cursor));
        let mut bar = |x: f32, y: f32, w: f32, h: f32, alpha: u8| {
            if let Some(rect) =
                tiny_skia::Rect::from_xywh(x + field.x as f32, y + field.y as f32, w, h)
            {
                let mut paint = Paint::default();
                let [r, g, b] = if crate::config::appearance::dark() {
                    [167, 206, 193]
                } else {
                    [47, 96, 86]
                };
                paint.set_color_rgba8(r, g, b, alpha);
                pixels.fill_rect(rect, &paint, Transform::identity(), None);
            }
        };
        if !selected.is_empty() {
            let from = view.cursor(selected.start);
            let to = view.cursor(selected.end);
            for run in view.buffer.layout_runs() {
                for (x, width) in run.highlight(from, to) {
                    bar(x, run.line_top, width, run.line_height, 57);
                }
            }
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some(ime) = ime {
            if !ime.marked.is_empty() {
                let from = view.cursor(ime.marked.start);
                let to = view.cursor(ime.marked.end);
                for run in view.buffer.layout_runs() {
                    for (x, width) in run.highlight(from, to) {
                        bar(
                            x,
                            run.line_top + run.line_height - scale.ceil(),
                            width,
                            scale.ceil(),
                            255,
                        );
                    }
                }
            }
            if let Some((right, y)) = view.buffer.cursor_position(&cursor) {
                let left = view
                    .buffer
                    .cursor_position(&view.cursor(selected.start))
                    .filter(|(_, top)| *top == y)
                    .map_or(right, |(x, _)| x);
                render::CANDIDATE.set(Some(Rect {
                    x: field.x + left.min(right).clamp(0., field.width as f32).round() as i32,
                    y: field.y + y.round() as i32,
                    width: (right - left).abs().round() as u32,
                    height: line.min(field.height),
                }));
            }
        }
        if let Some((x, y)) = view.buffer.cursor_position(&cursor) {
            let w = (1.5 * scale).ceil();
            bar(
                x.min(field.width as f32 - w).max(0.),
                y + 2.,
                w,
                (line as f32 - 4.).max(1.),
                255,
            );
        }
        if view.rows > view.visible {
            let h = field.height as f32;
            let thumb = (h * view.visible as f32 / view.rows as f32)
                .max(8. * scale)
                .min(h);
            let top = (h - thumb) * view.first as f32 / (view.rows - view.visible) as f32;
            bar(field.width as f32 + 3. * scale, 0., 2. * scale, h, 44);
            bar(field.width as f32 + 3. * scale, top, 2. * scale, thumb, 188);
        }
        render::draw_buffer(
            (fonts, cache),
            pixels,
            field,
            super::sky::ink(),
            &mut view.buffer,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_preedit_keeps_the_candidate_with_its_selected_line() {
        let mut render = render::Renderer::new();
        let text = format!("{}\nfinal", "first words ".repeat(50));
        let mark = text.len() - 5..text.len();
        render::EDITOR_RANGES.set(Some(render::EditorRanges {
            selected: mark.clone(),
            marked: mark,
        }));
        let mut image = Pixmap::new(212, 120).unwrap();
        let field = Rect {
            x: 5,
            y: 5,
            width: 190,
            height: 100,
        };
        let mut draft = Draft::default();
        draft.draw(
            &mut render.fonts,
            &mut render.cache,
            &mut image,
            field,
            &text,
            1.,
        );
        let selection = render::CANDIDATE.take().unwrap();
        assert!(selection.width > 0 && selection.y > 5 && field.contains(selection.x, selection.y));
        assert!(render::EDITOR_RANGES.take().is_none());
    }

    #[test]
    fn follows_the_caret_through_hard_and_soft_wraps_and_wheel_scroll() {
        let mut render = render::Renderer::new();
        let mut text = format!("first\n{}\nlast\n", "long💡word".repeat(60));
        let mut image = Pixmap::new(212, 120).unwrap();
        let field = Rect {
            x: 0,
            y: 0,
            width: 190,
            height: 100,
        };
        let mut draft = Draft::default();
        let mut draw = |d: &mut Draft, text: &str| {
            d.draw(
                &mut render.fonts,
                &mut render.cache,
                &mut image,
                field,
                text,
                1.,
            );
        };
        draw(&mut draft, &text);
        let view = draft.view.as_ref().unwrap();
        assert!(view.rows > 10);
        assert_eq!(view.first + 5, view.rows);
        let v = view.buffer.layout_runs().last().unwrap();
        assert_eq!(v.text, "");
        assert!(draft.scroll(-10000));
        draw(&mut draft, &text);
        assert_eq!(
            draft
                .view
                .as_ref()
                .unwrap()
                .buffer
                .layout_runs()
                .next()
                .unwrap()
                .text,
            "first"
        );
        draft.insert(&mut text, "tail");
        draw(&mut draft, &text);
        let v = draft.view.as_ref().unwrap();
        assert_eq!(v.buffer.layout_runs().last().unwrap().text, "tail");
        assert!(v.buffer.cursor_position(&v.cursor(text.len())).is_some());
    }

    #[test]
    fn paste_multiline_graphemes_and_replace_selection() {
        let mut d = Draft::default();
        let mut text = String::new();
        d.insert(&mut text, "a\r\nb\r終\0e\u{301}👩‍💻");
        d.delete(&mut text, true);
        d.delete(&mut text, true);
        assert_eq!(text, "a\nb\n終");
        d.move_to(&text, 1, false);
        d.delete(&mut text, false);
        d.insert(&mut text, "💡");
        assert_eq!(text, "a💡b\n終");
        d.select_all(&text);
        d.insert(&mut text, "new");
        assert_eq!(text, "new");
    }
}
