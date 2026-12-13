use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Expr, Fields, Ident, Lit, Meta, Path, Token, punctuated::Punctuated};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    ReadVs,
    ReadPs,
    ReadCs,
    ReadInput,
    UavCs,
    UavRwCs,
    Uniform,
    StorageRead,
    StorageWrite,
    StorageRw,
    Sampler,
    ExternalBuffer,
    ExternalTexture,
    FromBlackboard,
    Nested,
}

struct ParsedField {
    ident: Ident,
    ty: syn::Type,
    kind: FieldKind,
    binding_name: String,
}

fn parse_crate_path(input: &DeriveInput) -> syn::Result<Path> {
    for attr in &input.attrs {
        if !attr.path().is_ident("rg") {
            continue;
        }
        let nested = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for meta in nested {
            if let Meta::NameValue(nv) = meta
                && nv.path.is_ident("crate")
                && let Expr::Lit(expr_lit) = nv.value
                && let Lit::Str(lit_str) = expr_lit.lit
            {
                return syn::parse_str::<Path>(&lit_str.value());
            }
        }
    }
    syn::parse_str::<Path>("crate::render::graph")
}

fn parse_field_attr(field: &syn::Field) -> syn::Result<ParsedField> {
    let ident = field.ident.clone().ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            "RgPassParams only supports structs with named fields",
        )
    })?;
    let mut kind: Option<FieldKind> = None;
    let mut binding_name = ident.to_string();

    for attr in &field.attrs {
        if !attr.path().is_ident("rg") {
            continue;
        }
        let nested = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for meta in nested {
            match meta {
                Meta::Path(path) => {
                    let parsed = if path.is_ident("read_vs") {
                        FieldKind::ReadVs
                    } else if path.is_ident("read_ps") || path.is_ident("read_srv") {
                        FieldKind::ReadPs
                    } else if path.is_ident("read_cs") {
                        FieldKind::ReadCs
                    } else if path.is_ident("read_input") {
                        FieldKind::ReadInput
                    } else if path.is_ident("uav_cs") {
                        FieldKind::UavCs
                    } else if path.is_ident("uav_rw_cs") {
                        FieldKind::UavRwCs
                    } else if path.is_ident("uniform") {
                        FieldKind::Uniform
                    } else if path.is_ident("storage_read") {
                        FieldKind::StorageRead
                    } else if path.is_ident("storage_write") {
                        FieldKind::StorageWrite
                    } else if path.is_ident("storage_rw") {
                        FieldKind::StorageRw
                    } else if path.is_ident("sampler") {
                        FieldKind::Sampler
                    } else if path.is_ident("external_buffer") {
                        FieldKind::ExternalBuffer
                    } else if path.is_ident("external_texture") {
                        FieldKind::ExternalTexture
                    } else if path.is_ident("from_blackboard") {
                        FieldKind::FromBlackboard
                    } else if path.is_ident("nested") {
                        FieldKind::Nested
                    } else {
                        return Err(syn::Error::new_spanned(
                            path,
                            "unsupported #[rg(...)] attribute on RgPassParams field",
                        ));
                    };
                    if kind.replace(parsed).is_some() {
                        return Err(syn::Error::new_spanned(
                            attr,
                            "duplicate resource kind in #[rg(...)]",
                        ));
                    }
                }
                Meta::NameValue(nv) if nv.path.is_ident("name") => {
                    if let Expr::Lit(expr_lit) = &nv.value
                        && let Lit::Str(lit_str) = &expr_lit.lit
                    {
                        binding_name = lit_str.value();
                    } else {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "#[rg(name = \"...\")] expects a string literal",
                        ));
                    }
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "unsupported #[rg(...)] parameter",
                    ));
                }
            }
        }
    }

    let kind = kind.ok_or_else(|| {
        syn::Error::new_spanned(
            field,
            "missing #[rg(...)] kind attribute on RgPassParams field",
        )
    })?;

    Ok(ParsedField {
        ident,
        ty: field.ty.clone(),
        kind,
        binding_name,
    })
}

