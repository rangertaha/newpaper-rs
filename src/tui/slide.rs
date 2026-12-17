//! The pane that slides in from the right over a tab's table: an article,
//! an entity or a topic, with lists on its right (topics, entities,
//! articles) to go on to. What it showed before is kept, for Esc to go
//! back to.

use std::time::{Duration, Instant};

use ctm::{Chord, Key};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};

/// How long the pane takes to slide in or out.
pub const SLIDE: Duration = Duration::from_millis(150);

/// The pane's share of the tab's width when open.
const SHARE: f32 = 0.75;

/// Ease out: fast at first, slowing as it arrives.
pub fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Something the pane can show next.
#[derive(Debug, Clone, PartialEq)]
pub enum Follow {
    /// An article: its server and id.
    Article(usize, i64),
    /// An entity, by name ("PERSON:Jane Doe").
    Entity(String),
    /// A topic: its IPTC code and label.
    Topic(String, String),
}

/// An entry of a list on the pane's right.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub follow: Option<Follow>,
}

/// What the pane shows.
#[derive(Debug, Clone, Default)]
pub struct Detail {
    /// What it is: ARTICLE, ENTITY, TOPIC.
    pub kind: &'static str,
    pub title: String,
    /// Lines under the title: authors and publisher, dates, the link.
    pub meta: Vec<String>,
    pub description: String,
    pub body: String,
    /// The lists on the right, each a heading and its entries.
    pub side: Vec<(String, Vec<Item>)>,
    /// Opened with `o`.
    pub url: Option<String>,
}

/// Where the pane's keys go.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    Body,
    Side(usize),
}

/// What a key in the pane asks of its tab.
#[derive(Debug, PartialEq)]
pub enum Asked {
    /// Done in the pane.
    Handled,
    /// Not the pane's.
    Ignored,
    /// Show this next.
    Follow(Follow),
    /// Open this link in the browser.
    Browse(String),
}

/// The sliding pane.
pub struct Slide {
    /// Shown, the current last; empty when closed.
    stack: Vec<Detail>,
    open: bool,
    /// When it last began to open or close, and how far open it was then.
    since: Instant,
    from: f32,
    part: Part,
    /// The entry chosen in each side list.
    chosen: Vec<usize>,
    scroll: u16,
    /// Lines of the body at the last width drawn, for `G`.
    lines: u16,
    /// Rows of the body shown at the last draw.
    rows: u16,
}

impl Default for Slide {
    fn default() -> Self {
        Slide {
            stack: Vec::new(),
            open: false,
            since: Instant::now(),
            from: 0.0,
            part: Part::Body,
            chosen: Vec::new(),
            scroll: 0,
            lines: 0,
            rows: 0,
        }
    }
}

impl Slide {
    /// How far open it is, 0 to 1, now.
    fn progress(&self) -> f32 {
        let t = self.since.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
        if self.open {
            (self.from + t).min(1.0)
        } else {
            (self.from - t).max(0.0)
        }
    }

    /// Whether it shows anything: open or still closing.
    pub fn shown(&self) -> bool {
        self.open || (!self.stack.is_empty() && self.progress() > 0.0)
    }

    /// Whether it takes keys: open.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether it is sliding.
    pub fn moving(&self) -> bool {
        let p = self.progress();
        if self.open {
            p < 1.0
        } else {
            p > 0.0 && !self.stack.is_empty()
        }
    }

    /// Shows `d`, sliding in if closed; what it showed is kept for Esc.
    pub fn show(&mut self, d: Detail) {
        if !self.open {
            self.from = self.progress();
            self.since = Instant::now();
            self.open = true;
            self.stack.clear();
        }
        self.stack.push(d);
        self.reset();
    }

    fn reset(&mut self) {
        self.part = Part::Body;
        self.scroll = 0;
        self.chosen = vec![0; self.stack.last().map_or(0, |d| d.side.len())];
    }

    /// Slides out.
    pub fn close(&mut self) {
        if self.open {
            self.from = self.progress();
            self.since = Instant::now();
            self.open = false;
        }
    }

