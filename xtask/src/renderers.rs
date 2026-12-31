use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    sync::LazyLock,
};

use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use regex::{Captures, Regex};

use crate::{
    camel_to_pascal, camel_to_snake,
    derives::{get_enum_derives, get_struct_derives, has_float, is_copyable, is_hashable},
    is_nullable, method_to_pascal, resolve_struct_properties,
    schema::{
        ArrayType, BaseType, BaseTypes, Enumeration, EnumerationEntryValue, EnumerationTypeName,
        MapKeyType, MapKeyTypeObjectName, Notification, OrType, Property, Request, Structure, Type,
        TypeAlias,
    },
};

thread_local! {
    static ENUM_ORS: RefCell<BTreeMap<String, EnumOrMetadata>> = const { RefCell::new(BTreeMap::new()) };
}

#[derive(Debug)]
struct EnumOrMetadata {
    or_type: OrType,
    documentation: Option<TokenStream>,
    deprecated: Option<TokenStream>,
}

fn collapse_null(type_: &mut Type) {
    if let Type::OrType(or_type) = type_ {
        or_type.items.retain(|item| {
            !matches!(
                item,
                Type::BaseType(BaseType {
                    kind: _,
                    name: BaseTypes::Null,
                })
            )
        });

        if or_type.items.len() == 1
            && let Some(item) = or_type.items.pop()
        {
            *type_ = item;
        }
    }
}

fn render_documentation(documentation: Option<String>) -> TokenStream {
    static LINK_RE_1: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{@link +(\w+) ([\w \[\]]+)\}").unwrap());
    static LINK_RE_2: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{@link +(\w+)\.(\w+) ([\w \.`]+)\}").unwrap());
    static LINK_RE_3: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{@link +(\w+)\}").unwrap());
    static LINK_RE_4: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{@link(code)? +(\w+)\.(\w+)\}").unwrap());

    let toks = documentation.into_iter().flat_map(|doc| {
        // Reformat documentation strings.
        let doc = doc.replace('\u{200B}', "");
        let doc = LINK_RE_1.replace_all(&doc, |caps: &Captures| {
            format!("[{}][{}]", &caps[2], &caps[1])
        });
        let doc = LINK_RE_2.replace_all(&doc, |caps: &Captures| {
            format!("[{}][`{}::{}`]", &caps[3], &caps[1], &caps[2])
        });
        let doc = LINK_RE_3.replace_all(&doc, |caps: &Captures| format!("[`{}`]", &caps[1]));
        let doc = LINK_RE_4.replace_all(&doc, |caps: &Captures| {
            format!("[`{}::{}`]", &caps[2], &caps[3])
        });

        let lines = doc.split('\n');
        let mut in_codeblock = false;
        lines
            .map(|line| {
                let line = if line.is_empty() {
                    line.to_string()
                } else if line.starts_with("```") {
                    // Hacky markdown "parsing" to fix doctests
                    if in_codeblock {
                        in_codeblock = false;
                        [" ", line].concat()
                    } else {
                        in_codeblock = true;
                        let suffix = if line == "```" { "text" } else { "" };
                        [" ", line, suffix].concat()
                    }
                } else {
                    [" ", line].concat()
                };
                quote! { #[doc = #line] }
            })
            .collect::<Vec<_>>()
    });

    quote! {
        #(#toks)*
    }
}

