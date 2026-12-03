//! A small hand-written lexer for syntax highlighting of text previews.
//!
//! It knows keywords, comments, strings and numbers for a few common languages.
//! Rust raw strings, Rust char literals (told apart from lifetimes) and nested
//! Rust block comments are recognised. It is not a parser: it does not track
//! scopes: types are identifiers starting with an uppercase letter, and functions
//! are identifiers followed by `(`, so both are judged by their spelling alone.

use std::path::Path;

/// The languages with a lexer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Rust,
    Python,
    JavaScript,
    C,
    Json,
    Toml,
    Shell,
}

/// The class of a piece of text, which the window maps to a colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenClass {
    Plain,
    Keyword,
    String,
    Comment,
    Number,
    /// An identifier starting with an uppercase ASCII letter, not a keyword.
    Type,
    /// An identifier followed by `(`, optionally after spaces, not a keyword.
    Function,
}

/// A run of text with one token class. It never contains a line break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub class: TokenClass,
}

/// The spans of one line, without the line break.
pub type Line = Vec<Span>;

/// Rules that differ from language to language.
struct Rules {
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Block comments may contain other block comments (Rust).
    nested_comments: bool,
    quotes: &'static [char],
    /// Python style `"""` strings.
    triple_quotes: bool,
    /// Rust style `r"..."` and `r#"..."#` strings (with an optional `b` prefix).
    raw_strings: bool,
    /// Rust style: a single quote starts either a char literal or a lifetime.
    lifetimes: bool,
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
    "unsafe", "use", "where", "while",
];

const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
    "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while",
    "with", "yield",
];

const JS_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "of",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

const C_KEYWORDS: &[&str] = &[
    "_Bool",
    "auto",
    "bool",
    "break",
    "case",
    "char",
    "class",
    "const",
    "constexpr",
    "continue",
    "decltype",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "explicit",
    "extern",
    "false",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "nullptr",
    "operator",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "restrict",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "struct",
    "switch",
    "template",
    "this",
    "throw",
    "true",
    "try",
    "typedef",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

const TOML_KEYWORDS: &[&str] = &["true", "false"];

const SHELL_KEYWORDS: &[&str] = &[
    "break", "case", "continue", "do", "done", "elif", "else", "esac", "export", "fi", "for",
    "function", "if", "in", "local", "return", "select", "then", "until", "while",
];

const JSON_KEYWORDS: &[&str] = &["true", "false", "null"];

impl Language {
    fn rules(self) -> Rules {
        // The defaults for the rules that only Rust uses.
        let plain = Rules {
            keywords: &[],
            line_comments: &[],
            block_comment: None,
            nested_comments: false,
            quotes: &[],
            triple_quotes: false,
            raw_strings: false,
            lifetimes: false,
        };
        match self {
            Language::Rust => Rules {
                keywords: RUST_KEYWORDS,
                line_comments: &["//"],
                block_comment: Some(("/*", "*/")),
                nested_comments: true,
                quotes: &['"'],
                raw_strings: true,
                lifetimes: true,
                ..plain
            },
            Language::Python => Rules {
                keywords: PYTHON_KEYWORDS,
                line_comments: &["#"],
                quotes: &['"', '\''],
                triple_quotes: true,
                ..plain
            },
            Language::JavaScript => Rules {
                keywords: JS_KEYWORDS,
                line_comments: &["//"],
                block_comment: Some(("/*", "*/")),
                quotes: &['"', '\'', '`'],
                ..plain
            },
            Language::C => Rules {
                keywords: C_KEYWORDS,
                line_comments: &["//"],
                block_comment: Some(("/*", "*/")),
                quotes: &['"', '\''],
                ..plain
            },
            Language::Json => Rules {
                keywords: JSON_KEYWORDS,
                quotes: &['"'],
                ..plain
            },
            Language::Toml => Rules {
                keywords: TOML_KEYWORDS,
                line_comments: &["#"],
                quotes: &['"', '\''],
                ..plain
            },
            Language::Shell => Rules {
                keywords: SHELL_KEYWORDS,
                line_comments: &["#"],
                quotes: &['"', '\''],
                ..plain
            },
        }
    }
}

/// The language for a file name, judged by its extension. `None` means plain text.
pub fn language_for(path: &Path) -> Option<Language> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "rs" => Language::Rust,
        "py" | "pyw" => Language::Python,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" => Language::JavaScript,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "cs" | "java" => Language::C,
        "json" => Language::Json,
        "toml" => Language::Toml,
        "sh" | "bash" | "zsh" => Language::Shell,
        _ => return None,
    })
}

