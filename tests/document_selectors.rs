use gen_lsp_types::{ColorProvider, DocumentFilter, InitializeResult, ServerCapabilities};
use serde_json::{Value, from_slice, from_str, from_value, json, to_value, to_vec};

fn initialize(selector: Value) -> Value {
    let mut value = json!({"serverInfo":{"name":"test"}, "capabilities":{
        "hoverProvider":true,
        "colorProvider":{"id":"colors"}
    }});
    value["capabilities"]["colorProvider"]["documentSelector"] = selector;
    value
}

#[test]
fn legacy_ids_are_language_filters_and_normalize_once() {
    for selector in [
        json!(["rust"]),
        json!([{"scheme":"file"},"rust","*",{"language":"js"}]),
    ] {
        let mut expected = initialize(selector);
        let decoded: InitializeResult = from_value(expected.clone()).unwrap();
        for value in expected["capabilities"]["colorProvider"]["documentSelector"]
            .as_array_mut()
            .unwrap()
        {
            if let Some(id) = value.as_str() {
                *value = json!({"language":id});
            }
        }
        assert_eq!(to_value(&decoded).unwrap(), expected);
        let second: InitializeResult = from_slice(&to_vec(&decoded).unwrap()).unwrap();
        assert_eq!(second, decoded);
    }
    let borrowed: DocumentFilter = from_str(r#""rust""#).unwrap();
    assert_eq!(to_value(borrowed).unwrap(), json!({"language":"rust"}));
}

#[test]
fn notebook_has_priority_in_both_key_orders() {
    for wire in [
        r#"{"notebook":"jupyter","language":"python"}"#,
        r#"{"language":"python","notebook":"jupyter"}"#,
        r#"{"notebook":{"notebookType":"jupyter","scheme":"file","pattern":"**/*.ipynb"},"language":"*"}"#,
        r#"{"notebook":"*"}"#,
    ] {
        let filter: DocumentFilter = from_str(wire).unwrap();
        assert!(matches!(
            filter,
            DocumentFilter::NotebookCellTextDocumentFilter(_)
        ));
        assert_eq!(to_value(filter).unwrap(), from_str::<Value>(wire).unwrap());
    }
}

#[test]
fn mixed_text_and_cell_selectors_survive_initialization() {
    let input = initialize(json!([
        {"language":"python","notebook":"jupyter"},
        {"notebook":{"scheme":"file","notebookType":"jupyter","pattern":"**/*.ipynb"},"language":"*"},
        {"notebook":"*"},{"language":"rust","scheme":"file","pattern":"**/*.rs"},
        {"scheme":"file","pattern":"**/*.toml"},{"pattern":"**/*.md"}
    ]));
    let decoded: InitializeResult = from_slice(&to_vec(&input).unwrap()).unwrap();
    assert_eq!(to_value(decoded).unwrap(), input);
}

#[test]
fn invalid_notebook_does_not_turn_into_a_text_filter() {
    for notebook in [
        Value::Null,
        json!(false),
        json!({}),
        json!([]),
        json!({"notebookType":7}),
    ] {
        let input = initialize(json!([{"language":"python","notebook":notebook}]));
        assert!(from_value::<InitializeResult>(input).is_err());
    }
    for selector in [
        json!([{"notebook":"*","language":3}]),
        json!([{"notebook":"*","scheme":"file"}]),
        json!([{"notebook":"*","pattern":"*.py"}]),
        json!([null]),
        json!([{}]),
        json!([[]]),
        json!("rust"),
        json!([42]),
    ] {
        assert!(from_value::<InitializeResult>(initialize(selector)).is_err());
    }
}

#[test]
fn a_selector_is_required_to_interpret_registration_ids() {
    for wire in [
        r#"{"id":7,"documentSelector":null}"#,
        r#"{"documentSelector":[],"id":7}"#,
        r#"{"documentSelector":null,"documentSelector":[]}"#,
        r#"{"workDoneProgress":true,"workDoneProgress":false}"#,
        r#"{"id":"one","documentSelector":null,"id":"two"}"#,
        r#"{"id":"a","id":"b"}"#,
    ] {
        assert!(from_str::<ColorProvider>(wire).is_err());
    }
    let plain: ColorProvider = from_str(r#"{"id":7,"workDoneProgress":true}"#).unwrap();
    assert!(matches!(plain, ColorProvider::DocumentColorOptions(_)));
    assert_eq!(to_value(plain).unwrap(), json!({"workDoneProgress":true}));
}

#[test]
fn no_boolean_or_incomplete_objects_for_rich_providers() {
    for input in [
        json!({"diagnosticProvider":false}),
        json!({"semanticTokensProvider":true}),
        json!({"diagnosticProvider":{"documentSelector":[],"interFileDependencies":true}}),
        json!({"semanticTokensProvider":{"documentSelector":null}}),
        json!({"inlayHintProvider":{"resolveProvider":42}}),
    ] {
        assert!(from_value::<ServerCapabilities>(input).is_err());
    }
}

#[test]
fn notebook_arrays_are_not_positional_structs() {
    let filter = json!({"notebook":["jupyter",null,null],"language":"python"});
    assert!(from_value::<DocumentFilter>(filter).is_err());
}

#[test]
fn top_level_text_keys_are_not_notebook_keys_even_when_null() {
    for text_key in ["scheme", "pattern"] {
        let filter = json!({"notebook":"*", (text_key):null});
        assert!(from_value::<DocumentFilter>(filter).is_err());
    }
    let ordinary = json!({"language":"rust","scheme":null});
    assert!(from_value::<DocumentFilter>(ordinary).is_ok());
}
