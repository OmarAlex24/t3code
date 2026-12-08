//! An incremental ANSI terminal reader: PTY output becomes lines of styled runs (the 16, 256 and
//! truecolor palettes, bold, dim, italic, underline, inverse). It applies what a scrollback view
//! needs (carriage return, backspace, tab, erase-in-line and full-screen clears) and skips cursor
//! addressing it cannot honour. Parser state survives chunk boundaries, so feeding output chunk by
//! chunk reads the same as feeding it at once, and every chunk costs only its own length.

use std::collections::VecDeque;

/// The most lines a screen keeps; older lines scroll away.
pub const MAX_LINES: usize = 2_000;

/// The widest line a screen keeps before it soft-wraps.
pub const MAX_COLUMNS: usize = 1_024;

/// The most parameter bytes one CSI sequence may carry before it is dropped.
const MAX_CSI_BYTES: usize = 64;

/// The most payload bytes one OSC string may carry; past this the string is abandoned.
const MAX_OSC_BYTES: usize = 8 * 1024;

/// A terminal colour: one of the 256 indexed colours (0–15 are the standard 16), or truecolor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TermColor {
    /// An xterm palette index.
    Indexed(u8),
    /// 24-bit sRGB.
    Rgb(u8, u8, u8),
}

impl TermColor {
    /// The sRGB value of this colour on the xterm palette, with `standard` supplying the 16
    /// theme colours (which a UI picks per appearance).
    #[must_use]
    pub fn rgb(self, standard: &[(u8, u8, u8); 16]) -> (u8, u8, u8) {
        match self {
            Self::Rgb(red, green, blue) => (red, green, blue),
            Self::Indexed(index @ 0..=15) => standard[usize::from(index)],
            Self::Indexed(index @ 16..=231) => {
                let index = index - 16;
                let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
                (level(index / 36), level((index / 6) % 6), level(index % 6))
            }
            Self::Indexed(index) => {
                let gray = 8 + (index - 232) * 10;
                (gray, gray, gray)
            }
        }
    }
}

/// The SGR attributes of one cell.
// reason: each flag is an independent SGR attribute a cell can carry together with the others.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CellStyle {
    /// The foreground, `None` for the default ink.
    pub fg: Option<TermColor>,
    /// The background, `None` for the terminal's own.
    pub bg: Option<TermColor>,
    /// SGR 1.
    pub bold: bool,
    /// SGR 2.
    pub dim: bool,
    /// SGR 3.
    pub italic: bool,
    /// SGR 4.
    pub underline: bool,
    /// SGR 7: foreground and background swap.
    pub inverse: bool,
}