    /// Goes back to what it showed before, or closes.
    fn back(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
            self.reset();
        } else {
            self.close();
        }
    }

    pub fn key(&mut self, chord: Chord) -> Asked {
        if !self.open || chord.modifier || chord.alt {
            return Asked::Ignored;
        }
        let Some(d) = self.stack.last() else {
            return Asked::Ignored;
        };
        let sides = d.side.len();
        let c = typed(chord);
        match chord.key {
            Key::Esc | Key::Left => self.back(),
            _ if c == Some('h') || c == Some('q') => self.back(),
            Key::Tab if chord.shift => self.next_part(sides, sides),
            Key::Tab | Key::Right => self.next_part(sides, 1),
            _ if c == Some('l') => self.next_part(sides, 1),
            _ if c == Some('o') => {
                if let Some(url) = d.url.clone() {
                    return Asked::Browse(url);
                }
            }
            Key::Enter => {
                if let Part::Side(i) = self.part
                    && let Some(f) = d
                        .side
                        .get(i)
                        .and_then(|(_, items)| items.get(self.chosen[i]))
                        .and_then(|it| it.follow.clone())
                {
                    return Asked::Follow(f);
                }
            }
            _ => return self.motion(chord),
        }
        Asked::Handled
    }

    fn next_part(&mut self, sides: usize, by: usize) {
        let parts = sides + 1;
        let at = match self.part {
            Part::Body => 0,
            Part::Side(i) => i + 1,
        };
        self.part = match (at + by) % parts {
            0 => Part::Body,
            n => Part::Side(n - 1),
        };
    }

    fn motion(&mut self, chord: Chord) -> Asked {
        let half = (self.rows / 2).max(1);
        let far = i64::from(u16::MAX);
        let by: i64 = match (chord.key, typed(chord)) {
            (Key::Down, _) | (_, Some('j')) => 1,
            (Key::Up, _) | (_, Some('k')) => -1,
            (Key::PageDown | Key::Space, _) => i64::from(half),
            (Key::Char('d'), None) if chord.ctrl => i64::from(half),
            (Key::PageUp, _) => -i64::from(half),
            (Key::Char('u'), None) if chord.ctrl => -i64::from(half),
            (Key::Home, _) | (_, Some('g')) => -far,
            (Key::End, _) | (_, Some('G')) => far,
            _ => return Asked::Ignored,
        };
        match self.part {
            Part::Body => {
                let most = i64::from(self.lines.saturating_sub(self.rows));
                self.scroll = (i64::from(self.scroll) + by).clamp(0, most.max(0)) as u16;
            }
            Part::Side(i) => {
                let len = self
                    .stack
                    .last()
                    .and_then(|d| d.side.get(i))
                    .map_or(0, |(_, items)| items.len());
                if len > 0 {
                    let at = (self.chosen[i] as i64 + by).clamp(0, len as i64 - 1);
                    self.chosen[i] = at as usize;
                }
            }
        }
        Asked::Handled
    }

    /// The area it covers of `area`, at how far open it is now.
    pub fn area(&self, area: Rect) -> Rect {
        let full = ((f32::from(area.width) * SHARE) as u16)
            .max(area.width.min(60))
            .min(area.width);
        let w = (f32::from(full) * ease(self.progress())).round() as u16;
        Rect::new(area.right() - w, area.y, w, area.height)
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer, focused: bool) {
        if !self.shown() {
            return;
        }
        let at = self.area(area);
        if at.width < 3 {
            return;
        }
        let Some(d) = self.stack.last() else { return };
        Clear.render(at, buf);
        let back = if self.stack.len() > 1 {
            " · Esc back"
        } else {
            ""
        };
        let edge = if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(edge)
            .title(format!(" {} ", d.kind))
            .title_bottom(format!(" Tab next part · o browser · h close{back} "));
        let inner = block.inner(at);
        block.render(at, buf);
        let side_w = if d.side.is_empty() {
            0
        } else {
            (inner.width / 3).clamp(16, 32).min(inner.width / 2)
        };
        let [main, side] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(side_w)]).areas(inner);
        self.render_main(d.clone(), main, buf);
        if side_w > 0 {
            self.render_side(side, buf);
        }
    }

    fn render_main(&mut self, d: Detail, area: Rect, buf: &mut Buffer) {
        let mut lines = vec![Line::from(Span::styled(
            d.title.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ))];
        for m in &d.meta {
            lines.push(Line::from(m.clone()).dim());
        }
        lines.push(Line::default());
        if !d.description.is_empty() {
            lines.push(Line::from(d.description.clone()).italic());
            lines.push(Line::default());
        }
        for p in d.body.lines() {
            lines.push(Line::from(p.to_string()));
        }
        let width = area.width.saturating_sub(1).max(1);
        self.lines = wrapped(&lines, width);
        let para = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
        self.rows = area.height;
        let most = self.lines.saturating_sub(self.rows);
        self.scroll = self.scroll.min(most);
        let area = Rect::new(area.x, area.y, width, area.height);
        para.scroll((self.scroll, 0)).render(area, buf);
    }

    fn render_side(&self, area: Rect, buf: &mut Buffer) {
        let Some(d) = self.stack.last() else { return };
        let mut lines: Vec<Line> = Vec::new();
        for (i, (heading, items)) in d.side.iter().enumerate() {
            let on = self.part == Part::Side(i);
            if i > 0 {
                lines.push(Line::default());
            }
            let head = Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
            lines.push(Line::from(Span::styled(heading.clone(), head)));
            if items.is_empty() {
                lines.push(Line::from("none").dim());
            }
            for (n, it) in items.iter().enumerate() {
                let chosen = self.chosen.get(i) == Some(&n);
                let style = if on && chosen {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default()
                };
                let mark = if on && chosen { "› " } else { "  " };
                lines.push(Line::from(Span::styled(
                    format!("{mark}{}", it.label),
                    style,
                )));
            }
        }
        // Keep the chosen entry of the list in use in sight.
        let at = match self.part {
            Part::Side(i) => {
                let before: usize = d.side[..i].iter().map(|(_, it)| it.len().max(1) + 2).sum();
                before + 1 + self.chosen.get(i).copied().unwrap_or(0)
            }
            Part::Body => 0,
        };
        let rows = usize::from(area.height.max(1));
        let top = at.saturating_sub(rows.saturating_sub(1)) as u16;
        let left = Rect::new(
            area.x + 1,
            area.y,
            area.width.saturating_sub(1),
            area.height,
        );
        for y in area.y..area.bottom() {
            buf[(area.x, y)]
                .set_symbol("│")
                .set_style(Style::default().dim());
        }
        Paragraph::new(lines).scroll((top, 0)).render(left, buf);
    }
}

/// The character a key types, without Ctrl or Alt: `G` for Shift+g.
pub fn typed(chord: Chord) -> Option<char> {
    if chord.ctrl || chord.alt || chord.modifier {
        return None;
    }
    chord.typed()
}

/// About how many rows `lines` take wrapped at `width`.
fn wrapped(lines: &[Line], width: u16) -> u16 {
    let w = usize::from(width.max(1));
    let n: usize = lines.iter().map(|l| l.width().div_ceil(w).max(1)).sum();
    n.min(usize::from(u16::MAX)) as u16
}