/// Splits `text` into lines of coloured spans. Joining the span texts of each
/// line with a line break gives back `text`.
pub fn highlight(text: &str, language: Language) -> Vec<Line> {
    let rules = language.rules();
    let chars: Vec<char> = text.chars().collect();
    let mut lines: Vec<Line> = vec![Vec::new()];
    let mut i = 0;
    while i < chars.len() {
        let (end, class) = next_token(&chars, i, &rules);
        for &c in &chars[i..end] {
            if c == '\n' {
                lines.push(Vec::new());
            } else {
                push_char(lines.last_mut().expect("there is always a line"), c, class);
            }
        }
        i = end;
    }
    lines
}

/// Appends a character, merging it into the last span when the class matches.
fn push_char(line: &mut Line, c: char, class: TokenClass) {
    match line.last_mut() {
        Some(span) if span.class == class => span.text.push(c),
        _ => line.push(Span {
            text: c.to_string(),
            class,
        }),
    }
}

/// Whether `ch` can be part of an identifier or a number word.
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Returns the end (exclusive) of the token starting at `start` and its class.
/// The end is always after `start`, so the caller makes progress.
fn next_token(chars: &[char], start: usize, rules: &Rules) -> (usize, TokenClass) {
    let c = chars[start];
    if c == '\n' {
        return (start + 1, TokenClass::Plain);
    }
    for marker in rules.line_comments {
        if starts_with(chars, start, marker) {
            let end = find_from(chars, start, |ch| ch == '\n');
            return (end, TokenClass::Comment);
        }
    }
    if let Some((open, close)) = rules.block_comment
        && starts_with(chars, start, open)
    {
        let end = if rules.nested_comments {
            nested_comment_end(chars, start, open, close)
        } else {
            let body = start + open.chars().count();
            match find_text(chars, body, close) {
                Some(pos) => pos + close.chars().count(),
                None => chars.len(),
            }
        };
        return (end, TokenClass::Comment);
    }
    if rules.raw_strings
        && let Some(end) = raw_string_end(chars, start)
    {
        return (end, TokenClass::String);
    }
    if rules.lifetimes && c == '\'' {
        return quote_or_lifetime(chars, start, rules);
    }
    if rules.quotes.contains(&c) {
        return (string_end(chars, start, rules), TokenClass::String);
    }
    if c.is_ascii_digit() {
        let end = find_from(chars, start, |ch| !(is_word_char(ch) || ch == '.'));
        return (end, TokenClass::Number);
    }
    if c.is_alphabetic() || c == '_' {
        let end = find_from(chars, start, |ch| !is_word_char(ch));
        let word: String = chars[start..end].iter().collect();
        let class = if rules.keywords.contains(&word.as_str()) {
            TokenClass::Keyword
        } else if c.is_ascii_uppercase() {
            TokenClass::Type
        } else if followed_by_paren(chars, end) {
            TokenClass::Function
        } else {
            TokenClass::Plain
        };
        return (end, class);
    }
    (start + 1, TokenClass::Plain)
}

/// Whether the first non-space character at or after `from` is `(`.
fn followed_by_paren(chars: &[char], from: usize) -> bool {
    chars[from..]
        .iter()
        .find(|&&ch| ch != ' ')
        .is_some_and(|&ch| ch == '(')
}

