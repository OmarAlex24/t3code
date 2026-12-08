//! Syntax highlighting for fenced code and diffs: a small forward-only lexer per language T3
//! Code users read daily, coloured as `apps/web` colours code. The web draws every built-in
//! theme's code with Pierre's `pierre-dark`, or in light appearances `t3-light`
//! (`readableSyntaxTheme.ts`: `pierre-light` darkened until it reads on every light code
//! surface), so Ember, Grove, Ocean and Iris share those two palettes.
//!
//! Tokens cover the source losslessly, in order, and never split a UTF-8 character, so their
//! ranges index the source directly as text spans.

use std::ops::Range;

use rune::{Color, Span};
use rune_kit::syntax::{Highlight, Highlighter, Paint};

use crate::theme::srgb;

/// What a run of code is, each with its own colour (Highlights' capture names in brackets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// Drawn in the code's own colour.
    Plain,
    /// `keyword`, and `punctuation.special` such as a template's `${`.
    Keyword,
    /// `string`.
    String,
    /// `string.escape`.
    Escape,
    /// `comment`.
    Comment,
    /// `number` and `boolean`; CSS values (`value`, `unit`).
    Number,
    /// `constant`: `null`, `None`, `SCREAMING_CASE`, CSS colours.
    Constant,
    /// `type`, `constructor`, JSX components.
    Type,
    /// `function`, method calls and Rust macros.
    Function,
    /// `attribute`: Rust attributes, markup attributes, CSS classes.
    Attribute,
    /// `decorator`: Python and TypeScript `@decorators`.
    Decorator,
    /// `punctuation`: brackets and delimiters.
    Punctuation,
    /// `operator`.
    Operator,
    /// `property`: fields, object and data-file keys.
    Property,
    /// `property.css`: a CSS declaration's property name.
    CssProperty,
    /// `tag`: markup and CSS element names.
    Tag,
    /// `variable`.
    Variable,
    /// `variable.special` / `namespace`: `self`, `this`, lifetimes, module paths, anchors.
    Special,
    /// `diff.plus`.
    Inserted,
    /// `diff.minus`.
    Deleted,
    /// `diff.delta`: a hunk's `@@` header.
    Meta,
}

impl TokenKind {
    /// `pierre-dark`'s colour, then `t3-light`'s.
    const fn hex(self) -> Option<(u32, u32)> {
        Some(match self {
            Self::Plain => return None,
            Self::Keyword => (0xff_678d, 0xb1_2251),
            Self::String => (0x5e_cc71, 0x10_6a2b),
            Self::Escape => (0x61_d5c0, 0x0b_685b),
            Self::Comment => (0x73_7373, 0x5c_5c5c),
            Self::Number => (0x68_cdf2, 0x0b_5267),
            Self::Constant => (0xff_d452, 0x73_5b02),
            Self::Type => (0xd5_68ea, 0x91_2ba7),
            Self::Function => (0x9d_6afb, 0x69_3acf),
            Self::Attribute => (0x60_d199, 0x0e_6944),
            Self::Decorator => (0x69_b1ff, 0x0d_4c7d),
            Self::Punctuation => (0x63_6363, 0x4b_4b4b),
            Self::Operator => (0x08_c0ef, 0x00_6781),
            Self::Property | Self::Variable => (0xff_a359, 0x8f_4e17),
            Self::CssProperty => (0x00_9fff, 0x00_609f),
            Self::Tag => (0xff_855e, 0xa4_3d23),
            Self::Special => (0xff_ab16, 0x7e_540e),
            Self::Inserted => (0x07_c480, 0x0e_6944),
            Self::Deleted => (0xff_2e3f, 0xb3_242c),
            Self::Meta => (0xff_ca00, 0x73_5b02),
        })
    }

    /// Its colour in the dark or light code theme; `None` for [`TokenKind::Plain`].
    #[must_use]
    pub fn color(self, dark: bool) -> Option<Color> {
        self.hex()
            .map(|(on_dark, on_light)| srgb(if dark { on_dark } else { on_light }))
    }
}

/// A run of code: a byte range of the source and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Where it sits in the source.
    pub range: Range<usize>,
    /// What it is.
    pub kind: TokenKind,
}

/// A language the highlighter reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    /// Rust.
    Rust,
    /// TypeScript.
    TypeScript,
    /// TypeScript with JSX.
    Tsx,
    /// JavaScript, JSX included.
    JavaScript,
    /// Python.
    Python,
    /// Bash, sh, zsh and shell sessions.
    Shell,
    /// JSON, with comments allowed.
    Json,
    /// TOML.
    Toml,
    /// YAML.
    Yaml,
    /// SQL.
    Sql,
    /// CSS, SCSS and Less.
    Css,
    /// HTML, XML and SVG.
    Html,
    /// Go.
    Go,
    /// A unified diff.
    Diff,
}

impl Lang {
    /// The language a fence's info string or a language id names, case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "rust" | "rs" => Self::Rust,
            "ts" | "typescript" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "js" | "javascript" | "jsx" | "mjs" | "cjs" | "node" => Self::JavaScript,
            "py" | "python" | "python3" | "py3" | "pyi" => Self::Python,
            "sh" | "bash" | "zsh" | "shell" | "shellscript" | "console" | "ksh" | "terminal"
            | "shellsession" => Self::Shell,
            "json" | "jsonc" | "json5" | "jsonl" => Self::Json,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            "sql" | "postgres" | "postgresql" | "pgsql" | "mysql" | "sqlite" | "plsql" => Self::Sql,
            "css" | "scss" | "less" | "postcss" => Self::Css,
            "html" | "htm" | "xhtml" | "xml" | "svg" | "plist" | "xsd" | "rss" => Self::Html,
            "go" | "golang" => Self::Go,
            "diff" | "patch" | "udiff" => Self::Diff,
            _ => return None,
        })
    }

    /// The language a file's name says it holds.
    #[must_use]
    pub fn for_path(path: &str) -> Option<Self> {
        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        match name {
            "Cargo.lock" | "Pipfile" | "poetry.lock" => return Some(Self::Toml),
            ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".zprofile" | ".envrc" => {
                return Some(Self::Shell);
            }
            _ => {}
        }
        let (_, extension) = name.rsplit_once('.')?;
        Self::from_name(extension)
    }

    /// The name [`Lang::from_name`] reads back as this language.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Shell => "bash",
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Sql => "sql",
            Self::Css => "css",
            Self::Html => "html",
            Self::Go => "go",
            Self::Diff => "diff",
        }
    }
}

/// `src` as tokens in `lang`: in order, touching, covering every byte, adjacent runs of one
/// kind merged.
#[must_use]
pub fn tokenize(lang: Lang, src: &str) -> Vec<Token> {
    let mut lexer = Lexer::new(src);
    match lang {
        Lang::Rust => lexer.code(&RUST, None, 0),
        Lang::TypeScript => lexer.code(&TYPESCRIPT, None, 0),
        Lang::Tsx | Lang::JavaScript => lexer.code(&TSX, None, 0),
        Lang::Go => lexer.code(&GO, None, 0),
        Lang::Python => lexer.python(),
        Lang::Shell => lexer.shell(),
        Lang::Json => lexer.json(),
        Lang::Toml => lexer.toml(),
        Lang::Yaml => lexer.yaml(),
        Lang::Sql => lexer.sql(),
        Lang::Css => lexer.css(),
        Lang::Html => lexer.html(),
        Lang::Diff => lexer.diff(),
    }
    lexer.finish()
}

/// The coloured runs of `code` in the language `lang` names (none for a language this module
/// does not read, or none named), in the dark or light code theme.
#[must_use]
pub fn highlights(lang: Option<&str>, code: &str, dark: bool) -> Vec<Highlight> {
    let Some(lang) = lang.and_then(Lang::from_name) else {
        return Vec::new();
    };
    tokenize(lang, code)
        .into_iter()
        .filter_map(|token| {
            token
                .kind
                .color(dark)
                .map(|color| (token.range, Paint::Color(color)))
        })
        .collect()
}

/// [`highlights`] as Rune Kit's cached highlighter, for Markdown's code fences: each appearance
/// keeps its own cache entries.
#[must_use]
pub fn highlighter(dark: bool) -> Highlighter {
    Highlighter::new(move |lang: Option<&str>, code: &str| highlights(lang, code, dark)).key(dark)
}

/// Colour spans for `lines` read as one document in `lang`, so constructs spanning lines
/// (block comments, multi-line strings) colour each line; each line's spans index that line.
#[must_use]
pub fn line_spans(lang: Lang, lines: &[&str], dark: bool) -> Vec<Vec<Span>> {
    let mut out = vec![Vec::new(); lines.len()];
    if lines.is_empty() {
        return out;
    }
    let mut doc = String::new();
    let mut starts = Vec::with_capacity(lines.len());
    for line in lines {
        starts.push(doc.len());
        doc.push_str(line);
        doc.push('\n');
    }
    let found = highlighter(dark).highlight(Some(lang.name()), &doc);
    let mut line = 0;
    for (range, paint) in found.iter() {
        let Paint::Color(color) = *paint else {
            continue;
        };
        let mut start = range.start;
        while start < range.end {
            while line + 1 < lines.len() && starts[line + 1] <= start {
                line += 1;
            }
            let end = range.end.min(starts[line] + lines[line].len());
            if end > start {
                out[line].push(Span::new(start - starts[line], end - starts[line]).color(color));
            }
            match starts.get(line + 1) {
                Some(&next) => start = next.max(end),
                None => break,
            }
        }
    }
    out
}

/// How a C-family language spells its words, and which lexical quirks it has.
struct CLike {
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    booleans: &'static [&'static str],
    constants: &'static [&'static str],
    specials: &'static [&'static str],
    /// Keywords whose next word names a function.
    definers: &'static [&'static str],
    /// Keywords whose next word names a type.
    type_definers: &'static [&'static str],
    dialect: Dialect,
}