fn render_deprecated(note: &str) -> TokenStream {
    quote! { #[deprecated(note = #note)] }
}

pub fn render_with_uri_trait() -> TokenStream {
    quote! {
        /// Provides generic access to a struct's (potentially nested) field of type [`crate::Uri`].
        pub trait WithUri {
            fn uri(&self) -> &Uri;
        }

        impl WithUri for Uri {
            fn uri(&self) -> &Uri {
                self
            }
        }
    }
}

pub fn render_with_uri_impls(structs_map: &HashMap<String, Structure>) -> Vec<TokenStream> {
    crate::with_uri::get_structs_with_uri(structs_map)
        .into_iter()
        .map(|(name, keys)| {
            let name = format_ident!("{name}");
            let keys = keys.into_iter().map(|key| {
                let ident = format_ident!("{key}");
                quote! { .#ident }
            });
            quote! {
                impl WithUri for #name {
                    fn uri(&self) -> &Uri {
                        &self #(#keys)*
                    }
                }
            }
        })
        .collect()
}

// Match the relationship in the metamodel, including providers with no
// boolean arm and registrations with no StaticRegistrationOptions mixin.
fn render_provider(
    name: &str,
    union: &OrType,
    structs: &HashMap<String, Structure>,
    fields: &HashMap<String, TokenStream>,
) -> Option<TokenStream> {
    // The order of the union arms is not a discriminator.
    let references = || {
        union.items.iter().filter_map(|item| match item {
            Type::ReferenceType(r) => structs.get(&r.name),
            _ => None,
        })
    };
    let extends = |ty: &Structure, base: &str| {
        ty.extends
            .iter()
            .any(|t| matches!(t, Type::ReferenceType(r) if r.name == base))
    };
    let registration = references().find(|ty| extends(ty, "TextDocumentRegistrationOptions"))?;
    let plain = references().find(|ty| {
        ty.name != "TextDocumentRegistrationOptions" && extends(registration, &ty.name)
    })?;
    let boolean = union
        .items
        .iter()
        .any(|ty| matches!(ty, Type::BaseType(b) if matches!(b.name, BaseTypes::Boolean)))
        .then(|| quote! { , Bool });
    assert_eq!(
        union.items.len(),
        2 + usize::from(boolean.is_some()),
        "Unsupported provider union in {name}"
    );
    // Fail generation if future protocol changes require new wire fields.
    assert!(registration.properties.is_empty() && registration.extends.len() == 2);
    let id = match registration.mixins.as_slice() {
        [] => None,
        [Type::ReferenceType(r)] if r.name == "StaticRegistrationOptions" => {
            Some(quote! { , static_registration_options })
        }
        _ => panic!("Unexpected registration mixin in {name}"),
    };
    let props = fields
        .get(&plain.name)
        .unwrap_or_else(|| panic!("Unsupported provider fields in {name}"));
    let provider = format_ident!("{name}");
    let base = format_ident!("{}", camel_to_snake(&plain.name));
    let options = format_ident!("{}", plain.name);
    let registration = format_ident!("{}", registration.name);
    Some(quote! {
        crate::provider::provider!(#provider, #options, #registration { #base #id }, { #props } #boolean);
    })
}

pub fn render_enum_ors(
    provider_fields: &HashMap<String, TokenStream>,
    structs_map: &HashMap<String, Structure>,
    enums_map: &HashMap<String, Enumeration>,
    type_aliases_map: &HashMap<String, TypeAlias>,
) -> Vec<TokenStream> {
    let mut toks = Vec::new();

    while let Some((
        name,
        EnumOrMetadata {
            or_type,
            documentation,
            deprecated,
        },
    )) = ENUM_ORS.with_borrow_mut(BTreeMap::pop_first)
    {
        let mut derives = vec!["Serialize", "Deserialize", "PartialEq", "Debug", "Clone"];

        if or_type
            .items
            .iter()
            .all(|item| !has_float(item, structs_map, type_aliases_map))
        {
            derives.push("Eq");
            if or_type
                .items
                .iter()
                .all(|item| is_hashable(item, structs_map, type_aliases_map))
            {
                derives.push("Hash");
            }
        }

        if or_type
            .items
            .iter()
            .all(|item| is_copyable(item, structs_map, enums_map, type_aliases_map))
        {
            derives.push("Copy");
        }

        let provider = render_provider(&name, &or_type, structs_map, provider_fields);
        if provider.is_some() || name == "DocumentFilter" {
            derives.retain(|d| *d != "Deserialize");
        }

        let all_prefixed = or_type.items.iter().all(|item| {
            if let Type::ReferenceType(ref_type) = item {
                ref_type.name.starts_with(&name) && ref_type.name.len() > name.len()
            } else {
                false
            }
        });
        let name_ident = format_ident!("{name}");
        let (members, impls): (Vec<_>, Vec<_>) = or_type
            .items
            .into_iter()
            .map(|item| {
                if all_prefixed && let Type::ReferenceType(ref_type) = item.clone() {
                    let member = ref_type.name.strip_prefix(&name).unwrap();
                    let member_ident = format_ident!("{member}");
                    let type_ = render_type(item, &ref_type.name);
                    (
                        quote! {
                            #member_ident(#type_)
                        },
                        quote! {
                            impl From<#type_> for #name_ident {
                                fn from(v: #type_) -> Self {
                                    Self::#member_ident(v)
                                }
                            }
                        },
                    )
                } else {
                    let mut is_string = false;
                    let name = match item.clone() {
                        Type::ReferenceType(ref_type) => ref_type.name,
                        Type::BaseType(base_type) => match base_type.name {
                            BaseTypes::Integer | BaseTypes::Uinteger => String::from("Int"),
                            BaseTypes::Boolean => String::from("Bool"),
                            BaseTypes::DocumentUri | BaseTypes::Uri => String::from("Uri"),
                            BaseTypes::String => {
                                is_string = true;
                                String::from("String")
                            }
                            BaseTypes::Null => {
                                return (
                                    quote! {
                                        Null
                                    },
                                    quote! {
                                        impl From<()> for #name_ident {
                                            fn from((): ()) -> Self {
                                                Self::Null
                                            }
                                        }
                                    },
                                );
                            }
                            a => unimplemented!("{a:?}"),
                        },
                        Type::TupleType(_) => String::from("Tuple"),
                        Type::StructureLiteralType(_) => String::from("Object"),
                        Type::ArrayType(array_type) => {
                            let inner_name = match array_type.element {
                                Type::ReferenceType(ref_type) => ref_type.name,
                                Type::BaseType(base_type) => match base_type.name {
                                    BaseTypes::Integer | BaseTypes::Uinteger => String::from("Int"),
                                    BaseTypes::Boolean => String::from("Bool"),
                                    BaseTypes::DocumentUri | BaseTypes::Uri => String::from("Uri"),
                                    BaseTypes::String => String::from("String"),
                                    BaseTypes::Null => String::from("Null"),
                                    a => unimplemented!("{a:?}"),
                                },
                                Type::TupleType(_) => String::from("Tuple"),
                                Type::StructureLiteralType(_) => String::from("Object"),
                                a => unimplemented!("{a:?}"),
                            };
                            format!("{inner_name}List")
                        }
                        a => unimplemented!("{a:?}"),
                    };
                    let type_ = render_type(item, &name);
                    let member_ident = format_ident!("{}", name);
                    let more_impls = if is_string {
                        Some(quote! {
                            impl From<&str> for #name_ident {
                                fn from(v: &str) -> Self {
                                    Self::#member_ident(v.into())
                                }
                            }
                            impl From<char> for #name_ident {
                                fn from(v: char) -> Self {
                                    Self::#member_ident(v.into())
                                }
                            }
                            impl From<Box<str>> for #name_ident {
                                fn from(v: Box<str>) -> Self {
                                    Self::#member_ident(v.into())
                                }
                            }
                            impl From<Cow<'_, str>> for #name_ident {
                                fn from(v: Cow<'_, str>) -> Self {
                                    Self::#member_ident(v.into())
                                }
                            }
                        })
                    } else {
                        None
                    };
                    (
                        quote! {
                            #member_ident(#type_)
                        },
                        quote! {
                            impl From<#type_> for #name_ident {
                                fn from(v: #type_) -> Self {
                                    Self::#member_ident(v)
                                }
                            }

                            #more_impls
                        },
                    )
                }
            })
            .unzip();
        let derives = derives.iter().map(|d| format_ident!("{d}"));
        toks.push(quote! {
            #documentation
            #deprecated
            #[derive(#(#derives),*)]
            #[serde(untagged)]
            pub enum #name_ident {
                #(#members),*
            }

            #provider
            #(#impls)*
        });
    }
    toks
}