/// The end of a block comment that starts at `start`, where comments may nest.
/// An unclosed comment runs to the end of the text.
fn nested_comment_end(chars: &[char], start: usize, open: &str, close: &str) -> usize {
    let open_len = open.chars().count();
    let close_len = close.chars().count();
    let mut depth = 0usize;
    let mut i = start;
    while i < chars.len() {
        if starts_with(chars, i, open) {
            depth += 1;
            i += open_len;
        } else if starts_with(chars, i, close) {
            depth -= 1;
            i += close_len;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    chars.len()
}

/// The end of a Rust raw string at `start`, if one starts there: `r"..."`,
/// `r#"..."#`, or the same with a `b` prefix. The closing quote must be
/// followed by the same number of `#` as the opening one. An unclosed raw
/// string runs to the end of the text.
fn raw_string_end(chars: &[char], start: usize) -> Option<usize> {
    let mut j = start;
    if chars.get(j) == Some(&'b') {
        j += 1;
    }
    if chars.get(j) != Some(&'r') {
        return None;
    }
    j += 1;
    let hashes = chars[j..].iter().take_while(|&&ch| ch == '#').count();
    j += hashes;
    if chars.get(j) != Some(&'"') {
        return None;
    }
    let closer: String = std::iter::once('"')
        .chain(std::iter::repeat_n('#', hashes))
        .collect();
    Some(match find_text(chars, j + 1, &closer) {
        Some(pos) => pos + closer.chars().count(),
        None => chars.len(),
    })
}

/// Handles a single quote in a language where it may also start a lifetime.
/// `'x'` and `'\n'` are char literals; `'a` followed by no closing quote is a
/// lifetime and is left plain.
fn quote_or_lifetime(chars: &[char], start: usize, rules: &Rules) -> (usize, TokenClass) {
    let next = chars.get(start + 1).copied();
    match next {
        Some('\\') => (string_end(chars, start, rules), TokenClass::String),
        Some(ch) if ch != '\n' && chars.get(start + 2) == Some(&'\'') => {
            (start + 3, TokenClass::String)
        }
        Some(ch) if is_word_char(ch) => (
            find_from(chars, start, |ch| !is_word_char(ch)),
            TokenClass::Plain,
        ),
        _ => (start + 1, TokenClass::Plain),
    }
}

/// The end of a string that starts at `start` with the quote `chars[start]`.
/// A single-line string ends at its closing quote or at the line break.
fn string_end(chars: &[char], start: usize, rules: &Rules) -> usize {
    let quote = chars[start];
    if rules.triple_quotes && starts_with(chars, start, &quote.to_string().repeat(3)) {
        let triple = quote.to_string().repeat(3);
        return match find_text(chars, start + 3, &triple) {
            Some(pos) => pos + 3,
            None => chars.len(),
        }
        .min(chars.len());
    }
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '\n' => return i,
            ch if ch == quote => return i + 1,
            _ => i += 1,
        }
    }
    chars.len().min(i)
}

fn starts_with(chars: &[char], at: usize, pattern: &str) -> bool {
    pattern
        .chars()
        .enumerate()
        .all(|(offset, expected)| chars.get(at + offset) == Some(&expected))
}

/// The index of the first occurrence of `pattern` at or after `from`.
fn find_text(chars: &[char], from: usize, pattern: &str) -> Option<usize> {
    (from..chars.len()).find(|&index| starts_with(chars, index, pattern))
}

