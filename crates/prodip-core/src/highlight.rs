//! Syntax highlighting with simple rules: a table describes each language
//! (keywords, comment marks, string quotes) and one scanner reads code with
//! it, a line at a time. An open block comment or multi-line string carries
//! over to the next line. The rules see words, not grammar, so code inside a
//! string (an f-string's braces, a template literal's `${}`) stays part of
//! the string, and a language inside another (a script in HTML) is not
//! coloured. See decision D-023.

/// What a piece of code is; the screen picks a colour for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    Type,
    Function,
    String,
    Number,
    Comment,
    /// A markup tag such as `<div`.
    Tag,
    /// A markup attribute, or a key in YAML, TOML or CSS.
    Attribute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Words, numbers, strings and comments: most languages.
    Code,
    /// Tags with attributes: HTML and XML.
    Markup,
    /// Headings, quotes and inline code.
    Markdown,
}

struct Language {
    /// Names a code fence uses and file extensions, in lower case.
    names: &'static [&'static str],
    /// Separated by spaces, so the table stays short.
    keywords: &'static str,
    /// Built-in type names written in lower case, such as `u8`.
    types: &'static str,
    line_comments: &'static [&'static str],
    block_comment: Option<(&'static str, &'static str)>,
    /// Characters that open a string ending on the same line.
    quotes: &'static str,
    /// Marks that open a string which may run over lines and ends with the
    /// same mark.
    long_strings: &'static [&'static str],
    /// `'` opens a character such as `'a'` when it closes soon; otherwise it is
    /// plain, as in a Rust lifetime.
    char_quote: bool,
    /// `#include`-style lines in C and C++.
    hash_directives: bool,
    /// A word before this mark at the start of a line is a key.
    key_mark: Option<char>,
    ignore_case: bool,
    shape: Shape,
}

const C_LIKE: Language = Language {
    names: &[],
    keywords: "",
    types: "",
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    quotes: "\"",
    long_strings: &[],
    char_quote: true,
    hash_directives: false,
    key_mark: None,
    ignore_case: false,
    shape: Shape::Code,
};

const HASH_COMMENTS: Language = Language {
    line_comments: &["#"],
    block_comment: None,
    quotes: "\"'",
    char_quote: false,
    ..C_LIKE
};

/// JavaScript's keywords, which TypeScript extends; a macro so `concat!`
/// can join them.
macro_rules! js_keywords {
    () => {
        "async await break case catch class const continue debugger default delete do \
            else export extends false finally for from function if import in instanceof \
            let new null of return static super switch this throw true try typeof \
            undefined var void while with yield"
    };
}