/// A C-family language's lexical quirks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// Attributes, macros, lifetimes, raw and byte strings, nested comments.
    Rust,
    /// Template literals, `@decorators` and single-quoted strings.
    Script,
    /// [`Dialect::Script`] with JSX.
    ScriptJsx,
    /// Backticks are raw strings and single quotes runes.
    Go,
}

impl CLike {
    fn rust(&self) -> bool {
        self.dialect == Dialect::Rust
    }

    fn script(&self) -> bool {
        matches!(self.dialect, Dialect::Script | Dialect::ScriptJsx)
    }

    fn jsx(&self) -> bool {
        self.dialect == Dialect::ScriptJsx
    }

    fn go(&self) -> bool {
        self.dialect == Dialect::Go
    }
}

const RUST: CLike = CLike {
    keywords: &[
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "extern",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "static",
        "struct",
        "super",
        "trait",
        "type",
        "union",
        "unsafe",
        "use",
        "where",
        "while",
        "yield",
        "macro_rules",
    ],
    types: &[
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64", "bool", "char", "str",
    ],
    booleans: &["true", "false"],
    constants: &[],
    specials: &["self", "Self"],
    definers: &["fn"],
    type_definers: &["struct", "enum", "trait", "type", "union"],
    dialect: Dialect::Rust,
};

const SCRIPT_KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "declare",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "finally",
    "for",
    "from",
    "function",
    "get",
    "if",
    "implements",
    "import",
    "in",
    "infer",
    "instanceof",
    "interface",
    "is",
    "keyof",
    "let",
    "namespace",
    "new",
    "of",
    "private",
    "protected",
    "public",
    "readonly",
    "return",
    "satisfies",
    "set",
    "static",
    "switch",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

const SCRIPT_TYPES: &[&str] = &[
    "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown",
];

const TYPESCRIPT: CLike = CLike {
    keywords: SCRIPT_KEYWORDS,
    types: SCRIPT_TYPES,
    booleans: &["true", "false"],
    constants: &["null", "undefined", "NaN", "Infinity"],
    specials: &["this", "super", "arguments"],
    definers: &["function"],
    type_definers: &[
        "class",
        "interface",
        "type",
        "enum",
        "extends",
        "implements",
        "new",
    ],
    dialect: Dialect::Script,
};

const TSX: CLike = CLike {
    dialect: Dialect::ScriptJsx,
    ..TYPESCRIPT
};

const GO: CLike = CLike {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "type",
        "var",
    ],
    types: &[
        "bool",
        "byte",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
        "any",
    ],
    booleans: &["true", "false"],
    constants: &["nil", "iota"],
    specials: &[],
    definers: &["func"],
    type_definers: &["type"],
    dialect: Dialect::Go,
};

const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with",
    "yield",
];

const PYTHON_TYPES: &[&str] = &[
    "bool",
    "bytes",
    "complex",
    "dict",
    "float",
    "frozenset",
    "int",
    "list",
    "object",
    "set",
    "str",
    "tuple",
];

const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "in", "function", "select", "time", "return", "local", "export", "declare", "readonly",
    "unset",
];

const SQL_KEYWORDS: &[&str] = &[
    "add",
    "all",
    "alter",
    "and",
    "as",
    "asc",
    "begin",
    "between",
    "by",
    "case",
    "cascade",
    "check",
    "column",
    "commit",
    "conflict",
    "constraint",
    "create",
    "cross",
    "database",
    "default",
    "delete",
    "desc",
    "distinct",
    "do",
    "drop",
    "else",
    "end",
    "exists",
    "foreign",
    "from",
    "full",
    "group",
    "having",
    "if",
    "in",
    "index",
    "inner",
    "insert",
    "into",
    "is",
    "join",
    "key",
    "left",
    "like",
    "limit",
    "not",
    "nothing",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "references",
    "replace",
    "returning",
    "right",
    "rollback",
    "select",
    "set",
    "table",
    "then",
    "transaction",
    "trigger",
    "union",
    "unique",
    "update",
    "using",
    "values",
    "view",
    "when",
    "where",
    "with",
];

const SQL_TYPES: &[&str] = &[
    "bigint",
    "bigserial",
    "blob",
    "bool",
    "boolean",
    "bytea",
    "char",
    "date",
    "datetime",
    "decimal",
    "double",
    "float",
    "int",
    "integer",
    "interval",
    "json",
    "jsonb",
    "numeric",
    "real",
    "serial",
    "smallint",
    "text",
    "time",
    "timestamp",
    "timestamptz",
    "uuid",
    "varchar",
];