pub fn render_request(request: Request) -> TokenStream {
    let Some(name) = request.type_name else {
        panic!("Unnamed request: {request:?}");
    };
    let documentation = render_documentation(request.documentation);
    let name_ident = format_ident!("{name}");
    let method = format_ident!("{}", method_to_pascal(&request.method));
    let message_direction =
        format_ident!("{}", camel_to_pascal(request.message_direction.to_string()));
    let params = if let Some(params) = request.params {
        assert_eq!(params.subtype_1, None);
        let mut params = params.subtype_0.expect("No request params found");
        let is_nullable = is_nullable(&params);
        if is_nullable {
            collapse_null(&mut params);
        }
        let mut type_ = render_type(params, &(name.clone() + "Params"));
        if is_nullable {
            type_ = quote! { Option<#type_> };
        }
        type_
    } else {
        quote! { () }
    };
    let mut result = request.result;
    let is_result_nullable = is_nullable(&result);
    if is_result_nullable {
        collapse_null(&mut result);
    }
    let resp_name = name
        .strip_suffix("Request")
        .expect("Request name should end in \"Request\"")
        .to_owned()
        + "Response";
    let mut result = render_type(result, &resp_name);
    if is_result_nullable {
        result = quote! { Option<#result> };
    }
    let deprecated = request.deprecated.as_deref().map(render_deprecated);
    let partial_impl = request.partial_result.map(|mut type_| {
        let is_nullable = is_nullable(&type_);
        if is_nullable {
            collapse_null(&mut type_);
        }
        let partial_resp_name = name
            .strip_suffix("Request")
            .expect("Request name should end in \"Request\"")
            .to_owned()
            + "PartialResponse";
        let mut partial_result = render_type(type_, &partial_resp_name);
        if is_nullable {
            partial_result = quote! { Option<#partial_result> };
        }
        quote! {
            impl RequestWithPartialResults for #name_ident {
                type PartialResult = #partial_result;
            }
        }
    });
    quote! {
        #documentation
        #deprecated
        #[derive(Debug)]
        pub enum #name_ident {}

        impl Request for #name_ident {
            const METHOD: LspRequestMethod<'static> = LspRequestMethod::#method;
            const MESSAGE_DIRECTION: MessageDirection = MessageDirection::#message_direction;

            type Params = #params;
            type Result = #result;
        }

        #partial_impl
    }
}

pub fn render_notification(notification: Notification) -> TokenStream {
    let Some(name) = notification.type_name else {
        panic!("Unnamed request: {notification:?}");
    };
    let documentation = render_documentation(notification.documentation);
    let deprecated = notification.deprecated.as_deref().map(render_deprecated);
    let name_ident = format_ident!("{name}");
    let method = format_ident!("{}", method_to_pascal(&notification.method));
    let message_direction = format_ident!(
        "{}",
        camel_to_pascal(notification.message_direction.to_string())
    );
    let params = if let Some(params) = notification.params {
        assert_eq!(params.subtype_1, None);
        let mut param = params.subtype_0.expect("No request params found");
        let is_nullable = is_nullable(&param);
        if is_nullable {
            collapse_null(&mut param);
        }
        let mut type_ = render_type(param, &(name + "Params"));
        if is_nullable {
            type_ = quote! { Option<#type_> };
        }
        type_
    } else {
        quote! { () }
    };
    quote! {
        #documentation
        #deprecated
        #[derive(Debug)]
        pub enum #name_ident {}

        impl Notification for #name_ident {
            const METHOD: LspNotificationMethod<'static> = LspNotificationMethod::#method;
            const MESSAGE_DIRECTION: MessageDirection = MessageDirection::#message_direction;

            type Params = #params;
        }
    }
}

pub fn render_request_methods(requests: &[Request], notis: &[Notification]) -> TokenStream {
    fn render(ident: &str, methods: &[&str]) -> TokenStream {
        let ident = format_ident!("{ident}");
        let enum_members = methods
            .iter()
            .map(|method| format_ident!("{}", method_to_pascal(method)));
        let member_to_str = methods.iter().map(|method| {
            let ident = format_ident!("{}", method_to_pascal(method));
            quote! {
                Self::#ident => #method,
            }
        });
        let str_to_member = methods.iter().map(|method| {
            let ident = format_ident!("{}", method_to_pascal(method));
            quote! {
                #method => Self::#ident,
            }
        });
        let new_doc = format!(
            " Creates a new [{ident}]. The created variant will **always** be [{ident}::Custom]."
        );
        let from_str_doc = [
            format!(" Creates a new [{ident}] from a `&str`. The created variant will be"),
            format!(" [{ident}::Custom] **if and only if** the `&str` does not match an"),
            format!(" existing [{ident}]."),
        ]
        .map(|doc| quote! { #[doc = #doc] });
        quote! {
            #[derive(PartialEq, Eq, Hash, Debug, Clone, Copy, Serialize, Deserialize)]
            #[serde(into = "String", from = "&'a str")]
            pub enum #ident<'a> {
                #(#enum_members,)*
                Custom(&'a str),
            }

            impl<'a> #ident<'a> {
                #[must_use]
                pub const fn as_str(&self) -> &'a str {
                    match self {
                        #(#member_to_str)*
                        Self::Custom(custom) => custom,
                    }
                }

                #[doc = #new_doc]
                #[must_use]
                pub const fn new(value: &'a str) -> Self {
                    Self::Custom(value)
                }
            }

            impl<'a> From<&'a str> for #ident<'a> {
                #(#from_str_doc)*
                fn from(value: &'a str) -> Self {
                    match value {
                        #(#str_to_member)*
                        _ => Self::Custom(value),
                    }
                }
            }

            impl<'a> From<#ident<'a>> for String {
                fn from(value: #ident<'a>) -> Self {
                    value.as_str().to_owned()
                }
            }

            impl fmt::Display for #ident<'_> {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    let s = self.as_str();
                    write!(f, "{s}")
                }
            }
        }
    }

    let requests = render(
        "LspRequestMethod",
        &requests
            .iter()
            .map(|req| req.method.as_str())
            .collect::<Vec<_>>(),
    );

    let notis = render(
        "LspNotificationMethod",
        &notis
            .iter()
            .map(|noti| noti.method.as_str())
            .collect::<Vec<_>>(),
    );

    quote! {
        #requests
        #notis
    }
}

