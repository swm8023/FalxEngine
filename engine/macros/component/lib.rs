//! Generate the stable, type-erased field metadata used by the authoring registry.
use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitInt, LitStr, parse_macro_input};

#[proc_macro_derive(FalxComponent, attributes(falx))]
pub fn derive(input: TokenStream) -> TokenStream {
    expand(parse_macro_input!(input as DeriveInput))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
fn expand(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let mut key = None;
    let mut version = 1u32;
    let mut addable = false;
    let mut persistent = true;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("falx")) {
        attr.parse_nested_meta(|m| {
            if m.path.is_ident("key") {
                key = Some(m.value()?.parse::<LitStr>()?)
            } else if m.path.is_ident("version") {
                version = m.value()?.parse::<LitInt>()?.base10_parse()?
            } else if m.path.is_ident("addable") {
                addable = true
            } else if m.path.is_ident("transient") {
                persistent = false
            } else {
                return Err(m.error("expected key, version, transient or addable"));
            }
            Ok(())
        })?;
    }
    let key = key.ok_or_else(|| syn::Error::new_spanned(name, "missing stable falx key"))?;
    if key.value().is_empty() || version == 0 {
        return Err(syn::Error::new_spanned(name, "invalid key or version"));
    }
    let Data::Struct(s) = &input.data else {
        return Err(syn::Error::new_spanned(name, "expected struct"));
    };
    let Fields::Named(fields) = &s.fields else {
        return Err(syn::Error::new_spanned(name, "expected named fields"));
    };
    let mut descriptions = Vec::new();
    let mut transient = Vec::new();
    for f in &fields.named {
        let field = f.ident.as_ref().unwrap();
        let ty = &f.ty;
        let mut kind = quote!(stringify!(#ty));
        let mut skip = false;
        for attr in f.attrs.iter().filter(|a| a.path().is_ident("falx")) {
            attr.parse_nested_meta(|m| {
                if m.path.is_ident("transient") {
                    skip = true
                } else if m.path.is_ident("kind") {
                    let hint = m.value()?.parse::<LitStr>()?;
                    kind = quote!(#hint)
                } else {
                    return Err(m.error("expected transient or kind"));
                }
                Ok(())
            })?;
        }
        if skip {
            transient.push(quote!{values.insert(stringify!(#field).into(),serde_json::to_value(<#ty>::default()).map_err(|e|falx_runtime::foundation::Error(e.to_string()))?);});
        } else {
            descriptions.push(quote! {(stringify!(#field),#kind)});
        }
    }
    Ok(quote! {
        impl falx_runtime::ecs::document::FalxComponent for #name {
            const KEY:&'static str=#key;
            const VERSION:u32=#version;
            const ADDABLE:bool=#addable;
            const PERSISTENT:bool=#persistent;
            const FIELDS:&'static [(&'static str,&'static str)]=&[#(#descriptions),*];
            fn init_transients(_map:&mut serde_json::Map<String,serde_json::Value>)->falx_runtime::foundation::Result<()> {
                let _= &_map;
                #[allow(unused_variables)]
                let values=_map;
                #(#transient)*
                Ok(())
            }
        }
    })
}