const LANGUAGES: &[Language] = &[
    Language {
        names: &["rust", "rs"],
        keywords: "as async await break const continue crate dyn else enum extern false fn for if \
            impl in let loop match mod move mut pub ref return self Self static struct \
            super trait true type unsafe use where while",
        types: "i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f32 f64 bool char str",
        ..C_LIKE
    },
    Language {
        names: &["c", "h"],
        keywords: "auto break case const continue default do else enum extern for goto if inline \
            register return sizeof static struct switch typedef union volatile while true \
            false NULL",
        types: "char double float int long short signed unsigned void bool",
        hash_directives: true,
        ..C_LIKE
    },
    Language {
        names: &["cpp", "c++", "cc", "cxx", "hpp", "hh"],
        keywords: "auto break case catch class const constexpr continue default delete do else \
            enum explicit extern false for friend if inline mutable namespace new noexcept \
            nullptr operator override private protected public return sizeof static struct \
            switch template this throw true try typedef typename union using virtual \
            volatile while",
        types: "bool char double float int long short signed unsigned void",
        hash_directives: true,
        ..C_LIKE
    },
    Language {
        names: &["csharp", "cs", "c#"],
        keywords: "abstract as async await base break case catch class const continue default \
            delegate do else enum event false finally for foreach get if in interface \
            internal is namespace new null out override private protected public readonly \
            record ref return sealed set static struct switch this throw true try typeof \
            using var virtual while yield",
        types: "bool byte char decimal double float int long object string uint void",
        ..C_LIKE
    },
    Language {
        names: &["java"],
        keywords: "abstract assert break case catch class continue default do else enum extends \
            false final finally for if implements import instanceof interface new null \
            package private protected public record return sealed static super switch \
            synchronized this throw throws true try var while yield",
        types: "boolean byte char double float int long short void",
        long_strings: &["\"\"\""],
        ..C_LIKE
    },
    Language {
        names: &["javascript", "js", "jsx", "mjs", "cjs"],
        keywords: js_keywords!(),
        quotes: "\"'",
        long_strings: &["`"],
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["typescript", "ts", "tsx", "mts"],
        keywords: concat!(
            js_keywords!(),
            " abstract as declare enum implements interface keyof namespace private protected \
            public readonly satisfies type"
        ),
        types: "any boolean never number string symbol unknown",
        quotes: "\"'",
        long_strings: &["`"],
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["go", "golang"],
        keywords: "break case chan const continue default defer else fallthrough for func go goto \
            if import interface map package range return select struct switch type var \
            true false nil iota",
        types: "bool byte error float32 float64 int int8 int16 int32 int64 rune string uint \
            uint8 uint16 uint32 uint64 any",
        long_strings: &["`"],
        ..C_LIKE
    },
    Language {
        names: &["kotlin", "kt", "kts"],
        keywords: "as break by class companion continue data do else enum false for fun if import \
            in init interface internal is lateinit null object open override package \
            private protected public return sealed super suspend this throw true try \
            typealias val var when while",
        long_strings: &["\"\"\""],
        ..C_LIKE
    },
    Language {
        names: &["swift"],
        keywords: "as associatedtype async await break case class continue default defer deinit \
            do else enum extension fallthrough false for func guard if import in init \
            inout internal is let nil open operator private protocol public repeat return \
            self Self static struct subscript super switch throw throws true try typealias \
            var where while",
        long_strings: &["\"\"\""],
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["dart"],
        keywords: "abstract as async await break case catch class const continue default do \
            dynamic else enum export extends extension factory false final finally for get \
            if implements import in is late library mixin new null on operator part \
            required rethrow return set static super switch this throw true try typedef \
            var void while with yield",
        quotes: "\"'",
        long_strings: &["\"\"\"", "'''"],
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["zig"],
        keywords: "and break catch comptime const continue defer else enum errdefer error export \
            extern false fn for if inline null or orelse pub return struct switch test \
            true try undefined union unreachable var while",
        types: "bool f32 f64 i32 i64 u8 u32 u64 usize void anytype type",
        ..C_LIKE
    },
    Language {
        names: &["php"],
        keywords: "abstract array as break case catch class const continue default do echo else \
            elseif extends false final finally fn for foreach function global if \
            implements include instanceof interface isset match namespace new null private \
            protected public readonly require return static switch throw trait true try \
            unset use while yield",
        line_comments: &["//", "#"],
        quotes: "\"'",
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["scala", "sc"],
        keywords: "abstract case catch class def do else enum extends false final finally for \
            given if implicit import lazy match new null object override package private \
            protected return sealed super then this throw trait true try type using val \
            var while with yield",
        long_strings: &["\"\"\""],
        ..C_LIKE
    },
    Language {
        names: &["python", "py", "pyi"],
        keywords: "False None True and as assert async await break case class continue def del \
            elif else except finally for from global if import in is lambda match nonlocal \
            not or pass raise return self try while with yield",
        types: "int str float bool list dict set tuple bytes",
        long_strings: &["\"\"\"", "'''"],
        ..HASH_COMMENTS
    },
    Language {
        names: &["ruby", "rb"],
        keywords: "alias and begin break case class def do else elsif end ensure false for if in \
            module next nil not or redo require rescue retry return self super then true \
            unless until when while yield",
        ..HASH_COMMENTS
    },
    Language {
        names: &["bash", "sh", "shell", "zsh", "console"],
        keywords: "if then else elif fi case esac for while until do done in function return \
            local export readonly declare unset shift exit break continue source echo cd \
            set trap",
        ..HASH_COMMENTS
    },
    Language {
        names: &["yaml", "yml"],
        keywords: "true false null yes no on off",
        key_mark: Some(':'),
        ..HASH_COMMENTS
    },
    Language {
        names: &["toml"],
        keywords: "true false",
        long_strings: &["\"\"\"", "'''"],
        key_mark: Some('='),
        ..HASH_COMMENTS
    },
    Language {
        names: &["dockerfile", "docker"],
        keywords: "FROM RUN CMD LABEL EXPOSE ENV ADD COPY ENTRYPOINT VOLUME USER WORKDIR ARG \
            ONBUILD STOPSIGNAL HEALTHCHECK SHELL AS",
        ..HASH_COMMENTS
    },
    Language {
        names: &["makefile", "make", "mk"],
        keywords: "ifeq ifneq ifdef ifndef else endif include define endef export override",
        ..HASH_COMMENTS
    },
    Language {
        names: &["perl", "pl", "pm"],
        keywords: "my our local sub if elsif else unless while until for foreach do last next \
            redo return use no package require print die undef",
        ..HASH_COMMENTS
    },
    Language {
        names: &["r"],
        keywords: "if else repeat while function for next break TRUE FALSE NULL Inf NaN NA in \
            library return",
        ..HASH_COMMENTS
    },
    Language {
        names: &["sql", "psql", "mysql", "sqlite"],
        keywords: "select from where insert into values update set delete create table drop alter \
            add index primary key foreign references join inner left right outer on as and \
            or not null is in like between group by order having limit offset distinct \
            union all exists case when then else end default unique view begin commit \
            rollback with returning",
        types: "integer int text varchar boolean real blob date timestamp",
        line_comments: &["--"],
        quotes: "'\"",
        char_quote: false,
        ignore_case: true,
        ..C_LIKE
    },
    Language {
        names: &["lua"],
        keywords: "and break do else elseif end false for function goto if in local nil not or \
            repeat return then true until while",
        line_comments: &["--"],
        block_comment: Some(("--[[", "]]")),
        quotes: "\"'",
        long_strings: &["[["],
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["haskell", "hs"],
        keywords: "case class data default deriving do else if import in infix infixl infixr \
            instance let module newtype of then type where qualified as hiding",
        line_comments: &["--"],
        block_comment: Some(("{-", "-}")),
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["json", "jsonc", "jsonl"],
        keywords: "true false null",
        char_quote: false,
        ..C_LIKE
    },
    Language {
        names: &["css", "scss", "less"],
        keywords: "important inherit initial none auto",
        line_comments: &[],
        quotes: "\"'",
        char_quote: false,
        key_mark: Some(':'),
        ..C_LIKE
    },
    Language {
        names: &["html", "htm", "xhtml", "vue", "svelte"],
        shape: Shape::Markup,
        ..C_LIKE
    },
    Language {
        names: &["xml", "svg", "xsd", "plist", "xaml"],
        shape: Shape::Markup,
        ..C_LIKE
    },
    Language {
        names: &["markdown", "md"],
        shape: Shape::Markdown,
        ..C_LIKE
    },
];

