use gen_lsp_types::{self as lsp, ServerCapabilities};
use serde_json::{Value, from_str, from_value, json, to_value};

#[test]
fn color_registration_survives() {
    let input = json!({
        "colorProvider": {
            "id": "colors",
            "documentSelector": [{"language": "rust"}]
        }
    });
    let caps: ServerCapabilities = from_value(input.clone()).unwrap();
    assert_eq!(to_value(caps).unwrap(), input);
}

// Registration options extend the ordinary options, including any required fields.
// A selector can be null, whereas an omitted selector denotes plain options.
macro_rules! provider {
    ($test:ident, $provider:ident, $plain:ident, $registration:ident, $options:expr, $extra:expr) => {
        #[test]
        fn $test() {
            use lsp::{$provider as Provider, $plain as Options, $registration as Registration};

            let options = $options;
            let plain = Provider::from(from_value::<Options>(options.clone()).unwrap());
            assert_eq!(from_value::<Provider>(options.clone()).unwrap(), plain);
            assert_eq!(to_value(plain).unwrap(), options);

            for selector in [json!([{"language":"rust"}]), json!([]), Value::Null] {
                let mut input = options.clone();
                input["documentSelector"] = selector;
                input.as_object_mut().unwrap().extend($extra.as_object().unwrap().clone());
                let registration = from_value::<Registration>(input.clone()).unwrap();
                let expected = Provider::from(registration);
                assert_eq!(to_value(&expected).unwrap(), input);

                let decoded: Provider = from_str(&input.to_string()).unwrap();
                assert_eq!(decoded, expected);
                assert_eq!(to_value(decoded).unwrap(), input);
            }

            let mut invalid = options;
            invalid["documentSelector"] = json!(false);
            assert!(from_value::<Provider>(invalid).is_err());
        }
    };
}

fn options() -> Value {
    json!({"workDoneProgress":true})
}

fn registration_id() -> Value {
    json!({"id":"rust-provider"})
}

provider!(
    color,
    ColorProvider,
    DocumentColorOptions,
    DocumentColorRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    folding_range,
    FoldingRangeProvider,
    FoldingRangeOptions,
    FoldingRangeRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    selection_range,
    SelectionRangeProvider,
    SelectionRangeOptions,
    SelectionRangeRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    inlay_hint,
    InlayHintProvider,
    InlayHintOptions,
    InlayHintRegistrationOptions,
    json!({"resolveProvider":true}),
    registration_id()
);
provider!(
    linked_editing_range,
    LinkedEditingRangeProvider,
    LinkedEditingRangeOptions,
    LinkedEditingRangeRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    declaration,
    DeclarationProvider,
    DeclarationOptions,
    DeclarationRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    inline_value,
    InlineValueProvider,
    InlineValueOptions,
    InlineValueRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    call_hierarchy,
    CallHierarchyProvider,
    CallHierarchyOptions,
    CallHierarchyRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    type_hierarchy,
    TypeHierarchyProvider,
    TypeHierarchyOptions,
    TypeHierarchyRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    type_definition,
    TypeDefinitionProvider,
    TypeDefinitionOptions,
    TypeDefinitionRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    implementation,
    ImplementationProvider,
    ImplementationOptions,
    ImplementationRegistrationOptions,
    options(),
    registration_id()
);
provider!(
    moniker,
    MonikerProvider,
    MonikerOptions,
    MonikerRegistrationOptions,
    options(),
    json!({})
);
provider!(
    diagnostic,
    DiagnosticProvider,
    DiagnosticOptions,
    DiagnosticRegistrationOptions,
    json!({"interFileDependencies":false,"workspaceDiagnostics":true}),
    registration_id()
);
provider!(
    semantic_tokens,
    SemanticTokensProvider,
    SemanticTokensOptions,
    SemanticTokensRegistrationOptions,
    json!({"legend":{"tokenTypes":["function"],"tokenModifiers":[]},"full":true}),
    registration_id()
);

#[test]
fn boolean_and_plain_color_options_keep_their_variants() {
    use lsp::ColorProvider;
    for enabled in [false, true] {
        assert_eq!(
            from_value::<ColorProvider>(json!(enabled)).unwrap(),
            ColorProvider::Bool(enabled)
        );
    }
    for input in [json!({}), json!({"extension":1})] {
        assert!(matches!(
            from_value::<ColorProvider>(input),
            Ok(ColorProvider::DocumentColorOptions(_))
        ));
    }
}

#[test]
fn registration_without_id_is_valid() {
    let input = json!({"documentSelector":null});
    let provider = from_value::<lsp::ColorProvider>(input.clone()).unwrap();
    assert!(matches!(
        provider,
        lsp::ColorProvider::DocumentColorRegistrationOptions(_)
    ));
    assert_eq!(to_value(provider).unwrap(), input);
}

#[test]
fn invalid_registration_cannot_fall_back_to_plain_options() {
    for input in [
        json!({"documentSelector":false}),
        json!({"documentSelector":null, "id":7}),
        json!({"documentSelector":[{"language":"rust"}], "workDoneProgress":"yes"}),
    ] {
        assert!(from_value::<lsp::ColorProvider>(input).is_err());
    }
}