const OPERATORS: &[u8] = b"=+-*/%!<>&|^~?";
const BRACKETS: &[u8] = b"()[]{};,.:";

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_ident(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

/// How deep template, JSX and embedded code may nest before the rest reads plain.
const MAX_DEPTH: u8 = 24;

/// A forward-only scanner over one source, collecting coloured runs.
struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    out: Vec<Token>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            out: Vec::new(),
        }
    }

    fn done(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// The byte `offset` past the cursor, or 0 past the end.
    fn at(&self, offset: usize) -> u8 {
        self.bytes.get(self.pos + offset).copied().unwrap_or(0)
    }

    fn starts(&self, prefix: &str) -> bool {
        self.bytes[self.pos..].starts_with(prefix.as_bytes())
    }

    /// The byte before `index`, or 0 at the start.
    fn before(&self, index: usize) -> u8 {
        index
            .checked_sub(1)
            .map_or(0, |index| self.bytes.get(index).copied().unwrap_or(0))
    }

    /// Colours `start..self.pos` as `kind`.
    fn push(&mut self, start: usize, kind: TokenKind) {
        self.mark(start, self.pos, kind);
    }

    fn mark(&mut self, start: usize, end: usize, kind: TokenKind) {
        if end <= start || kind == TokenKind::Plain {
            return;
        }
        if let Some(last) = self.out.last_mut()
            && last.range.end == start
            && last.kind == kind
        {
            last.range.end = end;
            return;
        }
        self.out.push(Token {
            range: start..end,
            kind,
        });
    }

    /// Moves past one whole character.
    fn bump(&mut self) {
        let width = self.src[self.pos..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        self.pos = (self.pos + width).min(self.bytes.len());
    }

    fn eat_while(&mut self, keep: impl Fn(u8) -> bool) {
        while !self.done() && keep(self.at(0)) {
            self.pos += 1;
        }
    }

    fn eat_spaces(&mut self) {
        self.eat_while(|byte| byte == b' ' || byte == b'\t' || byte == b'\r');
    }

    fn word(&mut self) -> &'a str {
        let start = self.pos;
        self.eat_while(is_ident);
        &self.src[start..self.pos]
    }

    /// The next byte that is not a space or tab, without moving.
    fn peek_past_spaces(&self) -> u8 {
        self.bytes[self.pos..]
            .iter()
            .copied()
            .find(|byte| !matches!(byte, b' ' | b'\t'))
            .unwrap_or(0)
    }

    fn line_comment(&mut self) {
        let start = self.pos;
        self.eat_while(|byte| byte != b'\n');
        self.push(start, TokenKind::Comment);
    }

    fn block_comment(&mut self, open: &str, close: &str, nested: bool) {
        let start = self.pos;
        self.pos += open.len();
        let mut depth = 1;
        while !self.done() {
            if self.starts(close) {
                self.pos += close.len();
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if nested && self.starts(open) {
                self.pos += open.len();
                depth += 1;
            } else {
                self.bump();
            }
        }
        self.push(start, TokenKind::Comment);
    }

    /// A backslash escape: `\n`, `\x41`, `\u{1F600}`, `é`.
    fn escape(&mut self) {
        let start = self.pos;
        self.pos += 1;
        if self.done() {
            self.push(start, TokenKind::Escape);
            return;
        }
        let letter = self.at(0);
        self.bump();
        match letter {
            b'u' if self.at(0) == b'{' => {
                self.eat_while(|byte| byte != b'}' && byte != b'\n' && byte != b'"');
                if self.at(0) == b'}' {
                    self.pos += 1;
                }
            }
            b'u' | b'x' => {
                let digits = if letter == b'u' { 4 } else { 2 };
                for _ in 0..digits {
                    if self.at(0).is_ascii_hexdigit() {
                        self.pos += 1;
                    }
                }
            }
            _ => {}
        }
        self.push(start, TokenKind::Escape);
    }

    /// A string from its opening `quote` (already at the cursor, `skip` bytes of prefix and
    /// quote) to its closing one, its escapes coloured apart.
    fn string(&mut self, skip: usize, quote: &str, escapes: bool, multiline: bool) {
        let start = self.pos;
        self.pos += skip;
        let mut run = start;
        while !self.done() {
            if self.starts(quote) {
                self.pos += quote.len();
                break;
            }
            match self.at(0) {
                b'\\' if escapes => {
                    self.push(run, TokenKind::String);
                    self.escape();
                    run = self.pos;
                }
                b'\n' if !multiline => break,
                _ => self.bump(),
            }
        }
        self.push(run, TokenKind::String);
    }

    /// A number at the cursor (`0x1F`, `1_000`, `3.14e-2f32`, `10px`), if one starts here.
    fn number(&mut self) -> bool {
        let first = self.at(0);
        if !(first.is_ascii_digit() || (first == b'.' && self.at(1).is_ascii_digit())) {
            return false;
        }
        let start = self.pos;
        if first == b'0' && matches!(self.at(1), b'x' | b'X' | b'o' | b'O' | b'b' | b'B') {
            self.pos += 2;
            self.eat_while(|byte| byte.is_ascii_hexdigit() || byte == b'_');
        } else {
            self.eat_while(|byte| byte.is_ascii_digit() || byte == b'_');
            if self.at(0) == b'.' && self.at(1).is_ascii_digit() {
                self.pos += 1;
                self.eat_while(|byte| byte.is_ascii_digit() || byte == b'_');
            }
            if matches!(self.at(0), b'e' | b'E')
                && (self.at(1).is_ascii_digit()
                    || (matches!(self.at(1), b'+' | b'-') && self.at(2).is_ascii_digit()))
            {
                self.pos += 2;
                self.eat_while(|byte| byte.is_ascii_digit());
            }
        }
        // Suffixes and units: `u8`, `n`, `px`, `%`.
        self.eat_while(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'%');
        self.push(start, TokenKind::Number);
        true
    }

    fn finish(self) -> Vec<Token> {
        let mut tokens = Vec::with_capacity(self.out.len() * 2 + 1);
        let mut at = 0;
        for token in self.out {
            if token.range.start > at {
                tokens.push(Token {
                    range: at..token.range.start,
                    kind: TokenKind::Plain,
                });
            }
            at = token.range.end;
            tokens.push(token);
        }
        if at < self.src.len() {
            tokens.push(Token {
                range: at..self.src.len(),
                kind: TokenKind::Plain,
            });
        }
        tokens
    }

    // ---- C-family languages: Rust, TypeScript/JavaScript (JSX), Go ----

    /// Code in `lang` until the cursor reaches an unbalanced `close` (left unread) or the end.
    fn code(&mut self, lang: &CLike, close: Option<u8>, depth: u8) {
        let mut braces = 0usize;
        let mut previous: &str = "";
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            if byte == b'}' && close == Some(b'}') && braces == 0 {
                return;
            }
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.pos += 1;
                    continue;
                }
                b'/' if self.at(1) == b'/' => self.line_comment(),
                b'/' if self.at(1) == b'*' => self.block_comment("/*", "*/", lang.rust()),
                b'#' if lang.rust() && (self.at(1) == b'[' || self.starts("#![")) => {
                    self.rust_attribute();
                }
                b'@' if lang.script() && is_ident_start(self.at(1)) => {
                    self.pos += 1;
                    self.eat_while(|byte| is_ident(byte) || byte == b'.');
                    self.push(start, TokenKind::Decorator);
                }
                b'"' => self.string(1, "\"", true, lang.rust()),
                b'\'' if lang.script() => self.string(1, "'", true, false),
                b'\'' => self.char_or_lifetime(lang),
                b'`' if lang.go() => self.string(1, "`", false, true),
                b'`' if lang.script() => self.template(lang, depth),
                b'b' | b'r' if lang.rust() && self.rust_prefixed_string() => {}
                b'<' if lang.jsx() && depth < MAX_DEPTH && self.jsx_can_start(previous) => {
                    self.jsx_element(lang, depth + 1);
                }
                _ if self.number() => {}
                _ if is_ident_start(byte) => {
                    let word = self.word();
                    let kind = self.classify(lang, word, previous, start);
                    if kind == TokenKind::Function && lang.rust() && self.at(0) == b'!' {
                        self.pos += 1;
                    }
                    self.push(start, kind);
                    previous = word;
                    continue;
                }
                b'{' => {
                    braces += 1;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b'}' => {
                    braces = braces.saturating_sub(1);
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ if BRACKETS.contains(&byte) => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ if OPERATORS.contains(&byte) => {
                    self.eat_while(|byte| OPERATORS.contains(&byte));
                    self.push(start, TokenKind::Operator);
                }
                _ => self.bump(),
            }
            previous = "";
        }
    }

    fn classify(&self, lang: &CLike, word: &str, previous: &str, start: usize) -> TokenKind {
        if lang.definers.contains(&previous) {
            return TokenKind::Function;
        }
        if lang.type_definers.contains(&previous) && !lang.keywords.contains(&word) {
            return TokenKind::Type;
        }
        if lang.keywords.contains(&word) {
            return TokenKind::Keyword;
        }
        if lang.booleans.contains(&word) {
            return TokenKind::Number;
        }
        if lang.constants.contains(&word) {
            return TokenKind::Constant;
        }
        if lang.specials.contains(&word) {
            return TokenKind::Special;
        }
        if lang.types.contains(&word) {
            return TokenKind::Type;
        }
        let next = self.at(0);
        if lang.rust() && next == b'!' && self.at(1) != b'=' {
            return TokenKind::Function;
        }
        if next == b'(' {
            return TokenKind::Function;
        }
        if lang.rust() && next == b':' && self.at(1) == b':' && !starts_upper(word) {
            return TokenKind::Special;
        }
        if lang.go() && previous == "package" {
            return TokenKind::Special;
        }
        if self.before(start) == b'.' && self.before(start.saturating_sub(1)) != b'.' {
            return TokenKind::Property;
        }
        identifier_kind(word)
    }

    /// `#[derive(Debug)]` or `#![allow(..)]`, brackets balanced.
    fn rust_attribute(&mut self) {
        let start = self.pos;
        self.eat_while(|byte| byte != b'[');
        let mut depth = 0usize;
        while !self.done() {
            match self.at(0) {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        self.pos += 1;
                        break;
                    }
                }
                b'\n' if depth == 0 => break,
                _ => {}
            }
            self.bump();
        }
        self.push(start, TokenKind::Attribute);
    }

    /// A char (`'a'`, `'\n'`, `'é'`) or, in Rust, a lifetime (`'a`, `'static`).
    fn char_or_lifetime(&mut self, lang: &CLike) {
        let start = self.pos;
        if self.at(1) == b'\\' {
            self.string(1, "'", true, false);
            return;
        }
        let width = self.src[self.pos + 1..]
            .chars()
            .next()
            .map_or(0, char::len_utf8);
        if width > 0 && self.bytes.get(self.pos + 1 + width) == Some(&b'\'') {
            self.pos += width + 2;
            self.push(start, TokenKind::String);
        } else if lang.rust() && is_ident_start(self.at(1)) {
            self.pos += 1;
            self.eat_while(is_ident);
            self.push(start, TokenKind::Special);
        } else {
            self.pos += 1;
            self.push(start, TokenKind::Punctuation);
        }
    }

    /// Rust's `b'x'`, `b"…"`, `r"…"`, `r#"…"#` and `br#"…"#`, if one starts here.
    fn rust_prefixed_string(&mut self) -> bool {
        let mut prefix = 0;
        if self.at(0) == b'b' {
            prefix = 1;
            if self.at(1) == b'\'' {
                self.string(2, "'", true, false);
                return true;
            }
        }
        let raw = self.at(prefix) == b'r';
        if raw {
            prefix += 1;
        }
        let hashes = self.bytes[self.pos + prefix..]
            .iter()
            .take_while(|&&byte| byte == b'#')
            .count();
        if self.at(prefix + hashes) != b'"' || (!raw && (prefix == 0 || hashes > 0)) {
            return false;
        }
        let close = format!("\"{}", "#".repeat(hashes));
        self.string(prefix + hashes + 1, &close, !raw, true);
        true
    }

    /// A template literal, its `${…}` holes read as code.
    fn template(&mut self, lang: &CLike, depth: u8) {
        let start = self.pos;
        self.pos += 1;
        let mut run = start;
        while !self.done() {
            match self.at(0) {
                b'`' => {
                    self.pos += 1;
                    break;
                }
                b'\\' => {
                    self.push(run, TokenKind::String);
                    self.escape();
                    run = self.pos;
                }
                b'$' if self.at(1) == b'{' && depth < MAX_DEPTH => {
                    self.push(run, TokenKind::String);
                    let hole = self.pos;
                    self.pos += 2;
                    self.push(hole, TokenKind::Keyword);
                    self.code(lang, Some(b'}'), depth + 1);
                    if self.at(0) == b'}' {
                        let end = self.pos;
                        self.pos += 1;
                        self.push(end, TokenKind::Keyword);
                    }
                    run = self.pos;
                }
                _ => self.bump(),
            }
        }
        self.push(run, TokenKind::String);
    }

    /// Whether a `<` here opens JSX rather than comparing: it follows something that cannot end
    /// an expression and comes before a tag name, `/` or `>`.
    fn jsx_can_start(&self, previous: &str) -> bool {
        let next = self.at(1);
        if !(is_ident_start(next) || next == b'>') {
            return false;
        }
        if !previous.is_empty() {
            return matches!(previous, "return" | "yield" | "default" | "case" | "await");
        }
        let before = self.bytes[..self.pos]
            .iter()
            .rev()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(0);
        matches!(
            before,
            0 | b'(' | b',' | b'=' | b'{' | b'[' | b':' | b'?' | b'>' | b'&' | b'|' | b';' | b'}'
        )
    }

    /// One JSX element from its `<`, children and closing tag included.
    fn jsx_element(&mut self, lang: &CLike, depth: u8) {
        let closing = self.jsx_tag(lang, depth);
        if closing {
            return;
        }
        // Children, until this element's closing tag.
        while !self.done() {
            match self.at(0) {
                b'<' if self.at(1) == b'/' => {
                    self.jsx_tag(lang, depth);
                    return;
                }
                b'<' if depth < MAX_DEPTH => self.jsx_element(lang, depth + 1),
                b'{' => self.jsx_expression(lang, depth),
                _ => self.bump(),
            }
        }
    }

    /// A tag from `<` to `>`; true when it needs no children (a closing or self-closing tag).
    fn jsx_tag(&mut self, lang: &CLike, depth: u8) -> bool {
        let start = self.pos;
        self.pos += 1;
        let closing = self.at(0) == b'/';
        if closing {
            self.pos += 1;
        }
        self.push(start, TokenKind::Punctuation);
        let name = self.pos;
        self.eat_while(|byte| is_ident(byte) || matches!(byte, b'.' | b'-' | b':'));
        let component = starts_upper(&self.src[name..self.pos]);
        self.push(
            name,
            if component {
                TokenKind::Type
            } else {
                TokenKind::Tag
            },
        );
        while !self.done() {
            let start = self.pos;
            match self.at(0) {
                b'/' if self.at(1) == b'>' => {
                    self.pos += 2;
                    self.push(start, TokenKind::Punctuation);
                    return true;
                }
                b'>' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                    return closing;
                }
                b'=' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Operator);
                }
                b'"' | b'\'' => {
                    let quote = if self.at(0) == b'"' { "\"" } else { "'" };
                    self.string(1, quote, false, true);
                }
                b'{' => self.jsx_expression(lang, depth),
                byte if is_ident_start(byte) => {
                    self.eat_while(|byte| is_ident(byte) || matches!(byte, b'-' | b':'));
                    self.push(start, TokenKind::Attribute);
                }
                _ => self.bump(),
            }
        }
        true
    }

    fn jsx_expression(&mut self, lang: &CLike, depth: u8) {
        let start = self.pos;
        self.pos += 1;
        self.push(start, TokenKind::Punctuation);
        self.code(lang, Some(b'}'), depth + 1);
        if self.at(0) == b'}' {
            let end = self.pos;
            self.pos += 1;
            self.push(end, TokenKind::Punctuation);
        }
    }

    // ---- Python ----

    fn python(&mut self) {
        let mut previous: &str = "";
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.pos += 1;
                    continue;
                }
                b'#' => self.line_comment(),
                b'@' if is_ident_start(self.at(1)) && self.line_starts_at(start) => {
                    self.pos += 1;
                    self.eat_while(|byte| is_ident(byte) || byte == b'.');
                    self.push(start, TokenKind::Decorator);
                }
                b'"' | b'\'' => self.python_string(0),
                _ if self.number() => {}
                _ if is_ident_start(byte) => {
                    let word = self.word();
                    if word.len() <= 2
                        && word.bytes().all(|byte| b"rRbBuUfF".contains(&byte))
                        && matches!(self.at(0), b'"' | b'\'')
                    {
                        self.pos = start;
                        self.python_string(word.len());
                        previous = "";
                        continue;
                    }
                    let kind = match word {
                        _ if previous == "def" => TokenKind::Function,
                        _ if previous == "class" => TokenKind::Type,
                        _ if PYTHON_KEYWORDS.contains(&word) => TokenKind::Keyword,
                        "True" | "False" => TokenKind::Number,
                        "None" | "NotImplemented" | "Ellipsis" => TokenKind::Constant,
                        "self" | "cls" => TokenKind::Special,
                        _ if word.starts_with("__") && word.ends_with("__") && word.len() > 4 => {
                            TokenKind::Special
                        }
                        _ if self.at(0) == b'(' => TokenKind::Function,
                        _ if PYTHON_TYPES.contains(&word) => TokenKind::Type,
                        _ if self.before(start) == b'.' => TokenKind::Property,
                        _ => identifier_kind(word),
                    };
                    self.push(start, kind);
                    previous = word;
                    continue;
                }
                _ if BRACKETS.contains(&byte) => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ if OPERATORS.contains(&byte) => {
                    self.eat_while(|byte| OPERATORS.contains(&byte));
                    self.push(start, TokenKind::Operator);
                }
                _ => self.bump(),
            }
            previous = "";
        }
    }

    /// Whether only spaces sit between the line's start and `index`.
    fn line_starts_at(&self, index: usize) -> bool {
        self.bytes[..index]
            .iter()
            .rev()
            .take_while(|&&byte| byte != b'\n')
            .all(|byte| matches!(byte, b' ' | b'\t'))
    }

    /// A Python string after `prefix` letters (`r`, `b`, `f`…), triple-quoted or not.
    fn python_string(&mut self, prefix: usize) {
        let raw = self.bytes[self.pos..self.pos + prefix]
            .iter()
            .any(|byte| matches!(byte, b'r' | b'R'));
        let quote = self.at(prefix);
        let triple = self.at(prefix + 1) == quote && self.at(prefix + 2) == quote;
        let close = match (quote, triple) {
            (b'"', true) => "\"\"\"",
            (b'"', false) => "\"",
            (_, true) => "'''",
            (_, false) => "'",
        };
        self.string(prefix + close.len(), close, !raw, triple);
    }

    // ---- Shell ----

    fn shell(&mut self) {
        let mut command = true;
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b'\n' => {
                    self.pos += 1;
                    command = true;
                }
                b' ' | b'\t' | b'\r' => self.pos += 1,
                b'\\' => {
                    self.pos += 1;
                    if !self.done() {
                        self.bump();
                    }
                }
                b'#' if matches!(self.before(start), 0 | b' ' | b'\t' | b'\n' | b';') => {
                    self.line_comment();
                }
                b'"' => {
                    self.shell_double_quoted();
                    command = false;
                }
                b'\'' => {
                    self.string(1, "'", false, true);
                    command = false;
                }
                b'$' => {
                    if self.at(1) == b'(' {
                        self.pos += if self.at(2) == b'(' { 3 } else { 2 };
                        self.push(start, TokenKind::Punctuation);
                        command = true;
                    } else {
                        self.shell_variable();
                        command = false;
                    }
                }
                b'|' | b'&' | b';' => {
                    self.eat_while(|byte| matches!(byte, b'|' | b'&' | b';'));
                    self.push(start, TokenKind::Operator);
                    command = true;
                }
                b'>' | b'<' => {
                    self.eat_while(|byte| matches!(byte, b'>' | b'<' | b'&'));
                    self.push(start, TokenKind::Operator);
                }
                b'(' | b'{' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                    command = true;
                }
                b')' | b'}' | b'[' | b']' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ => command = self.shell_word(start, command),
            }
        }
    }

    /// A bare word: a keyword, an assignment, a command (when one is due) or an argument.
    /// Returns whether a command is due next.
    fn shell_word(&mut self, start: usize, command: bool) -> bool {
        const BREAKS: &[u8] = b" \t\r\n;|&<>(){}\"'$`\\";
        self.eat_while(|byte| !BREAKS.contains(&byte));
        if self.pos == start {
            self.bump();
            return command;
        }
        let word = &self.src[start..self.pos];
        if SHELL_KEYWORDS.contains(&word) {
            self.push(start, TokenKind::Keyword);
            return matches!(
                word,
                "then" | "do" | "else" | "elif" | "if" | "while" | "until" | "time"
            );
        }
        if let Some(eq) = word.find('=').filter(|_| command) {
            self.mark(start, start + eq, TokenKind::Variable);
            self.mark(start + eq, start + eq + 1, TokenKind::Operator);
            return true;
        }
        if command {
            self.push(start, TokenKind::Function);
        } else if word.bytes().all(|byte| byte.is_ascii_digit()) {
            self.push(start, TokenKind::Number);
        }
        false
    }

    /// `$NAME`, `${NAME:-default}`, `$1`, `$@`.
    fn shell_variable(&mut self) {
        let start = self.pos;
        self.pos += 1;
        match self.at(0) {
            b'{' => {
                self.eat_while(|byte| byte != b'}' && byte != b'\n');
                if self.at(0) == b'}' {
                    self.pos += 1;
                }
            }
            byte if is_ident_start(byte) => self.eat_while(is_ident),
            byte if byte.is_ascii_digit() || b"@*#?$!-".contains(&byte) => self.pos += 1,
            _ => {}
        }
        self.push(start, TokenKind::Variable);
    }

    fn shell_double_quoted(&mut self) {
        let start = self.pos;
        self.pos += 1;
        let mut run = start;
        while !self.done() {
            match self.at(0) {
                b'"' => {
                    self.pos += 1;
                    break;
                }
                b'\\' => {
                    self.push(run, TokenKind::String);
                    self.escape();
                    run = self.pos;
                }
                b'$' if self.at(1) == b'{' || is_ident_start(self.at(1)) => {
                    self.push(run, TokenKind::String);
                    self.shell_variable();
                    run = self.pos;
                }
                _ => self.bump(),
            }
        }
        self.push(run, TokenKind::String);
    }

    // ---- JSON ----

    fn json(&mut self) {
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b'"' => {
                    self.string(1, "\"", true, false);
                    if self.peek_past_spaces() == b':' {
                        self.out.retain(|token| token.range.start < start);
                        self.push(start, TokenKind::Property);
                    }
                }
                b'/' if self.at(1) == b'/' => self.line_comment(),
                b'/' if self.at(1) == b'*' => self.block_comment("/*", "*/", false),
                b'-' if self.at(1).is_ascii_digit() => {
                    self.pos += 1;
                    self.number();
                    self.out.retain(|token| token.range.start < start);
                    self.push(start, TokenKind::Number);
                }
                _ if self.number() => {}
                _ if is_ident_start(byte) => {
                    let word = self.word();
                    let kind = match word {
                        "true" | "false" => TokenKind::Number,
                        "null" => TokenKind::Constant,
                        _ => TokenKind::Plain,
                    };
                    self.push(start, kind);
                }
                b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ => self.bump(),
            }
        }
    }

    // ---- TOML ----

    fn toml(&mut self) {
        let mut line_start = true;
        let mut nesting = 0usize;
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b'\n' => {
                    self.pos += 1;
                    line_start = nesting == 0;
                    continue;
                }
                b' ' | b'\t' | b'\r' => {
                    self.pos += 1;
                    continue;
                }
                b'#' => self.line_comment(),
                b'[' if line_start => {
                    self.eat_while(|byte| byte == b'[');
                    self.push(start, TokenKind::Punctuation);
                    let name = self.pos;
                    self.eat_while(|byte| byte != b']' && byte != b'\n');
                    self.push(name, TokenKind::Type);
                    let close = self.pos;
                    self.eat_while(|byte| byte == b']');
                    self.push(close, TokenKind::Punctuation);
                }
                b'"' if self.starts("\"\"\"") => self.string(3, "\"\"\"", true, true),
                b'\'' if self.starts("'''") => self.string(3, "'''", false, true),
                b'"' | b'\'' => {
                    let quote = if byte == b'"' { "\"" } else { "'" };
                    self.string(1, quote, byte == b'"', false);
                    if self.peek_past_spaces() == b'=' {
                        self.out.retain(|token| token.range.start < start);
                        self.push(start, TokenKind::Property);
                    }
                }
                b'[' | b'{' => {
                    nesting += 1;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b']' | b'}' => {
                    nesting = nesting.saturating_sub(1);
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b',' | b'.' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b'=' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Operator);
                }
                b'+' | b'-' if self.at(1).is_ascii_digit() => {
                    self.pos += 1;
                    self.toml_scalar(start);
                }
                _ if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-' => {
                    self.toml_scalar(start);
                }
                _ => self.bump(),
            }
            line_start = false;
        }
    }

    /// A bare key, number, date or boolean.
    fn toml_scalar(&mut self, start: usize) {
        self.eat_while(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':' | b'+')
        });
        while self.at(0) == b'.' && self.at(1).is_ascii_digit() {
            self.pos += 1;
            self.eat_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':'));
        }
        let word = &self.src[start..self.pos];
        let kind = if matches!(self.peek_past_spaces(), b'=' | b'.') {
            TokenKind::Property
        } else if matches!(word, "true" | "false" | "inf" | "nan")
            || word
                .trim_start_matches(['+', '-'])
                .starts_with(|c: char| c.is_ascii_digit())
        {
            TokenKind::Number
        } else {
            TokenKind::Plain
        };
        self.push(start, kind);
    }

    // ---- YAML ----

    fn yaml(&mut self) {
        // The indent of the key a `|` or `>` block belongs to, while its lines are read.
        let mut block: Option<usize> = None;
        while !self.done() {
            let line = self.pos;
            self.eat_spaces();
            let indent = self.pos - line;
            if let Some(owner) = block {
                if indent > owner || matches!(self.at(0), b'\n' | 0) {
                    let start = self.pos;
                    self.eat_while(|byte| byte != b'\n');
                    self.push(start, TokenKind::String);
                    self.pos += usize::from(!self.done());
                    continue;
                }
                block = None;
            }
            if indent == 0 && (self.starts("---") || self.starts("...")) {
                let start = self.pos;
                self.pos += 3;
                self.push(start, TokenKind::Keyword);
            }
            while self.at(0) == b'-' && matches!(self.at(1), b' ' | b'\n' | 0) {
                let start = self.pos;
                self.pos += 1;
                self.push(start, TokenKind::Punctuation);
                self.eat_spaces();
            }
            self.yaml_key();
            if self.yaml_value() {
                block = Some(indent);
            }
            self.eat_while(|byte| byte != b'\n');
            self.pos += usize::from(!self.done());
        }
    }

    /// A `key:` at the cursor, coloured as a property, if the line has one.
    fn yaml_key(&mut self) {
        let start = self.pos;
        let rest = &self.src[start..];
        let line = rest.split('\n').next().unwrap_or_default();
        if line.starts_with(['#', '[', '{', '|', '>', '&', '*', '!']) {
            return;
        }
        let end = if line.starts_with(['"', '\'']) {
            let quote = &line[..1];
            line[1..].find(quote).map(|close| close + 2)
        } else {
            line.find(": ")
                .or_else(|| line.strip_suffix(':').map(str::len))
                .filter(|&at| !line[..at].contains(" #"))
        };
        let Some(end) = end.filter(|&end| line[end..].starts_with(':')) else {
            return;
        };
        self.pos = start + end;
        self.push(start, TokenKind::Property);
        let colon = self.pos;
        self.pos += 1;
        self.push(colon, TokenKind::Punctuation);
    }

    /// The rest of the line as a value; true when it opens a `|` or `>` block.
    fn yaml_value(&mut self) -> bool {
        loop {
            self.eat_spaces();
            let start = self.pos;
            match self.at(0) {
                b'\n' | 0 => return false,
                b'#' => {
                    self.line_comment();
                    return false;
                }
                b'"' => self.string(1, "\"", true, false),
                b'\'' => self.string(1, "'", false, false),
                b'&' | b'*' => {
                    self.eat_while(|byte| !matches!(byte, b' ' | b'\n' | b',' | b']' | b'}'));
                    self.push(start, TokenKind::Special);
                }
                b'!' => {
                    self.eat_while(|byte| !matches!(byte, b' ' | b'\n'));
                    self.push(start, TokenKind::Type);
                }
                b'|' | b'>' => {
                    self.eat_while(|byte| {
                        matches!(byte, b'|' | b'>' | b'-' | b'+') || byte.is_ascii_digit()
                    });
                    self.push(start, TokenKind::Punctuation);
                    self.eat_spaces();
                    if self.at(0) == b'#' {
                        self.line_comment();
                    }
                    return true;
                }
                b'[' | b']' | b'{' | b'}' | b',' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                    self.eat_spaces();
                    self.yaml_key();
                }
                _ => {
                    let rest = &self.src[start..];
                    let line = rest.split('\n').next().unwrap_or_default();
                    let mut end = line.find(" #").unwrap_or(line.len());
                    if let Some(flow) = line[..end].find([',', ']', '}']) {
                        end = flow;
                    }
                    let scalar = line[..end].trim_end();
                    self.pos = start + scalar.len().max(1);
                    let kind = match scalar.to_ascii_lowercase().as_str() {
                        "true" | "false" | "yes" | "no" | "on" | "off" => TokenKind::Number,
                        "null" | "~" => TokenKind::Constant,
                        _ if scalar.parse::<f64>().is_ok() => TokenKind::Number,
                        _ => TokenKind::String,
                    };
                    self.push(start, kind);
                }
            }
        }
    }

    // ---- SQL ----

    fn sql(&mut self) {
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b'-' if self.at(1) == b'-' => self.line_comment(),
                b'/' if self.at(1) == b'*' => self.block_comment("/*", "*/", false),
                b'\'' => self.string(1, "'", false, true),
                b'"' | b'`' => {
                    let quote = if byte == b'"' { "\"" } else { "`" };
                    self.string(1, quote, false, false);
                    self.out.retain(|token| token.range.start < start);
                }
                b'$' | b':' | b'@' | b'?' if is_ident(self.at(1)) && self.before(start) != b':' => {
                    self.pos += 1;
                    self.eat_while(is_ident);
                    self.push(start, TokenKind::Special);
                }
                _ if self.number() => {}
                _ if is_ident_start(byte) => {
                    let word = self.word().to_ascii_lowercase();
                    let kind = match word.as_str() {
                        "true" | "false" => TokenKind::Number,
                        "null" => TokenKind::Constant,
                        _ if SQL_KEYWORDS.contains(&word.as_str()) => TokenKind::Keyword,
                        _ if SQL_TYPES.contains(&word.as_str()) => TokenKind::Type,
                        _ if self.peek_past_spaces() == b'(' => TokenKind::Function,
                        _ => TokenKind::Plain,
                    };
                    self.push(start, kind);
                }
                _ if BRACKETS.contains(&byte) => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                _ if OPERATORS.contains(&byte) => {
                    self.eat_while(|byte| OPERATORS.contains(&byte));
                    self.push(start, TokenKind::Operator);
                }
                _ => self.bump(),
            }
        }
    }

    // ---- CSS ----

    fn css(&mut self) {
        let mut depth = 0usize;
        let mut parens = 0usize;
        let mut value = false;
        while !self.done() {
            let start = self.pos;
            let byte = self.at(0);
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'/' if self.at(1) == b'*' => self.block_comment("/*", "*/", false),
                b'/' if self.at(1) == b'/' && !value => self.line_comment(),
                b'"' | b'\'' => {
                    let quote = if byte == b'"' { "\"" } else { "'" };
                    self.string(1, quote, true, false);
                }
                b'@' if is_ident_start(self.at(1)) => {
                    self.pos += 1;
                    self.eat_while(|byte| is_ident(byte) || byte == b'-');
                    self.push(start, TokenKind::Keyword);
                }
                b'{' => {
                    depth += 1;
                    value = false;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b'}' => {
                    depth = depth.saturating_sub(1);
                    value = false;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b';' => {
                    value = false;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b'!' if value => {
                    self.pos += 1;
                    self.eat_while(is_ident);
                    self.push(start, TokenKind::Keyword);
                }
                b'#' if value => {
                    self.pos += 1;
                    self.eat_while(|byte| byte.is_ascii_alphanumeric());
                    self.push(start, TokenKind::Constant);
                }
                b'#' | b'.' if !value && (is_ident_start(self.at(1)) || self.at(1) == b'-') => {
                    self.pos += 1;
                    self.eat_while(|byte| is_ident(byte) || byte == b'-');
                    self.push(
                        start,
                        if byte == b'.' {
                            TokenKind::Attribute
                        } else {
                            TokenKind::Function
                        },
                    );
                }
                b':' if !value => {
                    self.eat_while(|byte| byte == b':');
                    self.eat_while(|byte| is_ident(byte) || byte == b'-');
                    self.push(start, TokenKind::Operator);
                }
                b'-' if value && self.at(1).is_ascii_digit() => {
                    self.pos += 1;
                    self.number();
                    self.out.retain(|token| token.range.start < start);
                    self.push(start, TokenKind::Number);
                }
                _ if value && self.number() => {}
                _ if is_ident_start(byte)
                    || (byte == b'-' && (is_ident_start(self.at(1)) || self.at(1) == b'-')) =>
                {
                    value = self.css_word(start, value, (parens > 0, depth > 0));
                }
                b'(' => {
                    parens += 1;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b')' => {
                    parens = parens.saturating_sub(1);
                    value &= depth > 0 || parens > 0;
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b',' | b'[' | b']' | b':' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                }
                b'>' | b'+' | b'~' | b'*' | b'&' | b'=' | b'/' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Operator);
                }
                _ => self.bump(),
            }
        }
    }

    /// A word in a style sheet: a value's keyword or function, a declaration's property (its
    /// `:` read too), or a selector's element, by whether the word sits inside parentheses (a
    /// media feature) and inside a block. Returns whether a value follows.
    fn css_word(&mut self, start: usize, value: bool, (in_parens, in_block): (bool, bool)) -> bool {
        self.eat_while(|byte| is_ident(byte) || byte == b'-');
        let custom = self.src[start..self.pos].starts_with("--");
        if value {
            let kind = if self.at(0) == b'(' {
                TokenKind::Function
            } else if custom {
                TokenKind::Variable
            } else {
                TokenKind::Number
            };
            self.push(start, kind);
            return true;
        }
        let property = (in_parens && self.peek_past_spaces() == b':')
            || (in_block && self.css_declaration_follows());
        if !property {
            self.push(start, TokenKind::Tag);
            return false;
        }
        self.push(
            start,
            if custom {
                TokenKind::Property
            } else {
                TokenKind::CssProperty
            },
        );
        self.eat_spaces();
        let colon = self.pos;
        self.pos += 1;
        self.push(colon, TokenKind::Punctuation);
        true
    }

    /// Whether the word just read names a property: a `:` follows, and the statement ends
    /// before any `{` that would make it a nested selector.
    fn css_declaration_follows(&self) -> bool {
        if self.peek_past_spaces() != b':' {
            return false;
        }
        self.bytes[self.pos..]
            .iter()
            .find(|byte| matches!(byte, b';' | b'{' | b'}'))
            .is_none_or(|&byte| byte != b'{')
    }

    // ---- HTML / XML ----

    fn html(&mut self) {
        while !self.done() {
            let start = self.pos;
            if self.starts("<!--") {
                self.pos += 4;
                match self.src[self.pos..].find("-->") {
                    Some(end) => self.pos += end + 3,
                    None => self.pos = self.bytes.len(),
                }
                self.push(start, TokenKind::Comment);
            } else if self.starts("<!") || self.starts("<?") {
                self.eat_while(|byte| byte != b'>');
                self.pos += usize::from(!self.done());
                self.push(start, TokenKind::Keyword);
            } else if self.at(0) == b'<' && (is_ident_start(self.at(1)) || self.at(1) == b'/') {
                let name = self.html_tag();
                let embedded = match name.to_ascii_lowercase().as_str() {
                    "script" => Some(Lang::JavaScript),
                    "style" => Some(Lang::Css),
                    _ => None,
                };
                if let Some(lang) = embedded {
                    self.embedded(lang, &format!("</{name}"));
                }
            } else if self.at(0) == b'&' {
                self.pos += 1;
                self.eat_while(|byte| byte.is_ascii_alphanumeric() || byte == b'#');
                if self.at(0) == b';' {
                    self.pos += 1;
                    self.push(start, TokenKind::Tag);
                }
            } else {
                self.bump();
            }
        }
    }

    /// A tag from `<` to `>`; the name of an opening tag, or "" for a closing one.
    fn html_tag(&mut self) -> &'a str {
        let start = self.pos;
        self.pos += 1;
        let closing = self.at(0) == b'/';
        self.pos += usize::from(closing);
        self.push(start, TokenKind::Punctuation);
        let name_start = self.pos;
        self.eat_while(|byte| is_ident(byte) || matches!(byte, b'-' | b':' | b'.'));
        let name = &self.src[name_start..self.pos];
        self.push(name_start, TokenKind::Tag);
        let mut self_closing = false;
        while !self.done() {
            let start = self.pos;
            match self.at(0) {
                b'>' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Punctuation);
                    break;
                }
                b'/' if self.at(1) == b'>' => {
                    self.pos += 2;
                    self.push(start, TokenKind::Punctuation);
                    self_closing = true;
                    break;
                }
                b'=' => {
                    self.pos += 1;
                    self.push(start, TokenKind::Operator);
                }
                b'"' => self.string(1, "\"", false, true),
                b'\'' => self.string(1, "'", false, true),
                byte if is_ident_start(byte) => {
                    self.eat_while(|byte| is_ident(byte) || matches!(byte, b'-' | b':' | b'.'));
                    self.push(start, TokenKind::Attribute);
                }
                _ => self.bump(),
            }
        }
        if closing || self_closing { "" } else { name }
    }

    /// Code in `lang` up to (not including) `end`, as in an HTML `<script>` or `<style>`.
    fn embedded(&mut self, lang: Lang, end: &str) {
        let start = self.pos;
        let rest = &self.src[start..];
        let length = rest
            .to_ascii_lowercase()
            .find(&end.to_ascii_lowercase())
            .unwrap_or(rest.len());
        for token in tokenize(lang, &rest[..length]) {
            self.mark(
                start + token.range.start,
                start + token.range.end,
                token.kind,
            );
        }
        self.pos = start + length;
    }

    // ---- Unified diffs ----

    fn diff(&mut self) {
        while !self.done() {
            let start = self.pos;
            let kind = match self.at(0) {
                _ if self.starts("+++") || self.starts("---") => TokenKind::Function,
                _ if self.starts("diff ") || self.starts("index ") => TokenKind::Function,
                b'+' => TokenKind::Inserted,
                b'-' => TokenKind::Deleted,
                b'@' if self.starts("@@") => {
                    self.pos += 2;
                    match self.src[self.pos..].find("@@") {
                        Some(end) if !self.src[self.pos..self.pos + end].contains('\n') => {
                            self.pos += end + 2;
                        }
                        _ => {}
                    }
                    self.push(start, TokenKind::Meta);
                    TokenKind::Plain
                }
                _ => TokenKind::Plain,
            };
            self.eat_while(|byte| byte != b'\n');
            self.push(start, kind);
            self.pos += usize::from(!self.done());
        }
    }
}