/// Longest a character literal such as `'\u{1F600}'` can be, quotes included.
const MAX_CHAR_LITERAL: usize = 12;

/// Colours code one line at a time, remembering an open comment or string.
#[derive(Clone)]
pub struct Highlighter {
    language: &'static Language,
    /// The mark that closes what the last line left open, and its kind.
    open: Option<(&'static str, TokenKind)>,
    /// Inside a markup tag that the last line did not close.
    in_tag: bool,
}

impl Highlighter {
    /// The highlighter for a code fence's language name or a file
    /// extension; `None` for a language without rules.
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        let name = name.to_lowercase();
        let language = LANGUAGES
            .iter()
            .find(|language| language.names.contains(&name.as_str()))?;
        Some(Self {
            language,
            open: None,
            in_tag: false,
        })
    }

    /// The highlighter for a file, from its extension or, for files such as
    /// `Dockerfile` and `Makefile`, its name.
    #[must_use]
    pub fn for_path(path: &str) -> Option<Self> {
        let file_name = path.rsplit('/').next().unwrap_or(path);
        let extension = file_name
            .rsplit_once('.')
            .map_or(file_name, |(_, extension)| extension);
        Self::new(extension)
    }

    /// The tokens of one line, in order; their texts join to the line.
    pub fn line(&mut self, text: &str) -> Vec<Token> {
        let mut scan = Scan {
            chars: text.chars().collect(),
            at: 0,
            tokens: Vec::new(),
        };
        match self.language.shape {
            Shape::Code => self.code_line(&mut scan),
            Shape::Markup => self.markup_line(&mut scan),
            Shape::Markdown => markdown_line(&mut scan),
        }
        scan.tokens
    }