pub fn render_type_alias(type_alias: TypeAlias) -> Option<TokenStream> {
    let documentation = render_documentation(type_alias.documentation);
    let deprecated = type_alias.deprecated.as_deref().map(render_deprecated);
    let name = format_ident!("{}", type_alias.name);

    match type_alias.name.as_str() {
        "LSPObject" => {
            return Some(quote! {
                #documentation
                #deprecated
                pub type LspObject = serde_json::Map<String, LspAny>;
            });
        }
        "LSPAny" => {
            return Some(quote! {
                #documentation
                #deprecated
                pub type LspAny = serde_json::Value;
            });
        }
        "LSPArray" => {
            return Some(quote! {
                #documentation
                #deprecated
                pub type LspArray = Vec<LspAny>;
            });
        }
        _ => {}
    }

    let type_ = render_type(type_alias.type_, &type_alias.name);

    ENUM_ORS.with_borrow_mut(|enum_or_types| {
        if let Some(enum_or) = enum_or_types.get_mut(&type_alias.name) {
            enum_or.documentation = Some(documentation);
            enum_or.deprecated = deprecated;
            None
        } else {
            let deprecated = type_alias.deprecated.as_deref().map(render_deprecated);
            Some(quote! {
                #documentation
                #deprecated
                pub type #name = #type_;
            })
        }
    })
}