fn starts_upper(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_uppercase())
}

/// An otherwise unknown identifier: `SCREAMING_CASE` constants, `PascalCase` types, variables.
fn identifier_kind(word: &str) -> TokenKind {
    if !starts_upper(word) {
        return TokenKind::Variable;
    }
    if word.len() > 1 && !word.bytes().any(|byte| byte.is_ascii_lowercase()) {
        TokenKind::Constant
    } else {
        TokenKind::Type
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tokens of `src` as `(text, kind)` pairs, Plain runs left out.
    fn coloured(lang: Lang, src: &str) -> Vec<(String, TokenKind)> {
        tokenize(lang, src)
            .into_iter()
            .filter(|token| token.kind != TokenKind::Plain)
            .map(|token| (src[token.range].to_owned(), token.kind))
            .collect()
    }

    fn kind_of(lang: Lang, src: &str, needle: &str) -> TokenKind {
        coloured(lang, src)
            .into_iter()
            .find(|(text, _)| text == needle)
            .map_or(TokenKind::Plain, |(_, kind)| kind)
    }

    /// Every language's tokens rebuild the source exactly, touch end to end and fall on
    /// character boundaries.
    fn assert_lossless(lang: Lang, src: &str) {
        let tokens = tokenize(lang, src);
        let mut at = 0;
        let mut rebuilt = String::new();
        for token in &tokens {
            assert_eq!(token.range.start, at, "{lang:?}: tokens touch in {src:?}");
            assert!(
                token.range.end > token.range.start,
                "{lang:?}: no empty tokens"
            );
            assert!(
                src.is_char_boundary(token.range.start) && src.is_char_boundary(token.range.end)
            );
            rebuilt.push_str(&src[token.range.clone()]);
            at = token.range.end;
        }
        assert_eq!(rebuilt, src, "{lang:?} is lossless");
        for pair in tokens.windows(2) {
            assert!(
                pair[0].kind != pair[1].kind,
                "{lang:?}: neighbours of one kind merge: {:?}",
                &src[pair[0].range.start..pair[1].range.end]
            );
        }
    }

    const SAMPLES: &[(Lang, &str)] = &[
        (
            Lang::Rust,
            "/* outer /* nested */ ✓ */\n#[derive(Debug)]\npub struct Link<'a> { ttl: u32 }\nfn main() {\n    let s = \"tab\\tdone é\";\n    let r = r#\"raw \"q\"\"#;\n    let c = 'é'; let b = b'x';\n    println!(\"{}\", std::cmp::max(0x1F, 1_000));\n    // done 🎉\n}\n",
        ),
        (
            Lang::TypeScript,
            "/** docs 日本 */\n@Component({ selector: 'x' })\nexport class Links<T> {\n  ttl: number = 7;\n  get(): string { return `a ${this.ttl > 1 ? `b ${1}` : '😀'} c`; }\n}\nconst x = a < b && c > d;\n",
        ),
        (
            Lang::Tsx,
            "export function App({ name }: Props) {\n  return (\n    <div className=\"app\" onClick={() => go(1)}>\n      Hi {name} <Badge tone='ok' />\n    </div>\n  );\n}\n",
        ),
        (
            Lang::Python,
            "@dataclass\nclass Link:\n    ttl: int = 7  # days ✓\n    def expires(self) -> bool:\n        \"\"\"Docs\n        span\"\"\"\n        return f\"{self.ttl!r}\" + r'\\d' and None\n",
        ),
        (
            Lang::Shell,
            "#!/usr/bin/env bash\nset -euo pipefail # strict\nFOO=bar pnpm test --filter \"$PKG\" | tee out.log\nif [ -n \"${HOME:-x}\" ]; then echo 'ok' && exit 0; fi\n",
        ),
        (
            Lang::Json,
            "{\n  // jsonc\n  \"name\": \"t3\\u00e9\",\n  \"ttl\": -7.5e2,\n  \"on\": [true, false, null]\n}\n",
        ),
        (
            Lang::Toml,
            "[package]\nname = \"t3\" # ✓\nversion = '0.1.0'\n[[bin]]\nedition = 2024\ndeps = { serde = { version = \"1\", features = [\"derive\"] } }\nwhen = 1979-05-27T07:32:00Z\nflag = true\nbody = \"\"\"\nmulti\n\"\"\"\n",
        ),
        (
            Lang::Yaml,
            "---\nname: ci # pipeline\non:\n  push:\n    branches: [main, 'release/*']\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - run: |\n          pnpm i\n          pnpm test\n    timeout: 30\n    debug: false\n    base: &base ~\n",
        ),
        (
            Lang::Sql,
            "-- links ✓\nSELECT id, COUNT(*) AS n FROM links WHERE ttl > 7 AND name = 'it''s' /* c */\nCREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT NOT NULL, ok BOOLEAN DEFAULT TRUE);\n",
        ),
        (
            Lang::Css,
            "/* theme */\n@media (min-width: 640px) {\n  .chat > p:hover, #main::before {\n    color: #fafafa !important;\n    margin: -4px auto 0 1.5rem;\n    --gap: var(--spacing);\n  }\n}\n",
        ),
        (
            Lang::Html,
            "<!doctype html>\n<!-- c -->\n<p class=\"a\" data-x='1'>h&eacute; <b>bold</b></p>\n<script>const x = `a ${1}`;</script>\n<style>p { color: red; }</style>\n<br/>\n",
        ),
        (
            Lang::Go,
            "package main\n\nimport \"fmt\"\n\n// Link expires.\ntype Link struct { TTL int }\n\nfunc (l *Link) Expired() bool {\n\treturn l.TTL > 0 && fmt.Sprintf(`raw\n`) != \"\" || 'x' == 0 || nil == nil\n}\n",
        ),
        (
            Lang::Diff,
            "diff --git a/x.ts b/x.ts\n--- a/x.ts\n+++ b/x.ts\n@@ -1,2 +1,2 @@ fn\n-export const ttlDays = 30;\n+export const ttlDays = 7;\n context\n",
        ),
    ];

    #[test]
    fn every_language_reconstructs_its_source_losslessly() {
        for (lang, src) in SAMPLES {
            assert_lossless(*lang, src);
            // Every prefix too: unterminated strings, comments and tags stay lossless.
            for (end, _) in src.char_indices() {
                assert_lossless(*lang, &src[..end]);
            }
        }
    }

    #[test]
    fn rust_tokens_read_as_a_rust_editor_colours_them() {
        let src = SAMPLES[0].1;
        let kind = |needle| kind_of(Lang::Rust, src, needle);
        assert_eq!(
            kind("/* outer /* nested */ ✓ */"),
            TokenKind::Comment,
            "nested comments"
        );
        assert_eq!(kind("#[derive(Debug)]"), TokenKind::Attribute);
        assert_eq!(kind("pub"), TokenKind::Keyword);
        assert_eq!(kind("Link"), TokenKind::Type);
        assert_eq!(kind("'a"), TokenKind::Special, "a lifetime");
        assert_eq!(kind("u32"), TokenKind::Type);
        assert_eq!(kind("main"), TokenKind::Function);
        assert_eq!(kind("\\t"), TokenKind::Escape);
        assert_eq!(kind("r#\"raw \"q\"\"#"), TokenKind::String, "a raw string");
        assert_eq!(kind("'é'"), TokenKind::String, "a char");
        assert_eq!(kind("b'x'"), TokenKind::String, "a byte");
        assert_eq!(kind("println!"), TokenKind::Function, "a macro");
        assert_eq!(kind("std"), TokenKind::Special, "a module path");
        assert_eq!(kind("max"), TokenKind::Function);
        assert_eq!(kind("0x1F"), TokenKind::Number);
        assert_eq!(kind("1_000"), TokenKind::Number);
        assert_eq!(kind("// done 🎉"), TokenKind::Comment);
        assert_eq!(kind("ttl"), TokenKind::Variable);
        assert_eq!(kind("{"), TokenKind::Punctuation);
    }

    #[test]
    fn typescript_and_tsx_read_templates_decorators_and_jsx() {
        let ts = SAMPLES[1].1;
        let kind = |needle| kind_of(Lang::TypeScript, ts, needle);
        assert_eq!(kind("/** docs 日本 */"), TokenKind::Comment);
        assert_eq!(kind("@Component"), TokenKind::Decorator);
        assert_eq!(kind("'x'"), TokenKind::String);
        assert_eq!(kind("export"), TokenKind::Keyword);
        assert_eq!(kind("Links"), TokenKind::Type);
        assert_eq!(kind("number"), TokenKind::Type);
        assert_eq!(kind("7"), TokenKind::Number);
        assert_eq!(kind("this"), TokenKind::Special);
        assert_eq!(kind("${"), TokenKind::Keyword, "a template hole");
        assert_eq!(
            kind(".ttl"),
            TokenKind::Plain,
            "the dot and property are apart"
        );
        assert!(
            coloured(Lang::TypeScript, ts)
                .iter()
                .any(|(text, kind)| text == "ttl" && *kind == TokenKind::Property),
            "a member after a dot"
        );
        assert_eq!(
            kind("'😀'"),
            TokenKind::String,
            "a string inside a nested template"
        );
        assert_eq!(
            kind("<"),
            TokenKind::Operator,
            "a comparison is not JSX in .ts"
        );

        let tsx = SAMPLES[2].1;
        let kind = |needle| kind_of(Lang::Tsx, tsx, needle);
        assert_eq!(kind("App"), TokenKind::Function);
        assert_eq!(kind("div"), TokenKind::Tag);
        assert_eq!(kind("className"), TokenKind::Attribute);
        assert_eq!(kind("\"app\""), TokenKind::String);
        assert_eq!(
            kind("go"),
            TokenKind::Function,
            "code inside a JSX expression"
        );
        assert_eq!(kind("Badge"), TokenKind::Type, "a component");
        assert_eq!(kind("'ok'"), TokenKind::String);
        assert_eq!(kind("/>"), TokenKind::Punctuation);
        assert_eq!(kind("Hi"), TokenKind::Plain, "JSX text");
    }

    #[test]
    fn python_reads_decorators_docstrings_and_prefixed_strings() {
        let src = SAMPLES[3].1;
        let kind = |needle| kind_of(Lang::Python, src, needle);
        assert_eq!(kind("@dataclass"), TokenKind::Decorator);
        assert_eq!(kind("class"), TokenKind::Keyword);
        assert_eq!(kind("Link"), TokenKind::Type);
        assert_eq!(kind("int"), TokenKind::Type);
        assert_eq!(kind("# days ✓"), TokenKind::Comment);
        assert_eq!(kind("expires"), TokenKind::Function);
        assert_eq!(kind("self"), TokenKind::Special);
        assert_eq!(kind("\"\"\"Docs\n        span\"\"\""), TokenKind::String);
        assert_eq!(kind("f\"{self.ttl!r}\""), TokenKind::String);
        assert_eq!(
            kind("r'\\d'"),
            TokenKind::String,
            "a raw string keeps its backslash"
        );
        assert_eq!(kind("None"), TokenKind::Constant);
        assert_eq!(kind("7"), TokenKind::Number);
    }

    #[test]
    fn json_tells_keys_from_values() {
        let src = SAMPLES[5].1;
        let kind = |needle| kind_of(Lang::Json, src, needle);
        assert_eq!(kind("\"name\""), TokenKind::Property);
        assert_eq!(kind("\"t3"), TokenKind::String);
        assert_eq!(kind("\\u00e9"), TokenKind::Escape);
        assert_eq!(kind("-7.5e2"), TokenKind::Number);
        assert_eq!(kind("true"), TokenKind::Number);
        assert_eq!(kind("null"), TokenKind::Constant);
        assert_eq!(kind("// jsonc"), TokenKind::Comment);
        assert_eq!(kind("{"), TokenKind::Punctuation);
    }

    #[test]
    fn shell_reads_commands_variables_and_quotes() {
        let src = SAMPLES[4].1;
        let kind = |needle| kind_of(Lang::Shell, src, needle);
        assert_eq!(kind("#!/usr/bin/env bash"), TokenKind::Comment);
        assert_eq!(kind("set"), TokenKind::Function, "a command");
        assert_eq!(kind("-euo"), TokenKind::Plain, "a flag");
        assert_eq!(kind("# strict"), TokenKind::Comment);
        assert_eq!(kind("FOO"), TokenKind::Variable, "an assignment");
        assert_eq!(kind("pnpm"), TokenKind::Function, "the command after it");
        assert_eq!(kind("$PKG"), TokenKind::Variable, "inside double quotes");
        assert_eq!(kind("|"), TokenKind::Operator);
        assert_eq!(kind("tee"), TokenKind::Function, "after a pipe");
        assert_eq!(kind("if"), TokenKind::Keyword);
        assert_eq!(kind("${HOME:-x}"), TokenKind::Variable);
        assert_eq!(kind("'ok'"), TokenKind::String);
        assert_eq!(kind("echo"), TokenKind::Function, "after then");
        assert_eq!(kind("0"), TokenKind::Number);
    }

    #[test]
    fn diffs_colour_their_headers_hunks_and_changed_lines() {
        let src = SAMPLES[12].1;
        let kind = |needle| kind_of(Lang::Diff, src, needle);
        assert_eq!(kind("diff --git a/x.ts b/x.ts"), TokenKind::Function);
        assert_eq!(kind("+++ b/x.ts"), TokenKind::Function);
        assert_eq!(kind("@@ -1,2 +1,2 @@"), TokenKind::Meta);
        assert_eq!(kind("-export const ttlDays = 30;"), TokenKind::Deleted);
        assert_eq!(kind("+export const ttlDays = 7;"), TokenKind::Inserted);
        assert_eq!(kind(" context"), TokenKind::Plain);
    }

    #[test]
    fn data_and_web_languages_colour_their_essentials() {
        let toml = SAMPLES[6].1;
        assert_eq!(kind_of(Lang::Toml, toml, "package"), TokenKind::Type);
        assert_eq!(kind_of(Lang::Toml, toml, "name"), TokenKind::Property);
        assert_eq!(kind_of(Lang::Toml, toml, "\"t3\""), TokenKind::String);
        assert_eq!(kind_of(Lang::Toml, toml, "2024"), TokenKind::Number);
        assert_eq!(
            kind_of(Lang::Toml, toml, "1979-05-27T07:32:00Z"),
            TokenKind::Number
        );
        assert_eq!(
            kind_of(Lang::Toml, toml, "serde"),
            TokenKind::Property,
            "an inline table key"
        );
        assert_eq!(kind_of(Lang::Toml, toml, "true"), TokenKind::Number);

        let yaml = SAMPLES[7].1;
        assert_eq!(kind_of(Lang::Yaml, yaml, "name"), TokenKind::Property);
        assert_eq!(kind_of(Lang::Yaml, yaml, "ci"), TokenKind::String);
        assert_eq!(kind_of(Lang::Yaml, yaml, "# pipeline"), TokenKind::Comment);
        assert_eq!(kind_of(Lang::Yaml, yaml, "runs-on"), TokenKind::Property);
        assert_eq!(kind_of(Lang::Yaml, yaml, "'release/*'"), TokenKind::String);
        assert_eq!(
            kind_of(Lang::Yaml, yaml, "uses"),
            TokenKind::Property,
            "a key after `- `"
        );
        assert_eq!(
            kind_of(Lang::Yaml, yaml, "pnpm test"),
            TokenKind::String,
            "a block scalar"
        );
        assert_eq!(kind_of(Lang::Yaml, yaml, "30"), TokenKind::Number);
        assert_eq!(kind_of(Lang::Yaml, yaml, "false"), TokenKind::Number);
        assert_eq!(kind_of(Lang::Yaml, yaml, "&base"), TokenKind::Special);
        assert_eq!(kind_of(Lang::Yaml, yaml, "~"), TokenKind::Constant);

        let sql = SAMPLES[8].1;
        assert_eq!(kind_of(Lang::Sql, sql, "SELECT"), TokenKind::Keyword);
        assert_eq!(kind_of(Lang::Sql, sql, "COUNT"), TokenKind::Function);
        assert_eq!(kind_of(Lang::Sql, sql, "'it''s'"), TokenKind::String);
        assert_eq!(kind_of(Lang::Sql, sql, "INTEGER"), TokenKind::Type);
        assert_eq!(kind_of(Lang::Sql, sql, "-- links ✓"), TokenKind::Comment);

        let css = SAMPLES[9].1;
        assert_eq!(kind_of(Lang::Css, css, "@media"), TokenKind::Keyword);
        assert_eq!(kind_of(Lang::Css, css, "min-width"), TokenKind::CssProperty);
        assert_eq!(kind_of(Lang::Css, css, ".chat"), TokenKind::Attribute);
        assert_eq!(kind_of(Lang::Css, css, "p"), TokenKind::Tag);
        assert_eq!(kind_of(Lang::Css, css, ":hover"), TokenKind::Operator);
        assert_eq!(kind_of(Lang::Css, css, "#main"), TokenKind::Function);
        assert_eq!(kind_of(Lang::Css, css, "#fafafa"), TokenKind::Constant);
        assert_eq!(kind_of(Lang::Css, css, "!important"), TokenKind::Keyword);
        assert_eq!(kind_of(Lang::Css, css, "-4px"), TokenKind::Number);
        assert_eq!(kind_of(Lang::Css, css, "auto"), TokenKind::Number);
        assert_eq!(kind_of(Lang::Css, css, "--gap"), TokenKind::Property);
        assert_eq!(kind_of(Lang::Css, css, "var"), TokenKind::Function);

        let html = SAMPLES[10].1;
        assert_eq!(
            kind_of(Lang::Html, html, "<!doctype html>"),
            TokenKind::Keyword
        );
        assert_eq!(kind_of(Lang::Html, html, "<!-- c -->"), TokenKind::Comment);
        assert_eq!(kind_of(Lang::Html, html, "class"), TokenKind::Attribute);
        assert_eq!(kind_of(Lang::Html, html, "\"a\""), TokenKind::String);
        assert_eq!(kind_of(Lang::Html, html, "&eacute;"), TokenKind::Tag);
        assert_eq!(
            kind_of(Lang::Html, html, "const"),
            TokenKind::Keyword,
            "a script's code"
        );
        assert_eq!(
            kind_of(Lang::Html, html, "color"),
            TokenKind::CssProperty,
            "a style's CSS"
        );

        let go = SAMPLES[11].1;
        assert_eq!(kind_of(Lang::Go, go, "package"), TokenKind::Keyword);
        assert_eq!(kind_of(Lang::Go, go, "main"), TokenKind::Special);
        assert_eq!(kind_of(Lang::Go, go, "Expired"), TokenKind::Function);
        assert_eq!(kind_of(Lang::Go, go, "`raw\n`"), TokenKind::String);
        assert_eq!(kind_of(Lang::Go, go, "'x'"), TokenKind::String);
        assert_eq!(kind_of(Lang::Go, go, "nil"), TokenKind::Constant);
        assert_eq!(kind_of(Lang::Go, go, "int"), TokenKind::Type);
    }

    #[test]
    fn languages_resolve_from_fences_and_paths() {
        assert_eq!(Lang::from_name("TSX"), Some(Lang::Tsx));
        assert_eq!(Lang::from_name("zsh"), Some(Lang::Shell));
        assert_eq!(Lang::from_name("yml"), Some(Lang::Yaml));
        assert_eq!(Lang::from_name("text"), None, "plain text stays plain");
        assert_eq!(Lang::for_path("src/view/syntax.rs"), Some(Lang::Rust));
        assert_eq!(Lang::for_path("apps/web/src/App.tsx"), Some(Lang::Tsx));
        assert_eq!(Lang::for_path("rust/Cargo.lock"), Some(Lang::Toml));
        assert_eq!(Lang::for_path("Makefile"), None);
        for lang in [
            Lang::Rust,
            Lang::TypeScript,
            Lang::Tsx,
            Lang::JavaScript,
            Lang::Python,
            Lang::Shell,
            Lang::Json,
            Lang::Toml,
            Lang::Yaml,
            Lang::Sql,
            Lang::Css,
            Lang::Html,
            Lang::Go,
            Lang::Diff,
        ] {
            assert_eq!(Lang::from_name(lang.name()), Some(lang));
        }
    }

    #[test]
    fn both_code_themes_match_the_web_and_read_on_their_surfaces() {
        assert_eq!(
            TokenKind::Keyword.color(true),
            Some(srgb(0xff_678d)),
            "pierre-dark"
        );
        assert_eq!(
            TokenKind::Keyword.color(false),
            Some(srgb(0xb1_2251)),
            "t3-light"
        );
        assert_eq!(TokenKind::Plain.color(true), None);
        // `t3-light` keeps 4.5:1 on its darkest code surface (luminance 0.69).
        let luminance = |hex: u32| {
            let channel = |shift: u32| {
                let value = f64::from((hex >> shift) & 0xff) / 255.0;
                if value <= 0.03928 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        for kind in [
            TokenKind::Keyword,
            TokenKind::String,
            TokenKind::Comment,
            TokenKind::Number,
            TokenKind::Type,
            TokenKind::Function,
            TokenKind::Attribute,
            TokenKind::Punctuation,
            TokenKind::Property,
            TokenKind::Tag,
        ] {
            let (_, light) = kind.hex().expect("coloured");
            let contrast = (0.69 + 0.05) / (luminance(light) + 0.05);
            assert!(
                contrast >= 4.5,
                "{kind:?} reads on light code: {contrast:.2}"
            );
        }
    }

    #[test]
    fn markdown_highlights_and_diff_line_spans_line_up_with_the_source() {
        assert!(
            highlights(None, "fn main() {}", true).is_empty(),
            "no language, no colour"
        );
        assert!(highlights(Some("text"), "fn main() {}", true).is_empty());
        let found = highlights(Some("rs"), "fn main() {}", true);
        assert_eq!(
            found[0],
            (0..2, Paint::Color(srgb(0xff_678d))),
            "`fn` in pierre-dark"
        );

        let lines = ["/* open", "still comment */ let x = 1;", "", "x"];
        let spans = line_spans(Lang::Rust, &lines, false);
        assert_eq!(spans.len(), 4);
        let comment = TokenKind::Comment.color(false);
        assert_eq!(
            (spans[0][0].start, spans[0][0].end, spans[0][0].color),
            (0, 7, comment)
        );
        assert_eq!(
            (spans[1][0].start, spans[1][0].end, spans[1][0].color),
            (0, 16, comment),
            "a block comment carries onto the next line"
        );
        assert!(
            spans[1]
                .iter()
                .any(|span| &lines[1][span.start as usize..span.end as usize] == "let")
        );
        assert!(spans[2].is_empty());
        assert_eq!((spans[3][0].start, spans[3][0].end), (0, 1));
    }
}