/// The first index after `from` where `stop` holds, or the end.
fn find_from(chars: &[char], from: usize, stop: impl Fn(char) -> bool) -> usize {
    let mut index = from + 1;
    while index < chars.len() && !stop(chars[index]) {
        index += 1;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_LANGUAGES: [Language; 7] = [
        Language::Rust,
        Language::Python,
        Language::JavaScript,
        Language::C,
        Language::Json,
        Language::Toml,
        Language::Shell,
    ];

    fn joined(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The class of the first span whose text is exactly `text`.
    fn class_of(line: &[Span], text: &str) -> Option<TokenClass> {
        line.iter()
            .find(|span| span.text == text)
            .map(|span| span.class)
    }

    /// The texts of all spans of `class` in `line`.
    fn texts_of(line: &[Span], class: TokenClass) -> Vec<&str> {
        line.iter()
            .filter(|span| span.class == class)
            .map(|span| span.text.as_str())
            .collect()
    }

    #[test]
    fn keeps_every_character() {
        let source = "fn main() {\n    let s = \"hi\"; // note\n}\n";
        let lines = highlight(source, Language::Rust);
        assert_eq!(
            joined(&lines),
            source.trim_end_matches('\n').to_string() + "\n"
        );
    }

    #[test]
    fn round_trip_is_exact_for_every_language() {
        let corpus = [
            "",
            "\n",
            "a",
            "x\n",
            "crlf\r\nline\r\n",
            "let s = r#\"a \"quoted\" b\"#;\n",
            "fn f<'a>(c: char) -> &'a str { 'x' }\n",
            "/* outer /* inner */ still */ done\n",
            "/* unclosed\nmore",
            "r#\"unclosed raw\nstill",
            "\"unterminated\nnext line",
            "'",
            "'\\",
            "\\",
            "'a",
            "\"\"\"open triple\nline",
            "é 中 🙂 'x' \"ü\"\n",
            "# comment\nkey = \"v\" # tail\n",
            "{\"a\": [true, null, 1.5e3]}\n",
        ];
        for language in ALL_LANGUAGES {
            for source in corpus {
                let lines = highlight(source, language);
                assert_eq!(joined(&lines), source, "{language:?} on {source:?}");
                for span in lines.iter().flatten() {
                    assert!(!span.text.contains('\n'));
                }
            }
        }
    }

    #[test]
    fn classes_rust_tokens() {
        let lines = highlight("let x = 42; // c", Language::Rust);
        let classes: Vec<TokenClass> = lines[0].iter().map(|span| span.class).collect();
        assert!(classes.contains(&TokenClass::Keyword));
        assert!(classes.contains(&TokenClass::Number));
        assert_eq!(lines[0].last().unwrap().class, TokenClass::Comment);
    }

    #[test]
    fn block_comments_span_lines() {
        let lines = highlight("/* a\nb */ x", Language::C);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0].class, TokenClass::Comment);
        assert_eq!(lines[1][0].class, TokenClass::Comment);
        assert_eq!(lines[1][1].class, TokenClass::Plain);
    }

    #[test]
    fn python_triple_strings() {
        let lines = highlight("x = \"\"\"a\nb\"\"\"\n", Language::Python);
        assert_eq!(lines[1][0].class, TokenClass::String);
    }

    #[test]
    fn unterminated_string_stops_at_line_end() {
        let lines = highlight("\"abc\nxyz", Language::JavaScript);
        assert_eq!(lines[1][0].class, TokenClass::Plain);
    }

    #[test]
    fn language_by_extension() {
        assert_eq!(language_for(Path::new("a/b.RS")), Some(Language::Rust));
        assert_eq!(language_for(Path::new("x.txt")), None);
        assert_eq!(language_for(Path::new("noext")), None);
    }

    #[test]
    fn rust_raw_string_with_hashes() {
        let lines = highlight("let s = r#\"a \"quoted\" b\"#;", Language::Rust);
        assert_eq!(
            class_of(&lines[0], "r#\"a \"quoted\" b\"#"),
            Some(TokenClass::String)
        );
    }

    #[test]
    fn rust_raw_string_ignores_backslash() {
        // In `r"a\"` the backslash is not an escape, so the string ends at the quote.
        let lines = highlight("let p = r\"a\\\"; x", Language::Rust);
        assert_eq!(class_of(&lines[0], "r\"a\\\""), Some(TokenClass::String));
        assert_eq!(class_of(&lines[0], "; x"), Some(TokenClass::Plain));
    }

    #[test]
    fn rust_raw_string_spans_lines() {
        let lines = highlight("let s = r#\"one\ntwo\"#;\nlet t = 1;", Language::Rust);
        assert_eq!(class_of(&lines[1], "two\"#"), Some(TokenClass::String));
        assert_eq!(class_of(&lines[2], "1"), Some(TokenClass::Number));
    }

    #[test]
    fn rust_raw_string_needs_matching_hashes() {
        // A lone `"#` does not close a `r##"..."##` string.
        let lines = highlight("r##\"a \"# still\"##", Language::Rust);
        assert_eq!(
            texts_of(&lines[0], TokenClass::String),
            vec!["r##\"a \"# still\"##"]
        );
    }

    #[test]
    fn rust_raw_prefix_inside_identifier_is_not_a_string() {
        let lines = highlight("return rx;", Language::Rust);
        assert!(lines[0].iter().all(|span| span.class != TokenClass::String));
        assert_eq!(class_of(&lines[0], "return"), Some(TokenClass::Keyword));
    }

    #[test]
    fn rust_char_literals_are_not_lifetimes() {
        let lines = highlight("fn f<'a>(x: &'a str) -> char { 'b' }", Language::Rust);
        assert_eq!(texts_of(&lines[0], TokenClass::String), vec!["'b'"]);
    }

    #[test]
    fn rust_char_escapes() {
        let lines = highlight("let q = '\\''; let n = '\\n'; let u = 'é';", Language::Rust);
        assert_eq!(
            texts_of(&lines[0], TokenClass::String),
            vec!["'\\''", "'\\n'", "'é'"]
        );
    }

    #[test]
    fn rust_lifetime_does_not_swallow_following_code() {
        let lines = highlight("fn f<'a>() {}\nlet s = \"x\";", Language::Rust);
        assert_eq!(texts_of(&lines[0], TokenClass::String), Vec::<&str>::new());
        assert_eq!(class_of(&lines[1], "\"x\""), Some(TokenClass::String));
    }

    #[test]
    fn rust_nested_block_comment() {
        let lines = highlight("/* a /* b */ still */ x", Language::Rust);
        assert_eq!(
            class_of(&lines[0], "/* a /* b */ still */"),
            Some(TokenClass::Comment)
        );
        assert_eq!(class_of(&lines[0], " x"), Some(TokenClass::Plain));
    }

    #[test]
    fn rust_nested_block_comment_across_lines() {
        let lines = highlight("/* /*\n*/ */ y", Language::Rust);
        assert_eq!(lines.len(), 2);
        assert_eq!(class_of(&lines[1], "*/ */"), Some(TokenClass::Comment));
        assert_eq!(class_of(&lines[1], " y"), Some(TokenClass::Plain));
    }

    #[test]
    fn c_block_comment_is_not_nested() {
        let lines = highlight("/* a /* b */ x */", Language::C);
        assert_eq!(
            class_of(&lines[0], "/* a /* b */"),
            Some(TokenClass::Comment)
        );
        assert_eq!(class_of(&lines[0], " x */"), Some(TokenClass::Plain));
    }

    #[test]
    fn keywords_per_language() {
        let cases = [
            (Language::Rust, "let mut x = self;", "mut"),
            (Language::Python, "def f(): return None", "def"),
            (Language::Python, "x = None", "None"),
            (Language::JavaScript, "const x = typeof y;", "typeof"),
            (Language::C, "static int sizeof_x;", "static"),
            (Language::C, "int *restrict p;", "restrict"),
            (Language::Json, "{\"a\": null}", "null"),
            (Language::Toml, "x = true", "true"),
            (Language::Shell, "if true; then echo; fi", "fi"),
        ];
        for (language, source, word) in cases {
            let lines = highlight(source, language);
            assert_eq!(
                class_of(&lines[0], word),
                Some(TokenClass::Keyword),
                "{word} in {language:?}"
            );
        }
    }

    #[test]
    fn classes_type_names() {
        let lines = highlight("struct Point { x: i32 }", Language::Rust);
        assert_eq!(texts_of(&lines[0], TokenClass::Type), vec!["Point"]);
        // Keywords win over the uppercase rule.
        let lines = highlight("impl Self", Language::Rust);
        assert_eq!(class_of(&lines[0], "Self"), Some(TokenClass::Keyword));
        let lines = highlight("x = None", Language::Python);
        assert_eq!(class_of(&lines[0], "None"), Some(TokenClass::Keyword));
    }

    #[test]
    fn classes_function_names() {
        let lines = highlight("fn main() {}", Language::Rust);
        assert_eq!(class_of(&lines[0], "main"), Some(TokenClass::Function));
        // Spaces between the name and the parenthesis are allowed.
        let lines = highlight("print   (x)", Language::Python);
        assert_eq!(class_of(&lines[0], "print"), Some(TokenClass::Function));
        // No parenthesis directly after, so not a function.
        let lines = highlight("y = f\n", Language::Python);
        assert!(texts_of(&lines[0], TokenClass::Function).is_empty());
        // A newline breaks the lookahead.
        let lines = highlight("f\n(x)", Language::JavaScript);
        assert!(texts_of(&lines[0], TokenClass::Function).is_empty());
        // Keywords followed by `(` stay keywords.
        let lines = highlight("if (x) {}", Language::C);
        assert_eq!(class_of(&lines[0], "if"), Some(TokenClass::Keyword));
    }

    #[test]
    fn keywords_are_per_language() {
        let lines = highlight("fn", Language::Python);
        assert_eq!(class_of(&lines[0], "fn"), Some(TokenClass::Plain));
        let lines = highlight("def", Language::Rust);
        assert_eq!(class_of(&lines[0], "def"), Some(TokenClass::Plain));
    }
}
