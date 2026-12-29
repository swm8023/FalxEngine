//! Generate the stable, type-erased field metadata used by the authoring registry.
use proc_macro::TokenStream;
use quote::quote;
use syn::{
    Attribute, Data, DeriveInput, Expr, Fields, Lit, LitInt, LitStr, Meta, parse_macro_input,
};

#[proc_macro_derive(FalxComponent, attributes(falx))]
pub fn derive(input: TokenStream) -> TokenStream {
    expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn extract_doc_comment(attrs: &[Attribute]) -> String {
    let mut lines = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("doc") {
            continue;
        }
        if let Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(expr_lit) = &nv.value
            && let Lit::Str(s) = &expr_lit.lit
        {
            let trimmed = s.value().trim().to_owned();
            if !trimmed.is_empty() {
                lines.push(trimmed);
            }
        }
    }
    lines.join(" ")
}

fn parse_csv_list(raw: &str, max_items: Option<usize>) -> Result<Vec<String>, &'static str> {
    let mut out = Vec::new();
    for item in raw.split(',').map(str::trim) {
        if item.is_empty() || out.iter().any(|existing| existing == item) {
            return Err("empty or duplicate item");
        }
        out.push(item.to_owned());
    }
    if let Some(limit) = max_items
        && out.len() > limit
    {
        return Err("exceeds 32 flag bits");
    }
    Ok(out)
}