pub fn render_enumeration(enumeration: Enumeration) -> TokenStream {
    let derives = get_enum_derives(&enumeration)
        .into_iter()
        .map(|derive| format_ident!("{derive}"));
    let documentation = render_documentation(enumeration.documentation);

    let name = if enumeration.name == "LSPErrorCodes" {
        String::from("LspErrorCodes")
    } else {
        enumeration.name
    };
    let name_ident = format_ident!("{}", name);

    let is_str_enum = matches!(enumeration.type_.name, EnumerationTypeName::String);

    let mut sers = Vec::with_capacity(enumeration.values.len() + 1);
    let mut desers = Vec::with_capacity(enumeration.values.len() + 1);
    let mut as_str_arms = if is_str_enum {
        Vec::with_capacity(enumeration.values.len() + 1)
    } else {
        Vec::new()
    };

    let value_type = match enumeration.type_.name {
        EnumerationTypeName::Uinteger => quote! { u32 },
        EnumerationTypeName::Integer => quote! { i32 },
        EnumerationTypeName::String => quote! { String },
    };

    let value_type_str = value_type.to_string();
    let deprecated = enumeration.deprecated.as_deref().map(render_deprecated);
    let attributes = quote! {
        #[derive(#(#derives),*)]
        #deprecated
        #[serde(into = #value_type_str, from = #value_type_str)]
    };

    let mut values: Vec<TokenStream> = enumeration
        .values
        .into_iter()
        .map(|item| {
            let documentation = render_documentation(item.documentation);
            let deprecated = item.deprecated.as_deref().map(render_deprecated);
            let ident = format_ident!("{}", camel_to_pascal(item.name));
            let value = match item.value {
                EnumerationEntryValue::Number(value) => {
                    if matches!(enumeration.type_.name, EnumerationTypeName::Uinteger) {
                        let value = value as u32;
                        quote! { #value }
                    } else {
                        let value = value as i32;
                        quote! { #value }
                    }
                }
                EnumerationEntryValue::String(string) => quote! { #string },
            };
            desers.push(quote! { #value => Self::#ident, });
            let full_name = quote! { #name_ident::#ident };
            if is_str_enum {
                sers.push(quote! { #full_name => #value.to_string(), });
                as_str_arms.push(quote! { Self::#ident => #value, });
            } else {
                sers.push(quote! { #full_name => #value, });
            }
            quote! {
                #documentation
                #deprecated
                #ident,
            }
        })
        .collect();
    let deser_catchall = {
        // allow for constructing string enums in `const` contexts
        let (custom_type, custom_ser, custom_deser) = if is_str_enum {
            (
                quote! { Cow<'static, str> },
                quote! { #name_ident::Custom(any) => any.into_owned(), },
                quote! { _ => Self::Custom(Cow::Owned(v)), },
            )
        } else {
            (
                quote! { #value_type },
                quote! { #name_ident::Custom(any) => any, },
                quote! { _ => Self::Custom(v), },
            )
        };
        if is_str_enum {
            as_str_arms.push(quote! { Self::Custom(any) => any, });
        }
        values.push(quote! {
            /// A custom value.
            #[serde(untagged)]
            Custom(#custom_type)
        });
        sers.push(custom_ser);
        custom_deser
    };

    let enum_tokens = quote! {
        #documentation
        #attributes
        pub enum #name_ident {
            #(#values)*
        }
    };

    let (deser_trait, deser_method, return_type) = (
        format_ident!("From"),
        format_ident!("from"),
        quote! { Self },
    );
    let as_str = if is_str_enum {
        Some(quote! { .as_str() })
    } else {
        None
    };
    let display = if is_str_enum {
        let s = quote! { self.clone() };
        Some(quote! {
            impl fmt::Display for #name_ident {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    let s: String = #s.into();
                    write!(f, "{s}")
                }
            }
        })
    } else {
        None
    };
    let from_static_str = if is_str_enum {
        let constructor_doc = format!(" Create a custom `{name}` from a string literal.");
        Some(quote! {
            impl #name_ident {
                #[doc = #constructor_doc]
                #[must_use]
                pub const fn new(s: &'static str) -> Self {
                    Self::Custom(Cow::Borrowed(s))
                }
            }

            impl From<&'static str> for #name_ident {
                fn from(s: &'static str) -> Self {
                    match s {
                        #(#desers)*
                        _ => Self::Custom(Cow::Borrowed(s)),
                    }
                }
            }
        })
    } else {
        None
    };
    let as_str_impl = if is_str_enum {
        Some(quote! {
            impl #name_ident {
                #[must_use]
                pub fn as_str(&self) -> &str {
                    match self {
                        #(#as_str_arms)*
                    }
                }
            }
        })
    } else {
        None
    };
    let traits = quote! {
        impl From<#name_ident> for #value_type {
            fn from(e: #name_ident) -> Self {
                match e {
                    #(#sers)*
                }
            }
        }

        impl #deser_trait<#value_type> for #name_ident {
            fn #deser_method(v: #value_type) -> #return_type {
                match v #as_str {
                    #(#desers)*
                    #deser_catchall
                }
            }
        }

        #from_static_str

        #display
    };

    quote! {
        #enum_tokens
        #traits
        #as_str_impl
    }
}

/// Some properties should be handled specially, since further typing conveniences can be created
/// beyond what the Metamodel provides.
fn get_special_property(
    structure_name: &str,
    property: &Property,
    props_simplified: &mut Vec<(TokenStream, TokenStream)>,
) -> Option<TokenStream> {
    let property_name = property.name.as_str();
    match (structure_name, property_name) {
        ("SemanticTokens" | "SemanticTokensPartialResult", "data") => {
            assert_ne!(property.optional, Some(true));
            assert_eq!(
                property.type_,
                Type::ArrayType(
                    ArrayType {
                        kind: "array".into(),
                        element: Type::BaseType(BaseType {
                            kind: "base".into(),
                            name: BaseTypes::Uinteger
                        })
                    }
                    .into()
                )
            );
            let documentation = render_documentation(property.documentation.clone());
            let deprecated = property.deprecated.as_deref().map(render_deprecated);
            props_simplified.push((quote! { data }, quote! { Vec<SemanticToken> }));
            Some(quote! {
                #documentation
                #deprecated
                #[serde(
                    deserialize_with = "SemanticToken::deserialize_tokens",
                    serialize_with = "SemanticToken::serialize_tokens"
                )]
                pub data: Vec<SemanticToken>,
            })
        }
        _ => None,
    }
}

pub fn render_structure(
    provider_fields: &mut HashMap<String, TokenStream>,
    structure: Structure,
    structs_map: &HashMap<String, Structure>,
    enums_map: &HashMap<String, Enumeration>,
    type_aliases_map: &HashMap<String, TypeAlias>,
) -> Option<TokenStream> {
    // We inline these structs; consider them private and do not generate.
    if structure.name.starts_with('_') {
        return None;
    }

    let derives = get_struct_derives(&structure, structs_map, enums_map, type_aliases_map)
        .into_iter()
        .map(|derive| format_ident!("{derive}"));
    let deprecated = structure.deprecated.as_deref().map(render_deprecated);
    let mut attributes = quote! {
        #[derive(#(#derives),*)]
        #[serde(rename_all = "camelCase")]
        #deprecated
    };
    let name = format_ident!("{}", structure.name);
    let documentation = render_documentation(structure.documentation);
    let has_kind = structure
        .properties
        .iter()
        .any(|property| property.name == "kind");
    let (structure_props, mixin_props) = resolve_struct_properties(
        structure.properties,
        structure.extends,
        structure.mixins,
        structs_map,
    );

    // A simplified representation of the struct props; a tuple of TokenStreams (name, type).
    let mut props_simplified = Vec::with_capacity(structure_props.len());

    let mut string_lit_prop = None;
    let mut properties: Vec<_> = structure_props
        .clone()
        .into_iter()
        .filter_map(|property| {
            if let Some(special_prop) =
                get_special_property(&structure.name, &property, &mut props_simplified)
            {
                return Some(special_prop);
            }

            if matches!(property.type_, Type::StringLiteralType(_)) {
                string_lit_prop = Some(property);
                return None;
            }
            let deprecated = property.deprecated.as_deref().map(render_deprecated);
            let documentation = render_documentation(property.documentation);

            let (name, mut serde_attributes) = if property.name == "type" {
                assert!(
                    !has_kind,
                    "Structure {} already has `kind` property",
                    structure.name
                );
                (format_ident!("kind"), quote! { #[serde(rename = "type")] })
            } else {
                (
                    format_ident!("{}", camel_to_snake(&property.name)),
                    quote! {},
                )
            };

            let is_nullable = is_nullable(&property.type_);

            let box_type = if let Type::ReferenceType(ref_type) = &property.type_
                && ref_type.name == structure.name
            {
                true
            } else if let Type::OrType(or_type) = &property.type_ {
                or_type.items.iter().any(|item| {
                    if let Type::ReferenceType(ref_type) = item
                        && ref_type.name == structure.name
                    {
                        true
                    } else {
                        false
                    }
                })
            } else {
                false
            };

            let mut or_name = camel_to_pascal(property.name);
            if structs_map.contains_key(&or_name)
                || enums_map.contains_key(&or_name)
                || type_aliases_map.contains_key(&or_name)
            {
                or_name = format!("{}{}", structure.name, or_name);
            } else if let Type::OrType(or_type) = &property.type_
                && ENUM_ORS.with_borrow(|enum_ors| {
                    enum_ors
                        .get(&or_name)
                        .is_some_and(|enum_or| enum_or.or_type != *or_type)
                })
            {
                or_name = format!("{}{}", structure.name, or_name);
            }

            let is_optional = property.optional == Some(true);

            let mut type_ = property.type_;

            if is_nullable && !is_optional {
                collapse_null(&mut type_);
            }

            let mut type_ = render_type(type_, &or_name);

            if box_type {
                type_ = quote! { Box<#type_> };
            }

            if is_optional {
                if is_nullable {
                    serde_attributes = quote! {
                        #serde_attributes
                        #[serde(default, deserialize_with = "deserialize_some")]
                    };
                }
                serde_attributes = quote! {
                    #serde_attributes
                    #[serde(skip_serializing_if = "Option::is_none")]
                };
                type_ = quote! { Option<#type_> }
            } else if is_nullable {
                type_ = quote! { Option<#type_> }
            }

            props_simplified.push((name.to_token_stream(), type_.clone()));

            Some(quote! {
                #documentation
                #deprecated
                #serde_attributes
                pub #name: #type_,
            })
        })
        .collect();

    // Reuse the field types resolved above (including union names). The
    // provider visitor reads workDoneProgress directly instead of flattening.
    if matches!(mixin_props.as_slice(), [prop] if prop.name == "WorkDoneProgressOptions") {
        let fields = props_simplified
            .iter()
            .map(|(field, ty)| quote! { #field: #ty, });
        provider_fields.insert(structure.name.clone(), quote! { #(#fields)* });
    }

    properties.extend(mixin_props.clone().into_iter().map(|prop| {
        let name = format_ident!("{}", camel_to_snake(&prop.name));
        let type_ = render_type(prop.type_, &camel_to_pascal(prop.name));
        props_simplified.push((name.to_token_stream(), type_.clone()));
        quote! {
            #[serde(flatten)]
            pub #name: #type_,
        }
    }));

    // TODO: Remove special case logic until LSP fixes
    // https://github.com/microsoft/language-server-protocol/issues/2148
    if structure.name == "MessageActionItem" {
        let arbitrary_properties = quote! {
            /// Additional attributes that the client preserves and
            /// sends back to the server. This depends on the client
            /// capability window.messageActionItem.additionalPropertiesSupport.
            #[serde(flatten)]
            pub properties: HashMap<String, MessageActionItemProperty>,
        };
        properties.push(arbitrary_properties);
        props_simplified.push((
            quote! { properties },
            quote! { HashMap<String, MessageActionItemProperty> },
        ));
    }

    let shadow = if let Some(strlit_prop) = string_lit_prop {
        let shadow_name = format!("Shadow{name}");
        let ident = format_ident!("{shadow_name}");
        let prop_name = format_ident!("{}", camel_to_snake(&strlit_prop.name));
        let Type::StringLiteralType(lit_type) = strlit_prop.type_ else {
            unreachable!()
        };
        let prop_value = lit_type.value;
        let err = format!("Invalid value for prop {}: {{}}", strlit_prop.name);
        let (try_from_props, from_props): (Vec<TokenStream>, Vec<TokenStream>) = structure_props
            .iter()
            .chain(&mixin_props)
            .filter_map(|prop| {
                if matches!(prop.type_, Type::StringLiteralType(_)) {
                    return None;
                }
                let orig_name = format_ident!("{}", camel_to_snake(&prop.name));
                Some((
                    quote! {
                        #orig_name: shadow.#orig_name,
                    },
                    quote! {
                        #orig_name: original.#orig_name,
                    },
                ))
            })
            .unzip();
        let shadow = quote! {
            #attributes
            struct #ident {
                #(#properties)*
                pub #prop_name: String,
            }

            impl TryFrom<#ident> for #name {
                type Error = String;
                fn try_from(shadow: #ident) -> Result<Self, Self::Error> {
                    if shadow.#prop_name != #prop_value {
                        return Err(format!(#err, shadow.#prop_name));
                    }
                    Ok(Self { #(#try_from_props)* })
                }
            }

            impl From<#name> for #ident {
                fn from(original: #name) -> Self {
                    Self {
                        #(#from_props)*
                        #prop_name: #prop_value.to_string(),
                    }
                }
            }
        };

        attributes = quote! {
            #attributes
            #[serde(try_from = #shadow_name, into = #shadow_name)]
        };

        Some(shadow)
    } else {
        None
    };

    let constructor = {
        let params = props_simplified
            .iter()
            .map(|(name, type_)| quote! { #name: #type_, });
        let names = props_simplified.iter().map(|p| p.0.clone());
        quote! {
            impl #name {
                #[must_use]
                pub const fn new(#(#params)*) -> Self {
                    Self {
                        #(#names),*
                    }
                }
            }
        }
    };

    Some(quote! {
        #documentation
        #attributes
        pub struct #name {
            #(#properties)*
        }
        #shadow
        #constructor
    })
}

pub fn render_request_macro(requests: &[Request]) -> TokenStream {
    let reqs = requests.iter().map(|req| {
        let method = &req.method;
        let type_ = format_ident!(
            "{}",
            req.type_name
                .as_ref()
                .expect("Request should have type name")
        );
        quote! {
            (#method) => {
                $crate::#type_
            };
        }
    });
    quote! {
        /// Get the [`Request`] type for a request method.
        ///
        /// Example:
        ///
        /// ```
        /// use gen_lsp_types::{Request, lsp_request};
        /// let params: <lsp_request!("textDocument/formatting") as Request>::Params;
        /// ```
        #[macro_export]
        macro_rules! lsp_request {
            #(#reqs)*
        }
    }
}

pub fn render_notification_macro(requests: &[Notification]) -> TokenStream {
    let notis = requests.iter().map(|noti| {
        let method = &noti.method;
        let type_ = format_ident!(
            "{}",
            noti.type_name
                .as_ref()
                .expect("Notification should have type name")
        );
        quote! {
            (#method) => {
                $crate::#type_
            };
        }
    });
    quote! {
        /// Get the [`Notification`] type for a notification method.
        ///
        /// Example:
        ///
        /// ```
        /// use gen_lsp_types::{Notification, lsp_notification};
        /// let params: <lsp_notification!("textDocument/didChange") as Notification>::Params;
        /// ```
        #[macro_export]
        macro_rules! lsp_notification {
            #(#notis)*
        }
    }
}

/// Render an LSP type.
///
/// Parameters:
///
/// * `type` - The type to be rendered.
/// * `or_name` - The type name to give to an "or" type found within this type.
fn render_type(type_: Type, or_name: &str) -> TokenStream {
    match type_ {
        Type::ReferenceType(ref_type) => {
            match ref_type.name.as_str() {
                "LSPAny" => return quote! { LspAny },
                "LSPObject" => return quote! { LspObject },
                "LSPArray" => return quote! { LspArray },
                _ => {}
            }
            let ident = format_ident!("{}", ref_type.name);
            quote! { #ident }
        }
        Type::ArrayType(array_type) => {
            let or_name = or_name.strip_suffix('s').unwrap_or(or_name);
            let element_type = render_type(array_type.element, or_name);
            quote! { Vec<#element_type> }
        }
        Type::BaseType(base_type) => match base_type.name {
            BaseTypes::Uinteger => quote! { u32 },
            BaseTypes::Integer => quote! { i32 },
            BaseTypes::String | BaseTypes::RegExp => quote! { String },
            BaseTypes::Uri | BaseTypes::DocumentUri => quote! { Uri },
            BaseTypes::Boolean => quote! { bool },
            BaseTypes::Decimal => quote! { f32 },
            BaseTypes::Null => quote! { () },
        },
        Type::TupleType(tuple_type) => {
            let tuple_items = tuple_type
                .items
                .into_iter()
                .map(|item| render_type(item, or_name));
            quote! { (#( #tuple_items ),*) }
        }
        Type::MapType(map_type) => {
            let map_key_type = map_type.key;
            let key_type = match map_key_type {
                MapKeyType::ReferenceType(ref_type) => Type::ReferenceType(ref_type),
                MapKeyType::Object { kind, name } => {
                    let name = match name {
                        MapKeyTypeObjectName::Integer => BaseTypes::Integer,
                        MapKeyTypeObjectName::String => BaseTypes::String,
                        MapKeyTypeObjectName::Uri => BaseTypes::Uri,
                        MapKeyTypeObjectName::DocumentUri => BaseTypes::DocumentUri,
                    };
                    Type::BaseType(BaseType { kind, name })
                }
            };
            let key = render_type(key_type, or_name);
            let or_name = or_name.strip_suffix('s').unwrap_or(or_name);
            let value = render_type(*map_type.value, or_name);
            quote! { HashMap<#key, #value> }
        }
        Type::StringLiteralType(e) => {
            panic!("String literal types should be handled specially: {e:?}");
        }
        Type::OrType(or_type) => {
            let ident = format_ident!("{or_name}");
            ENUM_ORS.with_borrow_mut(|enum_ors| {
                if let Some(enum_or_type) = enum_ors.get(or_name)
                    && or_type != enum_or_type.or_type
                {
                    panic!("Definition conflict for {or_name}:\n\n{enum_or_type:?}\n\n{or_type:?}");
                }
                enum_ors.insert(
                    or_name.to_string(),
                    EnumOrMetadata {
                        or_type,
                        // Metadata will be set elsewhere, as needed.
                        documentation: None,
                        deprecated: None,
                    },
                );
            });
            quote! { #ident }
        }
        Type::StructureLiteralType(struct_lit) => {
            assert!(
                struct_lit.value.properties.is_empty(),
                "Currently only empty struct literals are supported."
            );
            quote! { LspObject }
        }
        t => panic!("Unsupported type: {t:?}"),
    }
}

#[cfg(test)]
mod provider_tests {
    use super::{HashMap, OrType, Structure, render_provider};
    use quote::quote;
    use serde_json::{from_value, json};

    fn render(items: &serde_json::Value) -> String {
        let union: OrType = from_value(json!({"kind":"or", "items":items})).unwrap();
        let opts: Structure = from_value(json!({"name":"Options","properties":[]})).unwrap();
        let reg: Structure = from_value(json!({
            "name":"Registration","properties":[],
            "extends":[{"kind":"reference","name":"TextDocumentRegistrationOptions"},
                       {"kind":"reference","name":"Options"}]
        }))
        .unwrap();
        let structs = HashMap::from([(opts.name.clone(), opts), (reg.name.clone(), reg)]);
        let fields = HashMap::from([("Options".to_owned(), quote! {})]);
        render_provider("Example", &union, &structs, &fields)
            .unwrap()
            .to_string()
    }

    #[test]
    fn provider_detection_ignores_union_order() {
        let a = json!({"kind":"reference","name":"Options"});
        let b = json!({"kind":"reference","name":"Registration"});
        let flag = json!({"kind":"base","name":"boolean"});
        assert_eq!(render(&json!([a, b])), render(&json!([b, a])));
        assert_eq!(render(&json!([flag, a, b])), render(&json!([b, a, flag])));
    }

    #[test]
    #[should_panic(expected = "Unsupported provider union in Example")]
    fn new_provider_arms_require_review() {
        render(&json!([
            {"kind":"reference","name":"Options"},
            {"kind":"reference","name":"Registration"},
            {"kind":"base","name":"string"}
        ]));
    }
}
