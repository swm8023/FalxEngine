use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::{
    Data, DeriveInput, Expr, Fields, Ident, Lit, Meta, Path, Token, Type,
    punctuated::Punctuated,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKind {
    ReadVs,
    ReadPs,
    ReadPsOrExternal,
    ReadCs,
    ReadInput,
    UavCs,
    UavRwCs,
    Uniform,
    UniformSlice,
    StorageRead,
    StorageReadPs,
    StorageReadPsOrExternal,
    StorageReadOrExternal,
    StorageReadSlice,
    StorageReadPsSlice,
    StorageWrite,
    StorageRw,
    Sampler,
    ExternalBuffer,
    ExternalBufferSlice,
    ExternalStorageRead,
    ExternalStorageRw,
    ExternalTexture,
    FromBlackboard,
    Nested,
}

struct ParsedField {
    ident: Ident,
    ty: syn::Type,
    kind: FieldKind,
    group: u32,
    binding_name: String,
    optional: bool,
    uniform_pod: Option<Path>,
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
    let mut group: u32 = 0;
    let mut binding_name = ident.to_string();
    let mut optional = false;
    let mut uniform_pod: Option<Path> = None;

    for attr in &field.attrs {
        if !attr.path().is_ident("rg") {
            continue;
        }
        let nested = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)?;
        for meta in nested {
            match meta {
                Meta::Path(path) if path.is_ident("optional") => {
                    optional = true;
                }
                Meta::Path(path) => {
                    let parsed = if path.is_ident("read_vs") {
                        FieldKind::ReadVs
                    } else if path.is_ident("read_ps") || path.is_ident("read_srv") {
                        FieldKind::ReadPs
                    } else if path.is_ident("read_ps_or_external") {
                        FieldKind::ReadPsOrExternal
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
                    } else if path.is_ident("uniform_slice") {
                        FieldKind::UniformSlice
                    } else if path.is_ident("storage_read") {
                        FieldKind::StorageRead
                    } else if path.is_ident("storage_read_ps") {
                        FieldKind::StorageReadPs
                    } else if path.is_ident("buffer_or_external")
                        || path.is_ident("storage_read_ps_or_external")
                    {
                        FieldKind::StorageReadPsOrExternal
                    } else if path.is_ident("storage_read_or_external") {
                        FieldKind::StorageReadOrExternal
                    } else if path.is_ident("storage_read_slice") {
                        FieldKind::StorageReadSlice
                    } else if path.is_ident("storage_read_ps_slice") {
                        FieldKind::StorageReadPsSlice
                    } else if path.is_ident("storage_write") {
                        FieldKind::StorageWrite
                    } else if path.is_ident("storage_rw") {
                        FieldKind::StorageRw
                    } else if path.is_ident("sampler") {
                        FieldKind::Sampler
                    } else if path.is_ident("external_buffer") {
                        FieldKind::ExternalBuffer
                    } else if path.is_ident("external_buffer_slice") {
                        FieldKind::ExternalBufferSlice
                    } else if path.is_ident("external_storage_read") {
                        FieldKind::ExternalStorageRead
                    } else if path.is_ident("external_storage_rw") {
                        FieldKind::ExternalStorageRw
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
                Meta::NameValue(nv) if nv.path.is_ident("uniform_pod") => {
                    if let Expr::Path(ep) = &nv.value {
                        uniform_pod = Some(ep.path.clone());
                        if kind.replace(FieldKind::ExternalBuffer).is_some() {
                            return Err(syn::Error::new_spanned(
                                attr,
                                "duplicate resource kind in #[rg(...)]",
                            ));
                        }
                    } else {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "#[rg(uniform_pod = MyUniformStruct)] expects a type path",
                        ));
                    }
                }
                Meta::NameValue(nv) if nv.path.is_ident("uniform_slice_pod") => {
                    if let Expr::Path(ep) = &nv.value {
                        uniform_pod = Some(ep.path.clone());
                        if kind.replace(FieldKind::UniformSlice).is_some() {
                            return Err(syn::Error::new_spanned(
                                attr,
                                "duplicate resource kind in #[rg(...)]",
                            ));
                        }
                    } else {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "#[rg(uniform_slice_pod = MyUniformStruct)] expects a type path",
                        ));
                    }
                }
                Meta::NameValue(nv) if nv.path.is_ident("external_storage_read_pod") => {
                    if let Expr::Path(ep) = &nv.value {
                        uniform_pod = Some(ep.path.clone());
                        if kind.replace(FieldKind::ExternalStorageRead).is_some() {
                            return Err(syn::Error::new_spanned(
                                attr,
                                "duplicate resource kind in #[rg(...)]",
                            ));
                        }
                    } else {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "#[rg(external_storage_read_pod = MyStruct)] expects a type path",
                        ));
                    }
                }
                Meta::NameValue(nv) if nv.path.is_ident("group") => {
                    if let Expr::Lit(expr_lit) = &nv.value
                        && let Lit::Int(lit_int) = &expr_lit.lit
                    {
                        group = lit_int.base10_parse::<u32>()?;
                    } else {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "#[rg(group = N)] expects a non-negative integer literal",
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
        group,
        binding_name,
        optional,
        uniform_pod,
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
    let mut schema_stmts = Vec::with_capacity(fields.len());

    for field in &fields {
        let ident = &field.ident;
        let ty = &field.ty;
        let group = field.group;
        let bname = &field.binding_name;
        let optional = field.optional;
        let uniform_layout_expr = if let Some(pod_ty) = &field.uniform_pod {
            quote! { Some(&<#pod_ty as #crate_path::GpuUniform>::LAYOUT) }
        } else {
            quote! { None }
        };
        let push_slot = |slot_kind: TokenStream2| -> TokenStream2 {
            quote! {
                out.push(#crate_path::ParamSlotSchema {
                    group: #group,
                    name: #bname,
                    kind: #slot_kind,
                    optional: #optional,
                    uniform_layout: #uniform_layout_expr,
                });
            }
        };
        match field.kind {
            FieldKind::ReadVs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_VS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::ReadPs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_PS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::ReadPsOrExternal => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundTextureOrExternal });
                declare_stmts.push(quote! {
                    #ident: match self.#ident {
                        #crate_path::RgTextureOrExternal::Graph(handle) => {
                            #crate_path::RgBoundTextureOrExternal::Graph(
                                pass.read_texture(handle, #crate_path::ResourceStateFlags::SHADER_READ_PS)
                            )
                        }
                        #crate_path::RgTextureOrExternal::External(view) => {
                            #crate_path::RgBoundTextureOrExternal::External(view)
                        }
                    }
                });
                write_stmts.push(quote! {
                    match &bound.#ident {
                        #crate_path::RgBoundTextureOrExternal::Graph(read) => {
                            let view = ctx.texture_srv(*read)?;
                            binder.bind_texture_in(#group, #bname, view);
                        }
                        #crate_path::RgBoundTextureOrExternal::External(view) => {
                            binder.bind_external_texture_in(#group, #bname, view);
                        }
                    }
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::ReadCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_texture(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::ReadInput => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_input_attachment(self.#ident)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_srv(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::UavCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_texture(self.#ident, #crate_path::ResourceStateFlags::STORAGE_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_uav(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::UavRwCs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::TextureTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_texture(self.#ident, #crate_path::ResourceStateFlags::STORAGE_READ_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let view = ctx.texture_uav(bound.#ident)?;
                    binder.bind_texture_in(#group, #bname, view);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
            }
            FieldKind::Uniform => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_buffer(self.#ident, #crate_path::ResourceStateFlags::UNIFORM_BUFFER)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_read(bound.#ident)?;
                    binder.bind_buffer_slice_in(#group, #bname, slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Uniform }));
            }
            FieldKind::UniformSlice => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundBufferSubSlice });
                declare_stmts.push(quote! {
                    #ident: #crate_path::RgBoundBufferSubSlice {
                        read: pass.read_buffer(self.#ident.handle, #crate_path::ResourceStateFlags::UNIFORM_BUFFER),
                        offset: self.#ident.offset,
                        size: self.#ident.size,
                    }
                });
                write_stmts.push(quote! {
                    let base = ctx.buffer_read(bound.#ident.read)?;
                    let slice = #crate_path::RgBufferSlice {
                        buffer: base.buffer.clone(),
                        offset: base.offset + bound.#ident.offset,
                        size: bound.#ident.size,
                    };
                    binder.bind_buffer_slice_in(#group, #bname, &slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Uniform }));
            }
            FieldKind::StorageRead => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_buffer(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_read(bound.#ident)?;
                    binder.bind_buffer_slice_in(#group, #bname, slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageReadPs => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgRead<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.read_buffer(self.#ident, #crate_path::ResourceStateFlags::SHADER_READ_PS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_read(bound.#ident)?;
                    binder.bind_buffer_slice_in(#group, #bname, slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageReadPsOrExternal => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundBufferOrExternal });
                declare_stmts.push(quote! {
                    #ident: match self.#ident {
                        #crate_path::RgBufferOrExternal::Graph(handle) => {
                            #crate_path::RgBoundBufferOrExternal::Graph(
                                pass.read_buffer(handle, #crate_path::ResourceStateFlags::SHADER_READ_PS)
                            )
                        }
                        #crate_path::RgBufferOrExternal::External(buf) => {
                            #crate_path::RgBoundBufferOrExternal::External(buf)
                        }
                    }
                });
                write_stmts.push(quote! {
                    match &bound.#ident {
                        #crate_path::RgBoundBufferOrExternal::Graph(read) => {
                            let slice = ctx.buffer_read(*read)?;
                            binder.bind_buffer_slice_in(#group, #bname, slice);
                        }
                        #crate_path::RgBoundBufferOrExternal::External(buf) => {
                            binder.bind_external_buffer_in(#group, #bname, buf);
                        }
                    }
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageReadOrExternal => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundBufferOrExternal });
                declare_stmts.push(quote! {
                    #ident: match self.#ident {
                        #crate_path::RgBufferOrExternal::Graph(handle) => {
                            #crate_path::RgBoundBufferOrExternal::Graph(
                                pass.read_buffer(handle, #crate_path::ResourceStateFlags::SHADER_READ_CS)
                            )
                        }
                        #crate_path::RgBufferOrExternal::External(buf) => {
                            #crate_path::RgBoundBufferOrExternal::External(buf)
                        }
                    }
                });
                write_stmts.push(quote! {
                    match &bound.#ident {
                        #crate_path::RgBoundBufferOrExternal::Graph(read) => {
                            let slice = ctx.buffer_read(*read)?;
                            binder.bind_buffer_slice_in(#group, #bname, slice);
                        }
                        #crate_path::RgBoundBufferOrExternal::External(buf) => {
                            binder.bind_external_buffer_in(#group, #bname, buf);
                        }
                    }
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageReadSlice => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundBufferSubSlice });
                declare_stmts.push(quote! {
                    #ident: #crate_path::RgBoundBufferSubSlice {
                        read: pass.read_buffer(self.#ident.handle, #crate_path::ResourceStateFlags::SHADER_READ_CS),
                        offset: self.#ident.offset,
                        size: self.#ident.size,
                    }
                });
                write_stmts.push(quote! {
                    let base = ctx.buffer_read(bound.#ident.read)?;
                    let slice = #crate_path::RgBufferSlice {
                        buffer: base.buffer.clone(),
                        offset: base.offset + bound.#ident.offset,
                        size: bound.#ident.size,
                    };
                    binder.bind_buffer_slice_in(#group, #bname, &slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageReadPsSlice => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgBoundBufferSubSlice });
                declare_stmts.push(quote! {
                    #ident: #crate_path::RgBoundBufferSubSlice {
                        read: pass.read_buffer(self.#ident.handle, #crate_path::ResourceStateFlags::SHADER_READ_PS),
                        offset: self.#ident.offset,
                        size: self.#ident.size,
                    }
                });
                write_stmts.push(quote! {
                    let base = ctx.buffer_read(bound.#ident.read)?;
                    let slice = #crate_path::RgBufferSlice {
                        buffer: base.buffer.clone(),
                        offset: base.offset + bound.#ident.offset,
                        size: bound.#ident.size,
                    };
                    binder.bind_buffer_slice_in(#group, #bname, &slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::StorageWrite => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_buffer(self.#ident, #crate_path::ResourceStateFlags::STORAGE_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_write(bound.#ident)?;
                    binder.bind_buffer_slice_in(#group, #bname, slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageReadWrite }));
            }
            FieldKind::StorageRw => {
                bound_fields.push(quote! { pub #ident: #crate_path::RgWrite<#crate_path::BufferTag> });
                declare_stmts.push(quote! {
                    #ident: pass.write_buffer(self.#ident, #crate_path::ResourceStateFlags::STORAGE_READ_WRITE_CS)
                });
                write_stmts.push(quote! {
                    let slice = ctx.buffer_write(bound.#ident)?;
                    binder.bind_buffer_slice_in(#group, #bname, slice);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageReadWrite }));
            }
            FieldKind::Sampler => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_sampler_in(#group, #bname, &bound.#ident);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Sampler }));
            }
            FieldKind::ExternalBuffer => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_buffer_in(#group, #bname, &bound.#ident);
                });
                let slot_kind = if field.uniform_pod.is_some() {
                    quote! { #crate_path::ParamSlotKind::Uniform }
                } else {
                    quote! { #crate_path::ParamSlotKind::BufferAny }
                };
                schema_stmts.push(push_slot(slot_kind));
            }
            FieldKind::ExternalBufferSlice => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_buffer_slice_in(#group, #bname, &bound.#ident);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::BufferAny }));
            }
            FieldKind::ExternalStorageRead => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_buffer_in(#group, #bname, &bound.#ident);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageRead }));
            }
            FieldKind::ExternalStorageRw => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_buffer_in(#group, #bname, &bound.#ident);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::StorageReadWrite }));
            }
            FieldKind::ExternalTexture => {
                bound_fields.push(quote! { pub #ident: #ty });
                declare_stmts.push(quote! { #ident: self.#ident });
                write_stmts.push(quote! {
                    binder.bind_external_texture_in(#group, #bname, &bound.#ident);
                });
                schema_stmts.push(push_slot(quote! { #crate_path::ParamSlotKind::Texture }));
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
                schema_stmts.push(quote! {
                    <<#ty as #crate_path::RgBlackboardParam>::Inner as #crate_path::RgPassParams>::collect_schema(out);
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
                schema_stmts.push(quote! {
                    <#ty as #crate_path::RgPassParams>::collect_schema(out);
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

            fn collect_schema(out: &mut Vec<#crate_path::ParamSlotSchema>) {
                #(#schema_stmts)*
            }
        }
    })
}

fn has_repr_c(attrs: &[syn::Attribute]) -> bool {
    for attr in attrs {
        if !attr.path().is_ident("repr") {
            continue;
        }
        if let Ok(nested) = attr.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) {
            for meta in nested {
                if let Meta::Path(p) = meta
                    && p.is_ident("C")
                {
                    return true;
                }
            }
        }
    }
    false
}

fn eval_array_len(expr: &Expr) -> Option<usize> {
    if let Expr::Lit(lit) = expr
        && let Lit::Int(int) = &lit.lit
    {
        return int.base10_parse().ok();
    }
    None
}

fn is_32bit_scalar(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Path(tp) if tp
            .path
            .get_ident()
            .is_some_and(|id| matches!(id.to_string().as_str(), "f32" | "u32" | "i32"))
    )
}

fn validate_uniform_field_type(
    ty: &Type,
    nested_checks: &mut Vec<TokenStream2>,
    crate_path: &Path,
) -> syn::Result<usize> {
    match ty {
        Type::Path(tp) => {
            if let Some(ident) = tp.path.get_ident() {
                match ident.to_string().as_str() {
                    "f32" | "u32" | "i32" => Ok(4),
                    "bool" | "u8" | "i8" | "u16" | "i16" | "u64" | "i64" | "f64" | "usize" | "isize" => {
                        Err(syn::Error::new_spanned(
                            ty,
                            "GpuUniform forbids non-32-bit/bool scalar fields to prevent WGSL padding/alignment mismatches; use f32, u32, i32, or [T; 4]",
                        ))
                    }
                    _ => {
                        nested_checks.push(quote! {
                            const _: fn() = || {
                                fn assert_nested<T: #crate_path::GpuUniform>() {}
                                assert_nested::<#ty>();
                            };
                        });
                        // WGSL uniform address space requires 16-byte alignment for struct members.
                        Ok(16)
                    }
                }
            } else {
                nested_checks.push(quote! {
                    const _: fn() = || {
                        fn assert_nested<T: #crate_path::GpuUniform>() {}
                        assert_nested::<#ty>();
                    };
                });
                Ok(16)
            }
        }
        Type::Array(arr) => {
            if is_32bit_scalar(&arr.elem) {
                return match eval_array_len(&arr.len) {
                    Some(2) => Ok(8),
                    Some(3) => Err(syn::Error::new_spanned(
                        ty,
                        "GpuUniform forbids bare [f32; 3]/[u32; 3]/[i32; 3] due to WGSL 16-byte vec3 alignment; use [T; 4] with explicit packing instead",
                    )),
                    Some(4) => Ok(16),
                    _ => Err(syn::Error::new_spanned(
                        ty,
                        "GpuUniform forbids scalar arrays other than [T; 2] (vec2) or [T; 4] (vec4) because WGSL uniform arrays require 16-byte element stride; pack into [[T; 4]; N]",
                    )),
                };
            }
            let elem_align = validate_uniform_field_type(&arr.elem, nested_checks, crate_path)?;
            if elem_align < 16 {
                return Err(syn::Error::new_spanned(
                    ty,
                    "GpuUniform array elements must be 16-byte aligned (use [[T; 4]; N] or [NestedGpuUniform; N]) to satisfy WGSL uniform array stride rules",
                ));
            }
            Ok(16)
        }
        _ => Err(syn::Error::new_spanned(
            ty,
            "GpuUniform only supports WGSL-safe 32-bit scalars, fixed arrays, matrices, and nested GpuUniform structs",
        )),
    }
}

fn expand_gpu_uniform(input: DeriveInput) -> syn::Result<TokenStream2> {
    if !has_repr_c(&input.attrs) {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "GpuUniform requires #[repr(C)] on the struct",
        ));
    }
    let crate_path = parse_crate_path(&input)?;
    let struct_ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let named_fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(named) if !named.named.is_empty() => &named.named,
            _ => {
                return Err(syn::Error::new_spanned(
                    &input.ident,
                    "GpuUniform requires a struct with at least one named field",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                &input.ident,
                "GpuUniform can only be derived on structs",
            ));
        }
    };

    let mut field_layouts = Vec::with_capacity(named_fields.len());
    let mut size_terms = Vec::with_capacity(named_fields.len());
    let mut align_asserts = Vec::with_capacity(named_fields.len());
    let mut nested_checks = Vec::new();
    for f in named_fields {
        let f_ident = f.ident.as_ref().unwrap();
        let f_ty = &f.ty;
        let wgsl_align = validate_uniform_field_type(f_ty, &mut nested_checks, &crate_path)?;
        if wgsl_align > 4 {
            let align_msg = format!(
                "GpuUniform `{struct_ident}` field `{f_ident}` must be {wgsl_align}-byte aligned for WGSL layout"
            );
            align_asserts.push(quote! {
                assert!(
                    ::core::mem::offset_of!(#struct_ident, #f_ident) % #wgsl_align == 0,
                    #align_msg
                );
            });
        }
        field_layouts.push(quote! {
            #crate_path::UniformFieldLayout {
                name: stringify!(#f_ident),
                offset: ::core::mem::offset_of!(#struct_ident, #f_ident),
                size: ::core::mem::size_of::<#f_ty>(),
            }
        });
        size_terms.push(quote! { ::core::mem::size_of::<#f_ty>() });
    }

    Ok(quote! {
        #(#nested_checks)*

        const _: () = {
            let total_size = ::core::mem::size_of::<#struct_ident>();
            let sum_fields = 0usize #(+ #size_terms)*;
            assert!(
                total_size > 0 && total_size % 16 == 0,
                "GpuUniform struct size must be a non-zero multiple of 16 bytes for WGSL uniform alignment"
            );
            assert!(
                sum_fields == total_size,
                "GpuUniform struct must contain zero implicit padding bytes"
            );
            #(#align_asserts)*
        };

        impl #impl_generics #crate_path::GpuUniform for #struct_ident #ty_generics #where_clause {
            const LAYOUT: #crate_path::UniformLayout = #crate_path::UniformLayout {
                type_name: stringify!(#struct_ident),
                size: ::core::mem::size_of::<Self>(),
                fields: &[#(#field_layouts,)*],
            };
        }
    })
}

#[proc_macro_derive(GpuUniform, attributes(rg))]
pub fn derive_gpu_uniform(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    match expand_gpu_uniform(input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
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

    #[test]
    fn gpu_uniform_accepts_repr_c_and_rejects_vec3_or_missing_repr_c() {
        let valid: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct GoodUniform {
                inv_size: [f32; 4],
                mat: [[f32; 4]; 4],
                flags: [u32; 4],
            }
        };
        let out = expand_gpu_uniform(valid).unwrap().to_string();
        assert!(out.contains("UniformLayout"));
        assert!(out.contains("offset_of !"));

        let missing_repr: DeriveInput = syn::parse_quote! {
            struct NoRepr {
                a: [f32; 4],
            }
        };
        assert!(expand_gpu_uniform(missing_repr).is_err());

        let bare_vec3: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct BadVec3 {
                color: [f32; 3],
                pad: f32,
            }
        };
        let err = expand_gpu_uniform(bare_vec3).unwrap_err().to_string();
        assert!(err.contains("16-byte vec3"), "{err}");

        let bad_bool: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct BadBool {
                flag: bool,
            }
        };
        assert!(expand_gpu_uniform(bad_bool).is_err());
    }

    #[test]
    fn gpu_uniform_emits_wgsl_field_alignment_asserts_and_rejects_bad_arrays() {
        let aligned: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct AlignedUniform {
                a: f32,
                b: f32,
                pair: [f32; 2],
                vec4_val: [f32; 4],
                mat_val: [[f32; 4]; 4],
                nested: InnerUniform,
                nested_arr: [InnerUniform; 4],
            }
        };
        let out = expand_gpu_uniform(aligned).unwrap().to_string();
        assert!(out.contains("offset_of ! (AlignedUniform , pair) % 8usize == 0"), "{out}");
        assert!(out.contains("offset_of ! (AlignedUniform , vec4_val) % 16usize == 0"), "{out}");
        assert!(out.contains("offset_of ! (AlignedUniform , mat_val) % 16usize == 0"), "{out}");
        assert!(out.contains("offset_of ! (AlignedUniform , nested) % 16usize == 0"), "{out}");
        assert!(out.contains("offset_of ! (AlignedUniform , nested_arr) % 16usize == 0"), "{out}");

        let vec2_array: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct BadVec2Array {
                items: [[f32; 2]; 4],
            }
        };
        assert!(expand_gpu_uniform(vec2_array).is_err());

        let scalar_array: DeriveInput = syn::parse_quote! {
            #[repr(C)]
            struct BadScalarArray {
                items: [f32; 8],
            }
        };
        assert!(expand_gpu_uniform(scalar_array).is_err());
    }

    #[test]
    fn rg_pass_params_emits_schema_for_uniform_pod_and_optional() {
        let input: DeriveInput = syn::parse_quote! {
            struct BloomBright {
                #[rg(uniform_pod = BloomParamsGpu, name = "params")]
                params: Buffer,
                #[rg(read_ps, optional, name = "aux")]
                aux: RgHandle<TextureTag>,
            }
        };
        let out = expand_rg_pass_params(input).unwrap().to_string();
        assert!(out.contains("collect_schema"));
        assert!(out.contains("BloomParamsGpu"));
        assert!(out.contains("optional : true"));
    }

    #[test]
    fn rg_pass_params_supports_multi_group_storage_read_ps_buffer_or_external_and_sub_slices() {
        let input: DeriveInput = syn::parse_quote! {
            struct MultiGroupPass {
                #[rg(uniform_pod = ViewGpu, name = "view")]
                view: Buffer,
                #[rg(group = 1, storage_read_ps, name = "tiles")]
                tiles: RgHandle<BufferTag>,
                #[rg(group = 1, buffer_or_external, name = "opt_tiles")]
                opt_tiles: RgBufferOrExternal,
                #[rg(group = 1, uniform_slice_pod = DispatchGpu, name = "params")]
                params: RgBufferSubSlice,
                #[rg(group = 2, external_storage_read_pod = ObjectGpu, name = "objects")]
                objects: Buffer,
            }
        };
        let out = expand_rg_pass_params(input).unwrap().to_string();
        assert!(out.contains("group : 0u32"), "{out}");
        assert!(out.contains("group : 1u32"), "{out}");
        assert!(out.contains("group : 2u32"), "{out}");
        assert!(out.contains("SHADER_READ_PS"), "{out}");
        assert!(out.contains("RgBoundBufferOrExternal"), "{out}");
        assert!(out.contains("RgBoundBufferSubSlice"), "{out}");
        assert!(out.contains("bind_external_buffer_in (2u32"), "{out}");
    }
}
