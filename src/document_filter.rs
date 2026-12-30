//! Distinguish notebook cells from ordinary document filters before
//! interpreting the language, which the two forms share.
use crate::{
    DocumentFilter, GlobPattern, Notebook, NotebookCellTextDocumentFilter, TextDocumentFilter,
    TextDocumentFilterLanguage, TextDocumentFilterPattern, TextDocumentFilterScheme,
};
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor, value::MapAccessDeserializer},
};

#[derive(Deserialize)]
#[expect(
    clippy::option_option,
    reason = "a null text field is present and invalid on a notebook cell"
)]
struct FilterFields {
    // If present, this must be a valid notebook, even alongside a language.
    #[serde(default, deserialize_with = "deserialize_notebook")]
    notebook: Option<Notebook>,
    language: Option<String>,
    // Remember even explicit nulls to reject misplaced notebook fields.
    #[serde(default, deserialize_with = "crate::json_rpc::deserialize_some")]
    scheme: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::json_rpc::deserialize_some")]
    pattern: Option<Option<GlobPattern>>,
}

// Do not let a JSON array deserialize as a positional notebook struct.
fn deserialize_notebook<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Notebook>, D::Error> {
    struct NotebookVisitor;

    impl<'de> Visitor<'de> for NotebookVisitor {
        type Value = Notebook;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a notebook type or a notebook filter object")
        }

        fn visit_str<E: Error>(self, s: &str) -> Result<Notebook, E> {
            Ok(Notebook::from(s))
        }

        fn visit_string<E: Error>(self, s: String) -> Result<Notebook, E> {
            Ok(Notebook::from(s))
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Notebook, M::Error> {
            crate::NotebookDocumentFilter::deserialize(MapAccessDeserializer::new(map))
                .map(Notebook::from)
        }
    }

    deserializer.deserialize_any(NotebookVisitor).map(Some)
}

struct FilterVisitor;
impl<'de> Visitor<'de> for FilterVisitor {
    type Value = DocumentFilter;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a document filter or a legacy language id")
    }

    fn visit_str<E: Error>(self, s: &str) -> Result<Self::Value, E> {
        self.visit_string(s.to_owned())
    }

    // LSP deprecated bare language IDs in 3.16. Use the existing language
    // variant so callers can continue exhaustively matching DocumentFilter.
    fn visit_string<E: Error>(self, language: String) -> Result<Self::Value, E> {
        Ok(DocumentFilter::from(TextDocumentFilter::from(
            TextDocumentFilterLanguage::new(language, None, None),
        )))
    }

    fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
        let FilterFields {
            notebook,
            language,
            scheme,
            pattern,
        } = FilterFields::deserialize(MapAccessDeserializer::new(map))?;
        if let Some(notebook) = notebook {
            if scheme.is_some() || pattern.is_some() {
                return Err(M::Error::custom(
                    "scheme and pattern belong inside notebook",
                ));
            }
            return Ok(DocumentFilter::from(NotebookCellTextDocumentFilter::new(
                notebook, language,
            )));
        }
        let text = match (language, scheme.flatten(), pattern.flatten()) {
            (Some(language), scheme, pattern) => {
                TextDocumentFilter::from(TextDocumentFilterLanguage::new(language, scheme, pattern))
            }
            (None, Some(scheme), pattern) => {
                TextDocumentFilter::from(TextDocumentFilterScheme::new(None, scheme, pattern))
            }
            (None, None, Some(pattern)) => {
                TextDocumentFilter::from(TextDocumentFilterPattern::new(None, None, pattern))
            }
            (None, None, None) => return Err(M::Error::custom("empty document filter")),
        };
        Ok(DocumentFilter::from(text))
    }
}

impl<'de> Deserialize<'de> for DocumentFilter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FilterVisitor)
    }
}
