use openidea_plugin::injections::{Injection, Injections};
use openidea_plugin::semantic_tokens::{
    Document, SemanticToken, SemanticTokens, TokenKind, TokenModifier,
};
use openidea_plugin::{Error, Invocation, Plugin, Range, register_plugin, text};

mod paint;

use paint::{Kind, injection_spans, marks};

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
            .map(|mark| {
                let range = Range {
                    start: text::position(&doc.text, mark.start),
                    end: text::position(&doc.text, mark.end),
                };
                match mark.kind {
                    // Function declarations are blue in the dark color scheme.
                    Kind::Keyword => SemanticToken::new(range, TokenKind::Function)
                        .modifier(TokenModifier::Declaration),
                    // A static property is painted over the string span, so the
                    // table stays visible inside a PHP string. Dark scheme: #c77dbb.
                    Kind::Table => SemanticToken::new(range, TokenKind::Property)
                        .modifier(TokenModifier::Static),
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

register_plugin!(SqlHighlight, semantic_tokens, injections);