    fn code_line(&mut self, scan: &mut Scan) {
        if !self.finish_open(scan) {
            return;
        }
        if let Some(mark) = self.language.key_mark {
            scan.key(mark);
        }
        while !scan.done() && self.open.is_none() {
            self.code_token(scan);
        }
    }

    /// Continues what the last line left open; false when it stays open.
    fn finish_open(&mut self, scan: &mut Scan) -> bool {
        let Some((closer, kind)) = self.open else {
            return true;
        };
        if scan.take_until(closer, kind) {
            self.open = None;
        }
        self.open.is_none()
    }

    fn code_token(&mut self, scan: &mut Scan) {
        if self.comment(scan) || self.long_string(scan) || self.quoted(scan) {
            return;
        }
        let character = scan.chars[scan.at];
        if self.language.hash_directives && character == '#' && scan.only_space_before() {
            scan.take_while(
                |character| character == '#' || character.is_alphabetic(),
                TokenKind::Keyword,
            );
        } else if character.is_ascii_digit() {
            scan.take_while(
                |character| character.is_alphanumeric() || character == '.' || character == '_',
                TokenKind::Number,
            );
        } else if character.is_alphabetic() || character == '_' {
            self.word(scan);
        } else {
            scan.take(1, TokenKind::Plain);
        }
    }

    /// A line comment runs to the end; a block comment may stay open.
    fn comment(&mut self, scan: &mut Scan) -> bool {
        if let Some((opener, closer)) = self.language.block_comment
            && scan.starts_with(opener)
        {
            scan.take(opener.chars().count(), TokenKind::Comment);
            if !scan.take_until(closer, TokenKind::Comment) {
                self.open = Some((closer, TokenKind::Comment));
            }
            return true;
        }
        // A # starts a comment only after a space, so shell's $# is not one.
        let starts_comment =
            |marker: &&str| scan.starts_with(marker) && (*marker != "#" || scan.space_before());
        if self.language.line_comments.iter().any(starts_comment) {
            scan.take(scan.chars.len() - scan.at, TokenKind::Comment);
            return true;
        }
        false
    }

    fn long_string(&mut self, scan: &mut Scan) -> bool {
        let Some(mark) = self
            .language
            .long_strings
            .iter()
            .find(|mark| scan.starts_with(mark))
        else {
            return false;
        };
        let closer = if *mark == "[[" { "]]" } else { mark };
        scan.take(mark.chars().count(), TokenKind::String);
        if !scan.take_until(closer, TokenKind::String) {
            self.open = Some((closer, TokenKind::String));
        }
        true
    }

    /// A string in quotes, or a character literal such as `'a'`.
    fn quoted(&self, scan: &mut Scan) -> bool {
        let character = scan.chars[scan.at];
        if self.language.quotes.contains(character) {
            scan.take_quoted(character);
            return true;
        }
        if character == '\'' && self.language.char_quote {
            return scan.take_char_literal();
        }
        false
    }