fn expand(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let mut component = None;
    let mut key = None;
    let mut version = 1u32;
    let mut addable = false;
    let mut persistent = true;
    let mut column = None;
    let mut fixed_column = false;
    let mut column_check = None;
    let columns = quote!(falx_runtime::fileloader::world_format::columns);
    let adapter = quote!(falx_runtime::fileloader::world_format::column_install::ColumnAdapter);
    let mut comp_label: Option<LitStr> = None;
    let mut comp_category: Option<LitStr> = None;
    let mut comp_icon: Option<LitStr> = None;
    let mut comp_description: Option<LitStr> = None;
    let mut comp_order: i32 = 100;

    for attr in input.attrs.iter().filter(|a| a.path().is_ident("falx")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("key") {
                key = Some(m.value()?.parse::<LitStr>()?)
            } else if m.path.is_ident("component") {
                component = Some(m.value()?.parse::<syn::Path>()?)
            } else if m.path.is_ident("version") {
                version = m.value()?.parse::<LitInt>()?.base10_parse()?
            } else if m.path.is_ident("addable") {
                addable = true
            } else if m.path.is_ident("transient") {
                persistent = false
            } else if m.path.is_ident("column") || m.path.is_ident("column_with") {
                if column.is_some() {
                    return Err(m.error("duplicate column declaration"));
                }
                column = Some(if m.path.is_ident("column_with") {
                    let expr = m.value()?.parse::<Expr>()?;
                    quote!(const COLUMN_ADAPTER: Option<#adapter> = Some(#expr);)
                } else if m.input.peek(syn::Token![=]) {
                    let schema = m.value()?.parse::<Expr>()?;
                    quote!(const COLUMN: Option<#columns::ColumnSchema> = Some(#schema);)
                } else {
                    if m.input.peek(syn::token::Paren) {
                        m.parse_nested_meta(|arg| {
                            if !arg.path.is_ident("check") || column_check.is_some() {
                                return Err(arg.error("expected check = predicate"));
                            }
                            column_check = Some(arg.value()?.parse::<syn::Path>()?);
                            Ok(())
                        })?;
                    }
                    fixed_column = true;
                    quote!(const COLUMN_ADAPTER: Option<#adapter> = Some(#adapter::fixed::<#name>());)
                });
            } else if m.path.is_ident("label") {
                comp_label = Some(m.value()?.parse::<LitStr>()?);
            } else if m.path.is_ident("category") {
                comp_category = Some(m.value()?.parse::<LitStr>()?);
            } else if m.path.is_ident("icon") {
                comp_icon = Some(m.value()?.parse::<LitStr>()?);
            } else if m.path.is_ident("description") {
                comp_description = Some(m.value()?.parse::<LitStr>()?);
            } else if m.path.is_ident("order") {
                comp_order = m.value()?.parse::<LitInt>()?.base10_parse()?;
            } else {
                return Err(m.error(
                    "expected key, component, version, transient, column, column_with, addable, label, category, icon, description or order",
                ));
            }
            Ok(())
        })?;
    }

    let key = key.ok_or_else(|| syn::Error::new_spanned(name, "missing stable falx key"))?;
    if key.value().is_empty() || version == 0 {
        return Err(syn::Error::new_spanned(name, "invalid key or version"));
    }
    if column.is_some() && !persistent {
        return Err(syn::Error::new_spanned(
            name,
            "transient component cannot have a column",
        ));
    }

    let struct_doc = extract_doc_comment(&input.attrs);
    let meta_label = comp_label.map_or_else(|| quote!(""), |s| quote!(#s));
    let meta_category = comp_category.map_or_else(|| quote!(""), |s| quote!(#s));
    let meta_icon = comp_icon.map_or_else(|| quote!(""), |s| quote!(#s));
    let meta_description = match comp_description {
        Some(s) => quote!(#s),
        None => quote!(#struct_doc),
    };

    let Data::Struct(s) = &input.data else {
        return Err(syn::Error::new_spanned(name, "expected struct"));
    };
    let Fields::Named(fields) = &s.fields else {
        return Err(syn::Error::new_spanned(name, "expected named fields"));
    };

    let mut descriptions = Vec::new();
    let mut hints = Vec::new();
    let mut transient = Vec::new();
    let mut stored = Vec::new();
    let mut defaults = Vec::new();

    for f in &fields.named {
        let field = f.ident.as_ref().unwrap();
        let ty = &f.ty;
        let mut kind = quote!(stringify!(#ty));
        let mut skip = false;
        let mut label: Option<LitStr> = None;
        let mut group: Option<LitStr> = None;
        let mut group_order: Option<Expr> = None;
        let mut order: Option<Expr> = None;
        let mut tooltip: Option<LitStr> = None;
        let mut widget: Option<LitStr> = None;
        let mut min: Option<Expr> = None;
        let mut max: Option<Expr> = None;
        let mut step: Option<Expr> = None;
        let mut speed: Option<Expr> = None;
        let mut logarithmic = false;
        let mut unit: Option<LitStr> = None;
        let mut color = false;
        let mut hdr = false;
        let mut choices = Vec::new();
        let mut flags = Vec::new();
        let mut read_only = false;
        let mut hidden = false;
        let mut visible_if: Option<LitStr> = None;
        let mut nullable = false;

        for attr in f.attrs.iter().filter(|a| a.path().is_ident("falx")) {
            attr.parse_nested_meta(|m| {
                if m.path.is_ident("transient") {
                    skip = true;
                } else if m.path.is_ident("kind") {
                    let hint = m.value()?.parse::<LitStr>()?;
                    kind = quote!(#hint);
                } else if m.path.is_ident("label") {
                    label = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("group") {
                    group = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("group_order") {
                    group_order = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("order") {
                    order = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("tooltip") || m.path.is_ident("tip") {
                    tooltip = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("widget") {
                    widget = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("min") {
                    min = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("max") {
                    max = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("step") {
                    step = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("speed") {
                    speed = Some(m.value()?.parse::<Expr>()?);
                } else if m.path.is_ident("logarithmic") {
                    logarithmic = true;
                } else if m.path.is_ident("unit") {
                    unit = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("color") {
                    color = true;
                } else if m.path.is_ident("hdr") {
                    hdr = true;
                } else if m.path.is_ident("choices") {
                    let values = m.value()?.parse::<LitStr>()?;
                    choices = parse_csv_list(&values.value(), None)
                        .map_err(|msg| m.error(msg))?;
                } else if m.path.is_ident("flags") {
                    let values = m.value()?.parse::<LitStr>()?;
                    flags = parse_csv_list(&values.value(), Some(32))
                        .map_err(|msg| m.error(msg))?;
                } else if m.path.is_ident("read_only") {
                    read_only = true;
                } else if m.path.is_ident("hidden") {
                    hidden = true;
                } else if m.path.is_ident("visible_if") {
                    visible_if = Some(m.value()?.parse::<LitStr>()?);
                } else if m.path.is_ident("nullable") {
                    nullable = true;
                } else {
                    return Err(m.error(
                        "expected transient, kind, label, group, group_order, order, tooltip, tip, widget, min, max, step, speed, logarithmic, unit, color, hdr, choices, flags, read_only, hidden, visible_if or nullable",
                    ));
                }
                Ok(())
            })?;
        }

        let field_doc = extract_doc_comment(&f.attrs);
        let has_explicit_ui = label.is_some()
            || group.is_some()
            || group_order.is_some()
            || order.is_some()
            || tooltip.is_some()
            || widget.is_some()
            || min.is_some()
            || max.is_some()
            || step.is_some()
            || speed.is_some()
            || logarithmic
            || unit.is_some()
            || color
            || hdr
            || !choices.is_empty()
            || !flags.is_empty()
            || read_only
            || hidden
            || visible_if.is_some()
            || nullable;

        if has_explicit_ui && skip {
            return Err(syn::Error::new_spanned(
                field,
                "transient fields cannot be edited",
            ));
        }

        if !skip && (has_explicit_ui || !field_doc.is_empty()) {
            let label_tok = label.map_or_else(|| quote!(stringify!(#field)), |s| quote!(#s));
            let group_tok = group.map_or_else(|| quote!(""), |s| quote!(#s));
            let group_order_tok =
                group_order.map_or_else(|| quote!(None), |x| quote!(Some((#x) as i32)));
            let order_tok = order.map_or_else(|| quote!(None), |x| quote!(Some((#x) as i32)));
            let tooltip_tok = match tooltip {
                Some(s) => quote!(#s),
                None => quote!(#field_doc),
            };
            let widget_tok = widget.map_or_else(|| quote!(""), |s| quote!(#s));
            let bound =
                |v: Option<Expr>| v.map_or_else(|| quote!(None), |x| quote!(Some((#x) as f64)));
            let (min_tok, max_tok, step_tok, speed_tok) =
                (bound(min), bound(max), bound(step), bound(speed));
            let unit_tok = unit.map_or_else(|| quote!(""), |s| quote!(#s));
            let visible_if_tok = visible_if.map_or_else(|| quote!(""), |s| quote!(#s));
            hints.push(quote! {
                falx_runtime::fileloader::ecs_asset::FieldHint {
                    field: stringify!(#field),
                    label: #label_tok,
                    group: #group_tok,
                    group_order: #group_order_tok,
                    order: #order_tok,
                    tooltip: #tooltip_tok,
                    widget: #widget_tok,
                    min: #min_tok,
                    max: #max_tok,
                    step: #step_tok,
                    speed: #speed_tok,
                    logarithmic: #logarithmic,
                    unit: #unit_tok,
                    color: #color,
                    hdr: #hdr,
                    choices: &[#(#choices),*],
                    flags: &[#(#flags),*],
                    read_only: #read_only,
                    hidden: #hidden,
                    visible_if: #visible_if_tok,
                    nullable: #nullable,
                }
            });
        }

        if skip {
            defaults.push(field);
            transient.push(quote! {
                values.insert(
                    stringify!(#field).into(),
                    serde_json::to_value(<#ty>::default())
                        .map_err(|e| falx_runtime::foundation::Error(e.to_string()))?,
                );
            });
        } else {
            stored.push((field, ty));
            descriptions.push(quote! { (stringify!(#field), #kind) });
        }
    }

    // Only declared portable fields contribute bytes. The Rust struct may have
    // different padding, field order and transient members on different targets.
    let fixed = fixed_column.then(|| {
        let fields: Vec<_> = stored.iter().map(|(field, _)| field).collect();
        let types: Vec<_> = stored.iter().map(|(_, ty)| ty).collect();
        let row = quote!(#columns::FixedRow);
        let validate = if let Some(check) = column_check {
            quote! {
                let value = <Self as #row>::read(input)?;
                falx_runtime::foundation::ensure(#check(&value), concat!("invalid ", #key))
            }
        } else {
            quote! {
                #(<#types as #row>::validate_fields(input)?;)*
                Ok(())
            }
        };
        quote! {
            impl #row for #name {
                const WIDTH: usize = 0 #(+ <#types as #row>::WIDTH)*;
                fn write(&self, out: &mut falx_runtime::foundation::binary::Writer) {
                    #(<#types as #row>::write(&self.#fields, out);)*
                }
                fn read(input: &mut falx_runtime::foundation::binary::Reader<'_>) -> falx_runtime::foundation::Result<Self> {
                    Ok(Self {
                        #(#fields: <#types as #row>::read(input)?,)*
                        #(#defaults: Default::default(),)*
                    })
                }
                fn validate_fields(input: &mut falx_runtime::foundation::binary::Reader<'_>) -> falx_runtime::foundation::Result<()> {
                    #validate
                }
            }
        }
    });

    // A flat file representation may describe a tuple or a handle-bearing
    // component. Only the actual ECS type implements FalxComponent.
    let (target, file_key) = match component {
        Some(path) => (
            quote!(#path),
            quote! {
                impl #name {
                    pub const KEY: &'static str = <#path as falx_runtime::fileloader::ecs_asset::FalxComponent>::KEY;
                }
            },
        ),
        None => (quote!(#name), quote!()),
    };
    Ok(quote! {
        #file_key
        #fixed
        impl falx_runtime::fileloader::ecs_asset::FalxComponent for #target {
            type Fields = #name;
            const KEY: &'static str = #key;
            const VERSION: u32 = #version;
            const ADDABLE: bool = #addable;
            const PERSISTENT: bool = #persistent;
            #column
            const META: falx_runtime::fileloader::ecs_asset::ComponentMeta = falx_runtime::fileloader::ecs_asset::ComponentMeta {
                label: #meta_label,
                category: #meta_category,
                icon: #meta_icon,
                description: #meta_description,
                order: #comp_order,
            };
            const FIELDS: &'static [(&'static str, &'static str)] = &[#(#descriptions),*];
            const HINTS: &'static [falx_runtime::fileloader::ecs_asset::FieldHint] = &[#(#hints),*];
            fn init_transients(_map: &mut serde_json::Map<String, serde_json::Value>) -> falx_runtime::foundation::Result<()> {
                let _ = &_map;
                #[allow(unused_variables)]
                let values = _map;
                #(#transient)*
                Ok(())
            }
        }
    })
}
