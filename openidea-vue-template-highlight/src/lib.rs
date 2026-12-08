//! Highlights Vue `template:` strings inside JavaScript and TypeScript the way
//! PhpStorm does: tags, attributes and quoted values, with `${...}` left as
//! JavaScript.

use openidea_plugin::language_features::{Document, Injection, Injections};
use openidea_plugin::{text, Error, Invocation, Plugin, Range, register_plugin};

const EMBEDDED_LANGUAGE: &str = "vue-js-template";
const MAX_RANGES: usize = 1000;

#[derive(Default)]
struct VueTemplateHighlight;

impl Plugin for VueTemplateHighlight {
    fn run_command(
        &mut self,
        id: &str,
        _ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

impl Injections for VueTemplateHighlight {
    fn injections(&mut self, doc: &Document) -> Vec<Injection> {
        find_template_ranges(&doc.text)
            .into_iter()
            .map(|(start, end)| Injection {
                range: Range {
                    start: text::position(&doc.text, start),
                    end: text::position(&doc.text, end),
                },
                language: EMBEDDED_LANGUAGE.into(),
            })
            .collect()
    }
}

register_plugin!(VueTemplateHighlight, injections);

/// Byte ranges of Vue `template` literals that should be highlighted as HTML.
/// The backticks and `${...}` substitutions are not included.
pub fn find_template_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut scanner = Scanner {
        text,
        i: 0,
        out: Vec::new(),
    };
    scanner.scan_code(false);
    scanner.out
}

struct Scanner<'a> {
    text: &'a str,
    i: usize,
    out: Vec<(usize, usize)>,
}

impl<'a> Scanner<'a> {
    fn peek(&self) -> Option<char> {
        self.text[self.i..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += c.len_utf8();
        Some(c)
    }

    fn starts_with(&self, s: &str) -> bool {
        self.text[self.i..].starts_with(s)
    }

    fn scan_code(&mut self, stop_on_brace: bool) {
        let mut depth = 0i32;
        while let Some(c) = self.peek() {
            if stop_on_brace && c == '}' && depth == 0 {
                self.bump();
                return;
            }
            match c {
                '{' => {
                    depth += 1;
                    self.bump();
                }
                '}' => {
                    depth -= 1;
                    self.bump();
                }
                c if c.is_whitespace() => {
                    self.bump();
                }
                '/' if self.starts_with("//") => self.skip_line_comment(),
                '/' if self.starts_with("/*") => self.skip_block_comment(),
                '\'' => {
                    self.quoted_interior('\'');
                }
                '"' => {
                    self.quoted_interior('"');
                }
                '`' => self.scan_template(false),
                c if is_ident_start(c) => self.scan_ident(),
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn scan_ident(&mut self) {
        let (start, end) = self.read_ident();
        if &self.text[start..end] != "template" {
            return;
        }
        self.skip_ws_comments();
        if self.peek() == Some('?') {
            self.bump();
            self.skip_ws_comments();
        }
        if self.peek() != Some(':') {
            return;
        }
        self.bump();
        self.skip_ws_comments();
        self.capture_value();
    }

    fn capture_value(&mut self) {
        // `template: html\`...\`` is already highlighted by the IDE.
        if self.peek().is_some_and(is_ident_start) {
            self.read_ident();
            self.skip_ws_comments();
            if self.peek() == Some('`') {
                self.scan_template(false);
            }
            return;
        }
        match self.peek() {
            Some('\'' | '"') => {
                let quote = self.peek().unwrap();
                if let Some((start, end)) = self.quoted_interior(quote) {
                    self.push_if_markup(start, end);
                }
            }
            Some('`') => self.scan_template(true),
            _ => {}
        }
    }

    fn scan_template(&mut self, inject: bool) {
        self.bump(); // opening backtick
        let mut segment = self.i;
        let mut parts: Vec<(usize, usize)> = Vec::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.bump();
                self.bump();
                continue;
            }
            if c == '`' {
                if inject {
                    parts.push((segment, self.i));
                }
                self.bump();
                if inject {
                    self.commit_parts(&parts);
                }
                return;
            }
            if c == '$' && self.starts_with("${") {
                if inject {
                    parts.push((segment, self.i));
                }
                self.bump();
                self.bump();
                self.scan_code(true);
                segment = self.i;
                continue;
            }
            self.bump();
        }
        if inject {
            parts.push((segment, self.i));
            self.commit_parts(&parts);
        }
    }

    fn commit_parts(&mut self, parts: &[(usize, usize)]) {
        let markup = parts
            .iter()
            .any(|(start, end)| looks_like_markup(&self.text[*start..*end]));
        if !markup {
            return;
        }
        for &(start, end) in parts {
            self.push_range(start, end);
        }
    }

    fn push_if_markup(&mut self, start: usize, end: usize) {
        if start < end && looks_like_markup(&self.text[start..end]) {
            self.push_range(start, end);
        }
    }

    fn push_range(&mut self, start: usize, end: usize) {
        if self.out.len() >= MAX_RANGES || start >= end {
            return;
        }
        if self.text[start..end].chars().all(|c| c.is_whitespace()) {
            return;
        }
        self.out.push((start, end));
    }

    fn quoted_interior(&mut self, quote: char) -> Option<(usize, usize)> {
        self.bump();
        let start = self.i;
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.bump();
                self.bump();
                continue;
            }
            if c == quote {
                let end = self.i;
                self.bump();
                return Some((start, end));
            }
            if c == '\n' {
                return None;
            }
            self.bump();
        }
        None
    }

