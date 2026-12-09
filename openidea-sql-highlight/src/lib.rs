use openidea_plugin::hover::{Hover, HoverProvider};
use openidea_plugin::injections::{Injection, Injections};
use openidea_plugin::semantic_tokens::{
    Document, SemanticToken, SemanticTokens, TokenKind, TokenModifier,
};
use openidea_plugin::{
    DecorationColors, Error, Invocation, Plugin, Position, Range, StyledDecoration, host,
    register_plugin, text,
};

mod paint;

use paint::{Kind, injection_spans, marks, marks_in, sql_at};

const HOVER_SET: &str = "sql-hover";

/// PhpStorm Light SQL colours sampled from the reference screenshot.
const COLOR_KEYWORD: &str = "#0000ff";
const COLOR_TABLE: &str = "#b4530b";
const COLOR_IDENT: &str = "#0070c1";
const COLOR_STRING: &str = "#a31515";

#[derive(Default)]
struct SqlHighlight;

impl Plugin for SqlHighlight {
    fn run_command(
        &mut self,
        id: &str,
        _ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        Err(Error::NotFound(id.into()))
    }
}

impl SemanticTokens for SqlHighlight {
    fn semantic_tokens(&mut self, doc: &Document) -> Vec<SemanticToken> {
        marks(&doc.language, &doc.text)
            .into_iter()
            .filter_map(|mark| {
                let range = Range {
                    start: text::position(&doc.text, mark.start),
                    end: text::position(&doc.text, mark.end),
                };
                match mark.kind {
                    Kind::Keyword => Some(
                        SemanticToken::new(range, TokenKind::Function)
                            .modifier(TokenModifier::Declaration),
                    ),
                    Kind::Table => Some(
                        SemanticToken::new(range, TokenKind::Property)
                            .modifier(TokenModifier::Static),
                    ),
                    Kind::Ident | Kind::String => None,
                }
            })
            .collect()
    }
}

impl Injections for SqlHighlight {
    fn injections(&mut self, doc: &Document) -> Vec<Injection> {
        injection_spans(&doc.language, &doc.text)
            .into_iter()
            .filter_map(|(start, end)| {
                if start >= end || end > doc.text.len() {
                    return None;
                }
                Some(Injection {
                    range: Range {
                        start: text::position(&doc.text, start),
                        end: text::position(&doc.text, end),
                    },
                    language: "sql".into(),
                })
            })
            .collect()
    }
}

impl HoverProvider for SqlHighlight {
    fn hover(&mut self, doc: &Document, at: Position) -> Option<Hover> {
        let Some(offset) = text::offset(&doc.text, at) else {
            let _ = host::clear_decorations(HOVER_SET);
            return None;
        };
        let Some(span) = sql_at(&doc.language, &doc.text, offset) else {
            let _ = host::clear_decorations(HOVER_SET);
            return None;
        };

        let mut items = Vec::new();
        for mark in marks_in(&doc.language, &doc.text, span) {
            let fg = match mark.kind {
                Kind::Keyword => COLOR_KEYWORD,
                Kind::Table => COLOR_TABLE,
                Kind::Ident => COLOR_IDENT,
                Kind::String => COLOR_STRING,
            };
            items.push(StyledDecoration {
                range: Range {
                    start: text::position(&doc.text, mark.start),
                    end: text::position(&doc.text, mark.end),
                },
                style: String::new(),
                hover: None,
                after: None,
                markdown_hover: None,
                colors: Some(DecorationColors {
                    foreground: Some(fg.into()),
                    background: None,
                }),
            });
        }
        items.truncate(10_000);
        let _ = host::set_styled_decorations(&doc.path, HOVER_SET, &items);
        None
    }
}

register_plugin!(SqlHighlight, semantic_tokens, injections, hover);