    /// A keyword, a type (a built-in name or a capitalised word), a function
    /// (a word before `(`), or plain.
    fn word(&self, scan: &mut Scan) {
        let start = scan.at;
        let mut end = start;
        while end < scan.chars.len()
            && (scan.chars[end].is_alphanumeric() || scan.chars[end] == '_')
        {
            end += 1;
        }
        let word: String = scan.chars[start..end].iter().collect();
        // A Rust macro such as `println!(` counts as a call.
        let macro_call =
            scan.chars.get(end) == Some(&'!') && matches!(scan.chars.get(end + 1), Some('(' | '['));
        let next = if macro_call {
            Some('(')
        } else {
            scan.chars.get(end).copied()
        };
        let kind = self.word_kind(&word, next);
        scan.take(end - start, kind);
    }

    fn word_kind(&self, word: &str, next: Option<char>) -> TokenKind {
        let matches = |known: &&str| {
            if self.language.ignore_case {
                known.eq_ignore_ascii_case(word)
            } else {
                *known == word
            }
        };
        if self
            .language
            .keywords
            .split_whitespace()
            .any(|known| matches(&known))
        {
            return TokenKind::Keyword;
        }
        let known_type = self
            .language
            .types
            .split_whitespace()
            .any(|known| matches(&known));
        if known_type || word.starts_with(char::is_uppercase) {
            return TokenKind::Type;
        }
        if next == Some('(') {
            return TokenKind::Function;
        }
        TokenKind::Plain
    }

    /// Tags and their attributes; text between tags is plain.
    fn markup_line(&mut self, scan: &mut Scan) {
        if !self.finish_open(scan) {
            return;
        }
        while !scan.done() && self.open.is_none() {
            if self.in_tag {
                self.inside_tag(scan);
            } else if scan.starts_with("<!--") {
                self.markup_comment(scan);
            } else if scan.chars[scan.at] == '<' {
                scan.take(1, TokenKind::Tag);
                scan.take_while(
                    |character| character.is_alphanumeric() || "/!?-:".contains(character),
                    TokenKind::Tag,
                );
                self.in_tag = true;
            } else {
                scan.take_while(|character| character != '<', TokenKind::Plain);
            }
        }
    }

    fn markup_comment(&mut self, scan: &mut Scan) {
        scan.take(4, TokenKind::Comment);
        if !scan.take_until("-->", TokenKind::Comment) {
            self.open = Some(("-->", TokenKind::Comment));
        }
    }

    fn inside_tag(&mut self, scan: &mut Scan) {
        let character = scan.chars[scan.at];
        if scan.starts_with("/>") || character == '>' || scan.starts_with("?>") {
            let length = if character == '>' { 1 } else { 2 };
            scan.take(length, TokenKind::Tag);
            self.in_tag = false;
        } else if character == '"' || character == '\'' {
            scan.take_quoted(character);
        } else if character.is_alphabetic() {
            scan.take_while(
                |character| character.is_alphanumeric() || "-_:@.".contains(character),
                TokenKind::Attribute,
            );
        } else {
            scan.take(1, TokenKind::Plain);
        }
    }
}

/// Headings and quotes whole, and inline code in backticks.
fn markdown_line(scan: &mut Scan) {
    let trimmed: String = scan
        .chars
        .iter()
        .collect::<String>()
        .trim_start()
        .to_string();
    if trimmed.starts_with('#') {
        scan.take(scan.chars.len(), TokenKind::Keyword);
        return;
    }
    if trimmed.starts_with('>') {
        scan.take(scan.chars.len(), TokenKind::Comment);
        return;
    }
    while !scan.done() {
        if scan.chars[scan.at] == '`' {
            scan.take_quoted('`');
        } else {
            scan.take_while(|character| character != '`', TokenKind::Plain);
        }
    }
}

/// One line being cut into tokens.
struct Scan {
    chars: Vec<char>,
    at: usize,
    tokens: Vec<Token>,
}

impl Scan {
    fn done(&self) -> bool {
        self.at >= self.chars.len()
    }

