//! Derive both directions of a named, ordered snapshot record. The supported
//! grammar is deliberately small so the exported Cargo workspace stays offline.
#![forbid(unsafe_code)]

extern crate proc_macro;

use std::collections::BTreeSet;
use std::fmt::Write;
use std::iter::Peekable;

use proc_macro::token_stream::IntoIter;
use proc_macro::{Delimiter, Group, Span, TokenStream, TokenTree};

type Tokens = Peekable<IntoIter>;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Default)]
struct Attributes {
    validate: bool,
    rename: Option<String>,
    tag: Option<u8>,
}

impl Attributes {
    fn parse(tokens: &mut Tokens) -> Result<Self> {
        let mut attrs = Self::default();
        while punct(tokens, '#') {
            let Some(TokenTree::Group(attr)) = tokens.next() else {
                return Err("expected an attribute");
            };
            let mut attr = attr.stream().into_iter();
            if !matches!(attr.next(), Some(TokenTree::Ident(i)) if i.to_string() == "snapshot") {
                continue;
            }
            let (Some(TokenTree::Group(args)), None) = (attr.next(), attr.next()) else {
                return Err("expected #[snapshot(...)]");
            };
            let mut args = args.stream().into_iter().peekable();
            while args.peek().is_some() {
                let key = ident(&mut args)?;
                match key.as_str() {
                    "validate" if !attrs.validate => attrs.validate = true,
                    "tag" if attrs.tag.is_none() => {
                        attrs.tag =
                            Some(literal(&mut args)?.parse().map_err(
                                |_| "snapshot tags must be decimal integers from 0 to 255",
                            )?);
                    }
                    "rename" if attrs.rename.is_none() => {
                        let text = literal(&mut args)?;
                        let name = text
                            .strip_prefix('"')
                            .and_then(|s| s.strip_suffix('"'))
                            .ok_or("expected a quoted snapshot field name")?;
                        attrs.rename = Some(name.to_owned());
                    }
                    _ => return Err("unknown or duplicate snapshot attribute"),
                }
                comma(&mut args)?;
            }
        }
        Ok(attrs)
    }
}

#[derive(Default)]
struct Codec {
    schema: String,
    write: String,
    read: TokenStream,
}

impl Codec {
    fn derive(input: TokenStream) -> Result<TokenStream> {
        let mut tokens = input.into_iter().peekable();
        let attrs = Attributes::parse(&mut tokens)?;
        if attrs.rename.is_some() || attrs.tag.is_some() {
            return Err("rename belongs on a field or variant and tag belongs on a variant");
        }
        visibility(&mut tokens);
        let kind = ident(&mut tokens)?;
        let name_span = tokens.peek().ok_or("expected a snapshot type")?.span();
        let name = ident(&mut tokens)?;
        let (Some(TokenTree::Group(body)), None) = (tokens.next(), tokens.next()) else {
            return Err("expected a non-generic snapshot record or unit enum");
        };
        if body.delimiter() != Delimiter::Brace {
            return Err("expected named snapshot fields");
        }
        let mut items = body.stream().into_iter().peekable();
        let mut names = BTreeSet::new();
        let mut tags = BTreeSet::new();
        let mut codec = Self::default();
        while items.peek().is_some() {
            let item = Attributes::parse(&mut items)?;
            if item.validate {
                return Err("put #[snapshot(validate)] on the type");
            }
            visibility(&mut items);
            let span = items.peek().ok_or("expected a snapshot member")?.span();
            let id = ident(&mut items)?;
            let key = item
                .rename
                .as_deref()
                .unwrap_or_else(|| id.trim_start_matches("r#"));
            if key.is_empty()
                || !key.bytes().enumerate().all(|(i, c)| {
                    c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
            {
                return Err("use an identifier for the snapshot name");
            }
            if !names.insert(key.to_owned()) {
                return Err("duplicate snapshot name");
            }
            match kind.as_str() {
                "struct" => {
                    if item.tag.is_some() || !punct(&mut items, ':') {
                        return Err("expected a named snapshot field without a tag");
                    }
                    let ty_span = items.peek().ok_or("expected a snapshot field type")?.span();
                    let mut ty = ident(&mut items)?;
                    while punct(&mut items, ':') {
                        if !punct(&mut items, ':') {
                            return Err("expected a type path");
                        }
                        ty.push_str("::");
                        ty.push_str(&ident(&mut items)?);
                    }
                    codec.field(&id, key, &ty, span, ty_span)?;
                }
                "enum" => {
                    let tag = item
                        .tag
                        .ok_or("each variant needs an explicit #[snapshot(tag = N)]")?;
                    if !tags.insert(tag) {
                        return Err("duplicate snapshot tag");
                    }
                    codec.variant(&id, key, tag, span)?;
                }
                _ => return Err("derive Snapshot on a struct or enum"),
            }
            comma(&mut items)?;
        }
        if names.is_empty() {
            return Err("a snapshot needs fields or variants");
        }
        codec.expand(
            &name,
            name_span,
            body.span(),
            kind == "struct",
            attrs.validate,
        )
    }

    fn field(&mut self, id: &str, key: &str, ty: &str, span: Span, ty_span: Span) -> Result<()> {
        write!(
            self.schema,
            "({key:?}, <{ty} as __snapshot::Snapshot>::SCHEMA),"
        )
        .unwrap();
        write!(
            self.write,
            "__snapshot::Snapshot::write_snapshot(&self.{id}, out, {key:?})?;"
        )
        .unwrap();
        // Distinguish the call from its error return. With identical spans
        // LLVM reports only the unexecuted early return on valid restores.
        let call = render(
            &format!("__snapshot::Snapshot::read_snapshot(input, {key:?})"),
            span,
            TokenStream::new(),
        )?;
        self.read
            .extend(render(&format!("{id}: $?,"), ty_span, call)?);
        Ok(())
    }

    fn variant(&mut self, id: &str, key: &str, tag: u8, span: Span) -> Result<()> {
        write!(self.schema, "({key:?}, {tag}),").unwrap();
        write!(self.write, "Self::{id} => {tag},").unwrap();
        self.read.extend(render(
            &format!("{tag} => Self::{id},"),
            span,
            TokenStream::new(),
        )?);
        Ok(())
    }

    fn expand(
        self,
        name: &str,
        header: Span,
        body: Span,
        record: bool,
        validate: bool,
    ) -> Result<TokenStream> {
        let Self {
            schema,
            write,
            read,
        } = self;
        let (shape, encode, decode) = if record {
            (
                "Record",
                format!("out.begin(name)?; {write} out.end()"),
                "input.begin(name)?; let value = Self { $ }; input.end()?;",
            )
        } else {
            (
                "Enum",
                format!("out.named_u8(name, match self {{ {write} }})"),
                "let value = match input.named_u8(name)? { $
                    _ => return ::core::result::Result::Err(__snapshot::SnapshotError::Invalid),
                };",
            )
        };
        let finish = if validate {
            "__snapshot::ValidateSnapshot::validate_snapshot(&value)
                .then_some(value).ok_or(__snapshot::SnapshotError::Invalid)"
        } else {
            "::core::result::Result::Ok(value)"
        };
        // Keep read-side diagnostics and coverage on the declaration, not
        // on the derive attribute shared with the generated writer.
        let mut reader = render(
            "fn read_snapshot<H, R>(
                input: &mut __snapshot::Decoder<'_, H, R>, name: &'static str
            ) -> ::core::result::Result<Self, __snapshot::SnapshotError<H::Error, R::Error>>
            where H: __snapshot::Host, R: __snapshot::Reader",
            header,
            TokenStream::new(),
        )?;
        let mut block = Group::new(
            Delimiter::Brace,
            render(&format!("{decode} {finish}"), header, read)?,
        );
        block.set_span(body);
        reader.extend([TokenTree::Group(block)]);
        render(
            &format!(
                r#"
            const _: () = {{
                use ::jillclimb_snapshot as __snapshot;
                impl __snapshot::Snapshot for {name} {{
                    const SCHEMA: __snapshot::Schema = __snapshot::Schema::{shape}(&[{schema}]);

                    fn write_snapshot<H, W>(
                        &self, out: &mut __snapshot::Encoder<'_, H, W>, name: &'static str
                    ) -> ::core::result::Result<(), __snapshot::SnapshotError<H::Error, W::Error>>
                    where H: __snapshot::Host, W: __snapshot::Writer {{
                        {encode}
                    }}

                    $
                }}
            }};
        "#
            ),
            Span::call_site(),
            reader,
        )
    }
}

