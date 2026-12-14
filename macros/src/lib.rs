//! `tr!`: um `format!` cujo texto, escrito em português, pode ser trocado pelo de
//! outro idioma na hora de rodar.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};

/// `tr!("{} de {total}", done)`: aceita o mesmo que `format!`, menos argumentos com nome.
#[proc_macro]
pub fn tr(input: TokenStream) -> TokenStream {
    let mut tokens = input.into_iter();
    let Some(TokenTree::Literal(text)) = tokens.next().map(unwrapped) else {
        return error("tr! precisa de um texto entre aspas");
    };
    let source = text.to_string();
    if !source.starts_with('"') {
        return error("tr! precisa de um texto entre aspas");
    }
    let mut arguments = split(tokens).into_iter();

    let mut values = TokenStream::new();
    for key in placeholders(&source) {
        let name = key.split(':').next().unwrap_or_default();
        let mut inner = TokenStream::new();
        // O mesmo trecho do texto original, para achar as variáveis de quem chamou.
        let mut piece = Literal::string(&format!("{{{key}}}"));
        piece.set_span(text.span());
        inner.extend([TokenTree::Literal(piece)]);
        if name.is_empty() {
            let Some(argument) = arguments.next() else {
                return error("faltam argumentos em tr!");
            };
            inner.extend([punct(',')]);
            inner.extend(argument);
        }
        let mut pair = TokenStream::from(TokenTree::Literal(Literal::string(&key)));
        pair.extend([punct(',')]);
        pair.extend("::std::format!".parse::<TokenStream>());
        pair.extend([group(Delimiter::Parenthesis, inner)]);
        values.extend([group(Delimiter::Parenthesis, pair), punct(',')]);
    }
    if arguments.next().is_some() {
        return error("sobram argumentos em tr!");
    }
    let mut call = TokenStream::from(TokenTree::Literal(text));
    call.extend([punct(','), punct('&')]);
    call.extend([group(Delimiter::Bracket, values)]);
    let mut output: TokenStream = "::epic_rs::i18n::fill".parse().unwrap_or_default();
    output.extend([group(Delimiter::Parenthesis, call)]);
    output
}

/// Um texto repassado por outra macro chega dentro de um grupo invisível.
fn unwrapped(token: TokenTree) -> TokenTree {
    match token {
        TokenTree::Group(group) if group.delimiter() == Delimiter::None => {
            match group.stream().into_iter().next() {
                Some(inner) => unwrapped(inner),
                None => TokenTree::Group(group),
            }
        }
        token => token,
    }
}

/// Os argumentos depois do texto, separados por vírgula.
fn split(tokens: impl Iterator<Item = TokenTree>) -> Vec<TokenStream> {
    let mut found = Vec::new();
    let mut current = TokenStream::new();
    for token in tokens {
        if matches!(&token, TokenTree::Punct(punct) if punct.as_char() == ',') {
            found.push(std::mem::take(&mut current));
        } else {
            current.extend([token]);
        }
    }
    found.push(current);
    found.retain(|argument| !argument.is_empty());
    found
}

/// O que há dentro de cada par de chaves; `{{` é uma chave de verdade.
fn placeholders(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        rest = &rest[start + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
            continue;
        }
        let end = rest.find('}').unwrap_or(rest.len());
        found.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    found
}

fn punct(char: char) -> TokenTree {
    TokenTree::Punct(Punct::new(char, Spacing::Alone))
}

fn group(delimiter: Delimiter, stream: TokenStream) -> TokenTree {
    TokenTree::Group(Group::new(delimiter, stream))
}

fn error(message: &str) -> TokenStream {
    let name = TokenTree::Ident(Ident::new("compile_error", Span::call_site()));
    let text = TokenTree::Literal(Literal::string(message)).into();
    TokenStream::from_iter([name, punct('!'), group(Delimiter::Parenthesis, text)])
}