    fn starts_with(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(offset, character)| self.chars.get(self.at + offset) == Some(&character))
    }

    fn space_before(&self) -> bool {
        self.at == 0 || self.chars[self.at - 1].is_whitespace()
    }

    fn only_space_before(&self) -> bool {
        self.chars[..self.at]
            .iter()
            .all(|character| character.is_whitespace())
    }

    /// Takes `count` characters as one token, joined to the last token when
    /// it has the same kind.
    fn take(&mut self, count: usize, kind: TokenKind) {
        let end = (self.at + count).min(self.chars.len());
        let text: String = self.chars[self.at..end].iter().collect();
        self.at = end;
        if text.is_empty() {
            return;
        }
        match self.tokens.last_mut() {
            Some(last) if last.kind == kind => last.text.push_str(&text),
            _ => self.tokens.push(Token { kind, text }),
        }
    }

    fn take_while(&mut self, keep: impl Fn(char) -> bool, kind: TokenKind) {
        let mut end = self.at;
        while end < self.chars.len() && keep(self.chars[end]) {
            end += 1;
        }
        // Always move, so a scan cannot stall.
        self.take((end - self.at).max(1), kind);
    }

    /// Takes everything up to and including `closer`; false when the line
    /// ends first, having taken the rest.
    fn take_until(&mut self, closer: &str, kind: TokenKind) -> bool {
        let start = self.at;
        while !self.done() {
            if self.starts_with(closer) {
                let end = self.at + closer.chars().count();
                self.at = start;
                self.take(end - start, kind);
                return true;
            }
            self.at += 1;
        }
        self.at = start;
        self.take(self.chars.len() - start, kind);
        false
    }

    /// A string from `quote` to the next unescaped `quote` or the line's end.
    fn take_quoted(&mut self, quote: char) {
        let mut end = self.at + 1;
        while end < self.chars.len() {
            if self.chars[end] == '\\' {
                end += 2;
                continue;
            }
            end += 1;
            if self.chars[end - 1] == quote {
                break;
            }
        }
        self.take(end - self.at, TokenKind::String);
    }

    /// `'a'` or `'\n'` as a string when it closes soon and holds no space
    /// (other than `' '` itself); otherwise the quote is plain, as in `'a`.
    fn take_char_literal(&mut self) -> bool {
        let rest = &self.chars[self.at + 1..];
        let limit = rest.len().min(MAX_CHAR_LITERAL);
        let mut index = 0;
        while index < limit {
            match rest[index] {
                '\\' => index += 2,
                '\'' => break,
                _ => index += 1,
            }
        }
        let body = &rest[..index.min(rest.len())];
        let closed = index < limit && index > 0;
        let spaced = body.contains(&' ') && body != [' '];
        if closed && !spaced {
            self.take(index + 2, TokenKind::String);
        } else {
            self.take(1, TokenKind::Plain);
        }
        true
    }

    /// At the line's start, after indentation and a list dash: a key before
    /// `mark`, as in YAML's `name: value` or TOML's `name = value`.
    fn key(&mut self, mark: char) {
        let mut start = 0;
        while start < self.chars.len()
            && (self.chars[start].is_whitespace() || self.chars[start] == '-')
        {
            start += 1;
        }
        let mut end = start;
        while end < self.chars.len()
            && (self.chars[end].is_alphanumeric() || "_-.\"".contains(self.chars[end]))
        {
            end += 1;
        }
        let mut after = end;
        while after < self.chars.len() && self.chars[after] == ' ' {
            after += 1;
        }
        if end > start && self.chars.get(after) == Some(&mark) {
            self.take(start, TokenKind::Plain);
            self.take(end - start, TokenKind::Attribute);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(highlighter: &mut Highlighter, line: &str) -> Vec<(TokenKind, String)> {
        highlighter
            .line(line)
            .into_iter()
            .map(|token| (token.kind, token.text))
            .collect()
    }

    fn kind_of(tokens: &[(TokenKind, String)], text: &str) -> Option<TokenKind> {
        tokens
            .iter()
            .find(|(_, token)| token == text)
            .map(|(kind, _)| *kind)
    }

    #[test]
    fn rust_words_strings_comments_and_lifetimes() {
        let mut rust = Highlighter::new("rust").unwrap();
        let tokens = kinds(
            &mut rust,
            "fn parse<'a>(text: &'a str) -> Vec<u8> { let c = 'x'; run(\"hi\") } // done",
        );
        assert_eq!(kind_of(&tokens, "fn"), Some(TokenKind::Keyword));
        let lifetime_as_string = tokens
            .iter()
            .any(|(kind, text)| *kind == TokenKind::String && text.contains("'a"));
        assert!(!lifetime_as_string);
        assert_eq!(kind_of(&tokens, "Vec"), Some(TokenKind::Type));
        assert_eq!(kind_of(&tokens, "u8"), Some(TokenKind::Type));
        assert_eq!(kind_of(&tokens, "'x'"), Some(TokenKind::String));
        assert_eq!(kind_of(&tokens, "run"), Some(TokenKind::Function));
        assert_eq!(kind_of(&tokens, "\"hi\""), Some(TokenKind::String));
        assert_eq!(kind_of(&tokens, "// done"), Some(TokenKind::Comment));
        let joined: String = tokens.iter().map(|(_, text)| text.as_str()).collect();
        assert!(joined.contains("<'a>(text: &'a str)"));
    }

    #[test]
    fn a_rust_macro_counts_as_a_call() {
        let mut rust = Highlighter::new("rs").unwrap();
        let tokens = kinds(&mut rust, "println!(\"x\"); let not = !done;");
        assert_eq!(kind_of(&tokens, "println"), Some(TokenKind::Function));
    }

    #[test]
    fn block_comments_and_long_strings_carry_over_lines() {
        let mut c = Highlighter::new("c").unwrap();
        assert_eq!(
            kinds(&mut c, "x /* start"),
            [
                (TokenKind::Plain, "x ".into()),
                (TokenKind::Comment, "/* start".into())
            ]
        );
        assert_eq!(
            kinds(&mut c, "still */ int"),
            [
                (TokenKind::Comment, "still */".into()),
                (TokenKind::Plain, " ".into()),
                (TokenKind::Type, "int".into())
            ]
        );
        let mut python = Highlighter::new("py").unwrap();
        python.line("doc = \"\"\"first");
        assert_eq!(
            kinds(&mut python, "end\"\"\" # note")[0],
            (TokenKind::String, "end\"\"\"".into())
        );
    }

    #[test]
    fn shell_hash_needs_a_space_to_start_a_comment() {
        let mut shell = Highlighter::new("bash").unwrap();
        let tokens = kinds(&mut shell, "echo $# # count");
        assert_eq!(
            tokens.last().unwrap(),
            &(TokenKind::Comment, "# count".into())
        );
        assert_eq!(kind_of(&tokens, "echo"), Some(TokenKind::Keyword));
    }

    #[test]
    fn markup_keys_and_case() {
        let mut html = Highlighter::new("html").unwrap();
        let tokens = kinds(&mut html, "<a href=\"/x\">link</a>");
        assert_eq!(tokens[0], (TokenKind::Tag, "<a".into()));
        assert_eq!(kind_of(&tokens, "href"), Some(TokenKind::Attribute));
        assert_eq!(kind_of(&tokens, "\"/x\""), Some(TokenKind::String));
        let mut yaml = Highlighter::new("yml").unwrap();
        assert_eq!(
            kind_of(&kinds(&mut yaml, "  - name: prodip"), "name"),
            Some(TokenKind::Attribute)
        );
        let mut sql = Highlighter::new("sql").unwrap();
        assert_eq!(
            kind_of(&kinds(&mut sql, "SELECT id FROM users"), "SELECT"),
            Some(TokenKind::Keyword)
        );
    }

    #[test]
    fn files_are_known_by_extension_or_name() {
        assert!(Highlighter::for_path("src/main.rs").is_some());
        assert!(Highlighter::for_path("docker/Dockerfile").is_some());
        assert!(Highlighter::for_path("notes.txt").is_none());
    }

    #[test]
    fn every_language_has_a_unique_name() {
        let mut names: Vec<&str> = LANGUAGES
            .iter()
            .flat_map(|language| language.names.iter().copied())
            .collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        assert_eq!(LANGUAGES.len(), 31);
    }
}