// A single splice preserves the spans of nested fields and match arms.
fn render(template: &str, span: Span, splice: TokenStream) -> Result<TokenStream> {
    fn fill(template: TokenStream, span: Span, splice: &TokenStream) -> TokenStream {
        let mut result = TokenStream::new();
        for mut token in template {
            match token {
                TokenTree::Punct(ref p) if p.as_char() == '$' => {
                    result.extend(splice.clone());
                    continue;
                }
                TokenTree::Group(g) => {
                    token =
                        TokenTree::Group(Group::new(g.delimiter(), fill(g.stream(), span, splice)));
                }
                _ => {}
            }
            token.set_span(span);
            result.extend([token]);
        }
        result
    }
    let template = template
        .parse()
        .map_err(|_| "could not generate snapshot implementation")?;
    Ok(fill(template, span, &splice))
}

/// Field names default to Rust identifiers. Use `#[snapshot(rename = "old_name")]`
/// to retain a wire name and `#[snapshot(tag = N)]` on each unit variant.
/// `#[snapshot(validate)]` requires a handwritten `ValidateSnapshot` implementation.
#[proc_macro_derive(Snapshot, attributes(snapshot))]
pub fn snapshot(input: TokenStream) -> TokenStream {
    Codec::derive(input).unwrap_or_else(compile_error)
}

fn compile_error(message: &str) -> TokenStream {
    format!("::core::compile_error!({message:?});")
        .parse()
        .expect("quoted compiler diagnostic")
}

fn visibility(tokens: &mut Tokens) {
    if matches!(tokens.peek(), Some(TokenTree::Ident(i)) if i.to_string() == "pub") {
        tokens.next();
        if matches!(tokens.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
        {
            tokens.next();
        }
    }
}

fn ident(tokens: &mut Tokens) -> Result<String> {
    match tokens.next() {
        Some(TokenTree::Ident(i)) => Ok(i.to_string()),
        _ => Err("expected a snapshot identifier"),
    }
}

fn literal(tokens: &mut Tokens) -> Result<String> {
    if punct(tokens, '=')
        && let Some(TokenTree::Literal(value)) = tokens.next()
    {
        return Ok(value.to_string());
    }
    Err("expected = followed by a literal")
}

fn punct(tokens: &mut Tokens, ch: char) -> bool {
    tokens
        .next_if(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ch))
        .is_some()
}

fn comma(tokens: &mut Tokens) -> Result<()> {
    if tokens.peek().is_some() && !punct(tokens, ',') {
        return Err("expected a comma after the field, unit variant or attribute");
    }
    Ok(())
}