    fn read_ident(&mut self) -> (usize, usize) {
        let start = self.i;
        self.bump();
        while self.peek().is_some_and(is_ident_cont) {
            self.bump();
        }
        (start, self.i)
    }

    fn skip_ws_comments(&mut self) {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.starts_with("//") => self.skip_line_comment(),
                Some('/') if self.starts_with("/*") => self.skip_block_comment(),
                _ => return,
            }
        }
    }

    fn skip_line_comment(&mut self) {
        while let Some(c) = self.bump() {
            if c == '\n' {
                break;
            }
        }
    }

    fn skip_block_comment(&mut self) {
        self.bump();
        self.bump();
        while let Some(c) = self.peek() {
            if c == '*' && self.starts_with("*/") {
                self.bump();
                self.bump();
                return;
            }
            self.bump();
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_cont(c: char) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

fn looks_like_markup(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.windows(2).any(|pair| {
        pair[0] == b'<'
            && (pair[1].is_ascii_alphabetic() || matches!(pair[1], b'!' | b'/' | b'?'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slices(text: &str) -> Vec<&str> {
        find_template_ranges(text)
            .into_iter()
            .map(|(start, end)| &text[start..end])
            .collect()
    }

    #[test]
    fn highlights_vue_template_literal() {
        let text = r#"
const LaneigeDataTransferPage = {
  template: `
    <Card>
      <div class="jlu-page">
        <Tabs @on-click="currentTabChanged" v-model="orderType"></Tabs>
        <i-option value="1">美妆2</i-option>
      </div>
    </Card>
  `,
}
"#;
        let found = slices(text);
        assert_eq!(found.len(), 1);
        assert!(found[0].contains(r#"<div class="jlu-page">"#));
        assert!(found[0].contains("美妆2"));
        assert!(!found[0].contains("template"));
        assert!(!found[0].starts_with('`'));
    }

    #[test]
    fn highlights_quoted_templates() {
        assert_eq!(
            slices(r#"export default { template: '<div class="a"></div>' }"#),
            vec![r#"<div class="a"></div>"#]
        );
        assert_eq!(
            slices(r#"export default { template: "<div class=\"a\"></div>" }"#),
            vec![r#"<div class=\"a\"></div>"#]
        );
    }

    #[test]
    fn leaves_substitutions_as_javascript() {
        assert_eq!(
            slices(r#"const page = { template: `<div>${name}</div>` }"#),
            vec!["<div>", "</div>"]
        );
        assert_eq!(
            slices(r#"const page = { template: `<span>${foo({ a: 1 })}</span>` }"#),
            vec!["<span>", "</span>"]
        );
    }

    #[test]
    fn keeps_escaped_substitution_and_backtick() {
        assert_eq!(
            slices(r"const page = { template: `<div>\${nope}</div>` }"),
            vec![r"<div>\${nope}</div>"]
        );
    }

    #[test]
    fn ignores_comments_strings_and_other_names() {
        assert!(slices("// template: `<div></div>`\nconst x = 1\n").is_empty());
        assert!(slices("/* template: `<div></div>` */\n").is_empty());
        assert!(slices(r#"const s = "template: `<div></div>`""#).is_empty());
        assert!(slices("const page = { templateUrl: `<div></div>` }").is_empty());
        assert!(slices("const page = { template: `hello` }").is_empty());
    }

    #[test]
    fn skips_tagged_templates_already_highlighted_by_the_ide() {
        assert!(slices("const page = { template: html`<div></div>` }").is_empty());
    }

    #[test]
    fn allows_space_comments_and_optional_properties() {
        assert_eq!(
            slices("const page = { template /*c*/ : /*d*/ `<i></i>` }"),
            vec!["<i></i>"]
        );
        assert_eq!(
            slices("const page = { template?: `<b></b>` }"),
            vec!["<b></b>"]
        );
    }

    #[test]
    fn finds_every_template_property() {
        let text = "const a = { template: `<a></a>` }\nconst b = { template: `<b></b>` }\n";
        assert_eq!(slices(text), vec!["<a></a>", "<b></b>"]);
    }

    #[test]
    fn injection_uses_editor_positions() {
        let text = "const page = {\n  template: `<div>美妆</div>`,\n}\n";
        let mut plugin = VueTemplateHighlight;
        let doc = Document {
            path: "page.js".into(),
            language: "javascript".into(),
            version: 1,
            text: text.into(),
        };
        let found = plugin.injections(&doc);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].language, EMBEDDED_LANGUAGE);
        let start = text::offset(text, found[0].range.start).unwrap();
        let end = text::offset(text, found[0].range.end).unwrap();
        assert_eq!(&text[start..end], "<div>美妆</div>");
    }
}