fn expand_rg_pass_params(input: DeriveInput) -> syn::Result<TokenStream2> {
    let crate_path = parse_crate_path(&input)?;
    let vis = &input.vis;
    let struct_ident = &input.ident;
    let bound_ident = format_ident!("{}Bound", struct_ident);
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) => named
                .named
                .iter()
                .map(parse_field_attr)
                .collect::<syn::Result<Vec<_>>>()?,
            _ => {
                return Err(syn::Error::new_spanned(
                    &input.ident,
                    "RgPassParams only supports structs with named fields",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "RgPassParams can only be derived on structs",
            ));
        }
    };

    let mut bound_fields = Vec::with_capacity(fields.len());
    let mut declare_stmts = Vec::with_capacity(fields.len());
    let mut write_stmts = Vec::with_capacity(fields.len());

    for field in &fields {
        let ident = &field.ident;
        let ty = &field.ty;
        let bname = &field.binding_name;
        match field.kind {
            FieldKind::ReadVs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_VS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::ReadPs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_PS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::ReadCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::ReadInput => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_input_attachment(self.#ident)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::UavCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_texture(self.#ident, #crate_path::ResourceStateFlags::STORAGE_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_uav(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::UavRwCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_texture(self.#ident, #crate_path::ResourceStateFlags::STORAGE_READ_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_uav(bound.#ident)?;
                    binder.bind_texture(#bname, view);
                });
            }
            FieldKind::Uniform => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_buffer(self.#ident, #crate_path::ResourceStateFlags::UNIFORM_BUFFER)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_read(bound.#ident)?;
                    binder.bind_buffer_slice(#bname, slice);
                });
            }
            FieldKind::StorageRead => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_buffer(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_read(bound.#ident)?;
                    binder.bind_buffer_slice(#bname, slice);
                });
            }
            FieldKind::StorageWrite => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_buffer(self.#ident, #crate_path::ResourceStateFlags::STORAGE_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_write(bound.#ident)?;
                    binder.bind_buffer_slice(#bname, slice);
                });
            }
            FieldKind::StorageRw => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_buffer(self.#ident, #crate_path::ResourceStateFlags::STORAGE_READ_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_write(bound.#ident)?;
                    binder.bind_buffer_slice(#bname, slice);
                });
            }
            FieldKind::Sampler => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_sampler(#bname, &bound.#ident);
                });
            }
            FieldKind::ExternalBuffer => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_buffer(#bname, &bound.#ident);
                });
            }
            FieldKind::ExternalTexture => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_texture(#bname, &bound.#ident);
                });
            }
            FieldKind::FromBlackboard => {
                bound_fields.push(quote! {
                    pub #ident: <<#ty as #crate_path::RgBlackboardParam>::Inner as #crate_path::RgPassParams>::Bound
                });
                declare_stmts.push(quote! {
                    #ident: {
                        let _ = self.#ident;
                        let fetched = <#ty as #crate_path::RgBlackboardParam>::resolve(pass.blackboard())?;
                        <#ty as #crate_path::RgBlackboardParam>::declare_inner(fetched, pass)?
                    }
                });
                write_stmts.push(quote! {
                    <<#ty as #crate_path::RgBlackboardParam>::Inner as #crate_path::RgPassParams>::write_bindings(
                        &bound.#ident,
                        ctx,
                        binder,
                    )?;
                });
            }
            FieldKind::Nested => {
                bound_fields.push(quote! {
                    pub #ident: <#ty as #crate_path::RgPassParams>::Bound
                });
                declare_stmts.push(quote! {
                    #ident: <#ty as #crate_path::RgPassParams>::declare(self.#ident, pass)?
                });
                write_stmts.push(quote! {
                    <#ty as #crate_path::RgPassParams>::write_bindings(&bound.#ident, ctx, binder)?;
                });
            }
        }
    }

    Ok(quote! {
        #[doc(hidden)]
        #vis struct #bound_ident #ty_generics #where_clause {
            #(#bound_fields,)*
        }

        impl #impl_generics #crate_path::RgPassParams for #struct_ident #ty_generics #where_clause {
            type Bound = #bound_ident #ty_generics;

            fn declare<'g, 'a, Env>(
                self,
                pass: &mut #crate_path::PassBuilder<'g, 'a, Env>,
            ) -> crate::foundation::Result<Self::Bound> {
                Ok(#bound_ident {
                    #(#declare_stmts,)*
                })
            }

            fn write_bindings<Env>(
                bound: &Self::Bound,
                ctx: &#crate_path::PassContext<'_, Env>,
                binder: &mut dyn #crate_path::RgParamBinder,
            ) -> crate::foundation::Result<()> {
                #(#write_stmts)*
                Ok(())
            }
        }
    })
}

#[proc_macro_derive(RgPassParams, attributes(rg))]
pub fn derive_rg_pass_params(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    match expand_rg_pass_params(input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_named_bindings_and_blackboard_params() {
        let input: DeriveInput = syn::parse_quote! {
            struct SsaoParams {
                #[rg(from_blackboard)]
                scene_depth: FromBlackboard<SceneDepthRead>,
                #[rg(read_cs, name = "normal_tex")]
                normal: RgHandle<TextureTag>,
                #[rg(uav_cs)]
                output: RgHandle<TextureTag>,
                #[rg(uniform, name = "params")]
                uniform_buf: RgHandle<BufferTag>,
                #[rg(sampler)]
                linear_sampler: Sampler,
            }
        };
        let expanded = expand_rg_pass_params(input).unwrap().to_string();
        assert!(expanded.contains("struct SsaoParamsBound"));
        assert!(expanded.contains("\"normal_tex\""));
        assert!(expanded.contains("\"output\""));
        assert!(expanded.contains("\"params\""));
        assert!(expanded.contains("RgBlackboardParam"));
        assert!(expanded.contains("STORAGE_WRITE_CS"));
    }

    #[test]
    fn rejects_unknown_attribute_and_missing_kind() {
        let missing: DeriveInput = syn::parse_quote! {
            struct MissingAttr {
                tex: RgHandle<TextureTag>,
            }
        };
        assert!(expand_rg_pass_params(missing).is_err());

        let unknown: DeriveInput = syn::parse_quote! {
            struct UnknownAttr {
                #[rg(invalid_mode)]
                tex: RgHandle<TextureTag>,
            }
        };
        assert!(expand_rg_pass_params(unknown).is_err());
    }
}