impl CellStyle {
    /// Whether this is the plain default style.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Applies one `CSI ... m` parameter list: `;`-separated groups, each with optional
    /// `:` sub-parameters (`38:2::r:g:b`).
    fn apply_sgr(&mut self, groups: &[Vec<Option<u16>>]) {
        if groups.is_empty() {
            *self = Self::default();
            return;
        }
        let mut index = 0;
        while index < groups.len() {
            let group = &groups[index];
            let code = group.first().copied().flatten().unwrap_or(0);
            index += 1;
            match code {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                4 => self.underline = true,
                7 => self.inverse = true,
                21 | 22 => {
                    self.bold = false;
                    self.dim = false;
                }
                23 => self.italic = false,
                24 => self.underline = false,
                27 => self.inverse = false,
                30..=37 => self.fg = Some(TermColor::Indexed(sgr_index(code, 30))),
                39 => self.fg = None,
                40..=47 => self.bg = Some(TermColor::Indexed(sgr_index(code, 40))),
                49 => self.bg = None,
                90..=97 => self.fg = Some(TermColor::Indexed(sgr_index(code, 90) + 8)),
                100..=107 => self.bg = Some(TermColor::Indexed(sgr_index(code, 100) + 8)),
                38 | 48 => {
                    let color = if group.len() > 1 {
                        colon_color(&group[1..])
                    } else {
                        let rest: Vec<Option<u16>> = groups[index..]
                            .iter()
                            .map(|group| group.first().copied().flatten())
                            .collect();
                        let (color, used) = extended_color(&rest);
                        index += used;
                        color
                    };
                    if let Some(color) = color {
                        if code == 38 {
                            self.fg = Some(color);
                        } else {
                            self.bg = Some(color);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn sgr_index(code: u16, base: u16) -> u8 {
    u8::try_from(code - base).unwrap_or(0)
}

fn byte(value: Option<&Option<u16>>) -> Option<u8> {
    value
        .copied()
        .flatten()
        .and_then(|value| u8::try_from(value).ok())
}

/// `5:n`, `2:r:g:b` or `2:<colour space>:r:g:b` sub-parameters of a 38/48.
fn colon_color(sub: &[Option<u16>]) -> Option<TermColor> {
    match sub.first().copied().flatten() {
        Some(5) => byte(sub.get(1)).map(TermColor::Indexed),
        Some(2) => {
            let rgb = if sub.len() >= 5 { &sub[2..] } else { &sub[1..] };
            Some(TermColor::Rgb(
                byte(rgb.first())?,
                byte(rgb.get(1))?,
                byte(rgb.get(2))?,
            ))
        }
        _ => None,
    }
}

/// `5;n` or `2;r;g;b` after a 38/48; answers the colour and how many parameters it used.
fn extended_color(rest: &[Option<u16>]) -> (Option<TermColor>, usize) {
    match rest.first().copied().flatten() {
        Some(5) => (byte(rest.get(1)).map(TermColor::Indexed), 2.min(rest.len())),
        Some(2) => match (byte(rest.get(1)), byte(rest.get(2)), byte(rest.get(3))) {
            (Some(red), Some(green), Some(blue)) => (Some(TermColor::Rgb(red, green, blue)), 4),
            _ => (None, rest.len().min(4)),
        },
        _ => (None, 0),
    }
}

/// A run of text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRun {
    /// The text.
    pub text: String,
    /// Its style.
    pub style: CellStyle,
}

/// One display line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyledLine {
    /// The runs, adjacent runs always differing in style.
    pub runs: Vec<StyledRun>,
}

impl StyledLine {
    /// The line's plain text.
    #[must_use]
    pub fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }

    /// Whether the line shows nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.iter().all(|run| run.text.is_empty())
    }

    fn from_cells(cells: &[(char, CellStyle)]) -> Self {
        let mut runs: Vec<StyledRun> = Vec::new();
        for &(glyph, style) in cells {
            match runs.last_mut() {
                Some(run) if run.style == style => run.text.push(glyph),
                _ => runs.push(StyledRun {
                    text: glyph.to_string(),
                    style,
                }),
            }
        }
        Self { runs }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum ParseState {
    #[default]
    Ground,
    Escape,
    Csi(String),
    /// Inside an OSC string, with how many payload bytes it has carried so far.
    Osc(usize),
    OscEscape(usize),
}

/// A scrollback screen fed with raw terminal output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalScreen {
    done: VecDeque<StyledLine>,
    current: Vec<(char, CellStyle)>,
    column: usize,
    style: CellStyle,
    state: ParseState,
}

impl TerminalScreen {
    /// An empty screen.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every line (the parser state and pen survive, as a terminal's do).
    pub fn clear(&mut self) {
        self.done.clear();
        self.current.clear();
        self.column = 0;
    }

    /// Reads more output.
    pub fn feed(&mut self, data: &str) {
        for glyph in data.chars() {
            self.step(glyph);
        }
    }

    fn step(&mut self, glyph: char) {
        match std::mem::take(&mut self.state) {
            ParseState::Ground => self.ground(glyph),
            ParseState::Escape => match glyph {
                '[' => self.state = ParseState::Csi(String::new()),
                ']' => self.state = ParseState::Osc(0),
                'c' => {
                    // RIS: a full reset also drops the pen.
                    self.clear();
                    self.style = CellStyle::default();
                }
                '\u{1b}' => self.state = ParseState::Escape,
                _ => {}
            },
            ParseState::Csi(mut params) => {
                if glyph == '\u{1b}' {
                    self.state = ParseState::Escape;
                } else if glyph == '\u{18}' || glyph == '\u{1a}' {
                    // CAN and SUB abort a sequence.
                } else if ('@'..='~').contains(&glyph) {
                    self.csi(&params, glyph);
                } else if params.len() < MAX_CSI_BYTES {
                    params.push(glyph);
                    self.state = ParseState::Csi(params);
                } else {
                    // An overlong sequence is garbage: a private marker drops it at its final byte.
                    self.state = ParseState::Csi("?".to_owned());
                }
            }
            ParseState::Osc(len) => match glyph {
                '\u{7}' | '\u{18}' | '\u{1a}' => {}
                '\u{1b}' => self.state = ParseState::OscEscape(len),
                _ => {
                    let len = len + glyph.len_utf8();
                    // An unterminated OSC string must not swallow the rest of the output.
                    if len <= MAX_OSC_BYTES {
                        self.state = ParseState::Osc(len);
                    }
                }
            },
            ParseState::OscEscape(len) => match glyph {
                '\\' | '\u{7}' => {}
                '\u{1b}' => self.state = ParseState::OscEscape(len),
                _ => self.state = ParseState::Osc(len),
            },
        }
    }

    fn ground(&mut self, glyph: char) {
        match glyph {
            '\u{1b}' => self.state = ParseState::Escape,
            '\n' => self.newline(),
            '\r' => self.column = 0,
            '\u{8}' => self.column = self.column.saturating_sub(1),
            '\t' => {
                // A tab at the right margin stays there, as in xterm.
                let next = ((self.column / 8 + 1) * 8).min(MAX_COLUMNS);
                while self.column < next {
                    self.put(' ');
                }
            }
            glyph if glyph.is_control() => {}
            glyph => self.put(glyph),
        }
    }

    fn put(&mut self, glyph: char) {
        if self.column >= MAX_COLUMNS {
            self.newline();
        }
        let cell = (glyph, self.style);
        if self.column < self.current.len() {
            self.current[self.column] = cell;
        } else {
            while self.current.len() < self.column {
                self.current.push((' ', CellStyle::default()));
            }
            self.current.push(cell);
        }
        self.column += 1;
    }

    fn newline(&mut self) {
        let line = StyledLine::from_cells(&self.current);
        self.done.push_back(line);
        while self.done.len() >= MAX_LINES {
            self.done.pop_front();
        }
        self.current.clear();
        self.column = 0;
    }

    fn csi(&mut self, params: &str, last: char) {
        // Private (`?`, `>`) sequences set modes this reader does not model.
        if params.starts_with(['?', '>', '<', '=']) {
            return;
        }
        let groups: Vec<Vec<Option<u16>>> = if params.is_empty() {
            Vec::new()
        } else {
            params
                .split(';')
                .map(|group| group.split(':').map(|part| part.parse().ok()).collect())
                .collect()
        };
        let first = groups
            .first()
            .and_then(|group| group.first().copied().flatten())
            .unwrap_or(0);
        match last {
            'm' => self.style.apply_sgr(&groups),
            'K' => match first {
                0 => self.current.truncate(self.column),
                1 => {
                    for cell in self.current.iter_mut().take(self.column + 1) {
                        *cell = (' ', CellStyle::default());
                    }
                }
                _ => self.current.clear(),
            },
            'J' if first >= 2 => self.clear(),
            'G' => self.column = usize::from(first.max(1) - 1).min(MAX_COLUMNS),
            'C' => self.column = (self.column + usize::from(first.max(1))).min(MAX_COLUMNS),
            'D' => self.column = self.column.saturating_sub(usize::from(first.max(1))),
            _ => {}
        }
    }

    /// How many lines the screen shows.
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.done.len() + usize::from(!self.current.is_empty())
    }

    /// The last `count` lines, oldest first; an empty line being typed is not shown.
    #[must_use]
    pub fn tail(&self, count: usize) -> Vec<StyledLine> {
        let current = (!self.current.is_empty()).then(|| StyledLine::from_cells(&self.current));
        let wanted_done = count.saturating_sub(usize::from(current.is_some()));
        let skip = self.done.len().saturating_sub(wanted_done);
        self.done
            .iter()
            .skip(skip)
            .cloned()
            .chain(current)
            .collect()
    }

    /// Every line as plain text.
    #[must_use]
    pub fn plain_lines(&self) -> Vec<String> {
        self.tail(usize::MAX).iter().map(StyledLine::text).collect()
    }
}

/// Terminal output as plain display lines.
#[must_use]
pub fn plain_terminal_lines(raw: &str) -> Vec<String> {
    let mut screen = TerminalScreen::new();
    screen.feed(raw);
    screen.plain_lines()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(raw: &str) -> Vec<StyledLine> {
        let mut screen = TerminalScreen::new();
        screen.feed(raw);
        screen.tail(usize::MAX)
    }

    #[test]
    fn sgr_parses_the_16_256_and_truecolor_palettes_with_weights() {
        let lines = styled(
            "\u{1b}[1;31mfail\u{1b}[0m ok \u{1b}[2;92mdim\u{1b}[22;39m \u{1b}[38;5;208morange\u{1b}[m \u{1b}[38;2;1;2;3;48;5;17mrgb\u{1b}[0m",
        );
        let runs = &lines[0].runs;
        let texts: Vec<&str> = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(texts, ["fail", " ok ", "dim", " ", "orange", " ", "rgb"]);
        assert_eq!(runs[0].style.fg, Some(TermColor::Indexed(1)));
        assert!(runs[0].style.bold);
        assert!(runs[1].style.is_plain(), "SGR 0 resets");
        assert_eq!(
            runs[2].style.fg,
            Some(TermColor::Indexed(10)),
            "90-97 are bright"
        );
        assert!(runs[2].style.dim);
        assert!(
            runs[3].style.is_plain(),
            "22 and 39 undo dim and the colour"
        );
        assert_eq!(runs[4].style.fg, Some(TermColor::Indexed(208)));
        assert_eq!(runs[6].style.fg, Some(TermColor::Rgb(1, 2, 3)));
        assert_eq!(runs[6].style.bg, Some(TermColor::Indexed(17)));
    }

    #[test]
    fn colon_forms_inverse_italic_underline_and_backgrounds_parse() {
        let lines = styled("\u{1b}[38:2::9:8:7;3;4;7;44mx\u{1b}[23;24;27;49my");
        let runs = &lines[0].runs;
        assert_eq!(
            runs[0].style.fg,
            Some(TermColor::Rgb(9, 8, 7)),
            "the colon form skips its empty colour-space slot"
        );
        assert!(runs[0].style.italic && runs[0].style.underline && runs[0].style.inverse);
        assert_eq!(runs[0].style.bg, Some(TermColor::Indexed(4)));
        let reset = runs[1].style;
        assert!(!reset.italic && !reset.underline && !reset.inverse && reset.bg.is_none());
    }

    #[test]
    fn a_split_escape_reads_the_same_as_a_whole_one() {
        let whole = "\u{1b}[1;32m✓\u{1b}[0m tests passed\r\n\u{1b}]0;title\u{7}$ ";
        let mut chunked = TerminalScreen::new();
        for glyph in whole.chars() {
            chunked.feed(&glyph.to_string());
        }
        assert_eq!(chunked.tail(10), styled(whole));
        assert_eq!(chunked.plain_lines(), ["✓ tests passed", "$ "]);
    }

    #[test]
    fn carriage_returns_overwrite_and_erase_in_line_clears() {
        assert_eq!(
            plain_terminal_lines("10%\r50%\r100%\ndone\n"),
            ["100%", "done"]
        );
        assert_eq!(plain_terminal_lines("abcdef\rXY\u{1b}[K\n"), ["XY"]);
        assert_eq!(plain_terminal_lines("abc\u{8}\u{8}Z\n"), ["aZc"]);
        assert_eq!(plain_terminal_lines("a\tb\n"), ["a       b"]);
        assert_eq!(
            plain_terminal_lines("old\nlines\n\u{1b}[H\u{1b}[2J\u{1b}[3J$ ls\nREADME.md\n"),
            ["$ ls", "README.md"],
            "a full-screen clear hides what came before"
        );
        assert_eq!(
            plain_terminal_lines("x\u{1b}]8;;http://a\u{1b}\\link"),
            ["xlink"]
        );
    }

    #[test]
    fn the_screen_is_bounded_in_lines_and_columns() {
        let mut screen = TerminalScreen::new();
        for line in 0..(MAX_LINES + 50) {
            screen.feed(&format!("line {line}\n"));
        }
        assert!(screen.line_count() < MAX_LINES);
        assert_eq!(screen.tail(1)[0].text(), format!("line {}", MAX_LINES + 49));
        let mut wide = TerminalScreen::new();
        wide.feed(&"x".repeat(MAX_COLUMNS + 5));
        assert_eq!(wide.line_count(), 2, "an overlong line soft-wraps");
    }

    #[test]
    fn a_tab_at_the_right_margin_terminates() {
        assert_eq!(plain_terminal_lines("\u{1b}[1025G\t!"), ["", "!"]);
        let full = plain_terminal_lines(&format!("{}\tz", "x".repeat(MAX_COLUMNS)));
        assert_eq!(full, ["x".repeat(MAX_COLUMNS), "z".to_owned()]);
        assert_eq!(
            plain_terminal_lines(&format!("{}\tz", "x".repeat(MAX_COLUMNS - 3))),
            [
                format!("{}   ", "x".repeat(MAX_COLUMNS - 3)),
                "z".to_owned()
            ]
        );
    }

    #[test]
    fn escape_sequences_recover_from_aborts_and_unbounded_strings() {
        assert_eq!(
            plain_terminal_lines("a\u{1b}[31\u{1b}[32mb\n"),
            ["ab"],
            "ESC inside a CSI starts a new sequence"
        );
        assert_eq!(
            styled("\u{1b}[31\u{1b}[32mb")[0].runs[0].style.fg,
            Some(TermColor::Indexed(2))
        );
        assert_eq!(
            plain_terminal_lines("a\u{1b}]0;t\u{1b}\u{1b}\\b"),
            ["ab"],
            "a repeated ESC before ST still terminates the OSC"
        );
        assert_eq!(plain_terminal_lines("a\u{1b}]0;t\u{1b}\u{7}b"), ["ab"]);
        let mut screen = TerminalScreen::new();
        screen.feed("\u{1b}]0;");
        screen.feed(&"x".repeat(MAX_OSC_BYTES + 1));
        screen.feed("visible");
        assert!(
            screen.plain_lines()[0].ends_with("visible"),
            "an overlong OSC is abandoned"
        );
        let mut reset = TerminalScreen::new();
        reset.feed("\u{1b}[1;31mred\u{1b}cplain");
        let lines = reset.tail(usize::MAX);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].runs[0].style.is_plain(), "RIS resets the pen");
    }

    #[test]
    fn xterm_palette_maps_cube_and_gray_ramp() {
        let standard = [(0, 0, 0); 16];
        assert_eq!(TermColor::Indexed(16).rgb(&standard), (0, 0, 0));
        assert_eq!(TermColor::Indexed(231).rgb(&standard), (255, 255, 255));
        assert_eq!(TermColor::Indexed(196).rgb(&standard), (255, 0, 0));
        assert_eq!(TermColor::Indexed(232).rgb(&standard), (8, 8, 8));
        assert_eq!(TermColor::Indexed(255).rgb(&standard), (238, 238, 238));
        assert_eq!(TermColor::Rgb(1, 2, 3).rgb(&standard), (1, 2, 3));
    }
}
